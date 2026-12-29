//! `tia_code` analysis actions (SPEC §5.3, §6.3; ADR-0013, ADR-0014).
//!
//! * **Export set**: the blocks (SCL blocks as SCL source, all others as SimaticML), UDTs (SCL source)
//!   and tag tables (`*.tags.json` in the `tags.list_tags` shape) of one PLC, exported through the
//!   worker into `<data>/sessions/<id>/code/<set-id>/` and parsed by `tia_analysis::Loader`. Sets are
//!   cached per session by `(plc, project hash)` (bounded, [`MAX_SETS`]); their files come from the
//!   persistent incremental export cache (`export_cache.rs`, ADR-0021): only changed objects are exported.
//! * **Never on the Openness thread (AC-053)**: parsing and every analysis run on tokio's blocking pool
//!   (rayon inside `tia-analysis`); with [`CacheMode::Auto`] a busy worker (a call in flight, e.g. a
//!   compile) is not even asked for the project hash: the newest set is reused with warning
//!   `CACHE_NOT_REVALIDATED`. Only building a set calls the worker.
//! * **Snapshots**: a tia_code write binds its automatic snapshot to the set of the state before the
//!   write, so `diff {a: <snapshot id>, b: "current"}` compares project vs snapshot.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tia_analysis::{Analysis, LintConfig, Project};
use tia_policy::{PathGuard, rfc3339_utc};
use tia_protocol::methods::rpc;
use tia_protocol::{BlockExportParams, ErrorCode, ExportFormat, ExportRef, ObjectPath, Page, Warning};
use tia_supervisor::WorkerConnection;

use crate::core::{Core, rpc_call, to_value};
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::tools::{CacheMode, CodeArgs, RefSource};

/// Export sets kept per session (oldest evicted first, sets bound to snapshots last).
pub(crate) const MAX_SETS: usize = 8;
/// Rename plans kept per session.
pub(crate) const MAX_PLANS: usize = 16;
/// Lint results kept per session (field report 2026-12-15: every page of a 7500-finding lint ran it again).
pub(crate) const MAX_LINT_RESULTS: usize = 4;
/// Findings of one lint result kept at most (larger results are recomputed per page).
pub(crate) const MAX_LINT_CACHED: usize = 200_000;
/// Load diagnostics / export notes listed in a result.
const MAX_NOTES: usize = 20;

/// Result of the pre-export compile: blocks compiled, why inconsistent ones stay out, and the block
/// list when it is still current (reused by the export cache).
pub(crate) type Prepared = (Vec<String>, Option<String>, Option<Vec<tia_protocol::BlockInfo>>);

/// An object the set does not hold, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Skipped {
    pub object: String,
    pub reason: String,
}

/// `EXPORT_SET_PARTIAL` when the set left objects out (on every result that uses the set).
pub(crate) fn partial_warning(s: &ExportSet) -> Option<Warning> {
    (!s.skipped.is_empty()).then(|| Warning {
        code: "EXPORT_SET_PARTIAL".into(),
        message: format!(
            "{} object(s) are not in export set {} (see set.skipped): {}",
            s.skipped.len(),
            s.id,
            s.skipped
                .iter()
                .take(3)
                .map(|k| format!("{} ({})", k.object, k.reason))
                .collect::<Vec<_>>()
                .join("; ")
        ),
    })
}

pub(crate) fn skip(object: impl std::fmt::Display, e: &ToolError) -> Skipped {
    Skipped {
        object: object.to_string(),
        reason: format!("{}: {}", e.code, truncate(&e.message, 200)),
    }
}

/// What a set file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EntryKind {
    Block,
    Udt,
    TagTable,
}

/// One file of an export set and the project object it came from.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ManifestEntry {
    /// Path relative to the set folder (`/` separators).
    pub file: String,
    pub kind: EntryKind,
    /// Object path (block, UDT or tag table).
    pub path: ObjectPath,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// `xml`, `scl_source` or `tags_json`.
    pub format: &'static str,
    /// Extension of the worker's source file (`.scl`, `.db`, `.udt`): used to regenerate it.
    #[serde(skip)]
    pub source_ext: Option<String>,
    /// Instance DBs: the FB they belong to (`blocks.list` `instance_of`, Openness `InstanceOfName`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_of: Option<String>,
}

/// An export set: files on disk plus the parsed project.
#[derive(Debug)]
pub(crate) struct ExportSet {
    pub id: String,
    pub plc: String,
    /// Worker `project.hash` when the set was exported.
    pub project_hash: String,
    pub project_path: Option<String>,
    pub dir: PathBuf,
    pub manifest: Vec<ManifestEntry>,
    /// Objects left out of the set (export failures, inconsistent blocks, truncation).
    pub skipped: Vec<Skipped>,
    /// Blocks compiled before the export because they were inconsistent (not compiled).
    pub compiled: Vec<String>,
    pub created_at: String,
    pub project: Arc<Project>,
    /// What the export cache did for this set (`export_cache::CacheStats`, ADR-0021).
    pub cache: Value,
    /// Last time the worker's project hash was found equal to this set's, and the write epoch then
    /// (ADR-0014 amendment 2026-12-15: `cache=auto` reuses a recently checked set without a new hash).
    pub checked: std::sync::Mutex<Option<(std::time::Instant, u64)>>,
}

impl ExportSet {
    /// The project hash was found equal to this set's; `epoch` = [`Core::write_epoch`] before the check.
    pub fn mark_checked(&self, epoch: u64) {
        *self
            .checked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((std::time::Instant::now(), epoch));
    }

    /// Seconds since the last project hash check (None: never checked in this session).
    pub fn checked_ago(&self) -> Option<std::time::Duration> {
        self.checked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .map(|(at, _)| at.elapsed())
    }

    /// Whether `cache=auto` may use this set without asking for the project hash: no MCP write since the
    /// last check (`epoch` unchanged) and the check is younger than `window`, or the call continues a
    /// paginated result (`continuing`: the next pages come from the set of the first page).
    pub fn still_fresh(&self, epoch: u64, window: std::time::Duration, continuing: bool) -> bool {
        self.checked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some_and(|(at, e)| e == epoch && (continuing || at.elapsed() < window))
    }

    pub fn info(&self) -> Value {
        json!({
            "set_id": self.id,
            "plc": self.plc,
            "project_hash": self.project_hash,
            "project_path": self.project_path,
            "hash_checked_s_ago": self.checked_ago().map(|d| d.as_secs()),
            // Field report 2026-12-15: the SimaticML / SCL files were only discoverable by digging in the data dir.
            "dir": self.dir.display().to_string(),
            "dir_note": "the set's export files (blocks as SimaticML .xml or SCL / DB source, UDTs, tag tables as \
                         .tags.json), inside the data dir (an allowed root): read them with a script; treat them \
                         as read-only (hard links into the persistent export cache); the folder is removed when \
                         the set is evicted (newest 8 sets per session)",
            "created_at": self.created_at,
            "files": self.project.files.len(),
            "blocks": self.project.blocks.len(),
            "udts": self.project.udts.len(),
            "tag_tables": self.project.tag_tables.len(),
            "compiled": self.compiled,
            "skipped_total": self.skipped.len(),
            "skipped": self.skipped.iter().take(MAX_NOTES).collect::<Vec<_>>(),
            "cache": self.cache,
        })
    }

    /// Manifest entry of a set file.
    pub fn entry(&self, file: &str) -> Option<&ManifestEntry> {
        self.manifest.iter().find(|e| e.file == file)
    }

    /// Manifest entry of an object by kind and name (exact, then ASCII case-insensitive).
    pub fn object(&self, kind: EntryKind, name: &str) -> Option<&ManifestEntry> {
        let of_kind = || self.manifest.iter().filter(move |e| e.kind == kind);
        of_kind()
            .find(|e| e.name == name)
            .or_else(|| of_kind().find(|e| e.name.eq_ignore_ascii_case(name)))
    }

    /// Bytes of a set file.
    pub fn read(&self, file: &str) -> Result<Vec<u8>, ToolError> {
        if file.split('/').any(|s| s.is_empty() || s == "..") {
            return Err(ToolError::internal("export set file", &file));
        }
        std::fs::read(self.dir.join(file)).map_err(|e| ToolError::internal("reading an export set file", &e))
    }
}

/// A stored rename plan (`refactor_rename_symbol`).
#[derive(Debug, Clone)]
pub(crate) struct StoredRename {
    pub plan_id: String,
    pub set: Arc<ExportSet>,
    pub plan: tia_analysis::RenamePlan,
    pub ops: Vec<crate::code_write::DeclOp>,
    pub conflicts: Vec<String>,
}

/// Export sets, snapshot bindings and rename plans of this session.
#[derive(Debug, Default)]
pub(crate) struct CodeState {
    sets: VecDeque<Arc<ExportSet>>,
    /// `(plc, project hash)` → set id (the set's own hash, plus aliases after a working copy).
    by_hash: BTreeMap<(String, String), String>,
    /// Snapshot id → set id of the state the snapshot holds.
    snapshots: BTreeMap<String, String>,
    plans: VecDeque<StoredRename>,
    counter: u64,
    /// The session core itself (set by `TiaMcpServer::new`): detached set builds own a reference.
    pub(crate) me: Option<std::sync::Weak<Core>>,
    /// Set builds running in the background, by PLC (export_job.rs).
    pub(crate) jobs: BTreeMap<String, crate::export_job::BuildJob>,
    /// Lint findings by `(set id, rules hash)` (newest last, at most [`MAX_LINT_RESULTS`]): later pages and
    /// other `block` filters of the same lint are answered without running it again.
    lint: VecDeque<(LintKey, Arc<Vec<tia_analysis::Finding>>)>,
}

/// `(set id, rules hash)` of a cached lint result.
type LintKey = (String, String);

impl CodeState {
    pub fn next_id(&mut self, plc: &str, hash: &str) -> String {
        self.counter += 1;
        let h = hex::encode(Sha256::digest(format!("{plc}\0{hash}\0{}", self.counter)));
        format!("set-{}-{}", self.counter, &h[..8])
    }

    /// Folders of the cached sets.
    pub fn set_dirs(&self) -> Vec<PathBuf> {
        self.sets.iter().map(|s| s.dir.clone()).collect()
    }

    pub fn get(&self, id: &str) -> Option<Arc<ExportSet>> {
        self.sets.iter().find(|s| s.id == id).cloned()
    }

    pub fn by_hash(&self, plc: &str, hash: &str) -> Option<Arc<ExportSet>> {
        self.by_hash
            .get(&(plc.to_owned(), hash.to_owned()))
            .and_then(|id| self.get(id))
    }

    /// Newest set of `plc`.
    pub fn newest(&self, plc: &str) -> Option<Arc<ExportSet>> {
        self.sets.iter().rev().find(|s| s.plc == plc).cloned()
    }

    /// Cached lint findings of `set_id` under the rules `rules_key`.
    pub fn lint_get(&self, set_id: &str, rules_key: &str) -> Option<Arc<Vec<tia_analysis::Finding>>> {
        self.lint
            .iter()
            .find(|((s, r), _)| s == set_id && r == rules_key)
            .map(|(_, f)| f.clone())
    }

    /// Keep lint findings (bounded: [`MAX_LINT_RESULTS`] results of at most [`MAX_LINT_CACHED`] findings;
    /// only for sets still cached).
    pub fn lint_put(&mut self, set_id: &str, rules_key: &str, findings: Arc<Vec<tia_analysis::Finding>>) {
        if findings.len() > MAX_LINT_CACHED || self.get(set_id).is_none() {
            return;
        }
        self.lint.retain(|((s, r), _)| !(s == set_id && r == rules_key));
        self.lint
            .push_back(((set_id.to_owned(), rules_key.to_owned()), findings));
        while self.lint.len() > MAX_LINT_RESULTS {
            self.lint.pop_front();
        }
    }

    /// Object paths (blocks, UDTs, tag tables) of the newest set of every PLC (NOT_FOUND suggestions).
    pub fn object_paths(&self) -> Vec<String> {
        let mut plcs: Vec<&str> = self.sets.iter().map(|s| s.plc.as_str()).collect();
        plcs.sort_unstable();
        plcs.dedup();
        plcs.iter()
            .filter_map(|p| self.newest(p))
            .flat_map(|s| s.manifest.iter().map(|e| e.path.to_string()).collect::<Vec<_>>())
            .collect()
    }

    /// Block, UDT and tag names of the newest set of `plc` (every PLC when None; NOT_FOUND suggestions).
    pub fn symbol_names(&self, plc: Option<&str>) -> Vec<String> {
        let mut plcs: Vec<&str> = self
            .sets
            .iter()
            .map(|s| s.plc.as_str())
            .filter(|p| plc.is_none_or(|w| w == *p))
            .collect();
        plcs.sort_unstable();
        plcs.dedup();
        let mut names = Vec::new();
        for s in plcs.iter().filter_map(|p| self.newest(p)) {
            let p = &s.project;
            names.extend(p.blocks.iter().map(|b| b.name.clone()));
            names.extend(p.udts.iter().map(|u| u.name.clone()));
            names.extend(
                p.tag_tables
                    .iter()
                    .flat_map(|t| t.tags.iter().map(|g| g.name.clone())),
            );
        }
        names
    }

    /// Insert a set; returns the folders of evicted sets (to delete).
    pub fn insert(&mut self, set: Arc<ExportSet>) -> Vec<PathBuf> {
        self.by_hash
            .insert((set.plc.clone(), set.project_hash.clone()), set.id.clone());
        self.sets.push_back(set);
        let mut gone = Vec::new();
        while self.sets.len() > MAX_SETS {
            let bound: Vec<&String> = self.snapshots.values().collect();
            let idx = self
                .sets
                .iter()
                .position(|s| !bound.contains(&&s.id))
                .unwrap_or(0);
            if let Some(old) = self.sets.remove(idx) {
                self.by_hash.retain(|_, v| *v != old.id);
                self.snapshots.retain(|_, v| *v != old.id);
                self.lint.retain(|((set, _), _)| *set != old.id);
                gone.push(old.dir.clone());
            }
        }
        gone
    }

    /// The project hash `after` (e.g. of a fresh working copy) has the same content as `before`.
    pub fn alias(&mut self, before: &str, after: &str) {
        let add: Vec<((String, String), String)> = self
            .by_hash
            .iter()
            .filter(|((_, h), _)| h == before)
            .map(|((plc, _), id)| ((plc.clone(), after.to_owned()), id.clone()))
            .collect();
        self.by_hash.extend(add);
    }

    /// Bind a snapshot to the set of `(plc, hash)`; returns the set id when there is one.
    pub fn bind_snapshot(&mut self, snapshot_id: &str, plc: &str, hash: &str) -> Option<String> {
        let id = self.by_hash(plc, hash)?.id.clone();
        self.snapshots.insert(snapshot_id.to_owned(), id.clone());
        Some(id)
    }

    pub fn snapshot_set(&self, snapshot_id: &str) -> Option<Result<Arc<ExportSet>, String>> {
        let id = self.snapshots.get(snapshot_id)?;
        Some(self.get(id).ok_or_else(|| id.clone()))
    }

    pub fn insert_plan(&mut self, p: StoredRename) {
        self.plans.retain(|x| x.plan_id != p.plan_id);
        self.plans.push_back(p);
        while self.plans.len() > MAX_PLANS {
            self.plans.pop_front();
        }
    }

    pub fn plan(&self, id: &str) -> Option<StoredRename> {
        self.plans.iter().find(|p| p.plan_id == id).cloned()
    }

    pub fn remove_plan(&mut self, id: &str) {
        self.plans.retain(|p| p.plan_id != id);
    }
}

/// Filesystem-safe form of one path segment.
pub(crate) fn file_safe(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let t = t.trim_end_matches(['.', ' ']).to_owned();
    if t.is_empty() || t == "." || t == ".." {
        "_".into()
    } else {
        t
    }
}

/// Relative file of a block below `blocks/` (group folders kept).
pub(crate) fn block_file(path: &ObjectPath, ext: &str) -> String {
    let segs = path.segments();
    let rel: &[String] = if segs.len() > 2 && segs[1] == "Program blocks" {
        &segs[2..]
    } else {
        segs
    };
    let joined: Vec<String> = rel.iter().map(|s| file_safe(s)).collect();
    format!("blocks/{}.{ext}", joined.join("/"))
}

/// Extension (with dot) of a worker export file.
pub(crate) fn ext_of(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
}

/// One side of a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Side {
    Current,
    Snapshot(String),
    Set(String),
    Dir(PathBuf),
}

pub(crate) fn parse_side(s: &str) -> Result<Side, ToolError> {
    let t = s.trim();
    if t.is_empty() {
        return Err(ToolError::validation("a diff side must not be empty"));
    }
    Ok(if t.eq_ignore_ascii_case("current") {
        Side::Current
    } else if t.starts_with("set-") {
        Side::Set(t.to_owned())
    } else if Path::new(t).is_absolute() {
        Side::Dir(PathBuf::from(t))
    } else if t.len() <= 64
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Side::Snapshot(t.to_owned())
    } else {
        return Err(ToolError::validation(format!(
            "`{}` is not a diff side (current | snapshot id | set id | absolute export folder)",
            t.chars().take(80).collect::<String>()
        )));
    })
}

/// Run `f` on the blocking pool with a resolved analysis of `project` (never on the worker).
pub(crate) async fn analyze<T, F>(project: Arc<Project>, f: F) -> Result<T, ToolError>
where
    T: Send + 'static,
    F: FnOnce(&Analysis<'_>) -> Result<T, ToolError> + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let a = Analysis::new(&project);
        f(&a)
    })
    .await
    .map_err(|e| ToolError::internal("analysis task", &e))?
}

/// `{key: page, next_cursor?, total}` merged into `extra`.
fn paged(
    mut extra: Map<String, Value>,
    key: &str,
    items: &[Value],
    cursor: Option<String>,
    limit: Option<u32>,
) -> Result<ToolOutput, ToolError> {
    let p = Page { cursor, limit };
    let (slice, next) = p.slice(items).map_err(|e| {
        ToolError::validation(e.to_string()).with_hint("pass the next_cursor of the previous page unchanged")
    })?;
    extra.insert(key.to_owned(), Value::Array(slice.to_vec()));
    extra.insert("total".into(), json!(items.len()));
    let more = next.is_some();
    if let Some(n) = next {
        extra.insert("next_cursor".into(), json!(n));
    }
    let out = ToolOutput::new(Value::Object(extra));
    Ok(if more {
        out.hint("more results: repeat the call with cursor=<next_cursor>")
    } else {
        out
    })
}

fn values<T: Serialize>(items: impl IntoIterator<Item = T>) -> Vec<Value> {
    items.into_iter().map(to_value).collect()
}

fn not_found_symbol(symbol: &str) -> ToolError {
    ToolError::new(
        ErrorCode::NotFound,
        format!("symbol `{}` is not in the export set", truncate(symbol, 120)),
    )
    .with_hint(
        "use an id like tag:<name>, block:<name>, udt:<name>, member:block:<block>/<a.b>, a DB member as \"DB\".member, or a plain tag / block / \
         UDT name; tia_code(action=parse) lists the symbol table",
    )
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

impl Core {
    /// Folder of this session's export sets.
    pub(crate) fn code_root(&self) -> PathBuf {
        self.cfg
            .export_dir
            .parent()
            .map_or_else(|| self.cfg.data_dir.join("code"), |p| p.join("code"))
    }

    pub(crate) fn code_state(&self) -> std::sync::MutexGuard<'_, CodeState> {
        self.code
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The export set of `plc` under `mode` (see [`CacheMode`]); warnings for the result.
    pub(crate) async fn code_set(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        mode: CacheMode,
    ) -> Result<(Arc<ExportSet>, Vec<Warning>), ToolError> {
        self.code_set_paged(w, plc, mode, false).await
    }

    /// [`Core::code_set`] for a paginated read; `continuing` = the call carries a `cursor` (a later page).
    ///
    /// `cache=auto` asks the worker for the project hash, which walks the whole project on the real worker
    /// (4.3 s for 979 blocks, docs/performance.md; field report 2026-12-15: ~5.6 s on every render / lint
    /// page of a ~1500-block PLC). ADR-0014 amendment 2026-12-15: a set whose hash was checked less than
    /// [`crate::export_job::revalidate_window`] ago is used again without asking, and the later pages of a
    /// paginated result always come from the set of the first page, in both cases only while no MCP
    /// call that may change the project ran since the check ([`Core::write_epoch`]).
    pub(crate) async fn code_set_paged(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        mode: CacheMode,
        continuing: bool,
    ) -> Result<(Arc<ExportSet>, Vec<Warning>), ToolError> {
        let (newest, job) = {
            let st = self.code_state();
            (st.newest(plc), st.jobs.contains_key(plc))
        };
        // A build of this PLC that runs or was not delivered yet (with its warnings) goes first.
        if mode == CacheMode::Auto
            && !job
            && let Some(s) = &newest
            && s.still_fresh(
                self.write_epoch(),
                crate::export_job::revalidate_window(),
                continuing,
            )
        {
            let warnings = partial_warning(s).into_iter().collect();
            return Ok((s.clone(), warnings));
        }
        match (mode, newest) {
            (CacheMode::Reuse, Some(s)) => {
                let warnings = partial_warning(&s).into_iter().collect();
                return Ok((s, warnings));
            }
            (CacheMode::Reuse, None) => {
                return Err(ToolError::new(
                    ErrorCode::NotFound,
                    format!("no export set of PLC `{plc}` is cached in this session"),
                )
                .with_hint("call tia_code with cache=auto (the default) to export one"));
            }
            (CacheMode::Auto, Some(s)) if self.worker.busy() => {
                let w = Warning {
                    code: "CACHE_NOT_REVALIDATED".into(),
                    message: format!(
                        "the worker is busy (e.g. a compile runs): the cached export set {} of {} was used without \
                         checking the project hash; repeat later for a revalidated result",
                        s.id, s.created_at
                    ),
                };
                let mut warnings = vec![w];
                warnings.extend(partial_warning(&s));
                return Ok((s, warnings));
            }
            _ => {}
        }
        // Built by a detached task of the session (ADR-0021): survives the cancellation / timeout
        // of this request; this call waits a bounded time for it (export_job.rs).
        self.code_set_detached(w, plc, mode).await
    }

    /// Blocks of `plc` (with change tokens) and the paths of the inconsistent ones.
    async fn inconsistent_blocks(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
    ) -> Result<(Vec<String>, Vec<tia_protocol::BlockInfo>), ToolError> {
        let (all, _) = self.list_all_blocks(w, plc).await?;
        let bad = all
            .iter()
            .filter(|b| b.consistent == Some(false))
            .map(|b| b.path.to_string())
            .collect();
        Ok((bad, all))
    }

    /// Compile the PLC software once when blocks are inconsistent and the session may write (mode edit /
    /// online; on the working copy, made if needed). Returns the blocks that became consistent, when
    /// nothing was compiled why (for the skipped list), and the block list when it is still current
    /// (nothing compiled; reused by the export cache).
    pub(crate) async fn compile_inconsistent(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
    ) -> Result<Prepared, ToolError> {
        let (before, listed) = self.inconsistent_blocks(w, plc).await?;
        if before.is_empty() {
            return Ok((Vec::new(), None, Some(listed)));
        }
        if self.mode() == tia_policy::Mode::Readonly {
            return Ok((
                Vec::new(),
                Some(
                    "inconsistent (not compiled) and this session is readonly: compile it in mode edit \
                     (tia_blocks(action=compile)) to analyze it"
                        .into(),
                ),
                Some(listed),
            ));
        }
        let plc_path = ObjectPath::from_segments([plc]).map_err(|e| ToolError::validation(e.to_string()))?;
        let mut st = self.work.lock().await;
        let (key, _) = self.ensure_working_copy(w, &mut st).await?;
        let r = rpc_call::<rpc::PlcCompile>(
            w,
            &tia_protocol::CompileParams {
                path: plc_path,
                dry_run: false,
                max_messages: None,
                severity: None,
            },
        )
        .await;
        Self::count_write(&mut st, key.as_deref());
        drop(st);
        if let Err(e) = r {
            return Ok((
                Vec::new(),
                Some(format!("inconsistent; compiling {plc} failed: {}", e.message)),
                None,
            ));
        }
        let (after, listed) = self.inconsistent_blocks(w, plc).await?;
        let compiled: Vec<String> = before.into_iter().filter(|b| !after.contains(b)).collect();
        let note = (!after.is_empty()).then(|| {
            "still inconsistent after compiling the PLC (compile errors; see tia_blocks(action=compile))"
                .into()
        });
        Ok((compiled, note, Some(listed)))
    }

    /// Move a worker export file into `dest` (only files inside the session export folder).
    pub(crate) fn take_export(&self, r: &ExportRef, dest: &Path) -> Result<Vec<u8>, ToolError> {
        let guard = PathGuard::new(vec![self.cfg.export_dir.clone()]).map_err(ToolError::from)?;
        let src = guard.check(Path::new(&r.path)).map_err(|_| {
            ToolError::internal(
                "export outside the session export folder",
                &format!("refused path {}", r.path),
            )
        })?;
        let bytes = std::fs::read(&src).map_err(|e| ToolError::internal("reading a worker export", &e))?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ToolError::internal("creating the export set folder", &e))?;
        }
        std::fs::write(dest, &bytes).map_err(|e| ToolError::internal("writing the export set", &e))?;
        let _ = std::fs::remove_file(&src);
        Ok(bytes)
    }

    /// Export one block (`xml` or `scl_source`) and return its text (the worker file is removed).
    pub(crate) async fn export_text(
        &self,
        w: &dyn WorkerConnection,
        path: &ObjectPath,
        format: ExportFormat,
    ) -> Result<(String, Option<String>), ToolError> {
        let r = rpc_call::<rpc::BlocksExport>(
            w,
            &BlockExportParams {
                path: path.clone(),
                format,
            },
        )
        .await?;
        let tmp = self.code_root().join("tmp").join(format!(
            "{}{}",
            file_safe(&r.export_id),
            ext_of(&r.path).unwrap_or_default()
        ));
        let bytes = self.take_export(&r, &tmp)?;
        let _ = std::fs::remove_file(&tmp);
        Ok((String::from_utf8_lossy(&bytes).into_owned(), ext_of(&r.path)))
    }

    /// Fill a new set folder of `plc` from the export cache (exporting only what changed,
    /// ADR-0021) and parse it.
    pub(crate) async fn build_set(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        hash: &str,
        prepared: Prepared,
        force: bool,
        progress: Option<Arc<crate::export_cache::BuildProgress>>,
    ) -> Result<Arc<ExportSet>, ToolError> {
        let (compiled, compile_note, listed) = prepared;
        let id = self.code_state().next_id(plc, hash);
        let dir = self.code_root().join(&id);
        std::fs::create_dir_all(&dir)
            .map_err(|e| ToolError::internal("creating the export set folder", &e))?;
        // Objects written by MCP calls since the last build (editor.rs record_touched).
        let dirty = std::mem::take(&mut self.work.lock().await.export_dirty);
        let input = crate::export_cache::BuildInput {
            plc,
            dir: &dir,
            inconsistent_note: compile_note.as_deref(),
            blocks: listed,
            dirty: dirty.clone(),
            force,
            progress: progress.clone(),
        };
        let out = match self.fill_set_cached(w, input).await {
            Ok(x) => x,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                // Not consumed: the next build re-checks them.
                self.work.lock().await.export_dirty.extend(dirty);
                return Err(e);
            }
        };
        let (manifest, notes, project_path) = (out.manifest, out.skipped, out.project_path);
        let cache = crate::export_cache::stats_value(&out.stats);
        if let Some(p) = &progress {
            p.set_phase("parsing the export set");
        }
        let loader = self.code_loader.clone();
        let d = dir.clone();
        let project = tokio::task::spawn_blocking(move || loader.load_dir(&d))
            .await
            .map_err(|e| ToolError::internal("loading the export set", &e))?
            .map_err(|e| ToolError::internal("loading the export set", &e))?;
        Ok(Arc::new(ExportSet {
            id,
            plc: plc.to_owned(),
            project_hash: hash.to_owned(),
            project_path,
            dir,
            manifest,
            skipped: notes,
            compiled,
            created_at: rfc3339_utc(SystemTime::now()),
            project: Arc::new(project),
            cache,
            checked: std::sync::Mutex::new(None),
        }))
    }

    /// The project of one diff side.
    async fn diff_side(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        side: &Side,
        warnings: &mut Vec<Warning>,
    ) -> Result<(Arc<Project>, Value), ToolError> {
        match side {
            Side::Current => {
                let (s, ws) = self.code_set(w, plc, CacheMode::Auto).await?;
                warnings.extend(ws);
                Ok((s.project.clone(), json!({"side": "current", "set": s.info()})))
            }
            Side::Set(id) => {
                let s = self.code_state().get(id).ok_or_else(|| {
                    ToolError::new(
                        ErrorCode::NotFound,
                        format!("export set `{id}` is not cached in this session"),
                    )
                    .with_hint(format!("the last {MAX_SETS} export sets of the session are kept"))
                })?;
                Ok((s.project.clone(), json!({"side": "set", "set": s.info()})))
            }
            Side::Snapshot(id) => {
                let bound = self.code_state().snapshot_set(id);
                match bound {
                    Some(Ok(s)) => Ok((
                        s.project.clone(),
                        json!({"side": "snapshot", "snapshot_id": id, "set": s.info()}),
                    )),
                    Some(Err(set)) => Err(ToolError::new(
                        ErrorCode::NotFound,
                        format!("the export set {set} of snapshot `{id}` was evicted from the cache"),
                    )),
                    None => Err(ToolError::new(
                        ErrorCode::NotFound,
                        format!("snapshot `{id}` has no export set in this session"),
                    )
                    .with_hint(
                        "only the snapshots of tia_code writes (patch, apply) taken while an export set of that state \
                         was cached are bound to one; compare export set ids (tia_code(action=parse) returns set_id) instead",
                    )),
                }
            }
            Side::Dir(p) => {
                let checked = self.check_path(p)?;
                if !checked.is_dir() {
                    return Err(ToolError::new(
                        ErrorCode::NotFound,
                        format!("`{}` is not a folder", checked.display()),
                    ));
                }
                let loader = self.code_loader.clone();
                let d = checked.clone();
                let project = tokio::task::spawn_blocking(move || loader.load_dir(&d))
                    .await
                    .map_err(|e| ToolError::internal("loading the folder", &e))?
                    .map_err(|e| ToolError::validation(e.to_string()))?;
                Ok((
                    Arc::new(project),
                    json!({"side": "dir", "dir": checked.display().to_string()}),
                ))
            }
        }
    }

    /// `tia_code` read actions and the rename planner (class R; patch / apply run as flows). A set
    /// build still running after the bounded wait answers `status: export_in_progress` (export_job.rs).
    pub(crate) async fn code(&self, w: &dyn WorkerConnection, a: CodeArgs) -> ToolResult {
        let plc = match &a {
            CodeArgs::Parse { plc, .. }
            | CodeArgs::Explain { plc, .. }
            | CodeArgs::Lint { plc, .. }
            | CodeArgs::FindReferences { plc, .. }
            | CodeArgs::CallGraph { plc, .. }
            | CodeArgs::ReadWriteMap { plc, .. }
            | CodeArgs::Unused { plc, .. }
            | CodeArgs::Duplicates { plc, .. }
            | CodeArgs::Metrics { plc, .. }
            | CodeArgs::Diff { plc, .. }
            | CodeArgs::Render { plc, .. }
            | CodeArgs::CompareBlocks { plc, .. }
            | CodeArgs::CompareTwins { plc, .. }
            | CodeArgs::RenderMany { plc, .. }
            | CodeArgs::RefactorRenameSymbol { plc, .. } => plc.clone(),
            _ => String::new(),
        };
        let started = std::time::Instant::now();
        match self.code_dispatch(w, a).await {
            Err(e) if crate::export_job::is_in_progress(&e) => Ok(crate::export_job::in_progress_output(
                &plc,
                self.build_progress(&plc),
                started.elapsed(),
            )),
            r => r,
        }
    }

    async fn code_dispatch(&self, w: &dyn WorkerConnection, a: CodeArgs) -> ToolResult {
        match a {
            CodeArgs::Diff {
                plc,
                a,
                b,
                cursor,
                limit,
            } => {
                let (sa, sb) = (parse_side(&a)?, parse_side(&b)?);
                let mut warnings = Vec::new();
                let (pa, ia) = self.diff_side(w, &plc, &sa, &mut warnings).await?;
                let (pb, ib) = self.diff_side(w, &plc, &sb, &mut warnings).await?;
                let d = tokio::task::spawn_blocking(move || tia_analysis::diff_projects(&pa, &pb))
                    .await
                    .map_err(|e| ToolError::internal("diff task", &e))?;
                let mut extra = Map::new();
                extra.insert("a".into(), ia);
                extra.insert("b".into(), ib);
                extra.insert("summary".into(), to_value(&d.summary));
                extra.insert("udts".into(), to_value(&d.udts));
                extra.insert("tags".into(), to_value(&d.tags));
                let blocks = values(&d.blocks);
                let mut out = paged(extra, "blocks", &blocks, cursor, limit)?;
                out.warnings.extend(warnings);
                Ok(out)
            }
            CodeArgs::Patch { .. } | CodeArgs::Apply { .. } => Err(ToolError::internal(
                "dispatch",
                &"tia_code patch / apply run before dispatch",
            )),
            CodeArgs::RefactorRenameSymbol {
                plc,
                symbol,
                new_name,
                cache,
            } => self.code_rename_plan(w, &plc, &symbol, &new_name, cache).await,
            CodeArgs::Render {
                plc,
                block,
                path,
                network,
                cache,
                cursor,
                limit,
            } => {
                self.code_render(
                    w,
                    &plc,
                    block.as_deref(),
                    path.as_ref(),
                    network,
                    cache,
                    cursor,
                    limit,
                )
                .await
            }
            CodeArgs::CompareBlocks {
                plc,
                a,
                b,
                ignore_names,
                cache,
            } => {
                self.code_compare_blocks(w, &plc, &a, &b, ignore_names.unwrap_or(true), cache)
                    .await
            }
            a @ CodeArgs::CompareTwins { .. } => self.code_compare_twins(w, a).await,
            a @ CodeArgs::RenderMany { .. } => self.code_render_many(w, a).await,
            CodeArgs::FindReferences {
                plc,
                symbol,
                source,
                cache,
                cursor,
                limit,
            } => {
                // ADR-0028: TIA's own cross-references first, the export set as fallback.
                let mut fallback = None;
                // cache=reuse promises no worker call, and analysis never waits for a busy worker when a set is
                // cached (CACHE_NOT_REVALIDATED, AC-053): auto then reads the cached export set.
                let busy_with_set = self.worker.busy() && self.code_state().newest(&plc).is_some();
                let native = source == RefSource::Tia
                    || (source == RefSource::Auto && cache != CacheMode::Reuse && !busy_with_set);
                if native {
                    match crate::code_xref::find_references(w, &plc, &symbol, cursor.clone(), limit).await? {
                        crate::code_xref::Native::Done(mut out) => {
                            // The SimaticML / source files of a cached set, when there is one (never exported
                            // for this): an agent may search them with a script.
                            if let Some(s) = self.code_state().newest(&plc)
                                && let Value::Object(m) = &mut out.data
                            {
                                m.insert(
                                    "export_set".into(),
                                    json!({"set_id": s.id, "dir": s.dir.display().to_string(),
                                           "created_at": s.created_at}),
                                );
                            }
                            return Ok(out);
                        }
                        crate::code_xref::Native::Fallback(why) if source == RefSource::Tia => {
                            return Err(ToolError::new(ErrorCode::UnsupportedByApi, why)
                                .with_hint("source=export (or auto) uses the export set"));
                        }
                        crate::code_xref::Native::Fallback(why) => fallback = Some(why),
                    }
                }
                let args = CodeArgs::FindReferences {
                    plc,
                    symbol,
                    source,
                    cache,
                    cursor,
                    limit,
                };
                let mut out = self.code_read(w, args).await?;
                if let Value::Object(m) = &mut out.data {
                    m.insert("source".into(), json!("export_set"));
                }
                if let Some(why) = fallback {
                    out = out.warn(
                        "XREF_FROM_EXPORT",
                        format!("{why}: references from the export set"),
                    );
                }
                Ok(out)
            }
            other => self.code_read(w, other).await,
        }
    }

    async fn code_read(&self, w: &dyn WorkerConnection, a: CodeArgs) -> ToolResult {
        let (plc, cache) = match &a {
            CodeArgs::Parse { plc, cache, .. }
            | CodeArgs::Explain { plc, cache, .. }
            | CodeArgs::Lint { plc, cache, .. }
            | CodeArgs::FindReferences { plc, cache, .. }
            | CodeArgs::CallGraph { plc, cache, .. }
            | CodeArgs::ReadWriteMap { plc, cache, .. }
            | CodeArgs::Unused { plc, cache, .. }
            | CodeArgs::Duplicates { plc, cache, .. }
            | CodeArgs::Metrics { plc, cache, .. } => (plc.clone(), *cache),
            _ => return Err(ToolError::internal("dispatch", &"not a tia_code read action")),
        };
        // Lint rules are checked before any export.
        let mut lint_cfg = match &a {
            CodeArgs::Lint { rules: Some(t), .. } => Some(LintConfig::from_toml(t).map_err(|e| {
                ToolError::validation(format!("rules: {}", truncate(&e, 400)))
                    .with_hint("see policy/lint-rules.toml for the format (version = 1)")
            })?),
            _ => None,
        };
        let mut rules_key = match &a {
            CodeArgs::Lint { rules: Some(t), .. } => hex::encode(Sha256::digest(t.as_bytes())),
            _ => "default".to_owned(),
        };
        // Machine lines of the call replace those of the rules; they change the findings, so they are
        // part of the lint cache key (ADR-0014 amendment 2026-12-15 b).
        if let CodeArgs::Lint { lines: Some(l), .. } = &a {
            tia_analysis::lines::Lines::new(l).map_err(|e| {
                ToolError::validation(format!("lines: {}", truncate(&e, 400))).with_hint(
                    "lines = [{name, token?, block_pattern?, tag_pattern?, address_ranges?: [\"%I40.0..%I47.7\"]}]",
                )
            })?;
            let mut cfg = lint_cfg.take().unwrap_or_default();
            cfg.foreign_line.lines = l.clone();
            lint_cfg = Some(cfg);
            let json = serde_json::to_string(l).unwrap_or_default();
            rules_key = format!(
                "{rules_key}|lines:{}",
                hex::encode(Sha256::digest(json.as_bytes()))
            );
        }
        let has_lines = lint_cfg
            .as_ref()
            .is_some_and(|c| !c.foreign_line.lines.is_empty());
        // A later page continues on the set of the first page (no new project hash, ADR-0014 amendment).
        let continuing = matches!(
            &a,
            CodeArgs::Parse { cursor: Some(_), .. }
                | CodeArgs::Lint { cursor: Some(_), .. }
                | CodeArgs::FindReferences { cursor: Some(_), .. }
                | CodeArgs::CallGraph { cursor: Some(_), .. }
                | CodeArgs::ReadWriteMap { cursor: Some(_), .. }
                | CodeArgs::Unused { cursor: Some(_), .. }
                | CodeArgs::Duplicates { cursor: Some(_), .. }
                | CodeArgs::Metrics { cursor: Some(_), .. }
        );
        let (set, warnings) = self.code_set_paged(w, &plc, cache, continuing).await?;
        let mut extra = Map::new();
        extra.insert("set".into(), set.info());
        let project = set.project.clone();
        let mut out = match a {
            CodeArgs::Parse { cursor, limit, .. } => {
                let p = project.clone();
                let symbols = analyze(project, |a| Ok(values(a.symbols()))).await?;
                extra.insert(
                    "counts".into(),
                    json!({
                        "files": p.files.len(),
                        "blocks": p.blocks.len(),
                        "udts": p.udts.len(),
                        "tag_tables": p.tag_tables.len(),
                        "tags": p.tag_tables.iter().map(|t| t.tags.len()).sum::<usize>(),
                        "networks": p.blocks.iter().map(|b| b.networks.len()).sum::<usize>(),
                        "symbols": symbols.len(),
                        "load_diagnostics": p.diagnostics.len(),
                    }),
                );
                extra.insert(
                    "load_diagnostics".into(),
                    to_value(p.diagnostics.iter().take(MAX_NOTES).collect::<Vec<_>>()),
                );
                extra.insert("manifest_total".into(), json!(set.manifest.len()));
                paged(extra, "symbols", &symbols, cursor, limit)?
            }
            CodeArgs::Explain { block, .. } => {
                let name = block.clone();
                let digest = analyze(project, move |a| {
                    a.explain(&name).map(to_value).ok_or_else(|| {
                        ToolError::new(
                            ErrorCode::NotFound,
                            format!("block `{}` is not in the export set", truncate(&name, 120)),
                        )
                        .with_hint("tia_blocks(action=list) shows the block names")
                    })
                })
                .await?;
                extra.insert("schema".into(), json!(tia_analysis::EXPLAIN_SCHEMA_ID));
                extra.insert("digest".into(), digest);
                ToolOutput::new(Value::Object(extra))
            }
            CodeArgs::Lint {
                block,
                profile,
                lines,
                rules,
                cursor,
                limit,
                ..
            } => {
                extra.insert(
                    "rules".into(),
                    json!(if rules.is_some() {
                        "inline"
                    } else {
                        "policy/lint-rules.toml"
                    }),
                );
                extra.insert("profile".into(), to_value(profile));
                if let Some(l) = &lines {
                    extra.insert(
                        "lines".into(),
                        json!(l.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()),
                    );
                }
                // Field report 2026-12-15: every page of a large lint ran the whole lint again. The findings
                // of the whole set are kept per (set, rules); the `block` filter and the page apply after.
                let cached = self.code_state().lint_get(&set.id, &rules_key);
                extra.insert("findings_cached".into(), json!(cached.is_some()));
                let all = match cached {
                    Some(f) => f,
                    None => {
                        let cfg = lint_cfg.unwrap_or_default();
                        let f = Arc::new(analyze(project, move |a| Ok(a.lint(&cfg))).await?);
                        self.code_state().lint_put(&set.id, &rules_key, f.clone());
                        f
                    }
                };
                let in_block: Vec<&tia_analysis::Finding> = all
                    .iter()
                    .filter(|f| {
                        block
                            .as_deref()
                            .is_none_or(|b| f.location.unit.eq_ignore_ascii_case(b))
                    })
                    .collect();
                // Profile filter after the cache (ADR-0014 amendment 2026-12-15 b): one run serves all profiles.
                let mut by_cat: BTreeMap<&str, usize> = BTreeMap::new();
                for f in &in_block {
                    *by_cat.entry(tia_analysis::rule_category(&f.rule)).or_default() += 1;
                }
                let findings: Vec<&tia_analysis::Finding> = in_block
                    .into_iter()
                    .filter(|f| profile.includes(&f.rule))
                    .collect();
                let mut by_sev: BTreeMap<String, usize> = BTreeMap::new();
                let mut by_rule: BTreeMap<&str, usize> = BTreeMap::new();
                for f in &findings {
                    *by_sev
                        .entry(to_value(f.severity).as_str().unwrap_or("?").to_owned())
                        .or_default() += 1;
                    *by_rule.entry(f.rule.as_str()).or_default() += 1;
                }
                extra.insert("by_severity".into(), to_value(by_sev));
                extra.insert("by_rule".into(), to_value(&by_rule));
                extra.insert("by_category".into(), to_value(&by_cat));
                let items: Vec<Value> = findings
                    .iter()
                    .map(|f| {
                        let mut o = obj(to_value(f));
                        o.insert("category".into(), json!(tia_analysis::rule_category(&f.rule)));
                        Value::Object(o)
                    })
                    .collect();
                let logic = by_cat.get("logic").copied().unwrap_or(0);
                let style = by_cat.get("style").copied().unwrap_or(0);
                let mut o = paged(extra, "findings", &items, cursor, limit)?;
                if profile == tia_analysis::LintProfile::All && style > logic {
                    o = o.hint(format!(
                        "{style} of the findings are style rules; profile=bugs lists only the {logic} logic findings \
                         (likely bugs), profile=style only the style ones"
                    ));
                }
                if !has_lines && profile != tia_analysis::LintProfile::Style {
                    o = o.hint(
                        "with several identical machine lines, pass lines=[{name:\"LineA\"},{name:\"LineB\"}] (tokens, \
                         globs or address ranges) for rule foreign-line; tia_code(action=compare_twins) compares \
                         their twin blocks",
                    );
                }
                o
            }
            CodeArgs::FindReferences {
                symbol,
                cursor,
                limit,
                ..
            } => {
                let s = symbol.clone();
                let (sym, refs, via_db) = analyze(project, move |a| {
                    // `"DB".member` / `DB.member` (code_members.rs) before the plain-name lookup.
                    if let Some(q) = a
                        .symbol(&s)
                        .is_none()
                        .then(|| crate::code_members::resolve(a, &s))
                        .flatten()
                    {
                        let refs = values(crate::code_members::references(a, &q));
                        return Ok((q.symbol, refs, q.via_db));
                    }
                    let sym = a.symbol(&s).ok_or_else(|| not_found_symbol(&s))?;
                    let refs = values(a.find_references(&sym));
                    Ok((sym, refs, None))
                })
                .await?;
                extra.insert("symbol".into(), json!(sym.id()));
                if let Some(db) = via_db {
                    extra.insert("through_db".into(), json!(db));
                }
                paged(extra, "references", &refs, cursor, limit)?
            }
            CodeArgs::CallGraph { cursor, limit, .. } => {
                let g = analyze(project, |a| Ok(a.call_graph())).await?;
                extra.insert("roots".into(), to_value(&g.roots));
                extra.insert("max_depth".into(), json!(g.max_depth));
                extra.insert("cycles".into(), to_value(&g.cycles));
                extra.insert("edges_total".into(), json!(g.edges.len()));
                let p = Page {
                    cursor: cursor.clone(),
                    limit,
                };
                let (slice, _) = p
                    .slice(&g.nodes)
                    .map_err(|e| ToolError::validation(e.to_string()))?;
                let names: Vec<&str> = slice.iter().map(|n| n.name.as_str()).collect();
                let edges: Vec<Value> = g
                    .edges
                    .iter()
                    .filter(|e| names.contains(&e.caller.as_str()))
                    .map(to_value)
                    .collect();
                extra.insert("edges".into(), Value::Array(edges));
                paged(extra, "nodes", &values(&g.nodes), cursor, limit)?
            }
            CodeArgs::ReadWriteMap {
                block,
                operand,
                cursor,
                limit,
                ..
            } => {
                let m = analyze(project, |a| Ok(a.rw_map())).await?;
                if let Some(b) = block {
                    let found = m
                        .blocks
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(&b))
                        .ok_or_else(|| {
                            ToolError::new(
                                ErrorCode::NotFound,
                                format!(
                                    "block `{}` has no reads or writes in the export set",
                                    truncate(&b, 120)
                                ),
                            )
                        })?;
                    extra.insert("block".into(), json!(found.0));
                    extra.insert("reads".into(), to_value(&found.1.reads));
                    extra.insert("writes".into(), to_value(&found.1.writes));
                    ToolOutput::new(Value::Object(extra))
                } else {
                    let needle = operand.map(|o| o.to_ascii_lowercase());
                    let globals: Vec<Value> = m
                        .globals
                        .iter()
                        .filter(|(k, _)| {
                            needle
                                .as_deref()
                                .is_none_or(|n| k.to_ascii_lowercase().contains(n))
                        })
                        .map(|(k, v)| {
                            let mut o = obj(to_value(v));
                            o.insert("operand".into(), json!(k));
                            Value::Object(o)
                        })
                        .collect();
                    paged(extra, "globals", &globals, cursor, limit)?
                }
            }
            CodeArgs::Unused { cursor, limit, .. } => {
                let u = analyze(project, |a| Ok(a.unused())).await?;
                let mut items = Vec::new();
                let mut counts = Map::new();
                for (cat, list) in [
                    ("blocks", &u.blocks),
                    ("unreachable_blocks", &u.unreachable_blocks),
                    ("instance_dbs", &u.instance_dbs),
                    ("tags", &u.tags),
                    ("udts", &u.udts),
                ] {
                    counts.insert(cat.into(), json!(list.len()));
                    for i in list {
                        let mut o = obj(to_value(i));
                        o.insert("category".into(), json!(cat));
                        items.push(Value::Object(o));
                    }
                }
                extra.insert("counts".into(), Value::Object(counts));
                paged(extra, "items", &items, cursor, limit)?
            }
            CodeArgs::Duplicates {
                min_instructions,
                cursor,
                limit,
                ..
            } => {
                let min = min_instructions.unwrap_or(2) as usize;
                let groups = analyze(project, move |a| Ok(values(a.duplicates(min)))).await?;
                extra.insert("min_instructions".into(), json!(min));
                paged(extra, "groups", &groups, cursor, limit)?
            }
            CodeArgs::Metrics {
                block, cursor, limit, ..
            } => {
                let ms = analyze(project, |a| Ok(a.metrics())).await?;
                let ms: Vec<Value> = ms
                    .iter()
                    .map(to_value)
                    .filter(|v| {
                        block.as_deref().is_none_or(|b| {
                            v.get("block")
                                .or_else(|| v.get("name"))
                                .and_then(Value::as_str)
                                .is_some_and(|n| n.eq_ignore_ascii_case(b))
                        })
                    })
                    .collect();
                if block.is_some() && ms.is_empty() {
                    return Err(ToolError::new(
                        ErrorCode::NotFound,
                        "the block is not a code block of the export set",
                    ));
                }
                paged(extra, "blocks", &ms, cursor, limit)?
            }
            _ => return Err(ToolError::internal("dispatch", &"not a tia_code read action")),
        };
        out.warnings.extend(warnings);
        if !set.project.diagnostics.is_empty() {
            let first = &set.project.diagnostics[0];
            out = out.warn(
                "LOAD_DIAGNOSTICS",
                format!(
                    "{} file(s) of the export set could not be analysed (first: {}: {})",
                    set.project.diagnostics.len(),
                    first.file,
                    truncate(&first.message, 160)
                ),
            );
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(id: &str, plc: &str, hash: &str) -> Arc<ExportSet> {
        Arc::new(ExportSet {
            id: id.into(),
            plc: plc.into(),
            project_hash: hash.into(),
            project_path: None,
            dir: PathBuf::from(format!("/nonexistent/{id}")),
            manifest: Vec::new(),
            skipped: Vec::new(),
            compiled: Vec::new(),
            created_at: String::new(),
            project: Arc::new(Project::default()),
            cache: Value::Null,
            checked: std::sync::Mutex::new(None),
        })
    }

    #[test]
    fn sides_parse() {
        assert_eq!(parse_side("current").unwrap(), Side::Current);
        assert_eq!(parse_side("set-3-abc").unwrap(), Side::Set("set-3-abc".into()));
        assert_eq!(
            parse_side("snap-0001").unwrap(),
            Side::Snapshot("snap-0001".into())
        );
        let abs = if cfg!(windows) { r"C:\x\y" } else { "/x/y" };
        assert_eq!(parse_side(abs).unwrap(), Side::Dir(PathBuf::from(abs)));
        assert!(parse_side("").is_err());
        assert!(parse_side("a b/c").is_err());
    }

    #[test]
    fn state_hash_alias_snapshot_and_eviction() {
        let mut st = CodeState::default();
        let a = st.next_id("PLC_1", "h1");
        assert!(a.starts_with("set-1-"));
        st.insert(set(&a, "PLC_1", "h1"));
        assert_eq!(st.by_hash("PLC_1", "h1").unwrap().id, a);
        assert!(st.by_hash("PLC_2", "h1").is_none());
        st.alias("h1", "h2");
        assert_eq!(st.by_hash("PLC_1", "h2").unwrap().id, a);
        assert_eq!(st.bind_snapshot("s1", "PLC_1", "h2").as_deref(), Some(a.as_str()));
        assert!(st.bind_snapshot("s2", "PLC_1", "nope").is_none());
        // The bound set survives eviction while unbound ones go first.
        for i in 0..MAX_SETS + 2 {
            let id = format!("set-x{i}");
            st.insert(set(&id, "PLC_1", &format!("hx{i}")));
        }
        assert!(st.get(&a).is_some(), "a set bound to a snapshot is evicted last");
        assert!(st.snapshot_set("s1").unwrap().is_ok());
        assert_eq!(st.sets.len(), MAX_SETS);
        assert_eq!(st.newest("PLC_1").unwrap().id, format!("set-x{}", MAX_SETS + 1));
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_safe("a:b*c"), "a_b_c");
        assert_eq!(file_safe(".."), "_");
        assert_eq!(file_safe("x. "), "x");
        let p = ObjectPath::parse("PLC_1/Program blocks/Motors/FB_Motor").unwrap();
        assert_eq!(block_file(&p, "scl"), "blocks/Motors/FB_Motor.scl");
    }
}
