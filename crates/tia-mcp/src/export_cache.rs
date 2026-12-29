//! Persistent, incremental export cache of the `tia_code` export sets (ADR-0021).
//!
//! * **Store**: `<data>/export-cache/<project key>/<plc key>/` with `index.json` (one entry per block,
//!   UDT and tag table: file, object, format and a **validity key**) and `files/` (the exports, same
//!   relative names as in an export set). The project key is derived from the normalized project
//!   path; a working copy (edit strategy `copy`) uses the cache of its original (same `ModifiedDate`s
//!   after the copy). Survives sessions and re-openings; bounded ([`MAX_CACHE_BYTES`],
//!   [`MAX_CACHED_PLCS`], least recently used first).
//! * **Validity key**: block `modified|kind|number|language` (worker `blocks.list`; the real worker
//!   reports `PlcBlock.ModifiedDate`), UDT `modified`. Tag tables are always re-listed (cheap, and
//!   their content gives the exact tag changes). A block is exported again when its key changed, it
//!   is new, not consistent, touched by an MCP write of this session, its file is missing, or it
//!   **references a changed symbol** (cascade): a tag whose name / type / address changed, a UDT or
//!   block that changed its interface, was renamed, created or deleted. References are found by a
//!   conservative text search of the cached export (`"name"` / `&quot;name&quot;`), so a rename or
//!   interface change that TIA does not reflect in the referencing block's `ModifiedDate` still
//!   refreshes it.
//! * **Export**: changed blocks go through `blocks.export_many` in batches of [`EXPORT_BATCH`] (one
//!   project model per batch on the worker instead of one per block); a worker without it falls back
//!   to `blocks.export` per block.
//! * **Sets stay immutable**: cache files are replaced by write-to-temp + rename, and a set links
//!   (hard link, else copy) the cache files into its own folder, so an older set keeps its content.
//! * One process at a time per PLC cache (`.lock`); a second process builds without persistence.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tia_policy::rfc3339_utc;
use tia_protocol::methods::rpc;
use tia_protocol::{
    BlockExportParams, BlockInfo, BlocksListParams, EmptyParams, ErrorCode, ExportFormat, ExportManyItem,
    ExportManyParams, ExportRef, ListTagsParams, ObjectPath, PlcParams, UdtExportFormat, UdtExportParams,
};
use tia_supervisor::WorkerConnection;

use crate::code::{EntryKind, ManifestEntry, Skipped, block_file, ext_of, file_safe, skip};
use crate::core::{Core, rpc_call};
use crate::respond::ToolError;

/// Index format; another value on disk = empty cache.
const CACHE_FORMAT: u32 = 1;
/// Blocks per `blocks.export_many` call.
pub(crate) const EXPORT_BATCH: usize = 50;
/// Total size of all PLC caches; beyond it the least recently used caches are removed.
pub(crate) const MAX_CACHE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// PLC caches kept at most (least recently used removed first).
pub(crate) const MAX_CACHED_PLCS: usize = 32;
/// A `.lock` older than this is stale (a crashed process).
const STALE_LOCK: Duration = Duration::from_secs(2 * 3600);
/// Blocks of one export set at most (beyond: warning `EXPORT_SET_PARTIAL`).
pub(crate) const MAX_SET_BLOCKS: usize = 10_000;

/// One cached object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CachedEntry {
    /// Path relative to `files/` and to the set folder (`/` separators).
    pub file: String,
    /// `block`, `udt` or `tag_table`.
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// `xml`, `scl_source` or `tags_json`.
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ext: Option<String>,
    /// Validity key (see the module docs).
    pub key: String,
    pub sha256: String,
}

/// `index.json` of one PLC cache.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct CacheIndex {
    pub format: u32,
    pub plc: String,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub updated_at: String,
    /// Object path → entry.
    pub entries: BTreeMap<String, CachedEntry>,
}

/// What one build did (returned in `set.cache`).
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct CacheStats {
    /// The cache lives on disk across sessions (false: no project path, locked by another process).
    pub persistent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_persistent_reason: Option<String>,
    pub blocks: usize,
    /// Blocks taken from the cache unchanged.
    pub reused: usize,
    /// Blocks exported by this build (new, changed, cascaded, forced).
    pub exported: usize,
    /// Of `exported`: blocks re-exported only because they reference a changed symbol.
    pub cascaded: usize,
    pub failed: usize,
    /// Cache entries removed (objects deleted in the project).
    pub removed: usize,
    /// Why blocks were exported (reason → count).
    pub reasons: BTreeMap<&'static str, usize>,
    pub udts_exported: usize,
    pub udts_reused: usize,
    /// `blocks.export_many` (batched) or `blocks.export` (per block, older worker).
    pub method: &'static str,
    pub worker_calls: usize,
    pub export_ms: u64,
    pub elapsed_ms: u64,
}

/// Block validity key; `None` when the worker reports no change token (never cached).
pub(crate) fn block_key(b: &BlockInfo) -> Option<String> {
    b.modified
        .as_ref()
        .map(|m| format!("{m}|{:?}|{}|{}", b.kind, b.number, b.language))
}

/// The text a block's callers / instances depend on: the `<Interface>` element of a SimaticML
/// export, the part of an SCL / DB source before its body (`BEGIN`), else everything.
pub(crate) fn interface_part(text: &str) -> &str {
    if let Some(s) = text.find("<Interface")
        && let Some(e) = text[s..].find("</Interface>")
    {
        return &text[s..s + e];
    }
    for (i, line) in line_starts(text) {
        if line.trim().eq_ignore_ascii_case("BEGIN") {
            return &text[..i];
        }
    }
    text
}

fn line_starts(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut pos = 0;
    text.split_inclusive('\n').map(move |l| {
        let at = pos;
        pos += l.len();
        (at, l)
    })
}

/// Whether `text` may reference the global symbol `name` (quoted as in SCL and SimaticML
/// attributes, or XML-escaped quotes as in SimaticML data types). Conservative: false positives
/// only cost an export.
pub(crate) fn references(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let esc = xml_escape(name);
    text.contains(&format!("\"{name}\""))
        || text.contains(&format!("\"{esc}\""))
        || text.contains(&format!("&quot;{esc}&quot;"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Names of tags whose definition changed between two `*.tags.json` contents (added, removed,
/// renamed, other type or address; comments do not count).
pub(crate) fn changed_tags(old: &Value, new: &Value) -> BTreeSet<String> {
    let defs = |v: &Value| -> BTreeMap<String, (String, String)> {
        v["tags"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|t| {
                        Some((
                            t["name"].as_str()?.to_owned(),
                            (
                                t["datatype"].as_str().unwrap_or_default().to_owned(),
                                t["address"].as_str().unwrap_or_default().to_owned(),
                            ),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let (a, b) = (defs(old), defs(new));
    let mut out: BTreeSet<String> = a
        .iter()
        .filter(|(k, v)| b.get(*k) != Some(*v))
        .map(|(k, _)| k.clone())
        .collect();
    out.extend(b.keys().filter(|k| !a.contains_key(*k)).cloned());
    out
}

/// Whether `path` is one of `dirty` or below one of them.
fn is_dirty(path: &str, dirty: &BTreeSet<String>) -> bool {
    dirty
        .iter()
        .any(|d| path == d || path.strip_prefix(d.as_str()).is_some_and(|r| r.starts_with('/')))
}

/// Why a listed block needs an export (None = reuse the cached entry).
pub(crate) fn block_needs_export(
    b: &BlockInfo,
    cached: Option<&CachedEntry>,
    file_present: bool,
    dirty: &BTreeSet<String>,
    force: bool,
) -> Option<&'static str> {
    let key = block_key(b);
    match cached {
        _ if force => Some("refresh"),
        None => Some("new"),
        Some(_) if key.is_none() => Some("no change token"),
        Some(c) if Some(&c.key) != key.as_ref() => Some("changed"),
        Some(_) if b.consistent == Some(false) => Some("inconsistent"),
        Some(_) if !file_present => Some("file missing"),
        Some(_) if is_dirty(&b.path.to_string(), dirty) => Some("written by this session"),
        Some(_) => None,
    }
}

fn sha_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Short stable key of a string (folder names).
fn short_key(s: &str) -> String {
    sha_hex(s.as_bytes())[..16].to_owned()
}

/// Folder of the PLC cache of `project` (a normalized project file path).
pub(crate) fn plc_cache_dir(cache_root: &Path, project: &str, plc: &str) -> PathBuf {
    let plc_dir = format!(
        "{}-{}",
        file_safe(plc).chars().take(40).collect::<String>(),
        &short_key(plc)[..8]
    );
    cache_root.join(short_key(project)).join(plc_dir)
}

/// Write `bytes` to `dest` through a temp file + rename (never in place: export sets link the files).
fn write_atomic(dest: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tmp = dest.with_extension(format!(
        "tmp{}",
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, dest).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Link (or copy) a cache file into a set folder.
fn link_or_copy(src: &Path, dest: &Path) -> std::io::Result<()> {
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    if std::fs::hard_link(src, dest).is_ok() {
        return Ok(());
    }
    std::fs::copy(src, dest).map(|_| ())
}

/// An opened PLC cache (`.lock` held while persistent).
pub(crate) struct CacheDir {
    pub dir: PathBuf,
    pub persistent: bool,
    lock: Option<PathBuf>,
}

impl CacheDir {
    /// Open (create) the PLC cache below `dir`; without the lock it is a throw-away cache in `tmp`.
    pub fn open(dir: PathBuf, tmp: PathBuf) -> (Self, Option<String>) {
        if std::fs::create_dir_all(&dir).is_err() {
            return (
                Self::temporary(tmp),
                Some("the cache folder cannot be created".into()),
            );
        }
        let lock = dir.join(".lock");
        let stale = std::fs::metadata(&lock)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > STALE_LOCK);
        if stale {
            let _ = std::fs::remove_file(&lock);
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
        {
            Ok(mut f) => {
                use std::io::Write;
                let _ = write!(f, "{}", std::process::id());
                (
                    CacheDir {
                        dir,
                        persistent: true,
                        lock: Some(lock),
                    },
                    None,
                )
            }
            Err(_) => (
                Self::temporary(tmp),
                Some("the cache of this PLC is in use by another tia-mcp process".into()),
            ),
        }
    }

    pub fn temporary(tmp: PathBuf) -> Self {
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::create_dir_all(&tmp);
        CacheDir {
            dir: tmp,
            persistent: false,
            lock: None,
        }
    }

    fn files(&self) -> PathBuf {
        self.dir.join("files")
    }

    fn file(&self, rel: &str) -> PathBuf {
        self.files().join(rel)
    }

    pub fn load(&self, plc: &str) -> CacheIndex {
        let empty = CacheIndex {
            format: CACHE_FORMAT,
            plc: plc.to_owned(),
            ..CacheIndex::default()
        };
        if !self.persistent {
            return empty;
        }
        std::fs::read(self.dir.join("index.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<CacheIndex>(&b).ok())
            .filter(|i| i.format == CACHE_FORMAT && i.plc == plc)
            .unwrap_or(empty)
    }

    pub fn save(&self, index: &CacheIndex) -> std::io::Result<()> {
        if !self.persistent {
            return Ok(());
        }
        let bytes = serde_json::to_vec_pretty(index).map_err(std::io::Error::other)?;
        write_atomic(&self.dir.join("index.json"), &bytes)
    }
}

impl Drop for CacheDir {
    fn drop(&mut self) {
        if let Some(l) = &self.lock {
            let _ = std::fs::remove_file(l);
        } else {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// Size in bytes of everything below `dir`.
fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(_) => total += e.metadata().map_or(0, |m| m.len()),
                Err(_) => {}
            }
        }
    }
    total
}

/// Remove least recently used PLC caches beyond [`MAX_CACHED_PLCS`] / `max_bytes` (never `keep`,
/// never a locked one). Returns the removed folders.
pub(crate) fn prune(cache_root: &Path, keep: &Path, max_bytes: u64, max_plcs: usize) -> Vec<PathBuf> {
    let mut caches: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for p in std::fs::read_dir(cache_root).into_iter().flatten().flatten() {
        for c in std::fs::read_dir(p.path()).into_iter().flatten().flatten() {
            let dir = c.path();
            if !dir.is_dir() {
                continue;
            }
            let used = std::fs::metadata(dir.join("index.json"))
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            caches.push((used, dir_size(&dir), dir));
        }
    }
    caches.sort_by_key(|(t, _, _)| *t);
    let mut total: u64 = caches.iter().map(|(_, s, _)| s).sum();
    let mut count = caches.len();
    let mut removed = Vec::new();
    for (_, size, dir) in caches {
        if total <= max_bytes && count <= max_plcs {
            break;
        }
        if dir == keep || dir.join(".lock").exists() {
            continue;
        }
        if std::fs::remove_dir_all(&dir).is_ok() {
            total = total.saturating_sub(size);
            count -= 1;
            if let Some(parent) = dir.parent() {
                let _ = std::fs::remove_dir(parent); // only when empty
            }
            removed.push(dir);
        }
    }
    removed
}

/// A block export of this build (from `export_many` or `export`).
struct Exported {
    format: ExportFormat,
    export: ExportRef,
    modified: Option<String>,
}

/// Worker errors that end the build (anything else skips the object). `PLC_ONLINE`: TIA exports no block while
/// the project is online with the PLC (ADR-0026), so every further block would fail the same way.
fn fatal(c: ErrorCode) -> bool {
    matches!(
        c,
        ErrorCode::NotConnected
            | ErrorCode::NoProjectOpen
            | ErrorCode::Timeout
            | ErrorCode::TiaDialogBlocked
            | ErrorCode::AwaitingUserApproval
            | ErrorCode::PlcOnline
    )
}

/// Consecutive blocks failing with the same error that end a build as a systemic failure (ADR-0026): a cause that
/// is not specific to single blocks would otherwise be tried on every block (field: 979 blocks in ~39 minutes,
/// none exported).
pub(crate) const SYSTEMIC_STREAK: usize = 20;

/// The shape of an error for [`Streak`]: code + message without quoted parts (block names, paths, Openness
/// types), so "Error when calling method 'Export' of type '...FC'" and "...FB" are the same error.
fn error_shape(e: &ToolError) -> String {
    let mut out = String::with_capacity(e.message.len());
    let mut quote: Option<char> = None;
    for c in e.message.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if matches!(c, '\'' | '`' | '"') => {
                quote = Some(c);
                out.push('_');
            }
            None if c.is_ascii_digit() => {}
            None => out.push(c),
        }
    }
    format!("{}: {}", e.code, out.trim())
}

/// Run of consecutive block failures with the same [`error_shape`]. A success ends it; failures that are expected
/// per block (a block known to be inconsistent, `UNSUPPORTED_BY_API`) neither count nor end it.
#[derive(Debug, Default)]
pub(crate) struct Streak {
    shape: Option<String>,
    count: usize,
}

impl Streak {
    pub fn success(&mut self) {
        self.shape = None;
        self.count = 0;
    }

    /// Record a failure; true when it is the [`SYSTEMIC_STREAK`]-th consecutive one of the same shape.
    pub fn failure(&mut self, e: &ToolError, known_inconsistent: bool) -> bool {
        if known_inconsistent || e.code == ErrorCode::UnsupportedByApi {
            return false;
        }
        let shape = error_shape(e);
        if self.shape.as_deref() == Some(shape.as_str()) {
            self.count += 1;
        } else {
            self.shape = Some(shape);
            self.count = 1;
        }
        self.count >= SYSTEMIC_STREAK
    }

    pub fn count(&self) -> usize {
        self.count
    }
}

/// The error that ends a build stopped by `e` (fatal code or a [`Streak`] of `streak` blocks); `exported` blocks
/// of this build stay in the export cache.
pub(crate) fn stopped_error(plc: &str, e: &ToolError, streak: Option<usize>, exported: usize) -> ToolError {
    let why = match streak {
        Some(n) => format!("{n} consecutive blocks failed with the same error"),
        None => "a block export failed with an error that every further block would repeat".to_owned(),
    };
    let hint = match (e.code, &e.hint) {
        (ErrorCode::PlcOnline, _) => tia_protocol::PLC_ONLINE_HINT.to_owned(),
        (_, Some(h)) => h.clone(),
        _ => "the failure is not specific to single blocks: fix its cause in TIA Portal (see the message), then \
              repeat the same call (blocks already exported are kept in the export cache)"
            .to_owned(),
    };
    let mut out = ToolError::new(
        e.code,
        format!(
            "the export of PLC `{plc}` stopped: {why}: {} ({exported} block(s) exported in this build are kept in \
             the export cache)",
            e.message
        ),
    )
    .with_hint(hint);
    out.retryable = e.retryable || e.code.retryable_default();
    out.incident_id = e.incident_id.clone();
    out
}

/// SCL blocks and data blocks as source (`GenerateSource`; on a real project the export phase was ~12 % shorter
/// than with DBs as SimaticML, docs/performance.md), SimaticML as fallback; every other block as SimaticML.
fn formats_for(b: &BlockInfo) -> Vec<ExportFormat> {
    let db = matches!(
        b.kind,
        tia_protocol::BlockKind::GlobalDB
            | tia_protocol::BlockKind::InstanceDB
            | tia_protocol::BlockKind::ArrayDB
    );
    if db || b.language.eq_ignore_ascii_case("SCL") {
        vec![ExportFormat::SclSource, ExportFormat::Xml]
    } else {
        vec![ExportFormat::Xml]
    }
}

/// Live progress of a set build (read by calls that find the build still running).
#[derive(Debug)]
pub(crate) struct BuildProgress {
    started: Instant,
    phase: std::sync::Mutex<&'static str>,
    total: std::sync::atomic::AtomicUsize,
    done: std::sync::atomic::AtomicUsize,
    /// Why the build stopped early (systemic failure, ADR-0026).
    stopped: std::sync::Mutex<Option<String>>,
}

impl Default for BuildProgress {
    fn default() -> Self {
        BuildProgress {
            started: Instant::now(),
            phase: std::sync::Mutex::new("starting"),
            total: Default::default(),
            done: Default::default(),
            stopped: Default::default(),
        }
    }
}

impl BuildProgress {
    pub fn set_phase(&self, p: &'static str) {
        *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = p;
    }

    pub fn add_total(&self, n: usize) {
        self.total.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
    }

    /// The build stopped early because of `reason` (shown by the progress until the result is taken).
    pub fn set_stopped(&self, reason: &str) {
        self.set_phase("stopped");
        *self
            .stopped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason.to_owned());
    }

    pub fn add_done(&self, n: usize) {
        self.done.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
    }

    /// `{phase, exported, to_export, elapsed_s, eta_s?, stopped?}`; the ETA extrapolates the export rate so far;
    /// `stopped` is the reason of a build that ended early (ADR-0026).
    pub fn snapshot(&self) -> Value {
        let done = self.done.load(std::sync::atomic::Ordering::SeqCst);
        let total = self.total.load(std::sync::atomic::Ordering::SeqCst);
        let elapsed = self.started.elapsed().as_secs_f64();
        let eta =
            (done > 0 && total >= done).then(|| ((elapsed / done as f64) * (total - done) as f64).round());
        json!({
            "phase": *self.phase.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
            "exported": done,
            "to_export": total,
            "elapsed_s": elapsed.round(),
            "eta_s": eta,
            "stopped": self.stopped.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone(),
        })
    }
}

/// Inputs of one cached build.
pub(crate) struct BuildInput<'a> {
    pub plc: &'a str,
    /// Set folder to fill.
    pub dir: &'a Path,
    /// Why a block that stays inconsistent is skipped.
    pub inconsistent_note: Option<&'a str>,
    /// Blocks already listed by the caller (with change tokens), else listed here.
    pub blocks: Option<Vec<BlockInfo>>,
    /// Paths written by this session since the last build.
    pub dirty: BTreeSet<String>,
    /// `cache=refresh`: export everything again.
    pub force: bool,
    /// Live progress (detached builds).
    pub progress: Option<std::sync::Arc<BuildProgress>>,
}

/// Output of one cached build.
pub(crate) struct BuildOutput {
    pub manifest: Vec<ManifestEntry>,
    pub skipped: Vec<Skipped>,
    pub stats: CacheStats,
    pub project_path: Option<String>,
}

impl Core {
    /// Root of all PLC caches.
    pub(crate) fn export_cache_root(&self) -> PathBuf {
        self.cfg.data_dir.join("export-cache")
    }

    /// All blocks of `plc` (with change tokens), paged through `blocks.list`; the bool says the list
    /// was cut at [`MAX_SET_BLOCKS`].
    pub(crate) async fn list_all_blocks(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
    ) -> Result<(Vec<BlockInfo>, bool), ToolError> {
        let mut blocks = Vec::new();
        let mut cursor = None;
        loop {
            let r = rpc_call::<rpc::BlocksList>(
                w,
                &BlocksListParams {
                    plc: plc.to_owned(),
                    group: None,
                    cursor: cursor.take(),
                    limit: Some(1000),
                },
            )
            .await?;
            blocks.extend(r.blocks);
            match r.next_cursor {
                Some(c) if blocks.len() < MAX_SET_BLOCKS => cursor = Some(c),
                Some(_) => {
                    blocks.truncate(MAX_SET_BLOCKS);
                    return Ok((blocks, true));
                }
                None => return Ok((blocks, false)),
            }
        }
    }

    /// The project file whose cache this session uses: the open project, or the original of the
    /// open working copy.
    async fn cache_project(&self, project_path: Option<&str>) -> Option<String> {
        let p = project_path?;
        let st = self.work.lock().await;
        Some(
            st.original_of(p)
                .map_or_else(|| crate::workcopy::path_key(p), |o| crate::workcopy::path_key(&o)),
        )
    }

    /// Fill the set folder `input.dir` from the persistent cache, exporting only what changed.
    pub(crate) async fn fill_set_cached(
        &self,
        w: &dyn WorkerConnection,
        input: BuildInput<'_>,
    ) -> Result<BuildOutput, ToolError> {
        let started = Instant::now();
        let plc = input.plc;
        let project_path = rpc_call::<rpc::SessionStatusMethod>(w, &EmptyParams {})
            .await
            .ok()
            .and_then(|s| s.project)
            .map(|p| p.path);
        let tmp = self.code_root().join("tmp").join(format!(
            "cache-{}-{}",
            std::process::id(),
            short_key(&input.dir.to_string_lossy())
        ));
        let root = self.export_cache_root();
        let (cache, reason) = match self.cache_project(project_path.as_deref()).await {
            Some(project) => CacheDir::open(plc_cache_dir(&root, &project, plc), tmp),
            None => (
                CacheDir::temporary(tmp),
                Some("the open project has no file path".into()),
            ),
        };
        let mut index = cache.load(plc);
        index.project = project_path.clone().unwrap_or_default();
        let mut stats = CacheStats {
            persistent: cache.persistent,
            not_persistent_reason: reason,
            method: "blocks.export_many",
            ..CacheStats::default()
        };
        let mut notes = Vec::new();

        // 1. Listings.
        let phase = |p: &'static str| {
            if let Some(x) = &input.progress {
                x.set_phase(p);
            }
        };
        phase("listing blocks");
        let (blocks, truncated) = match input.blocks {
            Some(b) => {
                let cut = b.len() > MAX_SET_BLOCKS;
                let mut b = b;
                b.truncate(MAX_SET_BLOCKS);
                (b, cut)
            }
            None => self.list_all_blocks(w, plc).await?,
        };
        if truncated {
            notes.push(Skipped {
                object: format!("blocks of {plc} beyond the first {MAX_SET_BLOCKS}"),
                reason: "export set limit".into(),
            });
        }
        stats.blocks = blocks.len();
        phase("listing tags and UDTs");
        let udts = match rpc_call::<rpc::UdtList>(w, &PlcParams { plc: plc.to_owned() }).await {
            Ok(r) => Some(r.udts),
            Err(e) if fatal(e.code) => return Err(e),
            Err(e) => {
                notes.push(skip(format!("UDTs of {plc}"), &e));
                None
            }
        };
        let tables = match rpc_call::<rpc::TagsListTables>(w, &PlcParams { plc: plc.to_owned() }).await {
            Ok(r) => Some(r.tables),
            Err(e) if fatal(e.code) => return Err(e),
            Err(e) => {
                notes.push(skip(format!("tag tables of {plc}"), &e));
                None
            }
        };

        // 2. Tag tables (always re-listed): new content + the tags whose definition changed.
        let mut changed_symbols: BTreeSet<String> = BTreeSet::new();
        let mut live: BTreeSet<String> = BTreeSet::new();
        for t in tables.iter().flatten() {
            let mut tags = Vec::new();
            let mut cursor = None;
            loop {
                let page = rpc_call::<rpc::TagsListTags>(
                    w,
                    &ListTagsParams {
                        table: t.path.clone(),
                        cursor: cursor.take(),
                        limit: Some(1000),
                    },
                )
                .await?;
                tags.extend(page.tags.into_iter().map(|g| {
                    json!({"name": g.name, "datatype": g.datatype, "address": g.address, "comment": g.comment})
                }));
                match page.next_cursor {
                    Some(c) => cursor = Some(c),
                    None => break,
                }
            }
            let content = json!({"name": t.name, "tags": tags});
            let text =
                serde_json::to_vec_pretty(&content).map_err(|e| ToolError::internal("tag list", &e))?;
            let key = t.path.to_string();
            let file = format!("tags/{}.tags.json", file_safe(&t.name));
            match index.entries.get(&key) {
                Some(old) if old.kind == "tag_table" => {
                    if let Ok(prev) = std::fs::read(cache.file(&old.file))
                        && let Ok(prev) = serde_json::from_slice::<Value>(&prev)
                    {
                        changed_symbols.extend(changed_tags(&prev, &content));
                    } else {
                        changed_symbols.extend(changed_tags(&json!({}), &content));
                    }
                }
                _ if !index.entries.is_empty() => changed_symbols.extend(changed_tags(&json!({}), &content)),
                _ => {}
            }
            let sha = sha_hex(&text);
            if index
                .entries
                .get(&key)
                .is_none_or(|e| e.sha256 != sha || e.file != file)
            {
                write_atomic(&cache.file(&file), &text)
                    .map_err(|e| ToolError::internal("writing the export cache", &e))?;
            }
            index.entries.insert(
                key.clone(),
                CachedEntry {
                    file,
                    kind: "tag_table".into(),
                    name: t.name.clone(),
                    language: None,
                    format: "tags_json".into(),
                    source_ext: None,
                    key: t.modified.clone().unwrap_or_default(),
                    sha256: sha,
                },
            );
            live.insert(key);
        }
        // Tags of tables that disappeared.
        for (k, e) in &index.entries {
            if e.kind == "tag_table"
                && !live.contains(k)
                && let Ok(prev) = std::fs::read(cache.file(&e.file))
                && let Ok(prev) = serde_json::from_slice::<Value>(&prev)
            {
                changed_symbols.extend(changed_tags(&prev, &json!({})));
            }
        }

        // 3. UDTs (few: per object; key = change token).
        for u in udts.iter().flatten() {
            let key = u.path.to_string();
            live.insert(key.clone());
            let cached = index.entries.get(&key).cloned();
            let reuse = !input.force
                && !is_dirty(&key, &input.dirty)
                && cached
                    .as_ref()
                    .is_some_and(|c| u.modified.as_ref() == Some(&c.key) && cache.file(&c.file).is_file());
            if reuse {
                stats.udts_reused += 1;
                continue;
            }
            changed_symbols.insert(u.name.clone());
            let mut done = false;
            let mut last = None;
            for format in [UdtExportFormat::SclSource, UdtExportFormat::Xml] {
                stats.worker_calls += 1;
                match rpc_call::<rpc::UdtExport>(
                    w,
                    &UdtExportParams {
                        path: u.path.clone(),
                        format,
                    },
                )
                .await
                {
                    Ok(r) => {
                        let (ext, fmt) = match format {
                            UdtExportFormat::SclSource => ("scl", "scl_source"),
                            UdtExportFormat::Xml => ("xml", "xml"),
                        };
                        let file = format!("types/{}.{ext}", file_safe(&u.name));
                        let bytes = self.take_export_atomic(&r, &cache.file(&file))?;
                        if let Some(old) = &cached
                            && old.file != file
                        {
                            let _ = std::fs::remove_file(cache.file(&old.file));
                        }
                        index.entries.insert(
                            key.clone(),
                            CachedEntry {
                                file,
                                kind: "udt".into(),
                                name: u.name.clone(),
                                language: None,
                                format: fmt.into(),
                                source_ext: (format == UdtExportFormat::SclSource)
                                    .then(|| ext_of(&r.path))
                                    .flatten(),
                                key: u.modified.clone().unwrap_or_default(),
                                sha256: sha_hex(&bytes),
                            },
                        );
                        stats.udts_exported += 1;
                        done = true;
                        break;
                    }
                    Err(e) if fatal(e.code) => return Err(e),
                    Err(e) => last = Some(e),
                }
            }
            if let (false, Some(e)) = (done, last) {
                notes.push(skip(&u.path, &e));
                if let Some(old) = index.entries.remove(&key) {
                    let _ = std::fs::remove_file(cache.file(&old.file));
                }
                live.remove(&key);
            }
        }

        phase("comparing with the cache");
        // 4. Blocks: direct changes, then removed / renamed objects become changed symbols.
        let listed: BTreeMap<String, &BlockInfo> = blocks.iter().map(|b| (b.path.to_string(), b)).collect();
        let mut todo: BTreeMap<String, &'static str> = BTreeMap::new();
        for b in &blocks {
            let key = b.path.to_string();
            let cached = index.entries.get(&key).filter(|e| e.kind == "block");
            let present = cached.is_some_and(|c| cache.file(&c.file).is_file());
            if let Some(why) = block_needs_export(b, cached, present, &input.dirty, input.force) {
                todo.insert(key, why);
            }
        }
        let gone: Vec<String> = index
            .entries
            .iter()
            .filter(|(k, e)| match e.kind.as_str() {
                "block" => !listed.contains_key(*k),
                _ => !live.contains(*k),
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in gone {
            if let Some(e) = index.entries.remove(&k) {
                if e.kind != "tag_table" {
                    changed_symbols.insert(e.name.clone());
                }
                let _ = std::fs::remove_file(cache.file(&e.file));
                stats.removed += 1;
            }
        }
        // New blocks (and changed numbers / kinds) are changed symbols too (a caller may have
        // referenced the name before it existed).
        for (k, why) in &todo {
            if *why == "new"
                && let Some(b) = listed.get(k)
                && !index.entries.is_empty()
            {
                changed_symbols.insert(b.name.clone());
            }
        }

        // 5. Export in rounds: a round's interface changes cascade to the blocks referencing them.
        let mut skipped_blocks: BTreeSet<String> = BTreeSet::new();
        let mut exported_any: BTreeSet<String> = BTreeSet::new();
        let mut use_batch = true;
        let mut streak = Streak::default();
        loop {
            // Cascade from the symbols changed so far.
            if !changed_symbols.is_empty() {
                for b in &blocks {
                    let key = b.path.to_string();
                    if todo.contains_key(&key) || exported_any.contains(&key) || skipped_blocks.contains(&key)
                    {
                        continue;
                    }
                    let Some(e) = index.entries.get(&key) else {
                        continue;
                    };
                    let Ok(text) = std::fs::read_to_string(cache.file(&e.file)) else {
                        continue;
                    };
                    if changed_symbols
                        .iter()
                        .any(|s| s != &b.name && references(&text, s))
                    {
                        todo.insert(key, "references a changed symbol");
                        stats.cascaded += 1;
                    }
                }
                changed_symbols.clear();
            }
            if todo.is_empty() {
                break;
            }
            let round: Vec<(String, &'static str)> = std::mem::take(&mut todo).into_iter().collect();
            for (k, why) in &round {
                *stats.reasons.entry(why).or_default() += 1;
                // Invalidate first: a build that is interrupted (client gone, server ended) leaves
                // these as "changed" for the next build instead of silently valid.
                if let Some(e) = index.entries.get_mut(k) {
                    e.key.clear();
                }
            }
            cache
                .save(&index)
                .map_err(|e| ToolError::internal("writing the export cache index", &e))?;
            if let Some(p) = &input.progress {
                p.add_total(round.len());
                p.set_phase("exporting blocks");
            }
            for chunk in round.chunks(EXPORT_BATCH) {
                let t0 = Instant::now();
                let mut results: BTreeMap<String, Result<Exported, ToolError>> = BTreeMap::new();
                let mut pending: Vec<&BlockInfo> =
                    chunk.iter().filter_map(|(k, _)| listed.get(k).copied()).collect();
                if use_batch && !pending.is_empty() {
                    let items = pending
                        .iter()
                        .map(|b| ExportManyItem {
                            path: b.path.clone(),
                            formats: formats_for(b),
                        })
                        .collect();
                    stats.worker_calls += 1;
                    match rpc_call::<rpc::BlocksExportMany>(w, &ExportManyParams { items }).await {
                        Ok(r) => {
                            for it in r.items {
                                let res = match (it.export, it.format, it.error) {
                                    (Some(export), Some(format), _) => Ok(Exported {
                                        format,
                                        export,
                                        modified: it.modified,
                                    }),
                                    (_, _, Some(err)) => Err(ToolError::new(
                                        err.code
                                            .parse::<ErrorCode>()
                                            .unwrap_or(ErrorCode::OpennessException),
                                        err.message,
                                    )),
                                    _ => Err(ToolError::new(ErrorCode::Internal, "no export and no error")),
                                };
                                results.insert(it.path.to_string(), res);
                            }
                        }
                        Err(e)
                            if e.code == ErrorCode::Internal && e.message.starts_with("unknown method") =>
                        {
                            use_batch = false;
                            stats.method = "blocks.export";
                        }
                        Err(e) => return Err(e),
                    }
                    pending.retain(|b| !results.contains_key(&b.path.to_string()));
                }
                for b in pending {
                    let mut last = None;
                    for format in formats_for(b) {
                        stats.worker_calls += 1;
                        match rpc_call::<rpc::BlocksExport>(
                            w,
                            &BlockExportParams {
                                path: b.path.clone(),
                                format,
                            },
                        )
                        .await
                        {
                            Ok(export) => {
                                last = Some(Ok(Exported {
                                    format,
                                    export,
                                    modified: b.modified.clone(),
                                }));
                                break;
                            }
                            Err(e) if fatal(e.code) => return Err(e),
                            Err(e) => last = Some(Err(e)),
                        }
                    }
                    if let Some(r) = last {
                        results.insert(b.path.to_string(), r);
                    }
                }
                stats.export_ms += u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
                // Store the results; interface changes become changed symbols of the next round.
                let mut stop: Option<ToolError> = None;
                for (key, _why) in chunk {
                    let Some(b) = listed.get(key) else { continue };
                    let old = index.entries.get(key).cloned();
                    match results.remove(key) {
                        Some(Ok(x)) => {
                            let (ext, fmt) = match x.format {
                                ExportFormat::SclSource => ("scl", "scl_source"),
                                _ => ("xml", "xml"),
                            };
                            let file = block_file(&b.path, ext);
                            // The previous text (read before it is replaced) tells whether the
                            // interface changed; a block not cached before has no callers to refresh.
                            let before = old
                                .as_ref()
                                .and_then(|o| std::fs::read_to_string(cache.file(&o.file)).ok());
                            let bytes = self.take_export_atomic(&x.export, &cache.file(&file))?;
                            if let Some(o) = &old {
                                if o.file != file {
                                    let _ = std::fs::remove_file(cache.file(&o.file));
                                }
                                let now = String::from_utf8_lossy(&bytes);
                                let iface_changed = before
                                    .as_deref()
                                    .is_none_or(|t| interface_part(t) != interface_part(&now));
                                if iface_changed {
                                    changed_symbols.insert(b.name.clone());
                                }
                            }
                            let mut info = (*b).clone();
                            if x.modified.is_some() {
                                info.modified = x.modified;
                            }
                            index.entries.insert(
                                key.clone(),
                                CachedEntry {
                                    file,
                                    kind: "block".into(),
                                    name: b.name.clone(),
                                    language: Some(b.language.clone()),
                                    format: fmt.into(),
                                    source_ext: (x.format == ExportFormat::SclSource)
                                        .then(|| ext_of(&x.export.path))
                                        .flatten(),
                                    key: block_key(&info).unwrap_or_default(),
                                    sha256: sha_hex(&bytes),
                                },
                            );
                            exported_any.insert(key.clone());
                            stats.exported += 1;
                            streak.success();
                        }
                        Some(Err(e)) => {
                            if fatal(e.code) {
                                stop = Some(if e.code == ErrorCode::PlcOnline {
                                    stopped_error(plc, &e, None, stats.exported)
                                } else {
                                    e
                                });
                                break;
                            }
                            stats.failed += 1;
                            skipped_blocks.insert(key.clone());
                            if let Some(o) = index.entries.remove(key) {
                                let _ = std::fs::remove_file(cache.file(&o.file));
                            }
                            notes.push(match (b.consistent, input.inconsistent_note) {
                                (Some(false), Some(n)) => Skipped {
                                    object: key.clone(),
                                    reason: n.to_owned(),
                                },
                                _ => skip(key, &e),
                            });
                            if streak.failure(&e, b.consistent == Some(false)) {
                                stop = Some(stopped_error(plc, &e, Some(streak.count()), stats.exported));
                                break;
                            }
                        }
                        None => {}
                    }
                }
                // Persist after every batch: an interrupted build keeps what it exported.
                cache
                    .save(&index)
                    .map_err(|e| ToolError::internal("writing the export cache index", &e))?;
                if let Some(p) = &input.progress {
                    p.add_done(chunk.len());
                }
                // ADR-0026: a systemic failure ends the build at once (the reason is in the error and the progress).
                if let Some(e) = stop {
                    if let Some(p) = &input.progress {
                        p.set_stopped(&e.message);
                    }
                    tracing::warn!("export set build of {plc} stopped: {}", e.message);
                    return Err(e);
                }
            }
        }
        stats.reused = blocks
            .len()
            .saturating_sub(stats.exported + stats.failed)
            .min(blocks.len());

        // 6. Persist, then link the files into the set folder.
        index.updated_at = rfc3339_utc(SystemTime::now());
        cache
            .save(&index)
            .map_err(|e| ToolError::internal("writing the export cache index", &e))?;
        let mut manifest = Vec::new();
        for (k, e) in &index.entries {
            let kind = match e.kind.as_str() {
                "block" if listed.contains_key(k) => EntryKind::Block,
                "udt" => EntryKind::Udt,
                "tag_table" => EntryKind::TagTable,
                _ => continue,
            };
            let Ok(path) = ObjectPath::parse(k) else { continue };
            link_or_copy(&cache.file(&e.file), &input.dir.join(&e.file))
                .map_err(|err| ToolError::internal("linking the export set", &err))?;
            manifest.push(ManifestEntry {
                file: e.file.clone(),
                kind,
                path,
                name: e.name.clone(),
                language: e.language.clone(),
                format: match e.format.as_str() {
                    "scl_source" => "scl_source",
                    "tags_json" => "tags_json",
                    _ => "xml",
                },
                source_ext: e.source_ext.clone(),
                instance_of: listed.get(k).and_then(|b| b.instance_of.clone()),
            });
        }
        manifest.sort_by(|a, b| a.file.cmp(&b.file));
        if cache.persistent {
            let keep = cache.dir.clone();
            let gone = prune(&root, &keep, MAX_CACHE_BYTES, MAX_CACHED_PLCS);
            if !gone.is_empty() {
                tracing::info!(
                    "export cache: removed {} least recently used PLC cache(s)",
                    gone.len()
                );
            }
        }
        stats.elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(BuildOutput {
            manifest,
            skipped: notes,
            stats,
            project_path,
        })
    }

    /// Move a worker export into the cache (atomic replace); returns its bytes.
    fn take_export_atomic(&self, r: &ExportRef, dest: &Path) -> Result<Vec<u8>, ToolError> {
        let tmp = dest.with_extension(format!("take{}", std::process::id()));
        let bytes = self.take_export(r, &tmp)?;
        std::fs::rename(&tmp, dest).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            ToolError::internal("writing the export cache", &e)
        })?;
        Ok(bytes)
    }
}

/// Summary of a cache for `set.cache` (bounded).
pub(crate) fn stats_value(s: &CacheStats) -> Value {
    serde_json::to_value(s).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tia_protocol::BlockKind;

    fn block(path: &str, modified: Option<&str>) -> BlockInfo {
        let p = ObjectPath::parse(path).unwrap();
        BlockInfo {
            name: p.name().to_owned(),
            path: p,
            kind: BlockKind::Fc,
            number: 1,
            language: "LAD".into(),
            consistent: Some(true),
            modified: modified.map(str::to_owned),
            instance_of: None,
        }
    }

    fn entry(b: &BlockInfo) -> CachedEntry {
        CachedEntry {
            file: "blocks/x.xml".into(),
            kind: "block".into(),
            name: b.name.clone(),
            language: Some(b.language.clone()),
            format: "xml".into(),
            source_ext: None,
            key: block_key(b).unwrap(),
            sha256: String::new(),
        }
    }

    #[test]
    fn needs_export_rules() {
        let b = block("PLC_1/Program blocks/FC1", Some("2026-01-01T00:00:00.0000000Z"));
        let e = entry(&b);
        let none = BTreeSet::new();
        assert_eq!(block_needs_export(&b, Some(&e), true, &none, false), None);
        assert_eq!(block_needs_export(&b, None, false, &none, false), Some("new"));
        assert_eq!(
            block_needs_export(&b, Some(&e), true, &none, true),
            Some("refresh")
        );
        assert_eq!(
            block_needs_export(&b, Some(&e), false, &none, false),
            Some("file missing")
        );
        let mut changed = b.clone();
        changed.modified = Some("2026-01-02T00:00:00.0000000Z".into());
        assert_eq!(
            block_needs_export(&changed, Some(&e), true, &none, false),
            Some("changed")
        );
        let mut renumbered = b.clone();
        renumbered.number = 7;
        assert_eq!(
            block_needs_export(&renumbered, Some(&e), true, &none, false),
            Some("changed")
        );
        let mut inconsistent = b.clone();
        inconsistent.consistent = Some(false);
        assert_eq!(
            block_needs_export(&inconsistent, Some(&e), true, &none, false),
            Some("inconsistent")
        );
        let mut untokened = b.clone();
        untokened.modified = None;
        assert_eq!(
            block_needs_export(&untokened, Some(&e), true, &none, false),
            Some("no change token")
        );
        let dirty: BTreeSet<String> = ["PLC_1/Program blocks".to_owned()].into();
        assert_eq!(
            block_needs_export(&b, Some(&e), true, &dirty, false),
            Some("written by this session")
        );
        let other: BTreeSet<String> = ["PLC_1/Program blocks/FC10".to_owned()].into();
        assert_eq!(block_needs_export(&b, Some(&e), true, &other, false), None);
    }

    #[test]
    fn references_are_quoted_symbols() {
        let scl = "#x := \"Motor_On\" AND \"DB_A\".run;";
        assert!(references(scl, "Motor_On"));
        assert!(references(scl, "DB_A"));
        assert!(!references(scl, "Motor"));
        let xml = r#"<Component Name="Tag &amp; 1" /><Member Name="m" Datatype="&quot;UDT_1&quot;" />"#;
        assert!(references(xml, "Tag & 1"));
        assert!(references(xml, "UDT_1"));
        assert!(!references(xml, "UDT"));
        assert!(!references(xml, ""));
    }

    #[test]
    fn interface_parts() {
        let xml = "<a><Interface><Sections>x</Sections></Interface><ObjectList>body</ObjectList></a>";
        assert_eq!(interface_part(xml), "<Interface><Sections>x</Sections>");
        let scl = "FUNCTION \"F\" : Void\nVAR_INPUT a : Bool; END_VAR\nBEGIN\n  #a := TRUE;\nEND_FUNCTION\n";
        assert_eq!(
            interface_part(scl),
            "FUNCTION \"F\" : Void\nVAR_INPUT a : Bool; END_VAR\n"
        );
        assert_eq!(interface_part("no body"), "no body");
    }

    #[test]
    fn tag_changes_ignore_comments() {
        let old = json!({"tags": [
            {"name": "A", "datatype": "Bool", "address": "%I0.0", "comment": "x"},
            {"name": "B", "datatype": "Int", "address": "%MW2"},
            {"name": "C", "datatype": "Bool", "address": "%Q0.0"}
        ]});
        let new = json!({"tags": [
            {"name": "A", "datatype": "Bool", "address": "%I0.0", "comment": "other"},
            {"name": "B", "datatype": "Int", "address": "%MW4"},
            {"name": "D", "datatype": "Bool", "address": "%Q0.0"}
        ]});
        let c: Vec<String> = changed_tags(&old, &new).into_iter().collect();
        assert_eq!(c, ["B", "C", "D"]);
    }

    #[test]
    fn cache_dir_lock_index_and_prune() {
        let root = tempfile::tempdir().unwrap();
        let d1 = plc_cache_dir(root.path(), "c:/p/a.ap21", "PLC_1");
        let d2 = plc_cache_dir(root.path(), "c:/p/b.ap21", "PLC_1");
        assert_ne!(d1, d2);
        let (c1, why) = CacheDir::open(d1.clone(), root.path().join("t1"));
        assert!(c1.persistent && why.is_none());
        // A second opener of the same PLC cache gets a temporary one.
        let (c1b, why) = CacheDir::open(d1.clone(), root.path().join("t2"));
        assert!(!c1b.persistent && why.is_some());
        drop(c1b);
        assert!(!root.path().join("t2").exists());
        let mut idx = c1.load("PLC_1");
        assert!(idx.entries.is_empty());
        let b = block("PLC_1/Program blocks/FC1", Some("t"));
        idx.entries.insert(b.path.to_string(), entry(&b));
        c1.save(&idx).unwrap();
        write_atomic(&c1.file("blocks/x.xml"), &vec![b'x'; 4096]).unwrap();
        assert_eq!(c1.load("PLC_1").entries.len(), 1);
        assert!(
            c1.load("PLC_2").entries.is_empty(),
            "index of another PLC is ignored"
        );
        drop(c1);
        assert!(!d1.join(".lock").exists());
        let (c2, _) = CacheDir::open(d2.clone(), root.path().join("t3"));
        c2.save(&CacheIndex {
            format: CACHE_FORMAT,
            plc: "PLC_1".into(),
            ..CacheIndex::default()
        })
        .unwrap();
        // Over the byte budget: the least recently used unlocked cache (d1) goes, never the kept one.
        let removed = prune(root.path(), &d2, 100, 32);
        assert_eq!(removed, vec![d1.clone()]);
        assert!(d2.exists());
        // Over the count budget with only the kept (locked) cache left: nothing removed.
        assert!(prune(root.path(), &d2, 0, 0).is_empty());
        drop(c2);
    }

    #[test]
    fn atomic_write_keeps_linked_copies() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("files/a.xml");
        write_atomic(&src, b"one").unwrap();
        let set = dir.path().join("set/a.xml");
        link_or_copy(&src, &set).unwrap();
        write_atomic(&src, b"two").unwrap();
        assert_eq!(std::fs::read(&set).unwrap(), b"one");
        assert_eq!(std::fs::read(&src).unwrap(), b"two");
    }

    /// ADR-0026: the same error on SYSTEMIC_STREAK consecutive blocks ends the build; names, paths and Openness
    /// types in quotes do not make errors different; a success or another error restarts the run; failures that
    /// are expected per block do not count.
    #[test]
    fn streak_of_the_same_error_is_systemic() {
        let e = |t: &str| {
            ToolError::new(
                ErrorCode::OpennessException,
                format!("Error when calling method 'Export' of type 'Siemens.Engineering.SW.Blocks.{t}'."),
            )
        };
        assert_eq!(error_shape(&e("FC")), error_shape(&e("FB")));
        assert_ne!(
            error_shape(&e("FC")),
            error_shape(&ToolError::new(
                ErrorCode::ImportFailed,
                "Error when calling method 'Export' of type 'x'."
            ))
        );
        let mut s = Streak::default();
        for i in 1..SYSTEMIC_STREAK {
            assert!(!s.failure(&e(if i % 2 == 0 { "FC" } else { "FB" }), false), "{i}");
        }
        // Expected per block: neither counts nor breaks the run.
        assert!(!s.failure(&ToolError::new(ErrorCode::UnsupportedByApi, "GRAPH"), false));
        assert!(!s.failure(&e("FC"), true));
        assert_eq!(s.count(), SYSTEMIC_STREAK - 1);
        assert!(s.failure(&e("InstanceDB"), false));
        s.success();
        assert!(!s.failure(&e("FC"), false));
        assert_eq!(s.count(), 1);
        assert!(!s.failure(&ToolError::new(ErrorCode::OpennessException, "other"), false));
        assert_eq!(s.count(), 1);
    }

    #[test]
    fn stopped_error_says_why_and_keeps_the_code() {
        let online = ToolError::new(
            ErrorCode::PlcOnline,
            tia_protocol::plc_online_message("PLC_1", "block export"),
        );
        let s = stopped_error("PLC_1", &online, None, 3);
        assert_eq!(s.code, ErrorCode::PlcOnline);
        assert!(s.retryable);
        assert_eq!(s.hint.as_deref(), Some(tia_protocol::PLC_ONLINE_HINT));
        assert!(
            s.message.contains("stopped") && s.message.contains("3 block(s)"),
            "{}",
            s.message
        );
        let other = ToolError::new(ErrorCode::OpennessException, "boom");
        let s = stopped_error("PLC_1", &other, Some(SYSTEMIC_STREAK), 0);
        assert_eq!(s.code, ErrorCode::OpennessException);
        assert!(
            s.message
                .contains(&format!("{SYSTEMIC_STREAK} consecutive blocks")),
            "{}",
            s.message
        );
        assert!(s.hint.unwrap().contains("not specific to single blocks"));
        let p = BuildProgress::default();
        p.set_stopped("why");
        assert_eq!(p.snapshot()["stopped"], "why");
        assert_eq!(p.snapshot()["phase"], "stopped");
    }
}
