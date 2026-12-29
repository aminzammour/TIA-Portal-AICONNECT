//! The MCP-level write workflow (ADR-0010, SPEC §9.1 / §9.2, ADR-0008): working copy, automatic
//! snapshots, rollback, referenced-tag delete safety, promote and discard.
//!
//! * In mode `edit`/`online` the first real (non-dry-run) write on an opened project never touches
//!   it: the server closes it, copies its folder to `<work_dir>/<name>-wc-<timestamp>/` and opens
//!   the copy in the same TIA instance (with UI if the session has one), so the user watches the
//!   changes live. Later writes go to the copy; reopening the original and writing again reuses it.
//! * Projects created in this session (`create_project`, `retrieve_archive`) and projects inside the
//!   work dir are written in place: there is no original to protect.
//! * Before every content write (not dry runs, not compile) the server takes `snapshot.create`
//!   (label `tool.action target`), keeps the newest `keep_snapshots` and records the id in the
//!   result and the audit log; `rollback` restores one of them.
//! * `promote` shows a bounded diff (blocks, UDTs, tag tables, tags) between a baseline inventory
//!   taken from the original when the copy was made and the copy now; with `confirm` it saves and
//!   closes the copy, moves the original folder to `<folder>-backup-<timestamp>` next to it (never
//!   deleted automatically), moves the copy into its place and reopens the original path.
//! * `discard` closes and deletes the copy and reopens the original.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};
use tia_policy::rfc3339_utc;
use tia_protocol::methods::rpc;
use tia_protocol::{
    BlockExportParams, BlocksListParams, CapabilityStatus, EmptyParams, ErrorCode, ExportFormat,
    ListTagsParams, ObjectPath, OpenProjectParams, PlcParams, ProjectInfo, SafetyClass, SaveParams,
    SnapshotCreateParams, SnapshotRestoreParams, TagUsagesParams, UdtExportFormat, UdtExportParams,
    XrefSource,
};
use tia_supervisor::WorkerConnection;

use crate::catalog::ActionSpec;
use crate::core::{Core, rpc_call};
use crate::respond::{ToolError, ToolOutput, ToolResult};

/// At most this many block/UDT exports are hashed per inventory (content comparison budget).
pub(crate) const MAX_FINGERPRINTS: usize = 64;
/// At most this many objects (blocks + tags + UDTs) per inventory.
const MAX_INVENTORY_ITEMS: usize = 20_000;
/// At most this many entries per diff list.
const MAX_DIFF_ENTRIES: usize = 50;
/// At most this many names in one `delete_tags_bulk`.
pub(crate) const MAX_BULK_NAMES: usize = 1000;
/// Top-level folders of a project that are not copied (TIA recreates them).
const TRANSIENT_DIRS: &[&str] = &["TMP", "Logs"];

/// A working copy of one original project.
#[derive(Debug, Clone)]
pub(crate) struct WorkingCopy {
    pub original_file: PathBuf,
    pub dir: PathBuf,
    pub file: PathBuf,
    pub created_at: String,
    /// Successful writes since the copy was made.
    pub writes: u64,
    /// Inventory of the original when the copy was made (promote diff baseline).
    baseline: Inventory,
}

impl WorkingCopy {
    fn original_dir(&self) -> PathBuf {
        self.original_file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    fn describe(&self, open: bool, unsaved: bool) -> Value {
        json!({
            "original": self.original_file.display().to_string(),
            "path": self.file.display().to_string(),
            "dir": self.dir.display().to_string(),
            "created_at": self.created_at,
            "open": open,
            "unsaved": unsaved,
            "dirty": self.writes > 0 || unsaved,
            "writes": self.writes,
        })
    }
}

#[derive(Debug, Clone)]
struct SnapRec {
    id: String,
    label: String,
}

/// Server-side state of the write workflow (one per server session).
#[derive(Debug, Default)]
pub(crate) struct WorkState {
    /// Working copies by [`path_key`] of their original project file.
    copies: BTreeMap<String, WorkingCopy>,
    /// Projects created in this session: written in place.
    own: BTreeSet<String>,
    /// Automatic snapshots of `snapshot_project`, oldest first.
    snapshots: VecDeque<SnapRec>,
    snapshot_project: Option<String>,
    /// Objects changed by successful writes of this session, oldest first (editor.rs).
    pub(crate) touched: VecDeque<String>,
    /// Temporary backups of edit strategy `direct` (direct.rs), oldest first.
    pub(crate) backups: VecDeque<crate::direct::BackupRec>,
    /// Objects written since the last export set build: the export cache re-exports them even when
    /// their change token looks unchanged (export_cache.rs, ADR-0021). Bounded.
    pub(crate) export_dirty: BTreeSet<String>,
}

impl WorkState {
    /// Original key of the working copy whose project file has `key`.
    fn copy_by_file(&self, key: &str) -> Option<String> {
        self.copies
            .iter()
            .find(|(_, wc)| path_key(&wc.file.to_string_lossy()) == key)
            .map(|(k, _)| k.clone())
    }

    /// Original project file of the working copy whose project file is `file` (export cache).
    pub(crate) fn original_of(&self, file: &str) -> Option<String> {
        let key = path_key(file);
        self.copies
            .values()
            .find(|wc| path_key(&wc.file.to_string_lossy()) == key)
            .map(|wc| wc.original_file.to_string_lossy().into_owned())
    }

    fn reset_snapshots(&mut self, project: Option<String>) {
        if self.snapshot_project != project {
            self.snapshots.clear();
            self.snapshot_project = project;
        }
    }

    /// The working copy for the open project (as copy or as original), else the only one.
    fn find_copy(&self, current: Option<&ProjectInfo>) -> Result<String, ToolError> {
        if let Some(p) = current {
            let key = path_key(&p.path);
            if self.copies.contains_key(&key) {
                return Ok(key);
            }
            if let Some(k) = self.copy_by_file(&key) {
                return Ok(k);
            }
        } else if self.copies.len() == 1 {
            return Ok(self.copies.keys().next().cloned().unwrap_or_default());
        }
        Err(
            ToolError::validation("there is no working copy of the open project")
                .with_hint("a working copy is made by the first write on an opened project in edit mode"),
        )
    }
}

/// Comparable form of a project path (separators unified, case-folded on Windows).
pub(crate) fn path_key(p: &str) -> String {
    let s = if cfg!(windows) {
        p.replace('/', "\\").to_lowercase()
    } else {
        p.to_owned()
    };
    s.trim_end_matches(['/', '\\']).to_owned()
}

fn is_inside(child: &str, parent: &Path) -> bool {
    let sep = if cfg!(windows) { '\\' } else { '/' };
    let parent = path_key(&parent.to_string_lossy());
    let child = path_key(child);
    child.len() > parent.len() && child.starts_with(&parent) && child[parent.len()..].starts_with(sep)
}

/// `20261208-101500` (UTC).
fn timestamp() -> String {
    rfc3339_utc(SystemTime::now())
        .chars()
        .filter_map(|c| match c {
            'T' => Some('-'),
            c if c.is_ascii_digit() => Some(c),
            _ => None,
        })
        .take(15)
        .collect()
}

/// `<parent>/<base>`, or `<base>-2`, `-3`, ... if that exists.
fn unique_dir(parent: &Path, base: &str) -> PathBuf {
    let first = parent.join(base);
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|i| parent.join(format!("{base}-{i}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// Copy a folder tree (no links followed; top-level [`TRANSIENT_DIRS`] skipped).
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fn walk(from: &Path, to: &Path, top: bool) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            let name = entry.file_name();
            if ty.is_dir() {
                if top
                    && TRANSIENT_DIRS
                        .iter()
                        .any(|t| name.to_string_lossy().eq_ignore_ascii_case(t))
                {
                    continue;
                }
                walk(&entry.path(), &to.join(&name), false)?;
            } else if ty.is_file() {
                std::fs::copy(entry.path(), to.join(&name))?;
            }
        }
        Ok(())
    }
    if to.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("{} already exists", to.display()),
        ));
    }
    walk(from, to, true)
}

fn io_error(what: &str, e: &std::io::Error) -> ToolError {
    ToolError::new(ErrorCode::Internal, format!("{what}: {e}"))
}

/// Writes that must not reach an original project: every W/X action except the session actions
/// that create a new project.
pub(crate) fn needs_working_copy(row: &ActionSpec) -> bool {
    matches!(row.class, SafetyClass::W | SafetyClass::X)
        && !(row.tool == "tia_session" && matches!(row.action, "create_project" | "retrieve_archive"))
}

/// Writes that change project content take an automatic snapshot first (not compile, not save).
pub(crate) fn takes_snapshot(row: &ActionSpec) -> bool {
    needs_working_copy(row)
        && row.tool != "tia_session"
        && !(row.tool == "tia_blocks" && row.action == "compile")
        && !(row.tool == "tia_hw" && row.action == "compile_hardware")
}

fn capability_status(w: &dyn WorkerConnection, key: &str) -> Option<CapabilityStatus> {
    w.hello()?.capabilities.get(key).map(|c| c.status)
}

async fn status_project(w: &dyn WorkerConnection) -> Result<Option<ProjectInfo>, ToolError> {
    Ok(rpc_call::<rpc::SessionStatusMethod>(w, &EmptyParams {})
        .await?
        .project)
}

async fn open(w: &dyn WorkerConnection, path: &Path) -> Result<(), ToolError> {
    rpc_call::<rpc::SessionOpenProject>(
        w,
        &OpenProjectParams {
            path: path.display().to_string(),
        },
    )
    .await
    .map(|_| ())
}

async fn close(w: &dyn WorkerConnection) -> Result<(), ToolError> {
    rpc_call::<rpc::SessionCloseProject>(w, &EmptyParams {})
        .await
        .map(|_| ())
}

/// Best effort after a failure: open `path` again (logged when it fails too).
async fn reopen(w: &dyn WorkerConnection, path: &Path) {
    if let Err(e) = open(w, path).await {
        tracing::error!("reopening {} failed: {}", path.display(), e.message);
    }
}

/// Make `target` the open project: close what is open (refused if it has unsaved changes that are
/// not the target's), then open `target`.
async fn switch_to(
    w: &dyn WorkerConnection,
    current: Option<&ProjectInfo>,
    target: &Path,
) -> Result<(), ToolError> {
    if let Some(p) = current {
        if path_key(&p.path) == path_key(&target.to_string_lossy()) {
            return Ok(());
        }
        if p.modified {
            return Err(unsaved_error(&p.path));
        }
        close(w).await?;
    }
    open(w, target).await
}

fn unsaved_error(path: &str) -> ToolError {
    ToolError::validation(format!(
        "the open project `{path}` has unsaved changes made outside tia-mcp; tia-mcp neither saves nor \
         discards them"
    ))
    .with_hint("save or undo them in TIA Portal (or close the project), then repeat the call")
}

// ---------------------------------------------------------------------------------------------
// Inventory and diff (promote)

#[derive(Debug, Clone, PartialEq)]
struct Fingerprint {
    /// Kind, number, language (blocks) — always known.
    meta: String,
    /// sha256 of the XML export, when within the budget and exportable.
    content: Option<String>,
}

/// What `promote` compares: blocks, UDTs, tag tables and tags of every PLC.
#[derive(Debug, Clone, Default)]
struct Inventory {
    blocks: BTreeMap<String, Fingerprint>,
    udts: BTreeMap<String, Fingerprint>,
    tables: BTreeSet<String>,
    /// `table/name` → canonical JSON of the tag.
    tags: BTreeMap<String, String>,
    /// The item cap was reached.
    truncated: bool,
    /// Calls that failed while taking the inventory (bounded).
    errors: Vec<String>,
    /// The first `TIMEOUT`: the inventory is incomplete and must not be used as a baseline.
    timeout: Option<ToolError>,
}

impl Inventory {
    fn items(&self) -> usize {
        self.blocks.len() + self.udts.len() + self.tags.len()
    }

    fn note(&mut self, what: &str, e: &ToolError) {
        if e.code == tia_protocol::ErrorCode::Timeout && self.timeout.is_none() {
            self.timeout = Some(e.clone());
        }
        if self.errors.len() < 10 {
            self.errors
                .push(format!("{what}: {} {}", e.code.as_str(), e.message));
        }
    }

    /// A call timed out (the worker is still busy in TIA Portal, ADR-0019): the inventory stops
    /// at once instead of making every further call wait for its own timeout.
    fn stalled(&self) -> bool {
        self.timeout.is_some()
    }
}

/// Remove an export file the inventory created (it is not registered in the export store).
fn drop_export_file(export_dir: &Path, path: &str) {
    if is_inside(path, export_dir) {
        let _ = std::fs::remove_file(path);
    }
}

async fn inventory(w: &dyn WorkerConnection, export_dir: &Path) -> Inventory {
    let mut inv = Inventory::default();
    let mut budget = MAX_FINGERPRINTS;
    let blocks_exportable =
        capability_status(w, ExportFormat::Xml.capability_key()) != Some(CapabilityStatus::Unsupported);
    let udts_exportable = capability_status(w, "udt.export") != Some(CapabilityStatus::Unsupported);
    let plcs = match rpc_call::<rpc::ProjectListPlcSoftware>(w, &EmptyParams {}).await {
        Ok(r) => r.plcs,
        Err(e) => {
            inv.note("project.list_plc_software", &e);
            return inv;
        }
    };
    for plc in plcs {
        // Blocks (paginated).
        let mut cursor = None;
        loop {
            let p = BlocksListParams {
                plc: plc.name.clone(),
                group: None,
                cursor: cursor.clone(),
                limit: Some(1000),
            };
            let r = match rpc_call::<rpc::BlocksList>(w, &p).await {
                Ok(r) => r,
                Err(e) => {
                    inv.note("blocks.list", &e);
                    break;
                }
            };
            for b in r.blocks {
                if inv.items() >= MAX_INVENTORY_ITEMS {
                    inv.truncated = true;
                    break;
                }
                let content = if blocks_exportable && budget > 0 {
                    budget -= 1;
                    let params = BlockExportParams {
                        path: b.path.clone(),
                        format: ExportFormat::Xml,
                    };
                    match rpc_call::<rpc::BlocksExport>(w, &params).await {
                        Ok(r) => {
                            drop_export_file(export_dir, &r.path);
                            Some(r.sha256)
                        }
                        Err(e) if e.code == tia_protocol::ErrorCode::Timeout => {
                            inv.note("blocks.export", &e);
                            return inv;
                        }
                        Err(_) => None,
                    }
                } else {
                    None
                };
                let meta = format!("{:?} {} {}", b.kind, b.number, b.language);
                inv.blocks
                    .insert(b.path.to_string(), Fingerprint { meta, content });
            }
            match r.next_cursor {
                Some(c) if !inv.truncated => cursor = Some(c),
                _ => break,
            }
        }
        if inv.stalled() {
            return inv;
        }
        // UDTs.
        match rpc_call::<rpc::UdtList>(
            w,
            &PlcParams {
                plc: plc.name.clone(),
            },
        )
        .await
        {
            Ok(r) => {
                for u in r.udts {
                    if inv.items() >= MAX_INVENTORY_ITEMS {
                        inv.truncated = true;
                        break;
                    }
                    let content = if udts_exportable && budget > 0 {
                        budget -= 1;
                        let params = UdtExportParams {
                            path: u.path.clone(),
                            format: UdtExportFormat::Xml,
                        };
                        match rpc_call::<rpc::UdtExport>(w, &params).await {
                            Ok(r) => {
                                drop_export_file(export_dir, &r.path);
                                Some(r.sha256)
                            }
                            Err(e) if e.code == tia_protocol::ErrorCode::Timeout => {
                                inv.note("udt.export", &e);
                                return inv;
                            }
                            Err(_) => None,
                        }
                    } else {
                        None
                    };
                    inv.udts.insert(
                        u.path.to_string(),
                        Fingerprint {
                            meta: String::new(),
                            content,
                        },
                    );
                }
            }
            Err(e) => inv.note("udt.list", &e),
        }
        if inv.stalled() {
            return inv;
        }
        // Tag tables and tags.
        let tables = match rpc_call::<rpc::TagsListTables>(
            w,
            &PlcParams {
                plc: plc.name.clone(),
            },
        )
        .await
        {
            Ok(r) => r.tables,
            Err(e) => {
                inv.note("tags.list_tables", &e);
                Vec::new()
            }
        };
        if inv.stalled() {
            return inv;
        }
        for t in tables {
            inv.tables.insert(t.path.to_string());
            let mut cursor = None;
            loop {
                let p = ListTagsParams {
                    table: t.path.clone(),
                    cursor: cursor.clone(),
                    limit: Some(1000),
                };
                let r = match rpc_call::<rpc::TagsListTags>(w, &p).await {
                    Ok(r) => r,
                    Err(e) => {
                        inv.note("tags.list_tags", &e);
                        if inv.stalled() {
                            return inv;
                        }
                        break;
                    }
                };
                for tag in r.tags {
                    if inv.items() >= MAX_INVENTORY_ITEMS {
                        inv.truncated = true;
                        break;
                    }
                    let key = format!("{}/{}", t.path, tag.name);
                    inv.tags
                        .insert(key, serde_json::to_string(&tag).unwrap_or_default());
                }
                match r.next_cursor {
                    Some(c) if !inv.truncated => cursor = Some(c),
                    _ => break,
                }
            }
        }
    }
    inv
}

/// `{added, removed, changed, counts}` with bounded lists; `unverified` = present in both, same
/// metadata, content not compared (outside the export budget or not exportable).
fn diff_fingerprints(
    base: &BTreeMap<String, Fingerprint>,
    now: &BTreeMap<String, Fingerprint>,
) -> (Value, usize) {
    let added: Vec<&String> = now.keys().filter(|k| !base.contains_key(*k)).collect();
    let removed: Vec<&String> = base.keys().filter(|k| !now.contains_key(*k)).collect();
    let mut changed = Vec::new();
    let mut unverified = 0usize;
    for (k, b) in base {
        let Some(n) = now.get(k) else { continue };
        match (&b.content, &n.content) {
            _ if b.meta != n.meta => changed.push(k),
            (Some(x), Some(y)) if x != y => changed.push(k),
            (Some(_), Some(_)) => {}
            _ => unverified += 1,
        }
    }
    let total = added.len() + removed.len() + changed.len();
    (
        json!({
            "added": added.iter().take(MAX_DIFF_ENTRIES).collect::<Vec<_>>(),
            "removed": removed.iter().take(MAX_DIFF_ENTRIES).collect::<Vec<_>>(),
            "changed": changed.iter().take(MAX_DIFF_ENTRIES).collect::<Vec<_>>(),
            "counts": {"added": added.len(), "removed": removed.len(), "changed": changed.len()},
            "unverified": unverified,
        }),
        total,
    )
}

fn diff_maps(base: &BTreeMap<String, String>, now: &BTreeMap<String, String>) -> (Value, usize) {
    let fp = |m: &BTreeMap<String, String>| {
        m.iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    Fingerprint {
                        meta: String::new(),
                        content: Some(v.clone()),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let (mut v, n) = diff_fingerprints(&fp(base), &fp(now));
    if let Value::Object(m) = &mut v {
        m.remove("unverified");
    }
    (v, n)
}

fn diff(base: &Inventory, now: &Inventory) -> Value {
    let (blocks, nb) = diff_fingerprints(&base.blocks, &now.blocks);
    let (udts, nu) = diff_fingerprints(&base.udts, &now.udts);
    let as_map = |s: &BTreeSet<String>| {
        s.iter()
            .map(|k| (k.clone(), String::new()))
            .collect::<BTreeMap<_, _>>()
    };
    let (tables, nt) = diff_maps(&as_map(&base.tables), &as_map(&now.tables));
    let (tags, ng) = diff_maps(&base.tags, &now.tags);
    let mut notes: Vec<String> = Vec::new();
    if base.truncated || now.truncated {
        notes.push(format!(
            "the inventory stops at {MAX_INVENTORY_ITEMS} objects; objects beyond it are not compared"
        ));
    }
    let unverified = blocks["unverified"].as_u64().unwrap_or(0) + udts["unverified"].as_u64().unwrap_or(0);
    if unverified > 0 {
        notes.push(format!(
            "{unverified} block(s)/UDT(s) present in both were compared by name, kind, number and language only \
             (content hashes cover at most {MAX_FINGERPRINTS} exports per side)"
        ));
    }
    for e in base
        .errors
        .iter()
        .map(|e| format!("original: {e}"))
        .chain(now.errors.iter().map(|e| format!("working copy: {e}")))
    {
        notes.push(e);
    }
    json!({
        "changes": nb + nu + nt + ng,
        "blocks": blocks,
        "udts": udts,
        "tag_tables": tables,
        "tags": tags,
        "complete": notes.is_empty(),
        "notes": notes,
    })
}

// ---------------------------------------------------------------------------------------------
// Core integration

impl Core {
    fn in_work_dir(&self, path: &str) -> bool {
        is_inside(path, &self.cfg.work_dir)
    }

    /// Make sure a write goes to a working copy (step 6a of the write path). Returns the key of the
    /// project the write will change (None: no project open, the worker reports it) and, when a
    /// working copy was made or reopened, a description for the result.
    pub(crate) async fn ensure_working_copy(
        &self,
        w: &dyn WorkerConnection,
        st: &mut WorkState,
    ) -> Result<(Option<String>, Option<Value>), ToolError> {
        let Some(project) = status_project(w).await? else {
            return Ok((None, None));
        };
        // ADR-0020: edit strategy `direct` writes the open project itself.
        if self.is_direct() {
            return Ok((Some(path_key(&project.path)), None));
        }
        let key = path_key(&project.path);
        if st.own.contains(&key) || self.in_work_dir(&project.path) || st.copy_by_file(&key).is_some() {
            return Ok((Some(key), None));
        }
        // The open project is an original.
        if project.modified {
            return Err(unsaved_error(&project.path));
        }
        if let Some(wc) = st.copies.get(&key).cloned() {
            close(w).await?;
            if let Err(e) = open(w, &wc.file).await {
                reopen(w, &wc.original_file).await;
                return Err(e);
            }
            let info = json!({"original": project.path, "working_copy": wc.file.display().to_string(), "reused": true});
            return Ok((Some(path_key(&wc.file.to_string_lossy())), Some(info)));
        }
        let wc = self.create_working_copy(w, &project).await?;
        let info =
            json!({"original": project.path, "working_copy": wc.file.display().to_string(), "reused": false});
        let wc_key = path_key(&wc.file.to_string_lossy());
        st.copies.insert(key, wc);
        Ok((Some(wc_key), Some(info)))
    }

    async fn create_working_copy(
        &self,
        w: &dyn WorkerConnection,
        project: &ProjectInfo,
    ) -> Result<WorkingCopy, ToolError> {
        let original_file = PathBuf::from(&project.path);
        let (Some(original_dir), Some(file_name)) = (original_file.parent(), original_file.file_name())
        else {
            return Err(ToolError::validation(format!(
                "`{}` has no project folder",
                project.path
            )));
        };
        if !original_file.is_file() {
            return Err(ToolError::validation(format!(
                "the project file `{}` is not readable by tia-mcp, so no working copy can be made and the \
                 original is never written",
                project.path
            ))
            .with_hint("open the project from a folder on this machine (inside an allowed root)"));
        }
        let work = &self.cfg.work_dir;
        if is_inside(&work.to_string_lossy(), original_dir)
            || path_key(&work.to_string_lossy()) == path_key(&original_dir.to_string_lossy())
        {
            return Err(ToolError::validation(format!(
                "the working-copy folder {} lies inside the project folder {}",
                work.display(),
                original_dir.display()
            ))
            .with_hint("start tia-mcp with a --work-dir outside the project folder"));
        }
        std::fs::create_dir_all(work).map_err(|e| io_error("cannot create the working-copy folder", &e))?;
        let baseline = inventory(w, &self.cfg.export_dir).await;
        // A baseline cut short by a timeout would make the promote diff wrong (ADR-0019).
        if let Some(mut e) = baseline.timeout {
            e.message = format!(
                "the working copy was not created (nothing changed): {}",
                e.message
            );
            return Err(e);
        }
        let stem = original_file
            .file_stem()
            .map_or_else(|| "project".to_owned(), |s| s.to_string_lossy().into_owned());
        let dir = unique_dir(work, &format!("{stem}-wc-{}", timestamp()));
        close(w).await?;
        if let Err(e) = copy_dir(original_dir, &dir) {
            let _ = std::fs::remove_dir_all(&dir);
            reopen(w, &original_file).await;
            return Err(io_error(
                "copying the project folder into the working copy failed",
                &e,
            ));
        }
        let file = dir.join(file_name);
        if let Err(mut e) = open(w, &file).await {
            reopen(w, &original_file).await;
            let _ = std::fs::remove_dir_all(&dir);
            e.message = format!("opening the working copy failed: {}", e.message);
            return Err(e);
        }
        tracing::info!(original = %original_file.display(), copy = %file.display(), "working copy created");
        Ok(WorkingCopy {
            original_file,
            dir,
            file,
            created_at: rfc3339_utc(SystemTime::now()),
            writes: 0,
            baseline,
        })
    }

    /// Take an automatic snapshot of the project `project_key` and prune old ones.
    pub(crate) async fn auto_snapshot(
        &self,
        w: &dyn WorkerConnection,
        st: &mut WorkState,
        project_key: &str,
        label: String,
    ) -> Result<String, ToolError> {
        st.reset_snapshots(Some(project_key.to_owned()));
        let r = rpc_call::<rpc::SnapshotCreate>(
            w,
            &SnapshotCreateParams {
                label: label.clone(),
                dry_run: false,
                skip_hash: false,
            },
        )
        .await?;
        st.snapshots.push_back(SnapRec {
            id: r.snapshot_id.clone(),
            label,
        });
        while st.snapshots.len() > self.cfg.keep_snapshots {
            if let Some(old) = st.snapshots.pop_front() {
                self.prune_snapshot_files(&old.id);
            }
        }
        Ok(r.snapshot_id)
    }

    /// Delete the files of a pruned snapshot (`<export_dir>/../snapshots/<id>/`, worker protocol
    /// §6.1); the fake keeps snapshots in memory, so there may be nothing to delete.
    pub(crate) fn prune_snapshot_files(&self, id: &str) {
        let safe = !id.is_empty()
            && id.len() <= 64
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        let Some(parent) = self.cfg.export_dir.parent() else {
            return;
        };
        let dir = parent.join("snapshots").join(id);
        if safe
            && dir.is_dir()
            && let Err(e) = std::fs::remove_dir_all(&dir)
        {
            tracing::warn!("pruning snapshot {id} failed: {e}");
        }
    }

    /// Count a successful write on the working copy `project_key` (dirty state).
    pub(crate) fn count_write(st: &mut WorkState, project_key: Option<&str>) {
        if let Some(k) = project_key.and_then(|k| st.copy_by_file(k))
            && let Some(wc) = st.copies.get_mut(&k)
        {
            wc.writes += 1;
        }
    }

    /// AC-030: refuse deleting tags with usages (or unknown usages) unless `force` and `confirm`.
    /// Returns the usages of a forced delete (for the result).
    pub(crate) async fn check_tag_usages(
        &self,
        w: &dyn WorkerConnection,
        table: &ObjectPath,
        names: &[String],
        force: bool,
        confirm: bool,
    ) -> Result<Vec<Value>, ToolError> {
        let xref = capability_status(w, "xref.tag_usages") != Some(CapabilityStatus::Unsupported);
        let mut used: Vec<(String, Vec<String>)> = Vec::new();
        let mut unknown: Vec<String> = Vec::new();
        for name in names {
            if !xref {
                unknown.push(name.clone());
                continue;
            }
            let p = TagUsagesParams {
                table: table.clone(),
                name: name.clone(),
            };
            match rpc_call::<rpc::XrefTagUsages>(w, &p).await {
                Ok(r) if r.source == XrefSource::Unavailable => unknown.push(name.clone()),
                Ok(r) if !r.usages.is_empty() => {
                    used.push((
                        name.clone(),
                        r.usages.iter().map(|u| u.path.to_string()).collect(),
                    ));
                }
                Ok(_) => {}
                // The delete itself reports the missing tag.
                Err(e) if e.code == ErrorCode::NotFound => {}
                Err(e) if e.code == ErrorCode::UnsupportedOnVersion => unknown.push(name.clone()),
                Err(e) => return Err(e),
            }
        }
        if used.is_empty() && unknown.is_empty() {
            return Ok(Vec::new());
        }
        let report: Vec<Value> = used
            .iter()
            .map(
                |(n, u)| json!({"tag": n, "usages": u.iter().take(20).collect::<Vec<_>>(), "count": u.len()}),
            )
            .chain(
                unknown
                    .iter()
                    .map(|n| json!({"tag": n, "usages": Value::Null, "source": "unavailable"})),
            )
            .collect();
        if force && confirm {
            return Ok(report);
        }
        let mut parts: Vec<String> = used
            .iter()
            .take(10)
            .map(|(n, u)| {
                let shown: Vec<&str> = u.iter().take(5).map(String::as_str).collect();
                let more = if u.len() > shown.len() {
                    format!(" and {} more", u.len() - shown.len())
                } else {
                    String::new()
                };
                format!("`{n}` is used by {}{more}", shown.join(", "))
            })
            .collect();
        if used.len() > 10 {
            parts.push(format!("{} more referenced tag(s)", used.len() - 10));
        }
        if !unknown.is_empty() {
            let shown: Vec<&str> = unknown.iter().take(10).map(String::as_str).collect();
            parts.push(format!(
                "cross-references are unavailable for {}{}, so tia-mcp cannot prove {} unused",
                shown
                    .iter()
                    .map(|n| format!("`{n}`"))
                    .collect::<Vec<_>>()
                    .join(", "),
                if unknown.len() > shown.len() {
                    format!(" and {} more", unknown.len() - shown.len())
                } else {
                    String::new()
                },
                if unknown.len() == 1 { "it is" } else { "they are" }
            ));
        }
        Err(ToolError::new(
            ErrorCode::ConfirmationRequired,
            format!("nothing was deleted: {}", parts.join("; ")),
        )
        .with_hint(
            "remove the usages first, or repeat the call with force:true and confirm:true to delete anyway \
             (a snapshot is taken first, so tia_session(action=rollback) can undo it)",
        ))
    }

    /// `tia_session(action=status)` additions: original, working copy, retained snapshots.
    pub(crate) async fn status_extras(&self, data: &mut Value) {
        let st = self.work.lock().await;
        let path = data
            .pointer("/project/path")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let unsaved = data
            .pointer("/project/modified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let current = path.as_deref().map(path_key);
        let found = match &current {
            Some(k) => st.copies.get(k).map(|wc| (wc, false)).or_else(|| {
                st.copy_by_file(k)
                    .and_then(|o| st.copies.get(&o))
                    .map(|wc| (wc, true))
            }),
            None if st.copies.len() == 1 => st.copies.values().next().map(|wc| (wc, false)),
            None => None,
        };
        let snapshots: Vec<Value> = if current.is_some() && st.snapshot_project == current {
            st.snapshots
                .iter()
                .map(|s| json!({"snapshot_id": s.id, "label": s.label}))
                .collect()
        } else {
            Vec::new()
        };
        let Value::Object(m) = data else { return };
        match found {
            Some((wc, open)) => {
                m.insert(
                    "original_path".into(),
                    json!(wc.original_file.display().to_string()),
                );
                m.insert("working_copy".into(), wc.describe(open, open && unsaved));
            }
            None => {
                m.insert("original_path".into(), json!(path));
                m.insert("working_copy".into(), Value::Null);
            }
        }
        m.insert("snapshots".into(), json!(snapshots));
        // ADR-0020.
        m.insert("edit_strategy".into(), json!(self.cfg.edit_strategy.as_str()));
        if path.is_some() {
            m.insert("unsaved_changes".into(), json!(unsaved));
        }
        m.insert(
            "backups".into(),
            json!(crate::direct::backups_of(&st.backups, current.as_deref())),
        );
    }

    /// State changes after session actions (called without the work lock held).
    pub(crate) async fn after_session_action(&self, action: &str, out: &mut ToolOutput) {
        let mut st = self.work.lock().await;
        let path = out
            .data
            .pointer("/project/path")
            .and_then(Value::as_str)
            .map(path_key);
        match action {
            "open_project" => {
                if let Some(k) = &path
                    && let Some(wc) = st.copies.get(k)
                {
                    let hint = format!(
                        "this project has a working copy ({}): the next write continues there; \
                         tia_session(action=promote) or action=discard end it",
                        wc.file.display()
                    );
                    out.next_hints.push(hint);
                }
                st.reset_snapshots(path);
            }
            "create_project" | "retrieve_archive" => {
                if let Some(k) = &path {
                    st.own.insert(k.clone());
                }
                st.reset_snapshots(path);
            }
            "close_project" | "disconnect" => st.reset_snapshots(None),
            _ => {}
        }
        if matches!(
            action,
            "open_project"
                | "create_project"
                | "retrieve_archive"
                | "close_project"
                | "disconnect"
                | "launch"
                | "attach"
        ) {
            st.clear_touched();
        }
    }

    /// `tia_session(action=rollback)`.
    pub(crate) async fn rollback(&self, w: &dyn WorkerConnection, snapshot_id: Option<String>) -> ToolResult {
        let mut st = self.work.lock().await;
        let Some(project) = status_project(w).await? else {
            return Err(ToolError::new(ErrorCode::NoProjectOpen, "no project is open")
                .with_hint("open the working copy's original and repeat"));
        };
        let key = path_key(&project.path);
        if st.snapshot_project.as_deref() != Some(key.as_str()) || st.snapshots.is_empty() {
            return Err(ToolError::new(
                ErrorCode::NotFound,
                "there is no automatic snapshot of the open project",
            )
            .with_hint(
                "snapshots are taken before each write in this session; see tia_session(action=status)",
            ));
        }
        let id = snapshot_id.unwrap_or_else(|| st.snapshots.back().map(|s| s.id.clone()).unwrap_or_default());
        if !st.snapshots.iter().any(|s| s.id == id) {
            let known: Vec<&str> = st.snapshots.iter().map(|s| s.id.as_str()).collect();
            return Err(ToolError::new(
                ErrorCode::NotFound,
                format!(
                    "snapshot `{id}` is not one of the retained snapshots of the open project ({})",
                    known.join(", ")
                ),
            )
            .with_hint("older snapshots are pruned; see tia_session(action=status)"));
        }
        let r = rpc_call::<rpc::SnapshotRestore>(
            w,
            &SnapshotRestoreParams {
                snapshot_id: id.clone(),
                dry_run: false,
            },
        )
        .await?;
        Self::count_write(&mut st, Some(&key));
        Ok(
            ToolOutput::new(json!({"restored": true, "snapshot_id": id, "hash": r.hash}))
                .hint("the working copy now has the snapshot's state (unsaved): save, promote or discard it"),
        )
    }

    /// `tia_session(action=promote)`: diff only without `confirm`, else replace the original.
    pub(crate) async fn promote(&self, w: &dyn WorkerConnection, confirm: bool) -> ToolResult {
        let mut st = self.work.lock().await;
        let current = status_project(w).await?;
        let key = st.find_copy(current.as_ref())?;
        let wc = st.copies[&key].clone();
        let original_dir = wc.original_dir();
        let dir_name = original_dir
            .file_name()
            .map_or_else(|| "project".to_owned(), |s| s.to_string_lossy().into_owned());
        let parent = original_dir.parent().map(Path::to_path_buf).unwrap_or_default();
        let backup = unique_dir(&parent, &format!("{dir_name}-backup-{}", timestamp()));
        // The original folder and its backup must both lie inside the allowed roots.
        for p in [&original_dir, &backup] {
            self.roots_guard.check(p).map_err(|d| {
                self.path_refused(ToolError::from(d).with_hint(
                    "promote writes the project folder and a backup next to it: both must be inside an \
                     allowed root (a project folder that is itself an allowed root cannot be promoted)",
                ))
            })?;
        }
        switch_to(w, current.as_ref(), &wc.file).await?;
        let now = inventory(w, &self.cfg.export_dir).await;
        if let Some(mut e) = now.timeout {
            e.message = format!(
                "promote stopped before any change (inventory incomplete): {}",
                e.message
            );
            return Err(e);
        }
        let summary = diff(&wc.baseline, &now);
        let mut data = json!({
            "original": wc.original_file.display().to_string(),
            "working_copy": wc.file.display().to_string(),
            "diff": summary,
        });
        if !confirm {
            data["promoted"] = json!(false);
            return Ok(ToolOutput::new(data).hint(format!(
                "repeat with confirm:true to replace the original by the working copy (the original folder is \
                 kept as {})",
                backup.display()
            )));
        }
        rpc_call::<rpc::SessionSave>(w, &SaveParams { dry_run: false }).await?;
        close(w).await?;
        if let Err(e) = std::fs::rename(&original_dir, &backup) {
            reopen(w, &wc.file).await;
            return Err(io_error(
                "moving the original project folder to its backup failed (nothing changed)",
                &e,
            ));
        }
        if std::fs::rename(&wc.dir, &original_dir).is_err() {
            // Another volume or a lock: copy instead.
            if let Err(e) = copy_dir(&wc.dir, &original_dir) {
                let _ = std::fs::remove_dir_all(&original_dir);
                let restored = std::fs::rename(&backup, &original_dir).is_ok();
                reopen(w, &wc.file).await;
                let mut err = io_error("putting the working copy in place of the original failed", &e);
                err.message.push_str(if restored {
                    " (the original was put back; nothing changed)"
                } else {
                    " (the original could not be put back: it is in the backup folder)"
                });
                return Err(err);
            }
            if let Err(e) = std::fs::remove_dir_all(&wc.dir) {
                tracing::warn!(
                    "removing the promoted working copy {} failed: {e}",
                    wc.dir.display()
                );
            }
        }
        st.copies.remove(&key);
        st.reset_snapshots(None);
        if let Err(mut e) = open(w, &wc.original_file).await {
            e.message = format!(
                "the original was replaced by the working copy (backup: {}) but reopening it failed: {}",
                backup.display(),
                e.message
            );
            return Err(e);
        }
        st.reset_snapshots(Some(path_key(&wc.original_file.to_string_lossy())));
        data["promoted"] = json!(true);
        data["backup"] = json!(backup.display().to_string());
        Ok(ToolOutput::new(data).hint(
            "the original now has the changes and is open again; the backup folder is never deleted automatically",
        ))
    }

    /// `tia_session(action=discard)`.
    pub(crate) async fn discard(&self, w: &dyn WorkerConnection) -> ToolResult {
        let mut st = self.work.lock().await;
        let current = status_project(w).await?;
        let key = st.find_copy(current.as_ref())?;
        let wc = st.copies[&key].clone();
        let wc_key = path_key(&wc.file.to_string_lossy());
        st.clear_touched();
        let mut nothing_open = current.is_none();
        if current.as_ref().is_some_and(|p| path_key(&p.path) == wc_key) {
            close(w).await?;
            nothing_open = true;
        }
        let mut out = ToolOutput::new(json!({
            "discarded": wc.dir.display().to_string(),
            "original": wc.original_file.display().to_string(),
        }));
        if self.in_work_dir(&wc.dir.to_string_lossy()) {
            if let Err(e) = std::fs::remove_dir_all(&wc.dir) {
                out = out.warn(
                    "WORKING_COPY_NOT_DELETED",
                    format!(
                        "the working copy folder {} could not be deleted: {e}",
                        wc.dir.display()
                    ),
                );
            }
        } else {
            out = out.warn(
                "WORKING_COPY_NOT_DELETED",
                format!("{} is outside the work dir and was not deleted", wc.dir.display()),
            );
        }
        st.copies.remove(&key);
        st.reset_snapshots(None);
        if nothing_open {
            open(w, &wc.original_file).await?;
        }
        st.reset_snapshots(Some(path_key(&wc.original_file.to_string_lossy())));
        if let Value::Object(m) = &mut out.data {
            m.insert("reopened".into(), json!(nothing_open));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_dir_skips_transient_top_level_folders_and_refuses_existing_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("P");
        std::fs::create_dir_all(src.join("TMP")).unwrap();
        std::fs::create_dir_all(src.join("sub").join("Logs")).unwrap();
        std::fs::write(src.join("P.ap21"), b"x").unwrap();
        std::fs::write(src.join("TMP").join("t"), b"t").unwrap();
        std::fs::write(src.join("sub").join("Logs").join("l"), b"l").unwrap();
        let dst = tmp.path().join("C");
        copy_dir(&src, &dst).unwrap();
        assert_eq!(std::fs::read(dst.join("P.ap21")).unwrap(), b"x");
        assert!(!dst.join("TMP").exists(), "top-level TMP is transient");
        assert!(
            dst.join("sub").join("Logs").join("l").is_file(),
            "only top-level folders are skipped"
        );
        assert!(copy_dir(&src, &dst).is_err());
    }

    #[test]
    fn keys_timestamps_and_unique_dirs() {
        let ts = timestamp();
        assert_eq!(ts.len(), 15, "{ts}");
        assert_eq!(&ts[8..9], "-");
        let tmp = tempfile::tempdir().unwrap();
        let a = unique_dir(tmp.path(), "x");
        std::fs::create_dir_all(&a).unwrap();
        let b = unique_dir(tmp.path(), "x");
        assert!(b.ends_with("x-2"));
        assert!(is_inside(&a.join("f").to_string_lossy(), tmp.path()));
        assert!(!is_inside(&tmp.path().to_string_lossy(), tmp.path()));
        assert!(!is_inside(&format!("{}x", tmp.path().display()), tmp.path()));
        if cfg!(windows) {
            assert_eq!(path_key(r"C:/A/B.ap21"), path_key(r"c:\a\b.AP21"));
        }
    }

    fn fp(meta: &str, content: Option<&str>) -> Fingerprint {
        Fingerprint {
            meta: meta.into(),
            content: content.map(str::to_owned),
        }
    }

    #[test]
    fn diff_reports_added_removed_changed_and_unverified() {
        let mut base = Inventory::default();
        base.blocks.insert("P/A".into(), fp("FB 1 SCL", Some("h1")));
        base.blocks.insert("P/B".into(), fp("FC 2 SCL", Some("h2")));
        base.blocks.insert("P/C".into(), fp("FC 3 SCL", None));
        base.tags.insert("T/x".into(), "1".into());
        base.tables.insert("T".into());
        let mut now = base.clone();
        now.blocks.insert("P/A".into(), fp("FB 1 SCL", Some("h9")));
        now.blocks.remove("P/B");
        now.blocks.insert("P/D".into(), fp("FC 4 LAD", Some("h4")));
        now.tags.insert("T/y".into(), "2".into());
        let d = diff(&base, &now);
        assert_eq!(d["blocks"]["added"], json!(["P/D"]));
        assert_eq!(d["blocks"]["removed"], json!(["P/B"]));
        assert_eq!(d["blocks"]["changed"], json!(["P/A"]));
        assert_eq!(d["blocks"]["unverified"], 1);
        assert_eq!(d["tags"]["added"], json!(["T/y"]));
        assert_eq!(d["changes"], 4);
        assert_eq!(d["complete"], false, "unverified content is reported: {d}");
        let same = diff(&base, &base);
        assert_eq!(same["changes"], 0);
    }
}
