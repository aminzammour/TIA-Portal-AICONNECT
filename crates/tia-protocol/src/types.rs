//! Typed params / results of every worker method (`docs/worker-protocol.md` §3, §5, §6).
//!
//! Params structs use `deny_unknown_fields`; result structs tolerate unknown fields so that a newer
//! worker can add data without breaking an older supervisor.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::capability::Capability;
use crate::envelope::Severity;
use crate::error_code::ErrorCode;
use crate::path::ObjectPath;

/// Worker protocol version implemented by this crate.
pub const PROTOCOL_VERSION: u32 = 1;

// ---------------------------------------------------------------------------------------------
// Shared

/// Empty params (`{}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmptyParams {}

/// Empty result (`{}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmptyResult {}

/// Result of write methods that only report whether something changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChangedResult {
    pub changed: bool,
}

/// Reference to a file written into the session export folder (§5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExportRef {
    /// First 16 hex chars of the sha256 + `-` + counter.
    pub export_id: String,
    /// Absolute path inside the session export folder.
    pub path: String,
    pub bytes: u64,
    /// Lowercase hex sha256 of the file.
    pub sha256: String,
    /// e.g. `application/xml`, `text/x-scl`, `application/zip`.
    pub media_type: String,
}

impl ExportRef {
    /// Build the `export_id` from a hex sha256 and a per-session counter.
    pub fn make_export_id(sha256_hex: &str, counter: u64) -> String {
        let prefix: String = sha256_hex.chars().take(16).collect();
        format!("{prefix}-{counter}")
    }
}

// ---------------------------------------------------------------------------------------------
// worker.*

/// `worker.hello` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HelloParams {
    pub protocol_version: u32,
    /// `tia-mcp/<semver>`.
    pub client: String,
}

/// `worker.hello` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HelloResult {
    pub protocol_version: u32,
    /// `Worker.V21`, `tia-fake-worker`, ...
    pub worker: String,
    pub worker_version: String,
    /// `V21`, `V19`, ...
    pub tia_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tia_build: Option<String>,
    pub pid: u32,
    pub capabilities: BTreeMap<String, Capability>,
    /// Optional protocol features beyond the method table, e.g. `ui_probe` (`$/probe_ui`, AC-021).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

// ---------------------------------------------------------------------------------------------
// session.*

/// Per-session timeout overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionTimeouts {
    pub default_ms: u64,
    pub long_ms: u64,
}

/// `session.configure` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigureParams {
    /// Absolute filesystem path of the per-session export folder.
    pub export_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeouts: Option<SessionTimeouts>,
    /// ADR-0020 (edit strategy `direct`): wrap every transactional write method in an Openness
    /// `ExclusiveAccess` + `Transaction` (one undo step in TIA Portal per call, rolled back when the
    /// call fails). Absent or false: no transactions (strategy `copy`, older servers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transactions: Option<bool>,
}

/// How the worker is connected to TIA Portal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    Launched,
    Attached,
    None,
}

/// How `session.disconnect` / `worker.shutdown` ended the connection to TIA Portal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DisconnectClose {
    /// Launched by this worker: project closed without saving, TiaPortal disposed, and the process
    /// exited within the grace period.
    Clean,
    /// Launched by this worker WITH UI: Dispose does not end a UI instance on V21, so the worker asked
    /// its main window to close (project already closed without saving) and the process exited.
    WindowClosed,
    /// Launched by this worker but still running after the grace period: the worker terminated
    /// exactly that pid (and its own Siemens.Automation.Portal children). A defect to report.
    Forced,
    /// Launched by this worker, still running, and terminating it failed (an orphan is left).
    Failed,
    /// Attached (not launched by this worker): only detached; the instance keeps running.
    Detached,
    /// The TIA Portal process had already exited before the disconnect.
    Exited,
    /// `worker.shutdown` with `keep_unsaved`: launched by this worker WITH user interface, but its
    /// open project has unsaved changes, so it was left running (project open, no longer tied to the
    /// worker's lifetime) for the user to save. ADR-0027. Never for a headless instance: it does not
    /// outlive its worker (see [`DisconnectResult::unsaved_lost`]).
    KeptOpen,
}

/// `worker.shutdown` params. `{}` keeps the old meaning (a launched TIA Portal is closed without
/// saving). A worker that lists [`FEATURE_SHUTDOWN_KEEP_UNSAVED`] in `worker.hello.features`
/// accepts `keep_unsaved` (ADR-0027).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShutdownParams {
    /// A TIA Portal launched by this worker with user interface whose project has unsaved changes is
    /// left running (`closed: "kept_open"`) instead of being closed without saving; a headless one is
    /// closed and reported with `unsaved_lost`. Attached instances are always
    /// only detached; a launched one without unsaved changes is closed as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_unsaved: bool,
    /// A TIA Portal launched by this worker WITH user interface is always left running (`closed:
    /// "kept_open"`), with or without unsaved changes and with or without an open project: the person may be
    /// working in it (ADR-0027 amendment 2026-12-10). `unsaved_changes` in the answer says whether it had
    /// unsaved changes. Headless instances are not affected (see `keep_unsaved`). Needs
    /// [`FEATURE_SHUTDOWN_KEEP_UI`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_ui: bool,
}

/// `worker.hello.features` entry: `worker.shutdown` accepts [`ShutdownParams::keep_unsaved`].
pub const FEATURE_SHUTDOWN_KEEP_UNSAVED: &str = "shutdown_keep_unsaved";
/// `worker.hello.features` entry: `worker.shutdown` accepts [`ShutdownParams::keep_ui`].
pub const FEATURE_SHUTDOWN_KEEP_UI: &str = "shutdown_keep_ui";

/// Result of `session.close_project` (`{}` from an older worker, and when the project was closed by this call).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloseProjectResult {
    /// `true`: there was nothing to close, the project had already been closed in TIA Portal (not through tia-mcp);
    /// the session no longer tracks it (ADR-0019 amendment 2026-12-14).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already_closed: bool,
    /// What happened, for the person / agent (`already closed in TIA Portal`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Result of `session.disconnect`. An older worker answers `{}` (both fields absent); both are
/// absent too when there was no connection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DisconnectResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<DisconnectClose>,
    /// Pid of the TIA Portal process the worker was connected to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tia_pid: Option<u32>,
    /// `worker.shutdown` with `keep_unsaved`: the TIA Portal launched WITHOUT user interface had
    /// unsaved changes; it cannot stay open after its worker (T3 V21, ADR-0027), so it was closed
    /// and the unsaved changes are lost.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsaved_lost: bool,
    /// `closed: "kept_open"`: the project of the instance left running had unsaved changes
    /// (`Project.IsModified`; unreadable counts as changed). ADR-0027 amendment 2026-12-10.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsaved_changes: bool,
    /// `Project.IsModified` could not be read (e.g. the project object was disposed because the person or
    /// another client closed it): whether there were unsaved changes is unknown. The worker still acts as if
    /// there were (conservative), `unsaved_changes` stays false and `unsaved_lost` is then only possible.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsaved_unknown: bool,
}

/// Currently open project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectInfo {
    pub name: String,
    pub path: String,
    pub modified: bool,
    /// Culture of the project editing language (`en-US`), when the worker could read it (ADR-0030: default
    /// language of texts given inline to SD writes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editing_culture: Option<String>,
}

/// Result of `session.status` and the session-changing methods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionStatus {
    pub connected: bool,
    pub mode: SessionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tia_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectInfo>,
    /// Write transactions of this worker (ADR-0020); absent when the worker does not report them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transactions: Option<TransactionStats>,
    /// The session is degraded: a non-recoverable Openness failure, a call that failed inside TIA Portal, or the
    /// TIA Portal of the session is gone (ADR-0019 amendment 2026-12-14). Absent when not degraded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded: Option<bool>,
    /// Why the session is degraded (bounded text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded_reason: Option<String>,
    /// `true`: the TIA Portal process of the session has exited (closed by the person or crashed); the session
    /// is gone, `session.launch` / `session.attach` connect again without `session.disconnect`. `false`: the
    /// connection was lost but the process still runs. Absent while the connection is alive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tia_exited: Option<bool>,
    /// Path of the project that was closed in TIA Portal (not through tia-mcp) since the last open / close of
    /// this session; the session has no project open (ADR-0019 amendment 2026-12-14).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_closed_in_tia: Option<String>,
}

/// How a write call used its transaction (ADR-0020).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransactionOutcome {
    /// The call succeeded and its changes were committed as one undo step.
    Committed,
    /// The call failed; the transaction rolled its changes back.
    RolledBack,
    /// The call succeeded but the transaction could not be committed (an Openness exception inside
    /// the call was caught and handled); it was rolled back and the call ran again without one.
    RetriedWithoutTransaction,
    /// The method is not allowed inside a transaction (compile, save, CAx import, ...) and ran
    /// without one.
    NotTransactional,
}

/// One write call and its transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TransactionRecord {
    pub method: String,
    /// Undo description given to TIA Portal (`tia-mcp: <method> <target>`).
    pub label: String,
    pub outcome: TransactionOutcome,
}

/// `session.status.transactions`: counters since the worker started.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TransactionStats {
    pub enabled: bool,
    pub committed: u64,
    pub rolled_back: u64,
    pub retried_without_transaction: u64,
    pub not_transactional: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<TransactionRecord>,
}

/// UI mode of a running TIA Portal process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProcessMode {
    Ui,
    Headless,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunningProcess {
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    pub mode: ProcessMode,
}

/// `session.list_running` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListRunningResult {
    pub processes: Vec<RunningProcess>,
}

/// `session.launch` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LaunchParams {
    pub ui: bool,
}

/// `session.attach` params.
///
/// With `pid` the worker attaches to exactly that process (NOT_FOUND if it is not running); without it,
/// it tries the running processes in turn, those with an open project first. Each attempt is bounded by
/// `timeout_s` (default 60 s); an Openness security refusal stops the search at
/// once (AWAITING_USER_APPROVAL).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachParams {
    /// Process id (see `session.list_running`); omitted = choose automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Seconds to wait for one attach attempt (1..=600, default 60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u32>,
}

/// Default per-process attach timeout in seconds.
pub const ATTACH_DEFAULT_TIMEOUT_S: u32 = 60;
/// Largest accepted `timeout_s` of `session.attach`.
pub const ATTACH_MAX_TIMEOUT_S: u32 = 600;

/// `session.open_project` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenProjectParams {
    /// Filesystem path of the project file.
    pub path: String,
}

/// `session.create_project` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateProjectParams {
    pub dir: String,
    pub name: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// `session.retrieve_archive` params (§6.1): retrieve a `.zapNN` project archive into a new
/// directory and open the retrieved project. The archive itself is never modified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RetrieveArchiveParams {
    /// Filesystem path of the `.zapNN` archive.
    pub archive: String,
    /// Target directory: must not exist or be empty.
    pub target_dir: String,
    /// Retrieve an archive of an older TIA version with upgrade (`Projects.RetrieveWithUpgrade`).
    #[serde(default)]
    pub upgrade: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// `session.retrieve_archive` result: the session status (project open afterwards) plus the
/// archive provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RetrieveArchiveResult {
    #[serde(flatten)]
    pub status: SessionStatus,
    /// Archive path as requested.
    pub retrieved_from: String,
    pub upgraded: bool,
    /// TIA version of the archive parsed from its `.zapNN` extension (`V19`, `V21`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_version: Option<String>,
}

/// TIA major version encoded by a project archive extension `.zap<NN>` (case-insensitive), e.g.
/// `C:/a/P.zap19` -> `Some(19)`. `None` if the file name has no such extension.
pub fn archive_major_version(path: &str) -> Option<u32> {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ext = file.rsplit_once('.')?.1;
    if ext.len() < 4 || ext.len() > 6 || !ext[..3].eq_ignore_ascii_case("zap") {
        return None;
    }
    let digits = &ext[3..];
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// `session.save` params.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveParams {
    #[serde(default)]
    pub dry_run: bool,
}

// ---------------------------------------------------------------------------------------------
// project.*

/// `project.tree` params.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TreeParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<ObjectPath>,
    /// Default 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl TreeParams {
    pub const DEFAULT_DEPTH: u32 = 2;

    pub fn effective_depth(&self) -> u32 {
        self.depth.unwrap_or(Self::DEFAULT_DEPTH)
    }
}

/// Closed node kind vocabulary (`docs/worker-protocol.md` §4): the only values a worker may put in
/// `project.tree` `kind`, `object.list_children` `type` and `object.describe` `type`. Stable strings
/// owned by tia-mcp, never runtime .NET type names; anything else is `Object`.
pub const NODE_KINDS: &[&str] = &[
    "Project",
    "DevicesFolder",
    "Device",
    "DeviceItem",
    "PlcSoftware",
    "PlcBlockSystemGroup",
    "PlcBlockUserGroup",
    "OB",
    "FB",
    "FC",
    "GlobalDB",
    "InstanceDB",
    "ArrayDB",
    "PlcTagTableSystemGroup",
    "PlcTagTableUserGroup",
    "PlcTagTable",
    "PlcTag",
    "PlcTypeSystemGroup",
    "PlcTypeUserGroup",
    "PlcType",
    "ExternalSourceGroup",
    "ExternalSource",
    "TechnologyObject",
    "Subnet",
    "IoSystem",
    "Object",
];

/// True if `kind` belongs to [`NODE_KINDS`].
pub fn is_node_kind(kind: &str) -> bool {
    NODE_KINDS.contains(&kind)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TreeNode {
    pub path: ObjectPath,
    /// Openness object kind, e.g. `Device`, `PlcBlockGroup`, `PlcTagTable`.
    pub kind: String,
    pub name: String,
    pub has_children: bool,
}

/// `project.tree` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TreeResult {
    pub nodes: Vec<TreeNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceInfo {
    pub path: ObjectPath,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_number: Option<String>,
}

/// `project.list_devices` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListDevicesResult {
    pub devices: Vec<DeviceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlcSoftwareInfo {
    pub name: String,
    pub device_path: ObjectPath,
}

/// `project.list_plc_software` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListPlcSoftwareResult {
    pub plcs: Vec<PlcSoftwareInfo>,
}

/// `project.hash` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectHashResult {
    pub hash: String,
}

// ---------------------------------------------------------------------------------------------
// blocks.*

/// `blocks.list` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BlocksListParams {
    /// PLC software name.
    pub plc: String,
    /// Full path of a block group to restrict the listing to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ObjectPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Block kind; serialized exactly as in the protocol doc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum BlockKind {
    #[serde(rename = "OB")]
    Ob,
    #[serde(rename = "FB")]
    Fb,
    #[serde(rename = "FC")]
    Fc,
    GlobalDB,
    InstanceDB,
    ArrayDB,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlockInfo {
    pub path: ObjectPath,
    pub name: String,
    pub kind: BlockKind,
    pub number: u32,
    /// Programming language as reported by Openness, e.g. `SCL`, `LAD`, `DB`.
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consistent: Option<bool>,
    /// Opaque change token of the block (real worker: `PlcBlock.ModifiedDate`, UTC ISO 8601); the
    /// export cache (ADR-0021) re-exports a block when it differs. Absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    /// Instance DBs: the FB (or system FB, e.g. `TON`) they are the instance of (real worker:
    /// `InstanceDB.InstanceOfName`); absent for other blocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_of: Option<String>,
}

/// `blocks.list` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlocksListResult {
    pub blocks: Vec<BlockInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Export format of `blocks.export`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Xml,
    SclSource,
    SimaticSd,
}

impl ExportFormat {
    /// Capability key that must be `supported` for this format.
    pub const fn capability_key(self) -> &'static str {
        match self {
            ExportFormat::Xml => "block.export.xml",
            ExportFormat::SclSource => "block.export.scl_source",
            ExportFormat::SimaticSd => "block.export.simatic_sd",
        }
    }
}

/// `blocks.export` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BlockExportParams {
    pub path: ObjectPath,
    pub format: ExportFormat,
}

/// Blocks of one `blocks.export_many` call at most.
pub const EXPORT_MANY_MAX_ITEMS: usize = 200;

/// One block of `blocks.export_many`: the formats are tried in order, the first that works wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportManyItem {
    pub path: ObjectPath,
    /// 1..=3 formats.
    pub formats: Vec<ExportFormat>,
}

/// `blocks.export_many` params (1..=[`EXPORT_MANY_MAX_ITEMS`] items).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportManyParams {
    pub items: Vec<ExportManyItem>,
}

/// Error of one item of a batch call (the call itself succeeded).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ItemError {
    /// TIA error code (`NOT_FOUND`, `OPENNESS_EXCEPTION`, `UNSUPPORTED_BY_API`, ...).
    pub code: String,
    pub message: String,
}

/// Result of one block of `blocks.export_many`: `export` + `format` on success, else `error` (of
/// the last format tried) and, when known, `consistent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExportManyResultItem {
    pub path: ObjectPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ExportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<ExportRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ItemError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consistent: Option<bool>,
    /// Change token read right before the export (as `BlockInfo::modified`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    pub elapsed_ms: u64,
}

/// `blocks.export_many` result (one item per requested block, same order).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExportManyResult {
    pub items: Vec<ExportManyResultItem>,
    pub elapsed_ms: u64,
}

/// Params of methods that take only a target path (`blocks.get_interface`, `object.describe`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathParams {
    pub path: ObjectPath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InterfaceMember {
    pub name: String,
    pub datatype: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retain: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InterfaceSection {
    /// `Input`, `Output`, `InOut`, `Static`, `Temp`, `Constant`, `Return`, ...
    pub name: String,
    pub members: Vec<InterfaceMember>,
}

/// `blocks.get_interface` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlockInterface {
    pub sections: Vec<InterfaceSection>,
}

// ---------------------------------------------------------------------------------------------
// tags.* / udt.*

/// Params of methods that take only a PLC software name (`tags.list_tables`, `udt.list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlcParams {
    pub plc: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagTableInfo {
    pub path: ObjectPath,
    pub name: String,
    pub tag_count: u32,
    /// Opaque change token (real worker: `PlcTagTable.ModifiedTimeStamp`, UTC ISO 8601). Absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
}

/// `tags.list_tables` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListTablesResult {
    pub tables: Vec<TagTableInfo>,
}

/// `tags.list_tags` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListTagsParams {
    /// Path of the tag table.
    pub table: ObjectPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagInfo {
    pub name: String,
    pub datatype: String,
    /// Logical address, e.g. `%I0.0`.
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Retentive; only reported when set through `tags.set_tag` or known to the worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retain: Option<bool>,
    /// Accessible from HMI / OPC UA / Web API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessible: Option<bool>,
    /// Visible in HMI engineering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    /// Writable from HMI / OPC UA / Web API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writable: Option<bool>,
    /// Comment per culture (`en-US` → text) for every project language with a text item. Reported by
    /// `tags.set_tag` / `tags.set_tags_bulk` (the read-back of multilingual comments); absent elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comments: Option<BTreeMap<String, String>>,
}

impl TagInfo {
    /// A tag with only the mandatory fields set.
    pub fn new(name: impl Into<String>, datatype: impl Into<String>, address: impl Into<String>) -> Self {
        TagInfo {
            name: name.into(),
            datatype: datatype.into(),
            address: address.into(),
            comment: None,
            retain: None,
            accessible: None,
            visible: None,
            writable: None,
            comments: None,
        }
    }
}

/// `tags.list_tags` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListTagsResult {
    pub tags: Vec<TagInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// `tags.create_tag` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateTagParams {
    pub table: ObjectPath,
    pub name: String,
    pub datatype: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

/// `tags.create_tag` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreateTagResult {
    pub changed: bool,
    pub tag: TagInfo,
}

/// `tags.delete_tag` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteTagParams {
    pub table: ObjectPath,
    pub name: String,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UdtInfo {
    pub path: ObjectPath,
    pub name: String,
    /// Opaque change token (real worker: `PlcType.ModifiedDate`, UTC ISO 8601). Absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
}

/// `udt.list` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UdtListResult {
    pub udts: Vec<UdtInfo>,
}

// ---------------------------------------------------------------------------------------------
// plc.compile

/// `plc.compile` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompileParams {
    /// PLC software or block path.
    pub path: ObjectPath,
    #[serde(default)]
    pub dry_run: bool,
    /// Most messages listed (1..=1000, default 1000); every message is still counted (`listing`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_messages: Option<u32>,
    /// Messages listed (`error`, `warning` = errors and warnings, `all`, default); the others are counted only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<crate::compile::CompileSeverityFilter>,
}

impl CompileParams {
    /// Default listing (every severity, up to [`crate::MAX_COMPILE_MESSAGES`]).
    pub fn new(path: ObjectPath, dry_run: bool) -> Self {
        Self {
            path,
            dry_run,
            max_messages: None,
            severity: None,
        }
    }
}

/// Overall compile state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CompileState {
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CompileMessage {
    /// Object the message refers to (raw string: TIA may report non-addressable locations).
    pub path: String,
    pub severity: Severity,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// `plc.compile` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CompileResult {
    pub state: CompileState,
    /// TIA's error count of the result.
    pub errors: u32,
    /// TIA's warning count of the result.
    pub warnings: u32,
    /// Bounded list (see `listing`).
    pub messages: Vec<CompileMessage>,
    /// How complete `messages` is: per-severity totals and listed counts, the explicit truncation signal.
    /// Absent from workers older than 2026-12-15 and from results built from source-generation errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing: Option<crate::compile::CompileListing>,
}

// ---------------------------------------------------------------------------------------------
// snapshot.*

/// `snapshot.create` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotCreateParams {
    pub label: String,
    #[serde(default)]
    pub dry_run: bool,
    /// ADR-0020 backups: skip the content hash (`hash` is then empty and `snapshot.restore` of this
    /// snapshot does not compare hashes). The hash walks the whole project; a backup does not need it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_hash: bool,
}

/// `snapshot.create` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SnapshotCreateResult {
    pub snapshot_id: String,
    pub hash: String,
}

/// `snapshot.restore` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotRestoreParams {
    pub snapshot_id: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// `snapshot.restore` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SnapshotRestoreResult {
    pub hash: String,
}

/// One entry of `snapshot.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SnapshotInfo {
    pub snapshot_id: String,
    pub label: String,
    /// `project.hash` at creation time.
    pub hash: String,
    /// UTC creation time, RFC 3339 (`2026-12-08T10:00:00Z`).
    pub created_at: String,
}

/// `snapshot.list` result (sorted by `snapshot_id` creation order).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SnapshotListResult {
    pub snapshots: Vec<SnapshotInfo>,
}

// ---------------------------------------------------------------------------------------------
// M2 writes (`docs/worker-protocol.md` §6.1)

/// Params of destructive methods that take only a target path (`blocks.delete`, `udt.delete`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeletePathParams {
    pub path: ObjectPath,
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of write methods that report the (new) path of one object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PathChangedResult {
    pub changed: bool,
    pub path: ObjectPath,
}

/// `tags.create_table` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateTableParams {
    /// PLC software name.
    pub plc: String,
    pub name: String,
    /// Tag table group path (`<plc>/PLC tags/...`); the system group when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ObjectPath>,
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `tags.create_table` / `tags.rename_table`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TableChangedResult {
    pub changed: bool,
    /// Path of the (new) tag table.
    pub table: ObjectPath,
}

/// `tags.rename_table` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameTableParams {
    pub table: ObjectPath,
    pub new_name: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// `tags.delete_table` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteTableParams {
    pub table: ObjectPath,
    #[serde(default)]
    pub dry_run: bool,
}

/// `tags.set_tag` params: only the given fields change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetTagParams {
    pub table: ObjectPath,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datatype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retain: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writable: Option<bool>,
    /// Comment texts per culture (`de-DE` → text) of project languages; `comment` is the editing
    /// language. A culture without a text item in the tag's comment ⇒ `VALIDATION_FAILED`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comments: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub dry_run: bool,
}

/// One tag of `tags.set_tags_bulk`: only the given fields change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TagUpdate {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datatype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comments: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writable: Option<bool>,
}

/// `tags.set_tags_bulk` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetTagsBulkParams {
    pub table: ObjectPath,
    pub tags: Vec<TagUpdate>,
    #[serde(default)]
    pub dry_run: bool,
}

/// `tags.set_tags_bulk` result. All-or-nothing: when `errors` is not empty nothing was changed
/// (`changed:false`, `tags:[]`); otherwise `tags` holds every tag after the change (request order).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetTagsBulkResult {
    pub changed: bool,
    pub tags: Vec<TagInfo>,
    pub errors: Vec<BulkItemError>,
}

/// `tags.import_table` params: one SimaticML tag table document (`Document/SW.Tags.PlcTagTable`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportTableParams {
    /// PLC software name.
    pub plc: String,
    /// Tag table group path (`<plc>/PLC tags/...`); the system group when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ObjectPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Replace a tag table of the same name (`ImportOptions.Override`).
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// `tags.import_table` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImportTableResult {
    pub changed: bool,
    /// Paths of the imported tag tables.
    pub tables: Vec<ObjectPath>,
}

/// Result of `tags.set_tag` / `tags.rename_tag`: the tag after the change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagChangedResult {
    pub changed: bool,
    pub tag: TagInfo,
}

/// `tags.rename_tag` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameTagParams {
    pub table: ObjectPath,
    pub name: String,
    pub new_name: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// One tag of `tags.create_tags_bulk`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewTag {
    pub name: String,
    pub datatype: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Comment texts of other project languages (culture → text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comments: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writable: Option<bool>,
}

/// `tags.create_tags_bulk` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateTagsBulkParams {
    pub table: ObjectPath,
    pub tags: Vec<NewTag>,
    #[serde(default)]
    pub dry_run: bool,
}

/// Why one tag of a bulk request was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BulkItemError {
    pub name: String,
    pub code: ErrorCode,
    pub message: String,
}

/// `tags.create_tags_bulk` result. All-or-nothing: when `errors` is not empty nothing was created
/// (`changed:false`, `created:[]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreateTagsBulkResult {
    pub changed: bool,
    pub created: Vec<String>,
    pub errors: Vec<BulkItemError>,
}

/// `tags.delete_tags_bulk` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteTagsBulkParams {
    pub table: ObjectPath,
    pub names: Vec<String>,
    #[serde(default)]
    pub dry_run: bool,
}

/// `tags.delete_tags_bulk` result (all-or-nothing: a missing name fails the whole call).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteTagsBulkResult {
    pub changed: bool,
    pub deleted: Vec<String>,
}

/// Params of read methods that take only a tag table path (`tags.list_constants`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TableParams {
    pub table: ObjectPath,
}

/// A user constant of a tag table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConstantInfo {
    pub name: String,
    pub datatype: String,
    /// Value as literal text.
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// `tags.list_constants` result (sorted by name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListConstantsResult {
    pub constants: Vec<ConstantInfo>,
}

/// `tags.create_constant` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateConstantParams {
    pub table: ObjectPath,
    pub name: String,
    pub datatype: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

/// `tags.delete_constant` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteConstantParams {
    pub table: ObjectPath,
    pub name: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// `xref.tag_usages` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TagUsagesParams {
    pub table: ObjectPath,
    pub name: String,
}

/// Where cross-reference data came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum XrefSource {
    /// Openness cross-references.
    OpennessXref,
    /// Cross-references are not available: the usage list is empty and says nothing.
    Unavailable,
}

/// One usage of a tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagUsage {
    /// Object that uses the tag (block path).
    pub path: ObjectPath,
    /// Location inside the object as reported by TIA (e.g. network / line), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

/// `xref.tag_usages` result (usages sorted by path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagUsagesResult {
    pub usages: Vec<TagUsage>,
    pub source: XrefSource,
}

/// `blocks.create_from_source` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateFromSourceParams {
    /// PLC software name.
    pub plc: String,
    /// Block group path for generated blocks (types always go to `PLC data types`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ObjectPath>,
    /// External source file name, e.g. `T_FC_Add.scl`.
    pub file_name: String,
    pub source_text: String,
    /// Replace existing blocks / types of the same name.
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// `blocks.create_from_source` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreateFromSourceResult {
    pub changed: bool,
    /// Paths of the generated blocks and types, sorted.
    pub generated: Vec<ObjectPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compile: Option<CompileResult>,
}

/// `blocks.import_xml` params: exactly one of `export_id` / `path`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportXmlParams {
    pub plc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ObjectPath>,
    /// Id of an earlier export of this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_id: Option<String>,
    /// Absolute path of an XML file inside the session export folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// `blocks.import_xml` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImportXmlResult {
    pub changed: bool,
    pub imported: Vec<ObjectPath>,
}

/// `blocks.import_sd` params: one SIMATIC SD document (`.s7dcl` text, optional `.s7res` text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportSdParams {
    pub plc: String,
    /// Block group path (the `Program blocks` system group if absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ObjectPath>,
    /// Block name; must equal the name in the document header. Also the file name
    /// (`<name>.s7dcl`, Openness `fileNameWithoutExtension`).
    pub name: String,
    /// `.s7dcl` text (block pragma, `ORGANIZATION_BLOCK|FUNCTION_BLOCK|FUNCTION "Name"`, ...).
    pub document: String,
    /// `.s7res` text (multilingual texts), written next to the document when given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<String>,
    /// Replace an existing block of the same name (`ImportDocumentOptions.Override`).
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// `blocks.import_sd` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImportSdResult {
    pub changed: bool,
    /// Paths of the imported blocks, sorted.
    pub imported: Vec<ObjectPath>,
    /// Compile result of the imported blocks (absent for dry runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compile: Option<CompileResult>,
    /// Messages of the Openness import result (TIA's text, bounded), when there are any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
}

/// `blocks.rename` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameBlockParams {
    pub path: ObjectPath,
    pub new_name: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// Export format of `udt.export`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UdtExportFormat {
    Xml,
    SclSource,
}

/// `udt.export` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UdtExportParams {
    pub path: ObjectPath,
    pub format: UdtExportFormat,
}

/// `db.create_instance` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateInstanceParams {
    pub plc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ObjectPath>,
    pub name: String,
    /// Path of the function block.
    pub fb: ObjectPath,
    #[serde(default)]
    pub dry_run: bool,
}

/// `db.set_start_values` params: member path (`a.b.c`) → literal text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetStartValuesParams {
    pub path: ObjectPath,
    pub values: BTreeMap<String, String>,
    #[serde(default)]
    pub dry_run: bool,
}

/// `db.create_instance` result. `compile`: the new DB is compiled right away (a new block is
/// inconsistent until compiled and TIA cannot export it); absent for dry runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreateInstanceResult {
    pub changed: bool,
    pub path: ObjectPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compile: Option<CompileResult>,
}

/// `db.set_start_values` result (all-or-nothing; `applied` sorted). `compile`: the DB is compiled
/// after a change (absent for dry runs and no-op writes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetStartValuesResult {
    pub changed: bool,
    pub applied: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compile: Option<CompileResult>,
}

// ---------------------------------------------------------------------------------------------
// object.*

/// Access of an Openness attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttributeAccess {
    Read,
    Readwrite,
    Write,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttributeInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub access: AttributeAccess,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChildKind {
    /// Composition name.
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ParameterInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MethodInfo {
    pub name: String,
    pub parameters: Vec<ParameterInfo>,
    pub return_type: String,
}

/// `object.describe` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ObjectDescription {
    #[serde(rename = "type")]
    pub type_name: String,
    pub attributes: Vec<AttributeInfo>,
    pub children: Vec<ChildKind>,
    pub services: Vec<String>,
    pub methods: Vec<MethodInfo>,
}

/// `object.get_attributes` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetAttributesParams {
    pub path: ObjectPath,
    /// Attribute names; all readable attributes when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
    /// Read the attributes of this service (type name from `object.describe` `services`, M6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
}

/// `object.get_attributes` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GetAttributesResult {
    pub values: BTreeMap<String, Value>,
}

/// `object.list_children` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListChildrenParams {
    pub path: ObjectPath,
    /// Restrict to one composition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChildInfo {
    pub path: ObjectPath,
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
}

/// `object.list_children` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListChildrenResult {
    pub children: Vec<ChildInfo>,
}
