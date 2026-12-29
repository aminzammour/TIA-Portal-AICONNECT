//! Session state, fault injection and method dispatch of the fake worker.
//!
//! Decisions not fixed by `docs/worker-protocol.md` (documented here, mirrored by the contract cases):
//! - Any request other than `worker.hello` / `worker.shutdown` before a successful `worker.hello`
//!   fails with `-32600` (invalid request, `tia_code` `INTERNAL`).
//! - Check order: unknown method (`-32601`) → `--hang-on` → hello gate → params (`-32602`,
//!   `VALIDATION_FAILED`) → `--dialog-block` (all but `session.configure` / `session.status`) →
//!   `--awaiting-approval` → capability
//!   (`UNSUPPORTED_ON_VERSION`) → connection (`NOT_CONNECTED`) → project (`NO_PROJECT_OPEN`).
//! - `dry_run` writes return `changed: true` when the call *would* change the project.
//! - The fake never touches the real file system except for writing exports into the export dir,
//!   loading/saving projects that exist as real files (canonical JSON of the model; an empty file
//!   loads as the sample project) and copying a real archive file into `target_dir` in `session.retrieve_archive`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use sha2::{Digest, Sha256};
use tia_protocol::methods::*;
use tia_protocol::{
    ATTACH_MAX_TIMEOUT_S, AttachParams, BlockExportParams, BlocksListParams, CAPABILITY_KEYS, Capability,
    CapabilityStatus, ChangedResult, CloseProjectResult, CompileParams, ConfigureParams,
    CreateConstantParams, CreateFromSourceParams, CreateInstanceParams, CreateProjectParams,
    CreateTableParams, CreateTagParams, CreateTagsBulkParams, DeleteConstantParams, DeletePathParams,
    DeleteTableParams, DeleteTagParams, DeleteTagsBulkParams, DisconnectClose, DisconnectResult, EmptyParams,
    EmptyResult, ErrorCode, ExportRef, FEATURE_UI_PROBE, GetAttributesParams, HelloParams, HelloResult,
    ImportSdParams, ImportSdResult, ImportXmlParams, ImportXmlResult, LaunchParams, ListChildrenParams,
    ListRunningResult, ListTagsParams, OpenProjectParams, PROTOCOL_VERSION, PathParams, PlcParams,
    ProcessMode, ProjectHashResult, ProjectInfo, RenameBlockParams, RenameTableParams, RenameTagParams,
    Request, Response, RetrieveArchiveParams, RetrieveArchiveResult, RpcError, RunningProcess, SaveParams,
    SessionMode, SessionStatus, SetStartValuesParams, SetTagParams, SnapshotCreateParams,
    SnapshotCreateResult, SnapshotInfo, SnapshotListResult, SnapshotRestoreParams, SnapshotRestoreResult,
    TableParams, TagInfo, TagUsagesParams, TreeParams, UdtExportParams, UiProbeResult, UiWindow,
    archive_major_version, method_spec,
};
use tia_protocol::{
    CatalogSearchParams, CompileResult, CompileState, HwAssignIoSystemParams, HwConnectParams,
    HwCreateDeviceParams, HwCreateIoSystemParams, HwCreateSubnetParams, HwExportParams,
    HwGetAttributesParams, HwImportAmlParams, HwImportAmlResult, HwImportFileParams, HwInterfaceWriteParams,
    HwListParams, HwMoveParams, HwPlugModuleParams, HwRenameParams, HwSetAttributesParams, InvokeParams,
    LibCreateMasterCopyParams, LibInstantiateParams, LibOpenGlobalParams, LibraryParams,
    ObjectDescribeParams, SetAttributesParams,
};
use tia_protocol::{
    CompileMessage, EXPORT_MANY_MAX_ITEMS, ExportManyParams, ExportManyResult, ExportManyResultItem,
    ItemError, Severity,
};

use crate::error::{FakeError, FakeResult};
use crate::model::{FakeProject, Node, RenderedExport};

/// Pid of the TIA Portal process that "already runs" on the fake machine.
pub const EXISTING_TIA_PID: u32 = 4242;
/// First pid handed out by `session.launch`.
pub const FIRST_LAUNCHED_PID: u32 = 4243;
/// Project files that "exist" on the fake machine (besides real existing files).
pub const KNOWN_FIXTURES: &[&str] = &[r"C:\fixtures\Sample.ap21", r"C:\fixtures\Sample.ap19"];
/// Project archives that "exist" on the fake machine (besides real existing files). A real fake
/// archive is any file (e.g. a JSON project file) renamed `.zap21` / `.zap19`.
pub const KNOWN_ARCHIVES: &[&str] = &[r"C:\fixtures\Sample.zap21", r"C:\fixtures\Sample.zap19"];

/// TIA major version the fake pretends to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum TiaVersion {
    #[default]
    #[value(name = "V21")]
    V21,
    #[value(name = "V19")]
    V19,
}

impl TiaVersion {
    pub const fn as_str(self) -> &'static str {
        match self {
            TiaVersion::V21 => "V21",
            TiaVersion::V19 => "V19",
        }
    }

    /// Major version number (21, 19).
    pub const fn major(self) -> u32 {
        match self {
            TiaVersion::V21 => 21,
            TiaVersion::V19 => 19,
        }
    }

    /// Project file extension (`ap21`, `ap19`).
    pub const fn project_extension(self) -> &'static str {
        match self {
            TiaVersion::V21 => "ap21",
            TiaVersion::V19 => "ap19",
        }
    }
}

/// Fault-injection configuration (`docs/worker-protocol.md` §8).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaultConfig {
    pub version: TiaVersion,
    pub fail_compile: bool,
    pub hang_on: Option<String>,
    pub dialog_block: bool,
    pub awaiting_approval: bool,
    pub no_capability: BTreeSet<String>,
    /// `blocks.import_xml` and `blocks.import_sd` fail with `IMPORT_FAILED` (after reading /
    /// validating the document, before any change: the project hash stays identical).
    pub fail_import: bool,
    /// `blocks.export` of format `simatic_sd` fails with `OPENNESS_EXCEPTION` (TIA refusing
    /// `ExportAsDocuments` for a block, e.g. one migrated from an older version).
    pub fail_sd_export: bool,
    /// `plc.compile` (not a dry run) answers only after this many milliseconds: a long compile in
    /// flight (AC-053). The worker serves one request at a time, like the real one.
    pub compile_delay_ms: u64,
    /// Every block export (`blocks.export`, each item of `blocks.export_many`) takes this many
    /// milliseconds more: a slow export of a large project (detached set builds, ADR-0021).
    pub export_delay_ms: u64,
    /// `session.launch` / `session.attach` never reply while `$/probe_ui` shows a window waiting for
    /// the user: the first-connection approval prompt is pending (AC-021).
    pub approval_pending: bool,
    /// This method never replies while `$/probe_ui` shows a modal dialog over TIA Portal (AC-021).
    pub modal_dialog_on: Option<String>,
    /// `sim.start` of a new instance fails with TIA_DIALOG_BLOCKED like PLCSIM Advanced without a license.
    pub plcsim_license_dialog: bool,
    /// The access level of the target asks for a password: `online.download` (`ModuleWriteAccessPassword`) and
    /// `online.compare` (`OnlineReadAccessPassword`); answered only through the simulated person (ADR-0023).
    pub plc_protected: bool,
    /// ADR-0023 amendment 2026-12-11: the CPU has user management and access control (UMAC): going online asks user
    /// credentials (`OnlineAuthenticationConfiguration`, project_user / anonymous_user); a download loads the hardware,
    /// then asks them while loading the software (unanswered: partial load, `interrupted`, CPU in STOP).
    pub plc_umac: bool,
    /// ADR-0023 (fake only): what the simulated person does with each tia-mcp password dialog (`enter`, `wrong`,
    /// `cancel`, `timeout`, `no_desktop`; the last answer repeats; none = `cancel`).
    pub password_dialog: Vec<String>,
    /// PLCSIM instances registered by someone else (powered on, not owned): `sim.stop` refuses them and a
    /// compare / download to them asks to confirm the TLS certificate (`trust_certificate`).
    pub plcsim_foreign: Vec<String>,
    /// ADR-0026: every PLC of the project is connected online in TIA Portal (a person went online there):
    /// `online.configuration` reports `online_state: "online"`, block exports (`blocks.export`, each item of
    /// `blocks.export_many`) fail with `PLC_ONLINE` like TIA ("This function is not supported in online mode."), and
    /// a download keeps the project online (decision `kept online`).
    pub plc_online: bool,
    /// `(method, ms)`: the first call of `method` answers only after `ms` milliseconds, like the first
    /// list on a freshly opened large project (ADR-0019); later calls are not delayed. Consumed on use.
    pub delay_first: Vec<(String, u64)>,
    /// `(method, ms)`: every call of `method` answers only after `ms` milliseconds (a slow call on a large
    /// project, e.g. `project.hash`).
    pub delay_each: Vec<(String, u64)>,
    /// `worker.hello.features` entries left out (an older installed worker, e.g. one without
    /// `shutdown_keep_ui`; ADR-0027).
    pub no_feature: BTreeSet<String>,
    /// ADR-0019 amendment 2026-12-14: just before the first call of this method, the person closes the open
    /// project in the TIA Portal user interface (not through tia-mcp). Consumed on use.
    pub project_closed_in_tia_on: Option<String>,
    /// ADR-0019 amendment 2026-12-14: the TIA Portal process of the session exits (crash) during the first call
    /// of this method; the call fails like a `NonRecoverableException` followed by `TiaPortal.Disposed`. Consumed
    /// on use.
    pub tia_exits_on: Option<String>,
    /// ADR-0019 amendment 2026-12-14: the connection to TIA Portal is lost during the first call of this method
    /// (`TiaPortal.Disposed`) while its process keeps running; `session.attach` to its pid connects again and
    /// keeps the session's mode. Consumed on use.
    pub connection_lost_on: Option<String>,
    /// `Project.IsModified` of the open project cannot be read at `worker.shutdown` (its project object was
    /// disposed: the person or another client closed it): the result says `unsaved_unknown` and the worker acts
    /// as if the project had changes, like the real worker.
    pub modified_unreadable: bool,
    /// `(errors, warnings, infos)`: a `plc.compile` (not a dry run) of a whole PLC adds this many generated
    /// messages per severity (interleaved, info first), so the bounded message list and its `listing` can be
    /// exercised without a large project.
    pub compile_messages: Option<(u32, u32, u32)>,
}

impl FaultConfig {
    /// What protects the fake target (`--plc-protected`, `--plc-umac`).
    pub fn protection(&self) -> crate::online::Protection {
        crate::online::Protection {
            access_level: self.plc_protected,
            umac: self.plc_umac,
        }
    }
}

/// What the run loop must do after a request.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Reply(Response),
    /// Never reply; wait for `$/cancel` of this request or EOF.
    Hang,
    /// Reply, then exit 0.
    Exit(Response),
}

#[derive(Debug, Clone, PartialEq)]
struct OpenProject {
    model: FakeProject,
    modified: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct TiaProcess {
    ui: bool,
    launched_by_us: bool,
    project: Option<OpenProject>,
    /// Objects opened in the editor by `ui.show_in_editor` (path text, or `hw_editor:<view>`), oldest first.
    shown: Vec<String>,
    /// Its window is the foreground window (`ui.show_in_editor` with `focus`; a TIA launched by a
    /// background process does not come to the front by itself).
    in_front: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Connection {
    pid: u32,
    mode: SessionMode,
}

/// A session whose TIA Portal process exited (ADR-0019 amendment 2026-12-14): reported by `session.status`
/// until the next launch / attach / disconnect, like the real worker.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LostSession {
    pid: u32,
    mode: SessionMode,
    ui: bool,
    reason: String,
}

/// Hint of every call after the TIA Portal of the session exited (same text as the real worker).
pub const TIA_EXITED_HINT: &str =
    "TIA Portal is gone: call session.launch or session.attach again (no session.disconnect needed)";

/// Hint of a call after the project was closed in TIA Portal (same text as the real worker).
pub const PROJECT_CLOSED_HINT: &str = "call session.open_project to open it again (or another project)";

/// Message of the `NonRecoverableException` TIA Portal V21 raised when it crashed during an SD import (field log
/// 2026-12-14).
/// Hint of a lost connection whose TIA Portal process still runs (same text as the real worker).
pub fn connection_lost_hint(pid: u32) -> String {
    format!("call session.attach with pid {pid} to connect to it again (the session keeps its mode)")
}

pub const NON_RECOVERABLE_MESSAGE: &str = "Unexpected exception - no exception message available.";

/// The whole worker state.
#[derive(Debug)]
pub struct Worker {
    cfg: FaultConfig,
    hello_done: bool,
    export_dir: Option<PathBuf>,
    export_counter: u64,
    processes: BTreeMap<u32, TiaProcess>,
    next_pid: u32,
    conn: Option<Connection>,
    /// Saved projects, keyed by normalized path.
    disk: BTreeMap<String, FakeProject>,
    snapshots: BTreeMap<String, Snapshot>,
    snapshot_counter: u64,
    /// Files written by `blocks.export` / `udt.export`, by export id.
    exports: BTreeMap<String, PathBuf>,
    /// PLCSIM Advanced instances of this worker (M5).
    pub sims: crate::online::FakeSimRuntime,
    /// The simulated person at the PC answering password dialogs (ADR-0023).
    pub person: crate::online::FakePerson,
    /// How often the worker disconnected from a TIA process it had attached to (and left it running).
    pub detached_without_close: u32,
    /// ADR-0020: `session.configure.transactions` (write calls are atomic and counted).
    transactions: bool,
    /// Transaction counters reported in `session.status.transactions`.
    pub tx_stats: tia_protocol::TransactionStats,
    /// ADR-0026: online state per PLC set by `online.go_online` / `online.go_offline`; a PLC without an entry is
    /// online exactly when `--plc-online` (a person went online in TIA Portal before).
    online: BTreeMap<String, bool>,
    /// The TIA Portal of the session exited (ADR-0019 amendment 2026-12-14); `conn` is `None` meanwhile.
    lost: Option<LostSession>,
    /// Path of the project the person closed in TIA Portal; cleared by open / create / close / connect.
    closed_in_tia: Option<String>,
    /// The connection of `conn` is lost while its TIA Portal process still runs (`--connection-lost-on`).
    conn_lost: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Snapshot {
    seq: u64,
    label: String,
    created_at: String,
    model: FakeProject,
}

/// RFC 3339 UTC text of a Unix time in seconds (civil-from-days, proleptic Gregorian).
fn rfc3339_utc(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

fn normalize(path: &str) -> String {
    path.replace('/', "\\").to_lowercase()
}

/// File name without extension (the project name TIA shows), `Sample` as a fallback.
fn file_stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Sample")
        .to_owned()
}

fn log(msg: &str) {
    eprintln!("[tia-fake-worker] {msg}");
}

/// `--compile-messages`: `e` errors, `w` warnings and `i` infos in TIA-like order (info lines in between),
/// counted into the result's errors / warnings and state like TIA's counts.
fn add_generated_messages(r: &mut CompileResult, plc: &str, e: u32, w: u32, i: u32) {
    let total = e + w + i;
    let (mut ne, mut nw, mut ni) = (0, 0, 0);
    for k in 0..total {
        // Round robin info, warning, error while each lasts: info first, like TIA's per-block lines.
        let s = match k % 3 {
            0 if ni < i => Severity::Info,
            1 if nw < w => Severity::Warning,
            2 if ne < e => Severity::Error,
            _ if ni < i => Severity::Info,
            _ if nw < w => Severity::Warning,
            _ => Severity::Error,
        };
        let n = match s {
            Severity::Error => {
                ne += 1;
                ne
            }
            Severity::Warning => {
                nw += 1;
                nw
            }
            Severity::Info => {
                ni += 1;
                ni
            }
        };
        r.messages.push(CompileMessage {
            path: format!("{plc}/Program blocks/FC_Gen{k}"),
            severity: s,
            description: format!("fake compiler: generated {s:?} message {n}").to_lowercase(),
            line: None,
        });
    }
    r.errors = r.errors.saturating_add(e);
    r.warnings = r.warnings.saturating_add(w);
    r.state = if r.errors > 0 {
        CompileState::Error
    } else if r.warnings > 0 {
        CompileState::Warning
    } else {
        r.state
    };
}

/// The bounded message list of a compile, like the real worker (`max_messages`, `severity`, `listing`).
fn select_messages(mut r: CompileResult, p: &CompileParams) -> CompileResult {
    let mut sel = tia_protocol::CompileMessageSelector::new(p.max_messages, p.severity);
    for m in std::mem::take(&mut r.messages) {
        sel.add(m);
    }
    let (messages, listing) = sel.finish();
    r.messages = messages;
    r.listing = Some(listing);
    r
}

/// The foreground report of `ui.show_in_editor` (ADR-0018 amendment 2026-12-15), modelled on the
/// real worker: the Openness call alone leaves the foreground as it was; `focus` (default true)
/// brings the TIA window to the front (`set_foreground`), never refused here.
fn fake_focus(proc: &mut TiaProcess, focus: Option<bool>, r: &mut tia_protocol::ShowInEditorResult) {
    let requested = focus != Some(false);
    let before = proc.in_front;
    let method = if !requested {
        None
    } else if before {
        Some("already".to_owned())
    } else {
        proc.in_front = true;
        Some("set_foreground".to_owned())
    };
    r.focused = Some(proc.in_front);
    r.foreground = Some(tia_protocol::ShowForeground {
        requested,
        before,
        after_show: before,
        focused: proc.in_front,
        method,
        reason: None,
    });
}

/// `ui.show_in_editor` in a session without user interface (same code, reason and hint as the real worker).
fn no_ui_error() -> FakeError {
    FakeError::new(
        ErrorCode::UnsupportedByApi,
        "the TIA Portal of this session has no user interface: nothing can be shown in an editor",
    )
    .with_hint(
        "launch TIA Portal with tia_session(action=launch, ui=true), or attach to a TIA Portal with UI",
    )
    .with_details(json!({ "reason": "no_ui" }))
}

impl Worker {
    pub fn new(cfg: FaultConfig) -> Self {
        let foreign = cfg.plcsim_foreign.clone();
        let cfg_person = cfg.password_dialog.clone();
        let mut processes = BTreeMap::new();
        processes.insert(
            EXISTING_TIA_PID,
            TiaProcess {
                ui: true,
                launched_by_us: false,
                project: None,
                shown: Vec::new(),
                in_front: false,
            },
        );
        Worker {
            cfg,
            hello_done: false,
            export_dir: None,
            export_counter: 0,
            processes,
            next_pid: FIRST_LAUNCHED_PID,
            conn: None,
            disk: BTreeMap::new(),
            snapshots: BTreeMap::new(),
            snapshot_counter: 0,
            exports: BTreeMap::new(),
            sims: {
                let mut rt = crate::online::FakeSimRuntime::default();
                for name in &foreign {
                    rt.add_foreign(name);
                }
                rt
            },
            person: crate::online::FakePerson::new(cfg_person),
            detached_without_close: 0,
            transactions: false,
            tx_stats: tia_protocol::TransactionStats::default(),
            online: BTreeMap::new(),
            lost: None,
            closed_in_tia: None,
            conn_lost: false,
        }
    }

    /// ADR-0026: whether the project is online with PLC `plc`.
    pub fn is_plc_online(&self, plc: &str) -> bool {
        self.online.get(plc).copied().unwrap_or(self.cfg.plc_online)
    }

    pub fn config(&self) -> &FaultConfig {
        &self.cfg
    }

    /// Whether a request of `method` never replies (`--hang-on`, `--approval-pending`,
    /// `--modal-dialog`).
    fn hangs_on(&self, method: &str) -> bool {
        self.cfg.hang_on.as_deref() == Some(method)
            || self.cfg.modal_dialog_on.as_deref() == Some(method)
            || (self.cfg.approval_pending && (method == SESSION_LAUNCH || method == SESSION_ATTACH))
    }

    /// Answer to `$/probe_ui` while `hanging` (the method of the request in flight, if any) runs:
    /// the windows a real worker would see (AC-021). Only the simulated faults show a blocking
    /// window; otherwise TIA Portal shows at most its main window.
    pub fn probe_ui(&self, hanging: Option<&str>) -> UiProbeResult {
        let session_pid = self.conn.map(|c| c.pid);
        let tia = |pid: u32, title: &str| UiWindow {
            pid,
            process: "Siemens.Automation.Portal".into(),
            title: title.into(),
            class_name: "HwndWrapper[fake]".into(),
            enabled: true,
            ..UiWindow::default()
        };
        let mut windows = Vec::new();
        if let Some(pid) = session_pid
            && self.processes.get(&pid).is_some_and(|p| p.ui)
        {
            let mut main = tia(pid, "Siemens - fake project");
            main.main_window = true;
            windows.push(main);
        }
        match hanging {
            Some(m) if self.cfg.approval_pending && (m == SESSION_LAUNCH || m == SESSION_ATTACH) => {
                // Unknown target (still connecting): a stand-alone dialog-class window.
                let mut w = tia(
                    EXISTING_TIA_PID,
                    "TIA Portal access prompt (simulated by --approval-pending)",
                );
                w.class_name = "#32770".into();
                windows.push(w);
                return UiProbeResult {
                    session_pid: None,
                    windows,
                };
            }
            Some(m) if self.cfg.modal_dialog_on.as_deref() == Some(m) => {
                let pid = session_pid.unwrap_or(EXISTING_TIA_PID);
                if let Some(main) = windows.first_mut() {
                    main.enabled = false;
                }
                let mut w = tia(pid, "Fake modal dialog (simulated by --modal-dialog)");
                w.owned = true;
                w.owner_disabled = true;
                windows.push(w);
            }
            _ => {}
        }
        UiProbeResult { session_pid, windows }
    }

    /// Capability matrix reported by `worker.hello`.
    pub fn capabilities(&self) -> BTreeMap<String, Capability> {
        CAPABILITY_KEYS
            .iter()
            .map(|&k| {
                let cap = if self.cfg.no_capability.contains(k) {
                    Capability::unsupported("disabled by --no-capability", None)
                } else if k == "hw.hwd_yaml" {
                    // Same as the real V21 worker (V21.0 assemblies).
                    Capability::unsupported(
                        "needs V21.1: no HWD YAML member in the installed V21.0 Openness assemblies",
                        Some("V21.1".into()),
                    )
                } else if k == "block.export.simatic_sd" && self.cfg.version == TiaVersion::V19 {
                    Capability::unsupported("SIMATIC SD export needs V21", Some("V21".into()))
                } else if k == "block.import.simatic_sd" && self.cfg.version == TiaVersion::V19 {
                    Capability::unsupported("SIMATIC SD import needs V21", Some("V21".into()))
                } else if k == "db.snapshot" {
                    Capability {
                        status: CapabilityStatus::Unknown,
                        reason: Some("not simulated".into()),
                        min_version: None,
                    }
                } else {
                    Capability::supported()
                };
                (k.to_owned(), cap)
            })
            .collect()
    }

    fn require_capability(&self, key: &str) -> FakeResult<()> {
        let caps = self.capabilities();
        match caps.get(key) {
            Some(c) if c.status == CapabilityStatus::Supported => Ok(()),
            Some(c) => Err(FakeError::new(
                ErrorCode::UnsupportedOnVersion,
                format!("`{key}` is not supported on {}", self.cfg.version.as_str()),
            )
            .with_details(json!({
                "capability": key,
                "tia_version": self.cfg.version.as_str(),
                "reason": c.reason,
                "min_version": c.min_version,
            }))),
            None => Err(FakeError::new(
                ErrorCode::Internal,
                format!("unknown capability `{key}`"),
            )),
        }
    }

    // ----------------------------------------------------------------------------------------
    // Dispatch

    /// Handle one request.
    pub fn handle(&mut self, req: &Request) -> Action {
        let method = req.method.as_str();
        if method_spec(method).is_none() {
            return Action::Reply(Response::error(Some(req.id), RpcError::method_not_found(method)));
        }
        if self.hangs_on(method) {
            log(&format!(
                "request {} ({method}) will never be answered (--hang-on / --approval-pending / --modal-dialog)",
                req.id
            ));
            return Action::Hang;
        }
        if let Some(i) = self.cfg.delay_first.iter().position(|(m, _)| m == method) {
            let (_, ms) = self.cfg.delay_first.remove(i);
            log(&format!(
                "request {} ({method}) delayed by {ms} ms (--delay-first)",
                req.id
            ));
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        if let Some((_, ms)) = self.cfg.delay_each.iter().find(|(m, _)| m == method) {
            log(&format!(
                "request {} ({method}) delayed by {ms} ms (--delay-each)",
                req.id
            ));
            std::thread::sleep(std::time::Duration::from_millis(*ms));
        }
        if !self.hello_done && method != WORKER_HELLO && method != WORKER_SHUTDOWN {
            return Action::Reply(Response::error(
                Some(req.id),
                RpcError::standard(
                    tia_protocol::jsonrpc::INVALID_REQUEST,
                    format!("`{method}` before `worker.hello`"),
                ),
            ));
        }
        let id = req.id;
        let resp = match method {
            WORKER_HELLO => self.call(req, |w, p: HelloParams| w.hello(p)),
            WORKER_SHUTDOWN => {
                let resp = self.call(req, |w, p: tia_protocol::ShutdownParams| Ok(w.shutdown(p)));
                return if resp.is_ok() {
                    Action::Exit(resp)
                } else {
                    Action::Reply(resp)
                };
            }
            SESSION_CONFIGURE => self.call(req, |w, p: ConfigureParams| w.configure(p)),
            SESSION_STATUS => self.call(req, |w, _: EmptyParams| Ok(w.status())),
            SESSION_LIST_RUNNING => self.call(req, |w, _: EmptyParams| Ok(w.list_running())),
            SESSION_LAUNCH => self.call(req, |w, p: LaunchParams| w.launch(p)),
            SESSION_ATTACH => self.call(req, |w, p: AttachParams| w.attach(p)),
            SESSION_OPEN_PROJECT => self.call(req, |w, p: OpenProjectParams| w.open_project(p)),
            SESSION_CREATE_PROJECT => self.call(req, |w, p: CreateProjectParams| w.create_project(p)),
            SESSION_RETRIEVE_ARCHIVE => self.call(req, |w, p: RetrieveArchiveParams| w.retrieve_archive(p)),
            SESSION_SAVE => self.call(req, |w, p: SaveParams| w.save(p)),
            SESSION_CLOSE_PROJECT => self.call(req, |w, _: EmptyParams| w.close_project()),
            SESSION_DISCONNECT => self.call(req, |w, _: EmptyParams| Ok(w.disconnect())),
            PROJECT_TREE => self.call(req, |w, p: TreeParams| w.model()?.tree(&p)),
            PROJECT_LIST_DEVICES => self.call(req, |w, _: EmptyParams| Ok(w.model()?.list_devices())),
            PROJECT_LIST_PLC_SOFTWARE => {
                self.call(req, |w, _: EmptyParams| Ok(w.model()?.list_plc_software()))
            }
            PROJECT_HASH => self.call(req, |w, _: EmptyParams| {
                Ok(ProjectHashResult {
                    hash: w.model()?.hash(),
                })
            }),
            BLOCKS_LIST => self.call(req, |w, p: BlocksListParams| {
                w.model()?
                    .blocks_list(&p.plc, p.group.as_ref(), p.cursor, p.limit)
            }),
            BLOCKS_EXPORT => self.call(req, |w, p: BlockExportParams| w.export(p)),
            BLOCKS_EXPORT_MANY => self.call(req, |w, p: ExportManyParams| w.export_many(p)),
            BLOCKS_GET_INTERFACE => self.call(req, |w, p: PathParams| w.model()?.block_interface(&p.path)),
            TAGS_LIST_TABLES => self.call(req, |w, p: PlcParams| w.model()?.list_tables(&p.plc)),
            TAGS_LIST_TAGS => self.call(req, |w, p: ListTagsParams| {
                w.model()?.list_tags(&p.table, p.cursor, p.limit)
            }),
            TAGS_CREATE_TAG => self.call(req, |w, p: CreateTagParams| {
                let mut tag = TagInfo::new(p.name, p.datatype, p.address.unwrap_or_default());
                tag.comment = p.comment;
                let open = w.open_project_mut()?;
                let r = open.model.create_tag(&p.table, tag, p.dry_run)?;
                open.modified |= !p.dry_run;
                Ok(r)
            }),
            TAGS_DELETE_TAG => self.call(req, |w, p: DeleteTagParams| {
                let open = w.open_project_mut()?;
                let changed = open.model.delete_tag(&p.table, &p.name, p.dry_run)?;
                open.modified |= !p.dry_run;
                Ok(ChangedResult { changed })
            }),
            UDT_LIST => self.call(req, |w, p: PlcParams| w.model()?.udt_list(&p.plc)),
            PLC_COMPILE => self.call(req, |w, p: CompileParams| {
                if w.cfg.compile_delay_ms > 0 && !p.dry_run {
                    std::thread::sleep(std::time::Duration::from_millis(w.cfg.compile_delay_ms));
                }
                let fail = w.cfg.fail_compile;
                let open = w.open_project_mut()?;
                let mut r = open.model.compile_mut(&p.path, fail)?;
                // A compile changes the compile state: the project has unsaved changes afterwards (field log
                // 2026-12-15: a compile left unsaved changes in a project the person thought only read).
                open.modified |= !p.dry_run;
                // --compile-messages: a whole PLC reports many generated messages (bounded list, listing).
                if let Some((e, wn, i)) = w
                    .cfg
                    .compile_messages
                    .filter(|_| !p.dry_run && p.path.segments().len() == 1)
                {
                    add_generated_messages(&mut r, &p.path.to_string(), e, wn, i);
                }
                Ok(select_messages(r, &p))
            }),
            SNAPSHOT_CREATE => self.call(req, |w, p: SnapshotCreateParams| w.snapshot_create(p)),
            SNAPSHOT_RESTORE => self.call(req, |w, p: SnapshotRestoreParams| w.snapshot_restore(p)),
            OBJECT_DESCRIBE => self.call(req, |w, p: ObjectDescribeParams| {
                if let Some(s) = &p.service {
                    return Err(FakeError::new(
                        ErrorCode::NotFound,
                        format!("`{}` has no service `{s}` in the fake", p.path),
                    ));
                }
                w.model()?.describe(&p.path)
            }),
            OBJECT_GET_ATTRIBUTES => self.call(req, |w, p: GetAttributesParams| {
                if let Some(s) = &p.service {
                    return Err(FakeError::new(
                        ErrorCode::NotFound,
                        format!("`{}` has no service `{s}` in the fake", p.path),
                    ));
                }
                w.model()?.get_attributes(&p.path, p.names.as_deref())
            }),
            OBJECT_SET_ATTRIBUTES => self.call(req, |w, p: SetAttributesParams| {
                if p.values
                    .keys()
                    .any(|k| k.to_ascii_lowercase().contains("password"))
                {
                    return Err(FakeError::validation("passwords are never accepted"));
                }
                w.transact(p.dry_run, |m| {
                    m.set_attributes(&p.path, p.service.as_deref(), &p.values)
                })
                .map(|mut r| {
                    if p.dry_run {
                        r.changed = false;
                    }
                    r
                })
            }),
            OBJECT_INVOKE => self.call(req, |w, p: InvokeParams| {
                if p.dry_run {
                    w.model()?.clone().invoke(&p)
                } else {
                    w.transact(false, |m| m.invoke(&p))
                }
            }),
            LIB_LIST => self.call(req, |w, _p: EmptyParams| Ok(w.model()?.lib_list())),
            LIB_OPEN_GLOBAL => self.call(req, |w, p: LibOpenGlobalParams| {
                w.open_project_mut()?
                    .model
                    .lib_open_global(p.file.as_deref(), p.name.as_deref())
            }),
            LIB_LIST_TYPES => self.call(req, |w, p: LibraryParams| w.model()?.lib_list_types(&p.library)),
            LIB_LIST_MASTER_COPIES => self.call(req, |w, p: LibraryParams| {
                w.model()?.lib_list_master_copies(&p.library)
            }),
            LIB_CREATE_MASTER_COPY => self.call(req, |w, p: LibCreateMasterCopyParams| {
                w.transact(p.dry_run, |m| {
                    m.lib_create_master_copy(&p.source, p.folder.as_ref())
                })
            }),
            LIB_INSTANTIATE => self.call(req, |w, p: LibInstantiateParams| {
                w.transact(p.dry_run, |m| m.lib_instantiate(&p.source, &p.target))
            }),
            OBJECT_LIST_CHILDREN => self.call(req, |w, p: ListChildrenParams| {
                w.model()?.list_children(&p.path, p.composition.as_deref())
            }),
            // M2 (§6.1): every write runs on a clone that is committed only on success without
            // dry_run (see `transact`).
            TAGS_CREATE_TABLE => self.call(req, |w, p: CreateTableParams| {
                w.transact(p.dry_run, |m| m.create_table(&p.plc, &p.name, p.group.as_ref()))
            }),
            TAGS_RENAME_TABLE => self.call(req, |w, p: RenameTableParams| {
                w.transact(p.dry_run, |m| m.rename_table(&p.table, &p.new_name))
            }),
            TAGS_DELETE_TABLE => self.call(req, |w, p: DeleteTableParams| {
                w.transact(p.dry_run, |m| m.delete_table(&p.table))
                    .map(|changed| ChangedResult { changed })
            }),
            TAGS_SET_TAG => self.call(req, |w, p: SetTagParams| {
                w.transact(p.dry_run, |m| m.set_tag_full(&p))
            }),
            // §6.9
            TAGS_SET_TAGS_BULK => self.call(req, |w, p: tia_protocol::SetTagsBulkParams| {
                w.transact(p.dry_run, |m| m.set_tags_bulk(&p.table, &p.tags))
            }),
            TAGS_EXPORT_TABLE => self.call(req, |w, p: TableParams| w.export_tag_table(&p.table)),
            TAGS_IMPORT_TABLE => {
                self.call(req, |w, p: tia_protocol::ImportTableParams| w.import_tag_table(p))
            }
            HW_LIST_ADDRESSES => self.call(req, |w, p: tia_protocol::HwListAddressesParams| {
                w.model()?.hw_list_addresses(&p.path, p.recursive)
            }),
            // §6.10
            HW_LIST_CHANNELS => self.call(req, |w, p: tia_protocol::HwListChannelsParams| {
                w.model()?.hw_list_channels(&p.path, p.recursive, p.infos)
            }),
            TAGS_RENAME_TAG => self.call(req, |w, p: RenameTagParams| {
                w.transact(p.dry_run, |m| m.rename_tag(&p.table, &p.name, &p.new_name))
            }),
            TAGS_CREATE_TAGS_BULK => self.call(req, |w, p: CreateTagsBulkParams| {
                w.transact(p.dry_run, |m| m.create_tags_bulk(&p.table, &p.tags))
            }),
            TAGS_DELETE_TAGS_BULK => self.call(req, |w, p: DeleteTagsBulkParams| {
                w.transact(p.dry_run, |m| m.delete_tags_bulk(&p.table, &p.names))
            }),
            TAGS_LIST_CONSTANTS => self.call(req, |w, p: TableParams| w.model()?.list_constants(&p.table)),
            TAGS_CREATE_CONSTANT => self.call(req, |w, p: CreateConstantParams| {
                w.transact(p.dry_run, |m| m.create_constant(&p))
                    .map(|changed| ChangedResult { changed })
            }),
            TAGS_DELETE_CONSTANT => self.call(req, |w, p: DeleteConstantParams| {
                w.transact(p.dry_run, |m| m.delete_constant(&p.table, &p.name))
                    .map(|changed| ChangedResult { changed })
            }),
            XREF_TAG_USAGES => self.call(req, |w, p: TagUsagesParams| {
                w.model()?.tag_usages(&p.table, &p.name)
            }),
            XREF_REFERENCES => self.call(req, |w, p: tia_protocol::XrefParams| {
                w.model()?.xref_references(&p)
            }),
            BLOCKS_CREATE_FROM_SOURCE => self.call(req, |w, p: CreateFromSourceParams| {
                // A compile failure after generation is committed (new blocks deleted, overwritten
                // ones kept as generated) and then returned as COMPILE_FAILED.
                w.transact(p.dry_run, |m| {
                    m.generate_from_source(
                        &p.plc,
                        p.group.as_ref(),
                        &p.file_name,
                        &p.source_text,
                        p.overwrite,
                    )
                })
                .and_then(crate::model_m2::SourceOutcome::into_result)
                .map(|mut r| {
                    if p.dry_run {
                        r.compile = None;
                    }
                    r
                })
            }),
            BLOCKS_IMPORT_XML => self.call(req, |w, p: ImportXmlParams| w.import_xml(p)),
            BLOCKS_IMPORT_SD => self.call(req, |w, p: ImportSdParams| w.import_sd(p)),
            BLOCKS_DELETE => self.call(req, |w, p: DeletePathParams| {
                w.transact(p.dry_run, |m| m.delete_block(&p.path))
                    .map(|changed| ChangedResult { changed })
            }),
            BLOCKS_RENAME => self.call(req, |w, p: RenameBlockParams| {
                w.transact(p.dry_run, |m| m.rename_block(&p.path, &p.new_name))
            }),
            UDT_EXPORT => self.call(req, |w, p: UdtExportParams| {
                let rendered = w.model()?.render_udt_export(&p.path, p.format)?;
                w.write_export(rendered)
            }),
            UDT_DELETE => self.call(req, |w, p: DeletePathParams| {
                w.transact(p.dry_run, |m| m.delete_udt(&p.path))
                    .map(|changed| ChangedResult { changed })
            }),
            DB_CREATE_INSTANCE => self.call(req, |w, p: CreateInstanceParams| {
                w.transact(p.dry_run, |m| {
                    m.create_instance(&p.plc, p.group.as_ref(), &p.name, &p.fb)
                })
                .map(|mut r| {
                    if p.dry_run {
                        r.compile = None;
                    }
                    r
                })
            }),
            DB_SET_START_VALUES => self.call(req, |w, p: SetStartValuesParams| {
                w.transact(p.dry_run, |m| m.set_start_values(&p.path, &p.values))
                    .map(|mut r| {
                        if p.dry_run {
                            r.compile = None;
                        }
                        r
                    })
            }),
            HW_CATALOG_SEARCH => self.call(req, |w, p: CatalogSearchParams| {
                let open = w.open_project_or_none()?;
                FakeProject::catalog_search(open, &p)
            }),
            HW_LIST_DEVICES => self.call(req, |w, p: HwListParams| {
                w.model()?.hw_list_devices(p.device.as_ref())
            }),
            HW_DESCRIBE => self.call(req, |w, p: PathParams| w.model()?.hw_describe(&p.path)),
            HW_GET_ATTRIBUTES => self.call(req, |w, p: HwGetAttributesParams| {
                w.model()?.hw_get_attributes(&p)
            }),
            HW_SET_ATTRIBUTES => self.call(req, |w, p: HwSetAttributesParams| {
                w.transact(p.dry_run, |m| m.hw_set_attributes(&p))
            }),
            HW_CREATE_DEVICE => self.call(req, |w, p: HwCreateDeviceParams| {
                w.transact(p.dry_run, |m| m.hw_create_device(&p))
            }),
            HW_PLUG_MODULE => self.call(req, |w, p: HwPlugModuleParams| {
                w.transact(p.dry_run, |m| {
                    m.hw_plug_module(&p.parent, &p.type_identifier, &p.name, p.position)
                })
            }),
            HW_MOVE => self.call(req, |w, p: HwMoveParams| {
                w.transact(p.dry_run, |m| m.hw_move(&p.path, &p.parent, p.position))
            }),
            HW_UNPLUG => self.call(req, |w, p: DeletePathParams| {
                w.transact(p.dry_run, |m| m.hw_unplug(&p.path))
                    .map(|changed| ChangedResult { changed })
            }),
            HW_DELETE_DEVICE => self.call(req, |w, p: DeletePathParams| {
                w.transact(p.dry_run, |m| m.hw_delete_device(&p.path))
                    .map(|changed| ChangedResult { changed })
            }),
            HW_RENAME => self.call(req, |w, p: HwRenameParams| {
                w.transact(p.dry_run, |m| m.hw_rename(&p.path, &p.new_name))
            }),
            HW_LIST_SUBNETS => self.call(req, |w, _: EmptyParams| Ok(w.model()?.hw_list_subnets())),
            HW_CREATE_SUBNET => self.call(req, |w, p: HwCreateSubnetParams| {
                w.transact(p.dry_run, |m| m.hw_create_subnet(&p.name, &p.type_identifier))
            }),
            HW_CONNECT_INTERFACE => self.call(req, |w, p: HwConnectParams| {
                w.transact(p.dry_run, |m| m.hw_connect(&p.path, p.index, &p.subnet))
            }),
            HW_CREATE_IO_SYSTEM => self.call(req, |w, p: HwCreateIoSystemParams| {
                w.transact(p.dry_run, |m| m.hw_create_io_system(&p.path, p.index, &p.name))
            }),
            HW_ASSIGN_TO_IO_SYSTEM => self.call(req, |w, p: HwAssignIoSystemParams| {
                w.transact(p.dry_run, |m| m.hw_assign(&p.path, p.index, &p.io_system))
            }),
            HW_DISCONNECT_INTERFACE => self.call(req, |w, p: HwInterfaceWriteParams| {
                w.transact(p.dry_run, |m| m.hw_disconnect(&p.path, p.index))
            }),
            HW_UNASSIGN_FROM_IO_SYSTEM => self.call(req, |w, p: HwInterfaceWriteParams| {
                w.transact(p.dry_run, |m| m.hw_unassign(&p.path, p.index))
            }),
            HW_DELETE_NETWORK => self.call(req, |w, p: DeletePathParams| {
                w.transact(p.dry_run, |m| m.hw_delete_network(&p.path))
                    .map(|changed| ChangedResult { changed })
            }),
            HW_COMPILE => self.call(req, |w, p: CompileParams| {
                let r = w.model()?.hw_compile(&p.path, w.cfg.fail_compile)?;
                Ok(if p.dry_run {
                    CompileResult {
                        state: CompileState::Success,
                        errors: 0,
                        warnings: 0,
                        messages: Vec::new(),
                        listing: None,
                    }
                } else {
                    w.open_project_mut()?.modified = true;
                    select_messages(r, &p)
                })
            }),
            HW_EXPORT_AML => self.call(req, |w, p: HwExportParams| {
                let rendered = w.model()?.render_aml(p.path.as_ref())?;
                w.write_export(rendered)
            }),
            HW_IMPORT_AML => self.call(req, |w, p: HwImportAmlParams| w.import_aml(p)),
            // Capability `hw.hwd_yaml` is unsupported (like V21.0): the precheck answers
            // UNSUPPORTED_ON_VERSION before these arms run.
            HW_EXPORT_HWD_YAML => self.call(req, |_, _: HwExportParams| -> FakeResult<EmptyResult> {
                Err(hwd_yaml_missing())
            }),
            HW_IMPORT_HWD_YAML => self.call(req, |_, _: HwImportFileParams| -> FakeResult<EmptyResult> {
                Err(hwd_yaml_missing())
            }),
            HW_PROTECT_PLC_CONFIGURATION => self.call(req, |w, p: tia_protocol::HwProtectPlcConfigParams| {
                let mut person = std::mem::take(&mut w.person);
                let r = w.transact(p.dry_run, |m| crate::online::protect(m, &p, &mut person));
                w.person = person;
                r
            }),
            SNAPSHOT_LIST => self.call(req, |w, _: EmptyParams| w.snapshot_list()),
            ONLINE_CONFIGURATION => self.call(req, |w, p: tia_protocol::OnlineConfigParams| {
                let mut r = crate::online::configuration(w.model()?, &p.plc)?;
                if w.cfg.plc_umac {
                    r.access_control = Some("enabled_with_access_control".into());
                }
                if w.is_plc_online(&p.plc) {
                    r.online_state = Some("online".into());
                }
                Ok(r)
            }),
            ONLINE_COMPARE => self.call(req, |w, p: tia_protocol::OnlineCompareParams| {
                let protected = w.cfg.protection();
                let model = w.model()?.clone();
                crate::online::compare(&model, &w.sims, &p, protected, &mut w.person)
            }),
            ONLINE_DOWNLOAD => self.call(req, |w, p: tia_protocol::OnlineDownloadParams| {
                let protected = w.cfg.protection();
                let model = w.model()?.clone();
                let mut r = crate::online::download(&model, &mut w.sims, &p, protected, &mut w.person)?;
                // ADR-0026: if TIA leaves the project online after a download (not seen on V21 + PLCSIM), the real worker goes offline again
                // unless the project was online before (a person in TIA Portal: --plc-online).
                if r.downloaded {
                    r.decisions.push(tia_protocol::DownloadDecision {
                        phase: "post".into(),
                        kind: tia_protocol::ONLINE_STATE_DECISION_KIND.into(),
                        message: Some("the project is online with the CPU after the download".into()),
                        decision: if w.is_plc_online(&p.plc) {
                            tia_protocol::ONLINE_STATE_KEPT_ONLINE
                        } else {
                            tia_protocol::ONLINE_STATE_WENT_OFFLINE
                        }
                        .into(),
                    });
                }
                Ok(r)
            }),
            ONLINE_GO_ONLINE => self.call(req, |w, p: tia_protocol::OnlineGoOnlineParams| {
                let protected = w.cfg.protection();
                let model = w.model()?.clone();
                let before = w.is_plc_online(&p.plc);
                if p.dry_run {
                    crate::online::configuration(&model, &p.plc)?;
                    return Ok(state_change(&p.plc, before, before));
                }
                if !before {
                    crate::online::go_online(&model, &w.sims, &p, protected, &mut w.person)?;
                    w.online.insert(p.plc.clone(), true);
                }
                Ok(state_change(&p.plc, before, true))
            }),
            ONLINE_GO_OFFLINE => self.call(req, |w, p: tia_protocol::OnlineGoOfflineParams| {
                crate::online::configuration(w.model()?, &p.plc)?;
                let before = w.is_plc_online(&p.plc);
                if p.dry_run {
                    return Ok(state_change(&p.plc, before, before));
                }
                w.online.insert(p.plc.clone(), false);
                Ok(state_change(&p.plc, before, false))
            }),
            SIM_STATUS => self.call(req, |w, _: EmptyParams| Ok(w.sims.status())),
            SIM_START => self.call(req, |w, p: tia_protocol::SimStartParams| {
                let dialog = w.cfg.plcsim_license_dialog;
                w.sims.start(&p, dialog)
            }),
            SIM_STOP => self.call(req, |w, p: tia_protocol::SimStopParams| {
                w.sims
                    .stop(&p.instance, p.dry_run)
                    .map(|changed| ChangedResult { changed })
            }),
            SIM_READ_TAGS => self.call(req, |w, p: tia_protocol::SimReadTagsParams| {
                w.sims.read(&p.instance, &p.names)
            }),
            SIM_WRITE_TAGS => self.call(req, |w, p: tia_protocol::SimWriteTagsParams| w.sims.write(&p)),
            UI_SHOW_IN_EDITOR => self.call(req, |w, p: tia_protocol::ShowInEditorParams| w.show_in_editor(p)),
            other => Response::error(
                Some(id),
                RpcError::standard(
                    tia_protocol::jsonrpc::INTERNAL_ERROR,
                    format!("`{other}` is not implemented by the fake worker"),
                ),
            ),
        };
        Action::Reply(resp)
    }

    /// Decode params, apply the fault flags and capability check, then run `f`.
    fn call<P, R, F>(&mut self, req: &Request, f: F) -> Response
    where
        P: DeserializeOwned,
        R: Serialize,
        F: FnOnce(&mut Self, P) -> FakeResult<R>,
    {
        let params: P = match req.params_as() {
            Ok(p) => p,
            Err(e) => {
                return Response::error(
                    Some(req.id),
                    RpcError::invalid_params(format!("invalid params for `{}`: {e}", req.method)),
                );
            }
        };
        // ADR-0020: with transactions on, a transactional write is atomic (the open project is put
        // back when it fails, like the rollback of an Openness transaction) and every write is counted.
        let tx = if self.transactions {
            tia_protocol::transaction_use(&req.method, &req.params)
        } else {
            tia_protocol::TransactionUse::None
        };
        let before = match tx {
            tia_protocol::TransactionUse::Transaction => self.open_project_clone(),
            _ => None,
        };
        let outcome = self
            .precheck(&req.method)
            .and_then(|()| self.person_or_crash(&req.method))
            .and_then(|()| f(self, params));
        // Like the real worker (verified-facts, ADR-0020): `blocks.import_sd` commits its import before it
        // compiles, so a compile failure keeps the import (a new block is deleted again by the call itself).
        let committed = outcome.is_ok()
            || (req.method == "blocks.import_sd"
                && matches!(&outcome, Err(e) if e.code == ErrorCode::CompileFailed));
        self.record_transaction(tx, &req.method, &req.params, committed, before);
        match outcome {
            Ok(r) => match serde_json::to_value(&r) {
                Ok(v) => Response::ok(req.id, v),
                Err(e) => {
                    log(&format!("serialization failure for request {}: {e}", req.id));
                    Response::error(
                        Some(req.id),
                        RpcError::standard(
                            tia_protocol::jsonrpc::INTERNAL_ERROR,
                            "result serialization failed",
                        ),
                    )
                }
            },
            Err(e) => Response::error(Some(req.id), e.into_rpc()),
        }
    }

    fn precheck(&self, method: &str) -> FakeResult<()> {
        if method.starts_with("worker.") {
            return Ok(());
        }
        // A modal dialog only blocks calls that reach TIA Portal: the supervisor handshake
        // (`session.configure` only sets the export folder) and `session.status` keep working.
        if self.cfg.dialog_block && method != SESSION_STATUS && method != SESSION_CONFIGURE {
            return Err(FakeError::new(
                ErrorCode::TiaDialogBlocked,
                "a modal TIA Portal dialog blocks the Openness call (simulated by --dialog-block)",
            )
            .with_hint("close the dialog in TIA Portal, then retry"));
        }
        if self.cfg.awaiting_approval && (method == SESSION_LAUNCH || method == SESSION_ATTACH) {
            return Err(FakeError::new(
                ErrorCode::AwaitingUserApproval,
                "waiting for the Openness first-connection approval (simulated by --awaiting-approval)",
            )
            .with_hint("approve the Openness access prompt in TIA Portal, then retry"));
        }
        // blocks.export(_many) check the capability of the requested format instead (see `export`).
        if method != BLOCKS_EXPORT
            && method != BLOCKS_EXPORT_MANY
            && let Some(spec) = method_spec(method)
        {
            self.require_capability(spec.capability)?;
        }
        Ok(())
    }

    // ----------------------------------------------------------------------------------------
    // worker.* / session.*

    fn hello(&mut self, p: HelloParams) -> FakeResult<HelloResult> {
        if p.protocol_version != PROTOCOL_VERSION {
            log(&format!(
                "client {} speaks protocol {}, this worker speaks {PROTOCOL_VERSION}",
                p.client, p.protocol_version
            ));
        }
        self.hello_done = true;
        Ok(HelloResult {
            protocol_version: PROTOCOL_VERSION,
            worker: "tia-fake-worker".into(),
            worker_version: env!("CARGO_PKG_VERSION").into(),
            tia_version: self.cfg.version.as_str().into(),
            tia_build: None,
            pid: std::process::id(),
            capabilities: self.capabilities(),
            features: [
                FEATURE_UI_PROBE,
                tia_protocol::FEATURE_SHUTDOWN_KEEP_UNSAVED,
                tia_protocol::FEATURE_SHUTDOWN_KEEP_UI,
            ]
            .into_iter()
            .filter(|f| !self.cfg.no_feature.contains(*f))
            .map(str::to_owned)
            .collect(),
        })
    }

    /// `worker.shutdown` (ADR-0027 and its amendment of 2026-12-10), like the real worker:
    /// - `keep_ui`: a launched TIA WITH user interface is always left running (`kept_open`), with or
    ///   without unsaved changes or an open project (`unsaved_changes` says which);
    /// - `keep_unsaved` (older behaviour): a launched TIA with user interface is left running only when
    ///   its project has unsaved changes; a headless one with unsaved changes cannot outlive its worker
    ///   (T3 V21): it is closed and the result says `unsaved_lost`.
    fn shutdown(&mut self, p: tia_protocol::ShutdownParams) -> DisconnectResult {
        let Some(c) = self.conn.filter(|c| c.mode == SessionMode::Launched) else {
            if let Some(c) = self.conn {
                log(&format!(
                    "shutdown: leaving attached TIA Portal pid {} running",
                    c.pid
                ));
            }
            return self.disconnect();
        };
        let (ui, has_project, modified) = self.processes.get(&c.pid).map_or((false, false, false), |pr| {
            (
                pr.ui,
                pr.project.is_some(),
                pr.project.as_ref().is_some_and(|o| o.modified),
            )
        });
        // --modified-unreadable: IsModified throws (disposed project); treated as changed, reported as unknown.
        let unknown = has_project && self.cfg.modified_unreadable;
        let unsaved = modified || unknown;
        if !ui && unsaved && p.keep_unsaved {
            log(&format!(
                "shutdown: TIA Portal pid {} has no user interface and {}unsaved changes: closed, changes LOST",
                c.pid,
                if unknown { "possibly (state unknown) " } else { "" }
            ));
            let mut r = self.disconnect();
            r.unsaved_lost = true;
            r.unsaved_unknown = unknown;
            return r;
        }
        if ui && (p.keep_ui || (p.keep_unsaved && unsaved)) {
            self.conn = None;
            self.snapshots.clear();
            if let Some(pr) = self.processes.get_mut(&c.pid) {
                pr.launched_by_us = false;
            }
            log(&format!(
                "shutdown: TIA Portal pid {} has a user interface; left running{}",
                c.pid,
                if unknown {
                    " (unsaved changes unknown)"
                } else if unsaved {
                    " with unsaved changes"
                } else {
                    ""
                }
            ));
            return DisconnectResult {
                closed: Some(DisconnectClose::KeptOpen),
                tia_pid: Some(c.pid),
                unsaved_lost: false,
                unsaved_changes: unsaved && !unknown,
                unsaved_unknown: unknown,
            };
        }
        self.disconnect()
    }

    fn configure(&mut self, p: ConfigureParams) -> FakeResult<EmptyResult> {
        let dir = PathBuf::from(&p.export_dir);
        if !dir.is_absolute() {
            return Err(FakeError::validation(format!(
                "export_dir `{}` must be absolute",
                p.export_dir
            )));
        }
        std::fs::create_dir_all(&dir).map_err(|e| {
            FakeError::validation(format!("cannot create export_dir `{}`: {e}", p.export_dir))
        })?;
        self.export_dir = Some(dir);
        self.transactions = p.transactions == Some(true);
        Ok(EmptyResult {})
    }

    fn tx_stats_now(&self) -> tia_protocol::TransactionStats {
        tia_protocol::TransactionStats {
            enabled: self.transactions,
            ..self.tx_stats.clone()
        }
    }

    /// The open project (with its modified flag), for the rollback of a failed transactional call.
    fn open_project_clone(&self) -> Option<(u32, OpenProject)> {
        let c = self.conn?;
        let p = self.processes.get(&c.pid)?.project.clone()?;
        Some((c.pid, p))
    }

    fn record_transaction(
        &mut self,
        tx: tia_protocol::TransactionUse,
        method: &str,
        params: &serde_json::Value,
        ok: bool,
        before: Option<(u32, OpenProject)>,
    ) {
        use tia_protocol::{TransactionOutcome, TransactionRecord, TransactionUse};
        let outcome = match (tx, ok) {
            (TransactionUse::None, _) => return,
            (TransactionUse::NotTransactional, true) => TransactionOutcome::NotTransactional,
            (TransactionUse::NotTransactional, false) => return,
            (TransactionUse::Transaction, true) => TransactionOutcome::Committed,
            (TransactionUse::Transaction, false) => {
                if let Some((pid, p)) = before
                    && let Some(proc_) = self.processes.get_mut(&pid)
                    && proc_
                        .project
                        .as_ref()
                        .is_some_and(|o| o.model.path == p.model.path)
                {
                    proc_.project = Some(p);
                }
                TransactionOutcome::RolledBack
            }
        };
        let s = &mut self.tx_stats;
        match outcome {
            TransactionOutcome::Committed => s.committed += 1,
            TransactionOutcome::RolledBack => s.rolled_back += 1,
            TransactionOutcome::RetriedWithoutTransaction => s.retried_without_transaction += 1,
            TransactionOutcome::NotTransactional => s.not_transactional += 1,
        }
        s.last = Some(TransactionRecord {
            method: method.to_owned(),
            label: tia_protocol::transaction_label(method, params),
            outcome,
        });
    }

    pub fn status(&self) -> SessionStatus {
        if let Some(c) = self.conn
            && self.conn_lost
        {
            // Like the real worker: the connection is lost, the process still runs.
            return SessionStatus {
                connected: false,
                mode: c.mode,
                tia_pid: Some(c.pid),
                ui: self.processes.get(&c.pid).map(|p| p.ui),
                project: None,
                transactions: Some(self.tx_stats_now()),
                degraded: Some(true),
                degraded_reason: Some(format!(
                    "the connection to TIA Portal pid {} was lost, but its process still runs",
                    c.pid
                )),
                tia_exited: Some(false),
                project_closed_in_tia: None,
            };
        }
        match self.conn {
            None => match &self.lost {
                // ADR-0019 amendment 2026-12-14: the TIA Portal of the session exited; reported until the next
                // launch / attach / disconnect.
                Some(l) => SessionStatus {
                    connected: false,
                    mode: l.mode,
                    tia_pid: Some(l.pid),
                    ui: Some(l.ui),
                    project: None,
                    transactions: Some(self.tx_stats_now()),
                    degraded: Some(true),
                    degraded_reason: Some(l.reason.clone()),
                    tia_exited: Some(true),
                    project_closed_in_tia: None,
                },
                None => SessionStatus {
                    connected: false,
                    mode: SessionMode::None,
                    tia_pid: None,
                    ui: None,
                    project: None,
                    transactions: Some(self.tx_stats_now()),
                    degraded: None,
                    degraded_reason: None,
                    tia_exited: None,
                    project_closed_in_tia: None,
                },
            },
            Some(c) => {
                let proc_ = &self.processes[&c.pid];
                SessionStatus {
                    connected: true,
                    mode: c.mode,
                    tia_pid: Some(c.pid),
                    ui: Some(proc_.ui),
                    project: proc_.project.as_ref().map(|o| ProjectInfo {
                        name: o.model.name.clone(),
                        path: o.model.path.clone(),
                        modified: o.modified,
                        editing_culture: Some("en-US".into()),
                    }),
                    transactions: Some(self.tx_stats_now()),
                    degraded: None,
                    degraded_reason: None,
                    tia_exited: None,
                    project_closed_in_tia: if proc_.project.is_none() {
                        self.closed_in_tia.clone()
                    } else {
                        None
                    },
                }
            }
        }
    }

    /// `--project-closed-in-tia-on` / `--tia-exits-on` / `--connection-lost-on` (each consumed on use; ADR-0019
    /// amendment 2026-12-14). A lost connection fails every call that needs TIA Portal until attach / launch /
    /// disconnect.
    fn person_or_crash(&mut self, method: &str) -> FakeResult<()> {
        if self.cfg.connection_lost_on.as_deref() == Some(method) && self.conn.is_some() {
            self.cfg.connection_lost_on = None;
            self.conn_lost = true;
            self.snapshots.clear();
            log("the connection to TIA Portal is lost, its process still runs (--connection-lost-on)");
        }
        if self.conn_lost
            && let Some(c) = self.conn
            && !matches!(
                method,
                SESSION_STATUS
                    | SESSION_CONFIGURE
                    | SESSION_LIST_RUNNING
                    | SESSION_LAUNCH
                    | SESSION_ATTACH
                    | SESSION_DISCONNECT
            )
            && !method.starts_with("worker.")
        {
            return Err(FakeError::new(
                ErrorCode::NotConnected,
                format!(
                    "the connection to TIA Portal pid {} was lost, but its process still runs",
                    c.pid
                ),
            )
            .with_hint(connection_lost_hint(c.pid))
            .with_details(json!({ "tia_pid": c.pid, "tia_exited": false })));
        }
        if self.cfg.project_closed_in_tia_on.as_deref() == Some(method)
            && let Some(c) = self.conn
        {
            self.cfg.project_closed_in_tia_on = None;
            if let Some(pr) = self.processes.get_mut(&c.pid)
                && let Some(open) = pr.project.take()
            {
                log(&format!(
                    "the person closed `{}` in TIA Portal pid {} (--project-closed-in-tia-on)",
                    open.model.path, c.pid
                ));
                self.closed_in_tia = Some(open.model.path);
                self.snapshots.clear();
            }
        }
        if self.cfg.tia_exits_on.as_deref() == Some(method)
            && let Some(c) = self.conn
        {
            self.cfg.tia_exits_on = None;
            // The process is gone with everything not saved; projects saved before stay "on disk".
            let ui = self.processes.remove(&c.pid).is_some_and(|p| p.ui);
            self.conn = None;
            self.snapshots.clear();
            self.closed_in_tia = None;
            let reason = format!(
                "TIA Portal pid {} exited (closed or crashed) during `{method}`: {NON_RECOVERABLE_MESSAGE}",
                c.pid
            );
            log(&format!("{reason} (--tia-exits-on)"));
            self.lost = Some(LostSession {
                pid: c.pid,
                mode: c.mode,
                ui,
                reason: reason.clone(),
            });
            return Err(FakeError::new(ErrorCode::NotConnected, reason)
                .with_hint(TIA_EXITED_HINT)
                .with_details(json!({ "tia_pid": c.pid, "tia_exited": true, "method": method })));
        }
        Ok(())
    }

    /// `NOT_CONNECTED`, naming the TIA Portal that exited if that is why (same texts as the real worker).
    fn not_connected(&self) -> FakeError {
        match &self.lost {
            Some(l) => FakeError::new(ErrorCode::NotConnected, l.reason.clone())
                .with_hint(TIA_EXITED_HINT)
                .with_details(json!({ "tia_pid": l.pid, "tia_exited": true })),
            None => FakeError::new(ErrorCode::NotConnected, "not connected to TIA Portal")
                .with_hint("call session.launch or session.attach first"),
        }
    }

    /// `NO_PROJECT_OPEN`, naming the project the person closed in TIA Portal if that is why.
    fn no_project(&self) -> FakeError {
        match &self.closed_in_tia {
            Some(p) => FakeError::new(
                ErrorCode::NoProjectOpen,
                format!("no project is open: `{p}` was closed in TIA Portal (not through tia-mcp)"),
            )
            .with_hint(PROJECT_CLOSED_HINT)
            .with_details(json!({ "reason": "closed_in_tia", "path": p })),
            None => FakeError::new(ErrorCode::NoProjectOpen, "no project is open")
                .with_hint("call session.open_project first"),
        }
    }

    fn list_running(&self) -> ListRunningResult {
        ListRunningResult {
            processes: self
                .processes
                .iter()
                .map(|(&pid, p)| RunningProcess {
                    pid,
                    project_path: p.project.as_ref().map(|o| o.model.path.clone()),
                    mode: if p.ui {
                        ProcessMode::Ui
                    } else {
                        ProcessMode::Headless
                    },
                })
                .collect(),
        }
    }

    /// Refuses a second connection; a session whose TIA Portal exited is forgotten (ADR-0019 amendment
    /// 2026-12-14: launch / attach work at once after a crash, no disconnect needed).
    fn ensure_disconnected(&mut self) -> FakeResult<()> {
        match self.conn {
            Some(c) if self.conn_lost && c.mode == SessionMode::Attached => {
                // Like the real worker: a lost attached session is detached before connecting again.
                log(&format!(
                    "detaching from TIA Portal pid {} (connection lost) before connecting again",
                    c.pid
                ));
                self.conn = None;
                self.conn_lost = false;
                self.closed_in_tia = None;
                Ok(())
            }
            Some(c) if self.conn_lost => Err(FakeError::validation(format!(
                "the connection to TIA Portal pid {} was lost, but its process still runs",
                c.pid
            ))
            .with_hint(format!(
                "{}; session.disconnect closes the TIA Portal pid {} this worker launched (save there first)",
                connection_lost_hint(c.pid),
                c.pid
            ))),
            Some(c) => Err(
                FakeError::validation(format!("already connected to TIA Portal pid {}", c.pid))
                    .with_hint("call session.disconnect first"),
            ),
            None => {
                if let Some(l) = self.lost.take() {
                    log(&format!(
                        "forgetting the session of exited TIA Portal pid {}",
                        l.pid
                    ));
                }
                self.closed_in_tia = None;
                Ok(())
            }
        }
    }

    fn launch(&mut self, p: LaunchParams) -> FakeResult<SessionStatus> {
        self.ensure_disconnected()?;
        let pid = self.next_pid;
        self.next_pid += 1;
        self.processes.insert(
            pid,
            TiaProcess {
                ui: p.ui,
                launched_by_us: true,
                project: None,
                shown: Vec::new(),
                in_front: false,
            },
        );
        self.conn = Some(Connection {
            pid,
            mode: SessionMode::Launched,
        });
        log(&format!("launched fake TIA Portal pid {pid} (ui={})", p.ui));
        Ok(self.status())
    }

    fn attach(&mut self, p: AttachParams) -> FakeResult<SessionStatus> {
        if let Some(t) = p.timeout_s
            && !(1..=ATTACH_MAX_TIMEOUT_S).contains(&t)
        {
            return Err(FakeError::validation(format!(
                "timeout_s must be 1..={ATTACH_MAX_TIMEOUT_S}, got {t}"
            )));
        }
        // ADR-0019 amendment 2026-12-14: attaching again to the pid of this session keeps the session (the
        // real worker first forgets a project closed in TIA Portal and adopts the one open there).
        if let Some(c) = self.conn
            && p.pid == Some(c.pid)
        {
            if self.conn_lost {
                // Connection lost, process still running: connect to it again, the mode (ownership) stays.
                self.conn_lost = false;
                log(&format!(
                    "connected again to TIA Portal pid {}; the lost connection was dropped",
                    c.pid
                ));
            }
            if self.processes.get(&c.pid).is_some_and(|pr| pr.project.is_some()) {
                self.closed_in_tia = None;
            }
            log(&format!(
                "already connected to TIA Portal pid {}: session kept",
                c.pid
            ));
            return Ok(self.status());
        }
        self.ensure_disconnected()?;
        let pid = match p.pid {
            Some(pid) => {
                if !self.processes.contains_key(&pid) {
                    return Err(FakeError::new(
                        ErrorCode::NotFound,
                        format!("no TIA Portal process with pid {pid}"),
                    )
                    .with_details(json!({ "pid": pid })));
                }
                pid
            }
            // Same order as the real worker: processes with an open project first, then by pid.
            None => self
                .processes
                .iter()
                .filter(|(_, pr)| pr.project.is_some())
                .chain(self.processes.iter().filter(|(_, pr)| pr.project.is_none()))
                .map(|(&pid, _)| pid)
                .next()
                .ok_or_else(|| {
                    FakeError::new(ErrorCode::NotFound, "no TIA Portal process is running")
                        .with_hint("call session.launch instead")
                })?,
        };
        self.conn = Some(Connection {
            pid,
            mode: SessionMode::Attached,
        });
        Ok(self.status())
    }

    /// Disconnect; closes the TIA process only if this worker launched it (a fake process always
    /// exits at once: `closed = clean`). Nothing to report when not connected.
    pub fn disconnect(&mut self) -> DisconnectResult {
        let Some(c) = self.conn.take() else {
            // The TIA Portal of the session exited: nothing to close (like the real worker).
            self.closed_in_tia = None;
            return match self.lost.take() {
                Some(l) => DisconnectResult {
                    closed: Some(DisconnectClose::Exited),
                    tia_pid: Some(l.pid),
                    unsaved_lost: false,
                    unsaved_changes: false,
                    unsaved_unknown: false,
                },
                None => DisconnectResult::default(),
            };
        };
        self.snapshots.clear();
        self.closed_in_tia = None;
        self.conn_lost = false;
        let closed = match self.processes.get(&c.pid) {
            Some(p) if p.launched_by_us => {
                self.processes.remove(&c.pid);
                log(&format!(
                    "closed fake TIA Portal pid {} (launched by this worker)",
                    c.pid
                ));
                DisconnectClose::Clean
            }
            _ => {
                self.detached_without_close += 1;
                log(&format!(
                    "detached from TIA Portal pid {} without closing it",
                    c.pid
                ));
                DisconnectClose::Detached
            }
        };
        DisconnectResult {
            closed: Some(closed),
            tia_pid: Some(c.pid),
            unsaved_lost: false,
            unsaved_changes: false,
            unsaved_unknown: false,
        }
    }

    /// `ui.show_in_editor`: like the real worker, only in a session with a user interface; the
    /// object or its nearest showable ancestor is "opened" (recorded in the process).
    fn show_in_editor(
        &mut self,
        p: tia_protocol::ShowInEditorParams,
    ) -> FakeResult<tia_protocol::ShowInEditorResult> {
        use tia_protocol::{HwView, ShowInEditorResult, ShownKind};
        let model = self.model()?;
        let c = self.conn.expect("model() checked the connection");
        if !self.processes[&c.pid].ui {
            return Err(no_ui_error());
        }
        let (shown, kind) = match &p.path {
            None => {
                let view = p.view.ok_or_else(|| {
                    FakeError::validation("give a path, or a view to open the hardware editor of the project")
                })?;
                let mut r = ShowInEditorResult {
                    shown: None,
                    kind: ShownKind::HwEditor,
                    view: Some(view),
                    focused: None,
                    foreground: None,
                };
                let proc = self.process_mut()?;
                proc.shown.push(format!("hw_editor:{}", view.as_str()));
                fake_focus(proc, p.focus, &mut r);
                return Ok(r);
            }
            Some(path) => {
                let mut node = model.resolve(path)?;
                let mut at = path.clone();
                loop {
                    let kind = match node {
                        Node::Block { .. } => Some(ShownKind::Block),
                        Node::TagTable { .. } => Some(ShownKind::TagTable),
                        Node::Udt { .. } => Some(ShownKind::PlcType),
                        Node::Device { ref item, .. } if item.is_empty() => Some(ShownKind::Device),
                        _ => None,
                    };
                    if let Some(k) = kind {
                        break (at, k);
                    }
                    let Some(parent) = at.parent() else {
                        return Err(FakeError::validation(format!(
                            "`{path}` is not a block, tag table, PLC data type, watch / force table or \
                             device, and has no such ancestor"
                        ))
                        .with_details(json!({ "path": path.to_string(), "kind": model.kind(&node) })));
                    };
                    node = model.resolve(&parent)?;
                    at = parent;
                }
            }
        };
        if p.view.is_some() && kind != ShownKind::Device {
            return Err(FakeError::validation(format!(
                "view applies to devices only; `{shown}` is a {}",
                serde_json::to_value(kind)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default()
            )));
        }
        let view: Option<HwView> = p.view;
        let proc = self.process_mut()?;
        proc.shown.push(shown.to_string());
        log(&format!("shown in editor: {shown}"));
        let mut r = ShowInEditorResult {
            shown: Some(shown),
            kind,
            view,
            focused: None,
            foreground: None,
        };
        fake_focus(proc, p.focus, &mut r);
        Ok(r)
    }

    /// Paths opened by `ui.show_in_editor` in the connected TIA process (tests).
    pub fn shown_in_editor(&self) -> Vec<String> {
        self.conn
            .and_then(|c| self.processes.get(&c.pid))
            .map(|p| p.shown.clone())
            .unwrap_or_default()
    }

    fn process_mut(&mut self) -> FakeResult<&mut TiaProcess> {
        let c = self.conn.ok_or_else(|| self.not_connected())?;
        Ok(self.processes.get_mut(&c.pid).expect("connected process exists"))
    }

    fn open_project_ref(&self) -> FakeResult<&OpenProject> {
        let c = self.conn.ok_or_else(|| self.not_connected())?;
        self.processes[&c.pid]
            .project
            .as_ref()
            .ok_or_else(|| self.no_project())
    }

    fn open_project_mut(&mut self) -> FakeResult<&mut OpenProject> {
        let no_project = self.no_project();
        self.process_mut()?.project.as_mut().ok_or(no_project)
    }

    fn model(&self) -> FakeResult<&FakeProject> {
        Ok(&self.open_project_ref()?.model)
    }

    /// Load a project "from disk".
    fn load(&self, path: &str) -> FakeResult<FakeProject> {
        let ext = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let is_project_ext =
            ext.len() > 2 && ext.starts_with("ap") && ext[2..].bytes().all(|b| b.is_ascii_digit());
        if !is_project_ext {
            return Err(
                FakeError::validation(format!("`{path}` is not a TIA Portal project file (.apNN)"))
                    .with_details(json!({ "path": path })),
            );
        }
        if ext != self.cfg.version.project_extension() {
            return Err(FakeError::new(
                ErrorCode::UnsupportedOnVersion,
                format!(
                    "project `{path}` (.{ext}) cannot be opened by TIA Portal {}",
                    self.cfg.version.as_str()
                ),
            )
            .with_details(json!({ "path": path, "tia_version": self.cfg.version.as_str() })));
        }
        // A real project file wins over the in-memory "disk": it may have been replaced on the
        // real file system (e.g. by the MCP layer's promote) since it was saved.
        if Path::new(path).is_file() {
            let bytes = std::fs::read(path).map_err(|e| {
                FakeError::new(ErrorCode::Internal, format!("cannot read `{path}`: {e}"))
                    .with_details(json!({ "path": path }))
            })?;
            if !bytes.iter().all(u8::is_ascii_whitespace) {
                let mut m: FakeProject = serde_json::from_slice(&bytes).map_err(|e| {
                    FakeError::validation(format!("`{path}` is not a fake project file: {e}"))
                        .with_details(json!({ "path": path }))
                })?;
                // Like TIA: the project's name and path come from where it was opened.
                m.name = file_stem(path);
                m.path = path.to_owned();
                return Ok(m);
            }
        } else if let Some(saved) = self.disk.get(&normalize(path)) {
            return Ok(saved.clone());
        }
        let known = KNOWN_FIXTURES.iter().any(|k| normalize(k) == normalize(path));
        if known || Path::new(path).is_file() {
            let mut m = FakeProject::sample();
            m.name = file_stem(path);
            m.path = path.to_owned();
            return Ok(m);
        }
        Err(FakeError::not_found(path))
    }

    fn open_project(&mut self, p: OpenProjectParams) -> FakeResult<SessionStatus> {
        if self.process_mut()?.project.is_some() {
            return Err(FakeError::validation("a project is already open")
                .with_hint("call session.close_project first"));
        }
        let model = self.load(&p.path)?;
        self.process_mut()?.project = Some(OpenProject {
            model,
            modified: false,
        });
        Ok(self.status())
    }

    fn create_project(&mut self, p: CreateProjectParams) -> FakeResult<SessionStatus> {
        if self.process_mut()?.project.is_some() {
            return Err(FakeError::validation("a project is already open")
                .with_hint("call session.close_project first"));
        }
        if p.name.is_empty() || p.name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
            return Err(FakeError::validation(format!(
                "invalid project name `{}`",
                p.name
            )));
        }
        let dir = p.dir.trim_end_matches(['/', '\\']);
        let ext = self.cfg.version.project_extension();
        let path = format!("{dir}\\{0}\\{0}.{ext}", p.name);
        if self.disk.contains_key(&normalize(&path)) || Path::new(&path).exists() {
            return Err(FakeError::new(
                ErrorCode::AlreadyExists,
                format!("project `{path}` already exists"),
            )
            .with_details(json!({ "path": path })));
        }
        if p.dry_run {
            return Ok(self.status());
        }
        let model = FakeProject::empty(&p.name, &path);
        self.disk.insert(normalize(&path), model.clone());
        self.process_mut()?.project = Some(OpenProject {
            model,
            modified: false,
        });
        Ok(self.status())
    }

    /// `session.retrieve_archive`: a fake archive is one of [`KNOWN_ARCHIVES`] (virtual) or any
    /// real file named `*.zapNN` (e.g. a JSON project file renamed). A real archive is copied to
    /// `<target_dir>\<stem>.apNN` (the only file-system write besides exports); the retrieved
    /// project is the sample project, open and unmodified. The archive is never modified.
    fn retrieve_archive(&mut self, p: RetrieveArchiveParams) -> FakeResult<RetrieveArchiveResult> {
        if self.process_mut()?.project.is_some() {
            return Err(FakeError::validation("a project is already open")
                .with_hint("call session.close_project first"));
        }
        let worker = self.cfg.version.major();
        let Some(src) = archive_major_version(&p.archive) else {
            return Err(FakeError::validation(format!(
                "`{}` is not a TIA Portal project archive (.zapNN)",
                p.archive
            ))
            .with_details(json!({ "archive": p.archive })));
        };
        let details = json!({ "archive": p.archive, "source_version": format!("V{src}"),
                              "tia_version": self.cfg.version.as_str() });
        if src > worker {
            return Err(FakeError::validation(format!(
                "archive `{}` (V{src}) is newer than TIA Portal {}",
                p.archive,
                self.cfg.version.as_str()
            ))
            .with_details(details));
        }
        if src < worker && !p.upgrade {
            return Err(FakeError::validation(format!(
                "archive `{}` (V{src}) is older than TIA Portal {} and must be upgraded",
                p.archive,
                self.cfg.version.as_str()
            ))
            .with_hint("pass upgrade:true")
            .with_details(details));
        }
        let real = Path::new(&p.archive).is_file();
        let known = KNOWN_ARCHIVES
            .iter()
            .any(|k| normalize(k) == normalize(&p.archive));
        if !real && !known {
            return Err(FakeError::not_found(&p.archive));
        }
        let target = p.target_dir.trim_end_matches(['/', '\\']);
        let prefix = format!("{}\\", normalize(target));
        let used = target.is_empty()
            || Path::new(target).is_file()
            || self.disk.keys().any(|k| k.starts_with(&prefix))
            || Path::new(target)
                .read_dir()
                .map(|mut d| d.next().is_some())
                .unwrap_or(false);
        if used {
            return Err(FakeError::validation(format!(
                "target directory `{}` must not exist or be empty",
                p.target_dir
            ))
            .with_hint("choose a new or empty target_dir")
            .with_details(json!({ "target_dir": p.target_dir })));
        }
        let stem = Path::new(&p.archive.replace('\\', "/"))
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Project")
            .to_owned();
        let path = format!("{target}\\{stem}.{}", self.cfg.version.project_extension());
        let upgraded = src < worker;
        let result = |status| RetrieveArchiveResult {
            status,
            retrieved_from: p.archive.clone(),
            upgraded,
            source_version: Some(format!("V{src}")),
        };
        if p.dry_run {
            return Ok(result(self.status()));
        }
        if real {
            let io = |e: std::io::Error| {
                FakeError::new(ErrorCode::Internal, format!("retrieve failed: {e}"))
                    .with_details(json!({ "target_dir": p.target_dir }))
            };
            std::fs::create_dir_all(target).map_err(io)?;
            std::fs::copy(&p.archive, &path).map_err(io)?;
        }
        let mut model = FakeProject::sample();
        model.name = stem;
        model.path = path.clone();
        self.disk.insert(normalize(&path), model.clone());
        self.process_mut()?.project = Some(OpenProject {
            model,
            modified: false,
        });
        Ok(result(self.status()))
    }

    /// Save; `changed` = there were unsaved modifications. Saving never changes `project.hash`.
    fn save(&mut self, p: SaveParams) -> FakeResult<ChangedResult> {
        let open = self.open_project_mut()?;
        let changed = open.modified;
        if p.dry_run {
            return Ok(ChangedResult { changed });
        }
        let model = open.model.clone();
        // A project that exists as a real file is saved into it (canonical JSON of the model), so
        // copies of its folder (working copies, backups) carry the saved state.
        if Path::new(&model.path).is_file() {
            let json = serde_json::to_vec_pretty(&model).expect("model serializes");
            std::fs::write(&model.path, json).map_err(|e| {
                FakeError::new(
                    ErrorCode::Internal,
                    format!("saving `{}` failed: {e}", model.path),
                )
                .with_details(json!({ "path": model.path }))
            })?;
        }
        self.open_project_mut()?.modified = false;
        self.disk.insert(normalize(&model.path), model);
        Ok(ChangedResult { changed })
    }

    /// Run a model write on a clone of the open project; commit it only when `f` succeeds and this
    /// is not a dry run. Failures and dry runs therefore never change `project.hash`.
    fn transact<R>(
        &mut self,
        dry_run: bool,
        f: impl FnOnce(&mut FakeProject) -> FakeResult<R>,
    ) -> FakeResult<R> {
        let open = self.open_project_mut()?;
        let mut scratch = open.model.clone();
        let r = f(&mut scratch)?;
        if !dry_run && scratch != open.model {
            open.model = scratch;
            open.modified = true;
        }
        Ok(r)
    }

    /// `blocks.import_xml`: resolve the document (export id of this session or a file inside the
    /// export folder), apply `--fail-import`, then import on a clone.
    fn import_xml(&mut self, p: ImportXmlParams) -> FakeResult<ImportXmlResult> {
        self.model()?;
        let file = match (&p.export_id, &p.path) {
            (Some(id), None) => self.exports.get(id).cloned().ok_or_else(|| {
                FakeError::new(ErrorCode::NotFound, format!("export `{id}` not found"))
                    .with_details(json!({ "export_id": id }))
            })?,
            (None, Some(path)) => {
                let dir = self.export_dir.clone().ok_or_else(|| {
                    FakeError::validation("no export folder configured")
                        .with_hint("call session.configure first")
                })?;
                let file = PathBuf::from(path);
                if !file.is_absolute() {
                    return Err(FakeError::validation(format!("`{path}` must be absolute")));
                }
                ensure_inside(&dir, &file)?;
                file
            }
            _ => {
                return Err(FakeError::validation(
                    "give exactly one of `export_id` and `path`",
                ));
            }
        };
        let content = std::fs::read_to_string(&file).map_err(|e| {
            FakeError::new(
                ErrorCode::ImportFailed,
                format!("cannot read `{}`: {e}", file.display()),
            )
        })?;
        if self.cfg.fail_import {
            return Err(FakeError::new(
                ErrorCode::ImportFailed,
                "import failed (simulated by --fail-import); the project is unchanged",
            )
            .with_details(json!({ "file": file.to_string_lossy() })));
        }
        let (changed, imported) = self.transact(p.dry_run, |m| {
            m.import_fake_xml(&p.plc, p.group.as_ref(), &content, p.overwrite)
        })?;
        Ok(ImportXmlResult { changed, imported })
    }

    /// `tags.export_table` (§6.9): `PLC_ONLINE` like the other exports (ADR-0026).
    fn export_tag_table(&mut self, table: &tia_protocol::ObjectPath) -> FakeResult<ExportRef> {
        let plc = {
            let m = self.model()?;
            m.plcs[m.resolve_table(table)?.0].name.clone()
        };
        if self.is_plc_online(&plc) {
            return Err(FakeError::new(
                ErrorCode::PlcOnline,
                tia_protocol::plc_online_message(&plc, "tag table export"),
            )
            .with_hint(tia_protocol::PLC_ONLINE_HINT)
            .with_details(json!({"plc": plc, "online_state": "online", "operation": "tag table export"})));
        }
        let rendered = self.model()?.render_tag_table_export(table)?;
        self.write_export(rendered)
    }

    /// `tags.import_table` (§6.9): the file as for `blocks.import_xml` (export id or a path in the
    /// export folder).
    fn import_tag_table(
        &mut self,
        p: tia_protocol::ImportTableParams,
    ) -> FakeResult<tia_protocol::ImportTableResult> {
        self.model()?;
        let file = match (&p.export_id, &p.path) {
            (Some(id), None) => self.exports.get(id).cloned().ok_or_else(|| {
                FakeError::new(ErrorCode::NotFound, format!("export `{id}` not found"))
                    .with_details(json!({ "export_id": id }))
            })?,
            (None, Some(path)) => {
                let dir = self.export_dir.clone().ok_or_else(|| {
                    FakeError::validation("no export folder configured")
                        .with_hint("call session.configure first")
                })?;
                let file = PathBuf::from(path);
                if !file.is_absolute() {
                    return Err(FakeError::validation(format!("`{path}` must be absolute")));
                }
                ensure_inside(&dir, &file)?;
                file
            }
            _ => {
                return Err(FakeError::validation(
                    "give exactly one of `export_id` and `path`",
                ));
            }
        };
        let content = std::fs::read_to_string(&file).map_err(|e| {
            FakeError::new(
                ErrorCode::ImportFailed,
                format!("cannot read `{}`: {e}", file.display()),
            )
        })?;
        if self.cfg.fail_import {
            return Err(FakeError::new(
                ErrorCode::ImportFailed,
                "import failed (simulated by --fail-import); the project is unchanged",
            ));
        }
        self.transact(p.dry_run, |m| {
            m.import_tag_table(&p.plc, p.group.as_ref(), &content, p.overwrite)
        })
    }

    /// `blocks.import_sd`: import on a clone (a compile failure of a new block is committed as the
    /// rolled-back state and returned as `COMPILE_FAILED`); `--fail-import` fails after validation.
    fn import_sd(&mut self, p: ImportSdParams) -> FakeResult<ImportSdResult> {
        self.model()?;
        // Real V21 (t3-sd-write 2026-12-11): an .s7res holding ids the document does not use is refused.
        if let Some(r) = p.resources.as_deref().filter(|r| !r.trim().is_empty())
            && let Ok(texts) = tia_ir::sd::texts::parse_s7res(r)
            && texts
                .iter()
                .any(|t| !p.document.contains(&format!("\"{}\"", t.id)))
        {
            return Err(FakeError::new(
                ErrorCode::ImportFailed,
                format!("importing `{}.s7dcl` failed (fake)", p.name),
            )
            .with_details(json!({
                "name": p.name,
                "messages": ["Import failed because the Mlc ids present in the resource file do not match the Mlc ids of the source file (fake)"],
            })));
        }
        if self.cfg.fail_import {
            // Validate first so that malformed requests keep their own error code.
            let mut scratch = self.model()?.clone();
            scratch.import_sd(&p.plc, p.group.as_ref(), &p.name, &p.document, p.overwrite)?;
            return Err(FakeError::new(
                ErrorCode::ImportFailed,
                "import failed (simulated by --fail-import); the project is unchanged",
            )
            .with_details(json!({ "name": p.name, "messages": ["simulated import failure"] })));
        }
        self.transact(p.dry_run, |m| {
            let r = m.import_sd(&p.plc, p.group.as_ref(), &p.name, &p.document, p.overwrite)?;
            if matches!(r, crate::model_m2::SourceOutcome::Generated(_)) {
                m.set_sd_resources(&p.plc, &p.name, p.resources.as_deref());
            }
            Ok(r)
        })
        .and_then(crate::model_m2::SourceOutcome::into_result)
        .map(|mut r| {
            if p.dry_run {
                r.compile = None;
            }
            r
        })
    }

    /// The open project, if any; `NOT_CONNECTED` without a connection (the catalog needs TIA
    /// Portal, not a project).
    fn open_project_or_none(&self) -> FakeResult<Option<&FakeProject>> {
        let c = self.conn.ok_or_else(|| self.not_connected())?;
        Ok(self.processes[&c.pid].project.as_ref().map(|p| &p.model))
    }

    /// `hw.import_aml`: the file is an export of this session or an absolute path; dry runs only
    /// check that it exists; `--fail-import` fails before any change.
    fn import_aml(&mut self, p: HwImportAmlParams) -> FakeResult<HwImportAmlResult> {
        self.model()?;
        let file = match (&p.export_id, &p.path) {
            (Some(id), None) => self.exports.get(id).cloned().ok_or_else(|| {
                FakeError::new(
                    ErrorCode::NotFound,
                    format!("export `{id}` is unknown in this session"),
                )
                .with_details(json!({ "export_id": id }))
            })?,
            (None, Some(path)) => {
                let file = PathBuf::from(path);
                if !file.is_absolute() {
                    return Err(FakeError::validation(format!("path `{path}` must be absolute")));
                }
                file
            }
            _ => {
                return Err(FakeError::validation(
                    "give exactly one of `export_id` and `path`",
                ));
            }
        };
        if !file.is_file() {
            let shown = file.to_string_lossy().into_owned();
            return Err(
                FakeError::new(ErrorCode::NotFound, format!("file `{shown}` not found"))
                    .with_details(json!({ "path": shown })),
            );
        }
        if p.dry_run {
            return Ok(HwImportAmlResult {
                changed: true,
                state: "success".into(),
                errors: 0,
                warnings: 0,
                messages: Vec::new(),
                devices: Vec::new(),
            });
        }
        let content = std::fs::read_to_string(&file).map_err(|e| {
            FakeError::new(
                ErrorCode::ImportFailed,
                format!("cannot read `{}`: {e}", file.display()),
            )
        })?;
        if self.cfg.fail_import {
            return Err(FakeError::new(
                ErrorCode::ImportFailed,
                "AML import failed (simulated by --fail-import); the project is unchanged",
            )
            .with_details(json!({ "messages": ["ERROR: simulated import failure"] })));
        }
        self.transact(false, |m| m.hw_import_aml(&content, p.mode))
    }

    /// ADR-0019 amendment 2026-12-14: a project the person already closed in TIA Portal is not an error.
    fn close_project(&mut self) -> FakeResult<CloseProjectResult> {
        if self.process_mut()?.project.is_none()
            && let Some(path) = self.closed_in_tia.take()
        {
            return Ok(CloseProjectResult {
                already_closed: true,
                note: Some(format!(
                    "`{path}` was already closed in TIA Portal (not through tia-mcp)"
                )),
            });
        }
        self.open_project_mut()?;
        self.process_mut()?.project = None;
        self.closed_in_tia = None;
        self.snapshots.clear();
        Ok(CloseProjectResult::default())
    }

    // ----------------------------------------------------------------------------------------
    // blocks.export

    fn export(&mut self, p: BlockExportParams) -> FakeResult<ExportRef> {
        self.require_capability(p.format.capability_key())?;
        // ADR-0026: like the real worker, after resolving the block (NOT_FOUND first) and without the export time.
        let plc = {
            let m = self.model()?;
            m.plcs[m.resolve_block(&p.path)?.0].name.clone()
        };
        if self.is_plc_online(&plc) {
            return Err(FakeError::new(
                ErrorCode::PlcOnline,
                tia_protocol::plc_online_message(&plc, "block export"),
            )
            .with_hint(tia_protocol::PLC_ONLINE_HINT)
            .with_details(json!({"plc": plc, "online_state": "online", "operation": "block export"})));
        }
        if self.cfg.export_delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(self.cfg.export_delay_ms));
        }
        let rendered = self.model()?.render_export(&p.path, p.format)?;
        if self.cfg.fail_sd_export && p.format == tia_protocol::ExportFormat::SimaticSd {
            return Err(FakeError::new(
                ErrorCode::OpennessException,
                format!(
                    "Error when calling method 'ExportAsDocuments' of type 'Siemens.Engineering.SW.Blocks.PlcBlock' \
                     (`{}`, simulated by --fail-sd-export)",
                    p.path
                ),
            ));
        }
        // A document imported with its .s7res comes back as both, zipped like the real worker does
        // with the files of ExportAsDocuments (`<stem>.s7dcl.zip`).
        if p.format == tia_protocol::ExportFormat::SimaticSd
            && let Some(res) = self.model()?.sd_resources(&p.path)
        {
            let stem = rendered.file_name.trim_end_matches(".s7dcl").to_owned();
            let zip = tia_ir::zip::write_zip(
                &[
                    (&format!("{stem}.s7dcl"), rendered.content.as_bytes()),
                    (&format!("{stem}.s7res"), res.as_bytes()),
                ],
                true,
            );
            return self.write_export_bytes(&format!("{stem}.s7dcl.zip"), "application/zip", zip);
        }
        self.write_export(rendered)
    }

    /// `blocks.export_many`: each item as `blocks.export` with its formats in order; a failing block
    /// becomes an item error (no project / connection errors fail the call, as on the real worker).
    fn export_many(&mut self, p: ExportManyParams) -> FakeResult<ExportManyResult> {
        if p.items.is_empty() || p.items.len() > EXPORT_MANY_MAX_ITEMS {
            return Err(FakeError::validation(format!(
                "items must hold 1..{EXPORT_MANY_MAX_ITEMS} blocks"
            )));
        }
        if p.items
            .iter()
            .any(|i| i.formats.is_empty() || i.formats.len() > 3)
        {
            return Err(FakeError::validation("formats must hold 1..3 export formats"));
        }
        self.model()?;
        let started = std::time::Instant::now();
        let mut items = Vec::with_capacity(p.items.len());
        for it in p.items {
            let t = std::time::Instant::now();
            let mut r = ExportManyResultItem {
                path: it.path.clone(),
                format: None,
                export: None,
                error: None,
                consistent: None,
                modified: None,
                elapsed_ms: 0,
            };
            let item_error = |e: FakeError| ItemError {
                code: e.code.as_str().into(),
                message: e.message,
            };
            let resolved = {
                let m = self.model()?;
                m.resolve_block(&it.path)
                    .map(|(plc, b)| (m.block_token(plc, b), plc, b.name.clone()))
            };
            match resolved {
                Err(e) => r.error = Some(item_error(e)),
                Ok((token, plc, name)) => {
                    r.modified = Some(token);
                    for f in &it.formats {
                        match self.export(BlockExportParams {
                            path: it.path.clone(),
                            format: *f,
                        }) {
                            Ok(x) => {
                                r.export = Some(x);
                                r.format = Some(*f);
                                r.error = None;
                                break;
                            }
                            Err(e) => r.error = Some(item_error(e)),
                        }
                    }
                    if r.export.is_none() {
                        let m = self.model()?;
                        r.consistent = m
                            .find_block_by_name(plc, &name)
                            .map(|b| m.block_errors(plc, b).is_empty() && !m.is_uncompiled(plc, &name));
                    }
                }
            }
            r.elapsed_ms = u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX);
            items.push(r);
        }
        Ok(ExportManyResult {
            items,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    /// Write rendered content into the export dir and remember its export id. The file name carries the
    /// export number (`<stem>-<n>.<ext>`, n = the export id's counter, as the real worker): a later export
    /// of the same object never overwrites the file an earlier export id points to.
    fn write_export(&mut self, rendered: RenderedExport) -> FakeResult<ExportRef> {
        self.write_export_bytes(
            &rendered.file_name,
            rendered.media_type,
            rendered.content.into_bytes(),
        )
    }

    /// [`Self::write_export`] of raw bytes (an SD document zipped with its `.s7res`).
    fn write_export_bytes(
        &mut self,
        file_name: &str,
        media_type: &str,
        bytes: Vec<u8>,
    ) -> FakeResult<ExportRef> {
        let dir = self.export_dir.clone().ok_or_else(|| {
            FakeError::validation("no export folder configured").with_hint("call session.configure first")
        })?;
        let target = dir.join(numbered_file_name(file_name, self.export_counter + 1));
        ensure_inside(&dir, &target)?;
        std::fs::write(&target, &bytes).map_err(|e| {
            let incident = format!("io-{}", self.export_counter + 1);
            log(&format!(
                "incident {incident}: writing {} failed: {e}",
                target.display()
            ));
            FakeError::new(ErrorCode::Internal, "writing the export file failed")
                .with_details(json!({ "incident_id": incident }))
        })?;
        let sha = hex::encode(Sha256::digest(&bytes));
        self.export_counter += 1;
        let export_id = ExportRef::make_export_id(&sha, self.export_counter);
        self.exports.insert(export_id.clone(), target.clone());
        Ok(ExportRef {
            export_id,
            path: target.to_string_lossy().into_owned(),
            bytes: bytes.len() as u64,
            sha256: sha,
            media_type: media_type.into(),
        })
    }

    // ----------------------------------------------------------------------------------------
    // snapshot.*

    fn snapshot_create(&mut self, p: SnapshotCreateParams) -> FakeResult<SnapshotCreateResult> {
        let model = self.model()?.clone();
        let hash = model.hash();
        if p.dry_run {
            return Ok(SnapshotCreateResult {
                snapshot_id: String::new(),
                hash,
            });
        }
        // Like the real worker: the project is saved first, the snapshot is its saved state.
        self.save(SaveParams { dry_run: false })?;
        let hash = if p.skip_hash { String::new() } else { hash };
        self.snapshot_counter += 1;
        let id = format!("snap-{}", self.snapshot_counter);
        log(&format!("snapshot {id} created (label `{}`)", p.label));
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.snapshots.insert(
            id.clone(),
            Snapshot {
                seq: self.snapshot_counter,
                label: p.label,
                created_at: rfc3339_utc(secs),
                model,
            },
        );
        Ok(SnapshotCreateResult {
            snapshot_id: id,
            hash,
        })
    }

    /// Snapshots of the open project, in creation order.
    fn snapshot_list(&self) -> FakeResult<SnapshotListResult> {
        self.model()?;
        let mut v: Vec<(&String, &Snapshot)> = self.snapshots.iter().collect();
        v.sort_by_key(|(_, s)| s.seq);
        Ok(SnapshotListResult {
            snapshots: v
                .into_iter()
                .map(|(id, s)| SnapshotInfo {
                    snapshot_id: id.clone(),
                    label: s.label.clone(),
                    hash: s.model.hash(),
                    created_at: s.created_at.clone(),
                })
                .collect(),
        })
    }

    fn snapshot_restore(&mut self, p: SnapshotRestoreParams) -> FakeResult<SnapshotRestoreResult> {
        self.model()?;
        let snap = self
            .snapshots
            .get(&p.snapshot_id)
            .map(|s| s.model.clone())
            .ok_or_else(|| {
                FakeError::new(
                    ErrorCode::NotFound,
                    format!("snapshot `{}` not found", p.snapshot_id),
                )
                .with_details(json!({ "snapshot_id": p.snapshot_id }))
            })?;
        let hash = snap.hash();
        if !p.dry_run {
            let open = self.open_project_mut()?;
            // Like the real worker: the project folder is replaced and reopened (saved state).
            open.model = snap.clone();
            open.modified = false;
            let path = normalize(&snap.path);
            self.disk.insert(path, snap);
        }
        Ok(SnapshotRestoreResult { hash })
    }
}

/// `hw.export_hwd_yaml` / `hw.import_hwd_yaml` past the capability check (never reached while the
/// capability is unsupported).
fn hwd_yaml_missing() -> FakeError {
    FakeError::new(
        ErrorCode::UnsupportedByApi,
        "HWD YAML export/import is not in the installed Openness API (needs V21.1)",
    )
    .with_hint("use hw.export_aml / hw.import_aml (AutomationML) instead")
}

/// `<stem>.<ext…>` → `<stem>-<n>.<ext…>` (split at the first `.`; stems are file-safe and dot-free).
fn numbered_file_name(file_name: &str, n: u64) -> String {
    match file_name.split_once('.') {
        Some((stem, ext)) => format!("{stem}-{n}.{ext}"),
        None => format!("{file_name}-{n}"),
    }
}

/// Refuse any target that does not lie directly inside the export dir.
fn ensure_inside(dir: &Path, target: &Path) -> FakeResult<()> {
    let refuse = || {
        FakeError::validation(format!(
            "refusing to write outside the export folder: `{}`",
            target.display()
        ))
    };
    let canon_dir = dir.canonicalize().map_err(|_| refuse())?;
    let parent = target.parent().ok_or_else(refuse)?;
    let canon_parent = parent.canonicalize().map_err(|_| refuse())?;
    if canon_parent != canon_dir || target.file_name().is_none() {
        return Err(refuse());
    }
    Ok(())
}

/// Result of `online.go_online` / `online.go_offline` (ADR-0026).
fn state_change(plc: &str, before: bool, after: bool) -> tia_protocol::OnlineStateChangeResult {
    let name = |online: bool| if online { "online" } else { "offline" }.to_owned();
    tia_protocol::OnlineStateChangeResult {
        plc: plc.to_owned(),
        previous_state: Some(name(before)),
        online_state: name(after),
        changed: before != after,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tia_protocol::Outcome;

    fn req(id: u64, method: &str, params: Value) -> Request {
        Request {
            jsonrpc: tia_protocol::JsonRpcVersion,
            id,
            method: method.into(),
            params,
        }
    }

    fn reply(w: &mut Worker, method: &str, params: Value) -> Result<Value, RpcError> {
        match w.handle(&req(1, method, params)) {
            Action::Reply(r) | Action::Exit(r) => r.into_result(),
            Action::Hang => panic!("unexpected hang"),
        }
    }

    fn code(r: Result<Value, RpcError>) -> ErrorCode {
        r.unwrap_err().tia_code()
    }

    fn ready(cfg: FaultConfig) -> Worker {
        let mut w = Worker::new(cfg);
        reply(
            &mut w,
            "worker.hello",
            json!({"protocol_version":1,"client":"test/0"}),
        )
        .unwrap();
        w
    }

    fn with_project() -> Worker {
        let mut w = ready(FaultConfig::default());
        reply(&mut w, "session.launch", json!({"ui":false})).unwrap();
        reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
        .unwrap();
        w
    }

    #[test]
    fn gate_before_hello() {
        let mut w = Worker::new(FaultConfig::default());
        let e = reply(&mut w, "session.status", json!({})).unwrap_err();
        assert_eq!(e.code, -32600);
        assert_eq!(e.tia_code(), ErrorCode::Internal);
        let e = reply(&mut w, "nope", json!({})).unwrap_err();
        assert_eq!(e.code, -32601);
    }

    #[test]
    fn hello_reports_every_capability_key() {
        let mut w = Worker::new(FaultConfig {
            version: TiaVersion::V19,
            no_capability: ["tags.create".to_owned()].into(),
            ..FaultConfig::default()
        });
        let v = reply(&mut w, "worker.hello", json!({"protocol_version":1,"client":"t"})).unwrap();
        let caps = v["capabilities"].as_object().unwrap();
        assert_eq!(caps.len(), CAPABILITY_KEYS.len());
        assert_eq!(v["tia_version"], "V19");
        assert_eq!(caps["block.export.simatic_sd"]["status"], "unsupported");
        assert_eq!(caps["block.export.simatic_sd"]["min_version"], "V21");
        assert_eq!(
            caps["hw.hwd_yaml"]["reason"],
            "needs V21.1: no HWD YAML member in the installed V21.0 Openness assemblies"
        );
        assert_eq!(caps["hw.hwd_yaml"]["min_version"], "V21.1");
        assert_eq!(caps["hw.catalog"]["status"], "supported");
        // M5: the fake simulates online and a PLCSIM Advanced runtime.
        assert_eq!(caps["plcsim_adv"]["status"], "supported");
        assert_eq!(caps["online.download"]["status"], "supported");
        assert_eq!(caps["db.snapshot"]["status"], "unknown");
        assert_eq!(caps["tags.create"]["status"], "unsupported");
        assert_eq!(caps["block.list"]["status"], "supported");
    }

    #[test]
    fn no_project_and_not_connected() {
        let mut w = ready(FaultConfig::default());
        assert_eq!(
            code(reply(&mut w, "project.hash", json!({}))),
            ErrorCode::NotConnected
        );
        reply(&mut w, "session.launch", json!({"ui":true})).unwrap();
        assert_eq!(
            code(reply(&mut w, "project.hash", json!({}))),
            ErrorCode::NoProjectOpen
        );
        assert_eq!(
            code(reply(
                &mut w,
                "session.open_project",
                json!({"path": r"C:\nope\X.ap21"})
            )),
            ErrorCode::NotFound
        );
        assert_eq!(
            code(reply(
                &mut w,
                "session.open_project",
                json!({"path": r"C:\fixtures\Sample.ap19"})
            )),
            ErrorCode::UnsupportedOnVersion
        );
    }

    #[test]
    fn invalid_params_are_validation_failed() {
        let mut w = with_project();
        let e = reply(&mut w, "project.tree", json!({"bogus": 1})).unwrap_err();
        assert_eq!(e.code, -32602);
        assert_eq!(e.tia_code(), ErrorCode::ValidationFailed);
    }

    #[test]
    fn attach_without_pid_and_timeout_bounds() {
        let mut w = ready(FaultConfig::default());
        let st = reply(&mut w, "session.attach", json!({})).unwrap();
        assert_eq!(st["tia_pid"], EXISTING_TIA_PID);
        assert_eq!(st["mode"], "attached");
        reply(&mut w, "session.disconnect", json!({})).unwrap();
        let st = reply(
            &mut w,
            "session.attach",
            json!({"pid": EXISTING_TIA_PID, "timeout_s": 5}),
        )
        .unwrap();
        assert_eq!(st["tia_pid"], EXISTING_TIA_PID);
        reply(&mut w, "session.disconnect", json!({})).unwrap();
        for bad in [0, ATTACH_MAX_TIMEOUT_S + 1] {
            assert_eq!(
                code(reply(&mut w, "session.attach", json!({"timeout_s": bad}))),
                ErrorCode::ValidationFailed
            );
        }
        assert_eq!(w.detached_without_close, 2);
    }

    /// ADR-0019 amendment 2026-12-14: the person closes the project in TIA Portal; the session forgets it,
    /// says why, and close / open work without a disconnect.
    #[test]
    fn project_closed_in_tia_is_forgotten_and_reported() {
        let cfg = FaultConfig {
            project_closed_in_tia_on: Some("blocks.list".into()),
            ..FaultConfig::default()
        };
        let mut w = ready(cfg);
        reply(&mut w, "session.launch", json!({"ui": true})).unwrap();
        let path = r"C:\fixtures\Sample.ap21";
        reply(&mut w, "session.open_project", json!({ "path": path })).unwrap();
        let e = reply(&mut w, "blocks.list", json!({"plc": "PLC_1"})).unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::NoProjectOpen);
        assert!(e.message.contains("closed in TIA Portal"), "{e:?}");
        let data = e.data.clone().unwrap();
        assert_eq!(data.hint.as_deref(), Some(PROJECT_CLOSED_HINT));
        assert_eq!(
            data.details.unwrap(),
            json!({"reason": "closed_in_tia", "path": path})
        );
        // The flag is consumed: later calls are not closed again.
        let st = reply(&mut w, "session.status", json!({})).unwrap();
        assert_eq!(st["connected"], true);
        assert!(st.get("project").is_none(), "{st}");
        assert_eq!(st["project_closed_in_tia"], path);
        assert!(st.get("degraded").is_none(), "{st}");
        // close_project: nothing to close, not an error, said once.
        let r = reply(&mut w, "session.close_project", json!({})).unwrap();
        assert_eq!(r["already_closed"], true);
        assert!(
            r["note"]
                .as_str()
                .unwrap()
                .contains("already closed in TIA Portal"),
            "{r}"
        );
        assert_eq!(
            code(reply(&mut w, "session.close_project", json!({}))),
            ErrorCode::NoProjectOpen
        );
        let st = reply(&mut w, "session.status", json!({})).unwrap();
        assert!(st.get("project_closed_in_tia").is_none(), "{st}");
        // open_project works at once; a normal close answers {} as before.
        reply(&mut w, "session.open_project", json!({ "path": path })).unwrap();
        reply(&mut w, "blocks.list", json!({"plc": "PLC_1"})).unwrap();
        assert_eq!(
            reply(&mut w, "session.close_project", json!({})).unwrap(),
            json!({})
        );
    }

    #[test]
    fn open_project_after_a_project_closed_in_tia_proceeds() {
        let cfg = FaultConfig {
            project_closed_in_tia_on: Some("session.open_project".into()),
            ..FaultConfig::default()
        };
        let mut w = ready(cfg);
        reply(&mut w, "session.launch", json!({"ui": true})).unwrap();
        reply(
            &mut w,
            "session.create_project",
            json!({"dir": r"C:\tmp\p", "name": "P1"}),
        )
        .unwrap();
        // The person closed P1 just before this open: the stale project does not block it.
        let st = reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
        .unwrap();
        assert_eq!(st["project"]["name"], "Sample");
        assert!(st.get("project_closed_in_tia").is_none(), "{st}");
    }

    #[test]
    fn attach_to_the_pid_of_the_session_keeps_the_session() {
        let mut w = with_project();
        let pid = reply(&mut w, "session.status", json!({})).unwrap()["tia_pid"].clone();
        let st = reply(&mut w, "session.attach", json!({"pid": pid})).unwrap();
        assert_eq!(st["connected"], true);
        assert_eq!(st["mode"], "launched");
        assert_eq!(st["project"]["name"], "Sample");
        // Another pid still needs a disconnect first.
        assert_eq!(
            code(reply(&mut w, "session.attach", json!({"pid": EXISTING_TIA_PID}))),
            ErrorCode::ValidationFailed
        );
    }

    /// ADR-0019 amendment 2026-12-14: TIA Portal exits (crash) during a call: the call says so, the session
    /// reports it, every call names it, launch / attach work at once.
    #[test]
    fn tia_exit_during_a_call_is_reported_and_launch_works_at_once() {
        let cfg = FaultConfig {
            tia_exits_on: Some("blocks.import_sd".into()),
            ..FaultConfig::default()
        };
        let mut w = ready(cfg);
        let pid = reply(&mut w, "session.launch", json!({"ui": true})).unwrap()["tia_pid"]
            .as_u64()
            .unwrap();
        reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
        .unwrap();
        let e = reply(
            &mut w,
            "blocks.import_sd",
            json!({"plc": "PLC_1", "name": "Tmp", "document": "FUNCTION \"Tmp\"\nEND_FUNCTION\n"}),
        )
        .unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::NotConnected);
        assert!(e.message.contains("exited"), "{e:?}");
        assert!(e.message.contains(NON_RECOVERABLE_MESSAGE), "{e:?}");
        let data = e.data.clone().unwrap();
        assert_eq!(data.hint.as_deref(), Some(TIA_EXITED_HINT));
        assert_eq!(data.details.as_ref().unwrap()["tia_exited"], true);
        let st = reply(&mut w, "session.status", json!({})).unwrap();
        assert_eq!(st["connected"], false);
        assert_eq!(st["mode"], "launched");
        assert_eq!(st["tia_pid"], pid);
        assert_eq!(st["degraded"], true);
        assert_eq!(st["tia_exited"], true);
        assert!(
            st["degraded_reason"]
                .as_str()
                .unwrap()
                .contains("blocks.import_sd"),
            "{st}"
        );
        let e = reply(
            &mut w,
            "blocks.delete",
            json!({"path": "PLC_1/Program blocks/Tmp"}),
        )
        .unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::NotConnected);
        assert!(e.message.contains(&format!("pid {pid} exited")), "{e:?}");
        let running = reply(&mut w, "session.list_running", json!({})).unwrap();
        assert!(
            !running["processes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["pid"] == pid),
            "{running}"
        );
        let st = reply(&mut w, "session.launch", json!({"ui": true})).unwrap();
        assert_eq!(st["connected"], true);
        assert!(
            st.get("degraded").is_none() && st.get("tia_exited").is_none(),
            "{st}"
        );
    }

    #[test]
    fn disconnect_after_tia_exited_reports_exited() {
        let cfg = FaultConfig {
            tia_exits_on: Some("blocks.list".into()),
            ..FaultConfig::default()
        };
        let mut w = ready(cfg);
        let pid = reply(&mut w, "session.launch", json!({"ui": false})).unwrap()["tia_pid"].clone();
        reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
        .unwrap();
        assert_eq!(
            code(reply(&mut w, "blocks.list", json!({"plc": "PLC_1"}))),
            ErrorCode::NotConnected
        );
        let r = reply(&mut w, "session.disconnect", json!({})).unwrap();
        assert_eq!(r, json!({"closed": "exited", "tia_pid": pid}));
        let st = reply(&mut w, "session.status", json!({})).unwrap();
        assert_eq!(st["mode"], "none");
        assert!(st.get("degraded").is_none(), "{st}");
        assert_eq!(reply(&mut w, "session.disconnect", json!({})).unwrap(), json!({}));
    }

    /// ADR-0019 amendment 2026-12-14: the connection is lost while TIA Portal still runs: calls say so (not
    /// exited), launch is refused without closing anything, attach to the pid connects again and keeps the
    /// ownership (disconnect still closes the TIA Portal this worker launched).
    #[test]
    fn connection_lost_with_tia_alive_reconnects_by_pid() {
        let cfg = FaultConfig {
            connection_lost_on: Some("blocks.list".into()),
            ..FaultConfig::default()
        };
        let mut w = ready(cfg);
        let pid = reply(&mut w, "session.launch", json!({"ui": true})).unwrap()["tia_pid"]
            .as_u64()
            .unwrap();
        reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
        .unwrap();
        let e = reply(&mut w, "blocks.list", json!({"plc": "PLC_1"})).unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::NotConnected);
        assert!(e.message.contains("still runs"), "{e:?}");
        let data = e.data.clone().unwrap();
        assert_eq!(
            data.hint.as_deref(),
            Some(connection_lost_hint(pid as u32).as_str())
        );
        assert_eq!(data.details.as_ref().unwrap()["tia_exited"], false);
        let st = reply(&mut w, "session.status", json!({})).unwrap();
        assert_eq!(st["connected"], false);
        assert_eq!(st["mode"], "launched");
        assert_eq!(st["degraded"], true);
        assert_eq!(st["tia_exited"], false);
        assert_eq!(
            code(reply(&mut w, "session.launch", json!({"ui": true}))),
            ErrorCode::ValidationFailed
        );
        let st = reply(&mut w, "session.attach", json!({"pid": pid})).unwrap();
        assert_eq!(st["connected"], true);
        assert_eq!(st["mode"], "launched");
        assert_eq!(st["project"]["name"], "Sample");
        assert!(st.get("degraded").is_none(), "{st}");
        reply(&mut w, "blocks.list", json!({"plc": "PLC_1"})).unwrap();
        let r = reply(&mut w, "session.disconnect", json!({})).unwrap();
        assert_eq!(r["closed"], "clean");
    }

    #[test]
    fn disconnect_never_closes_attached_process() {
        let mut w = ready(FaultConfig::default());
        reply(&mut w, "session.attach", json!({"pid": EXISTING_TIA_PID})).unwrap();
        let r = reply(&mut w, "session.disconnect", json!({})).unwrap();
        assert_eq!(r, json!({"closed": "detached", "tia_pid": EXISTING_TIA_PID}));
        assert_eq!(w.detached_without_close, 1);
        let running = reply(&mut w, "session.list_running", json!({})).unwrap();
        assert_eq!(running["processes"][0]["pid"], EXISTING_TIA_PID);
        let st = reply(&mut w, "session.launch", json!({"ui":false})).unwrap();
        let pid = st["tia_pid"].as_u64().unwrap();
        let r = reply(&mut w, "session.disconnect", json!({})).unwrap();
        assert_eq!(r, json!({"closed": "clean", "tia_pid": pid}));
        // Not connected: nothing to report.
        assert_eq!(reply(&mut w, "session.disconnect", json!({})).unwrap(), json!({}));
        let running = reply(&mut w, "session.list_running", json!({})).unwrap();
        assert!(
            running["processes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p["pid"].as_u64() != Some(pid))
        );
        assert_eq!(
            code(reply(&mut w, "session.attach", json!({"pid": 1}))),
            ErrorCode::NotFound
        );
    }

    #[test]
    fn save_close_reopen_keeps_changes() {
        let mut w = with_project();
        reply(
            &mut w,
            "tags.create_tag",
            json!({"table":"PLC_1/PLC tags/Default tag table","name":"New","datatype":"Bool","address":"%M0.0"}),
        )
        .unwrap();
        assert_eq!(
            reply(&mut w, "session.status", json!({})).unwrap()["project"]["modified"],
            true
        );
        let h = reply(&mut w, "project.hash", json!({})).unwrap();
        reply(&mut w, "session.save", json!({})).unwrap();
        reply(&mut w, "session.close_project", json!({})).unwrap();
        reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
        .unwrap();
        assert_eq!(reply(&mut w, "project.hash", json!({})).unwrap(), h);
    }

    #[test]
    fn real_project_file_is_saved_as_json_and_a_copy_loads_it() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("Real.ap21");
        std::fs::write(&file, b"").unwrap();
        let path = file.display().to_string();
        let mut w = ready(FaultConfig::default());
        reply(&mut w, "session.launch", json!({"ui":false})).unwrap();
        reply(&mut w, "session.open_project", json!({ "path": path })).unwrap();
        reply(
            &mut w,
            "tags.create_tag",
            json!({"table":"PLC_1/PLC tags/Default tag table","name":"Persisted","datatype":"Bool"}),
        )
        .unwrap();
        assert!(
            std::fs::read(&file).unwrap().is_empty(),
            "only save writes the file"
        );
        reply(&mut w, "session.save", json!({})).unwrap();
        assert!(!std::fs::read(&file).unwrap().is_empty());
        reply(&mut w, "session.close_project", json!({})).unwrap();
        // A copy in another folder loads the saved content under its own name and path.
        let copy_dir = tmp.path().join("copy");
        std::fs::create_dir_all(&copy_dir).unwrap();
        let copy = copy_dir.join("Real.ap21");
        std::fs::copy(&file, &copy).unwrap();
        let st = reply(
            &mut w,
            "session.open_project",
            json!({ "path": copy.display().to_string() }),
        )
        .unwrap();
        assert_eq!(st["project"]["path"], copy.display().to_string());
        assert_eq!(st["project"]["name"], "Real");
        let tags = reply(
            &mut w,
            "tags.list_tags",
            json!({"table":"PLC_1/PLC tags/Default tag table"}),
        )
        .unwrap();
        assert!(tags.to_string().contains("Persisted"), "{tags}");
        // Garbage is refused, not silently replaced by the sample.
        reply(&mut w, "session.close_project", json!({})).unwrap();
        std::fs::write(&copy, b"not json").unwrap();
        assert_eq!(
            code(reply(
                &mut w,
                "session.open_project",
                json!({ "path": copy.display().to_string() })
            )),
            ErrorCode::ValidationFailed
        );
    }

    #[test]
    fn create_project_is_empty_and_unique() {
        let mut w = ready(FaultConfig::default());
        reply(&mut w, "session.launch", json!({"ui":false})).unwrap();
        let st = reply(
            &mut w,
            "session.create_project",
            json!({"dir": r"C:\work", "name": "P1"}),
        )
        .unwrap();
        assert_eq!(st["project"]["path"], r"C:\work\P1\P1.ap21");
        let devs = reply(&mut w, "project.list_devices", json!({})).unwrap();
        assert_eq!(devs["devices"], json!([]));
        reply(&mut w, "session.close_project", json!({})).unwrap();
        assert_eq!(
            code(reply(
                &mut w,
                "session.create_project",
                json!({"dir": r"C:\work", "name": "P1"})
            )),
            ErrorCode::AlreadyExists
        );
    }

    #[test]
    fn retrieve_archive_checks_version_and_target() {
        let mut w = ready(FaultConfig::default());
        reply(&mut w, "session.launch", json!({"ui":false})).unwrap();
        let r = |w: &mut Worker, v: Value| reply(w, "session.retrieve_archive", v);
        let old = json!({"archive": r"C:\fixtures\Sample.zap19", "target_dir": r"C:\work\R1"});
        let err = r(&mut w, old.clone()).unwrap_err();
        assert_eq!(err.tia_code(), ErrorCode::ValidationFailed);
        assert_eq!(err.data.unwrap().hint.as_deref(), Some("pass upgrade:true"));
        assert_eq!(
            code(r(
                &mut w,
                json!({"archive": r"C:\fixtures\Sample.zap23", "target_dir": r"C:\work\R1"})
            )),
            ErrorCode::ValidationFailed,
            "newer archive"
        );
        assert_eq!(
            code(r(
                &mut w,
                json!({"archive": r"C:\fixtures\Sample.ap21", "target_dir": r"C:\work\R1"})
            )),
            ErrorCode::ValidationFailed,
            "not an archive"
        );
        assert_eq!(
            code(r(
                &mut w,
                json!({"archive": r"C:\nope\X.zap21", "target_dir": r"C:\work\R1"})
            )),
            ErrorCode::NotFound
        );
        let mut up = old.clone();
        up["upgrade"] = json!(true);
        up["dry_run"] = json!(true);
        let dry = r(&mut w, up.clone()).unwrap();
        assert!(dry.get("project").is_none(), "dry run opens nothing");
        up["dry_run"] = json!(false);
        let st = r(&mut w, up).unwrap();
        assert_eq!(st["project"]["path"], r"C:\work\R1\Sample.ap21");
        assert_eq!(st["upgraded"], true);
        assert_eq!(st["source_version"], "V19");
        assert_eq!(st["retrieved_from"], r"C:\fixtures\Sample.zap19");
        reply(&mut w, "session.close_project", json!({})).unwrap();
        assert_eq!(
            code(r(
                &mut w,
                json!({"archive": r"C:\fixtures\Sample.zap21", "target_dir": r"C:\work\R1"})
            )),
            ErrorCode::ValidationFailed,
            "target not empty"
        );
        let st = r(
            &mut w,
            json!({"archive": r"C:\fixtures\Sample.zap21", "target_dir": r"C:\work\R2"}),
        )
        .unwrap();
        assert_eq!(st["upgraded"], false);
        assert_eq!(st["source_version"], "V21");
    }

    #[test]
    fn retrieve_archive_copies_a_real_fake_archive() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("Plant.zap21");
        std::fs::write(&archive, br#"{"name":"Plant"}"#).unwrap();
        let target = dir.path().join("out");
        let mut w = ready(FaultConfig::default());
        reply(&mut w, "session.launch", json!({"ui":false})).unwrap();
        let st = reply(
            &mut w,
            "session.retrieve_archive",
            json!({"archive": archive.to_str().unwrap(), "target_dir": target.to_str().unwrap()}),
        )
        .unwrap();
        assert_eq!(st["project"]["name"], "Plant");
        assert!(target.join("Plant.ap21").is_file());
        assert!(archive.is_file(), "archive untouched");
    }

    #[test]
    fn export_writes_file_with_matching_hash() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = with_project();
        let path = "PLC_1/Program blocks/Motors/FB_Motor";
        assert_eq!(
            code(reply(
                &mut w,
                "blocks.export",
                json!({"path": path, "format": "xml"})
            )),
            ErrorCode::ValidationFailed,
            "no export dir configured yet"
        );
        reply(
            &mut w,
            "session.configure",
            json!({"export_dir": dir.path().to_str().unwrap()}),
        )
        .unwrap();
        let r = reply(&mut w, "blocks.export", json!({"path": path, "format": "xml"})).unwrap();
        let bytes = std::fs::read(r["path"].as_str().unwrap()).unwrap();
        assert_eq!(r["bytes"], bytes.len());
        assert_eq!(r["sha256"], hex::encode(Sha256::digest(&bytes)));
        assert!(r["export_id"].as_str().unwrap().ends_with("-1"));
        assert!(Path::new(r["path"].as_str().unwrap()).starts_with(dir.path()));
    }

    #[test]
    fn repeated_exports_never_overwrite_earlier_files() {
        assert_eq!(numbered_file_name("FB.xml", 3), "FB-3.xml");
        assert_eq!(numbered_file_name("FB.s7dcl.zip", 4), "FB-4.s7dcl.zip");
        assert_eq!(numbered_file_name("FB", 5), "FB-5");
        let dir = tempfile::tempdir().unwrap();
        let mut w = with_project();
        reply(
            &mut w,
            "session.configure",
            json!({"export_dir": dir.path().to_str().unwrap()}),
        )
        .unwrap();
        let src = |input: &str| {
            format!(
                "FUNCTION_BLOCK \"T_FB_Exp\"\nVERSION : 0.1\n   VAR_INPUT\n      {input} : Bool;\n   END_VAR\n\
                 \n   VAR_OUTPUT\n      Out1 : Bool;\n   END_VAR\n\nBEGIN\n\t#Out1 := #{input};\nEND_FUNCTION_BLOCK\n"
            )
        };
        let create = |w: &mut Worker, input: &str, overwrite: bool| {
            reply(
                w,
                "blocks.create_from_source",
                json!({"plc": "PLC_1", "file_name": "T_FB_Exp.scl", "source_text": src(input), "overwrite": overwrite}),
            )
            .unwrap();
        };
        let path = "PLC_1/Program blocks/T_FB_Exp";
        create(&mut w, "OldIn", false);
        let a = reply(
            &mut w,
            "blocks.export",
            json!({"path": path, "format": "scl_source"}),
        )
        .unwrap();
        create(&mut w, "NewIn", true);
        let b = reply(
            &mut w,
            "blocks.export",
            json!({"path": path, "format": "scl_source"}),
        )
        .unwrap();
        assert_ne!(a["export_id"], b["export_id"]);
        assert_ne!(a["path"], b["path"]);
        assert_ne!(a["sha256"], b["sha256"]);
        let old = std::fs::read(a["path"].as_str().unwrap()).unwrap();
        assert_eq!(
            a["sha256"],
            hex::encode(Sha256::digest(&old)),
            "first export file unchanged"
        );
        assert!(String::from_utf8_lossy(&old).contains("OldIn"));
        let new = std::fs::read_to_string(b["path"].as_str().unwrap()).unwrap();
        assert!(new.contains("NewIn"));
        // Imports by the old export id still resolve to the old file.
        assert_eq!(
            w.exports
                .get(a["export_id"].as_str().unwrap())
                .map(|p| p.to_string_lossy().into_owned()),
            a["path"].as_str().map(str::to_owned)
        );
    }

    #[test]
    fn ensure_inside_refuses_escape() {
        let dir = tempfile::tempdir().unwrap();
        assert!(ensure_inside(dir.path(), &dir.path().join("a.xml")).is_ok());
        assert!(ensure_inside(dir.path(), &dir.path().join("..").join("a.xml")).is_err());
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        assert!(ensure_inside(dir.path(), &sub.join("a.xml")).is_err());
    }

    #[test]
    fn fault_flags() {
        let mut w = ready(FaultConfig {
            dialog_block: true,
            ..FaultConfig::default()
        });
        assert!(reply(&mut w, "session.status", json!({})).is_ok());
        let export_dir = tempfile::tempdir().unwrap();
        assert!(
            reply(
                &mut w,
                "session.configure",
                json!({"export_dir": export_dir.path().display().to_string()})
            )
            .is_ok(),
            "the handshake must survive a modal dialog"
        );
        let e = reply(&mut w, "project.tree", json!({})).unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::TiaDialogBlocked);
        let e = reply(&mut w, "session.launch", json!({"ui":false})).unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::TiaDialogBlocked);
        assert!(e.data.unwrap().retryable);

        let mut w = ready(FaultConfig {
            awaiting_approval: true,
            ..FaultConfig::default()
        });
        let e = reply(&mut w, "session.attach", json!({"pid": EXISTING_TIA_PID})).unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::AwaitingUserApproval);
        assert!(e.data.unwrap().retryable);

        let mut w = ready(FaultConfig {
            hang_on: Some("project.hash".into()),
            ..FaultConfig::default()
        });
        assert_eq!(w.handle(&req(5, "project.hash", json!({}))), Action::Hang);

        // --delay-first: only the first call of the method is slow (ADR-0019).
        let mut w = ready(FaultConfig {
            delay_first: vec![("session.list_running".into(), 150)],
            ..FaultConfig::default()
        });
        let t = std::time::Instant::now();
        assert!(matches!(
            w.handle(&req(6, "session.list_running", json!({}))),
            Action::Reply(_)
        ));
        assert!(t.elapsed() >= std::time::Duration::from_millis(150));
        let t = std::time::Instant::now();
        assert!(matches!(
            w.handle(&req(7, "session.list_running", json!({}))),
            Action::Reply(_)
        ));
        assert!(t.elapsed() < std::time::Duration::from_millis(150));

        let mut w = ready(FaultConfig {
            version: TiaVersion::V19,
            no_capability: ["tags.delete".to_owned()].into(),
            ..FaultConfig::default()
        });
        reply(&mut w, "session.launch", json!({"ui":false})).unwrap();
        reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap19"}),
        )
        .unwrap();
        assert_eq!(
            code(reply(
                &mut w,
                "tags.delete_tag",
                json!({"table":"PLC_1/PLC tags/Default tag table","name":"Start"})
            )),
            ErrorCode::UnsupportedOnVersion
        );
        assert_eq!(
            code(reply(
                &mut w,
                "blocks.export",
                json!({"path":"PLC_1/Program blocks/Main","format":"simatic_sd"})
            )),
            ErrorCode::UnsupportedOnVersion
        );
    }

    #[test]
    fn snapshot_restore_returns_to_snapshot_hash() {
        let mut w = with_project();
        let s = reply(&mut w, "snapshot.create", json!({"label":"before"})).unwrap();
        reply(
            &mut w,
            "tags.delete_tag",
            json!({"table":"PLC_1/PLC tags/Default tag table","name":"Start"}),
        )
        .unwrap();
        assert_ne!(
            reply(&mut w, "project.hash", json!({})).unwrap()["hash"],
            s["hash"]
        );
        let r = reply(
            &mut w,
            "snapshot.restore",
            json!({"snapshot_id": s["snapshot_id"]}),
        )
        .unwrap();
        assert_eq!(r["hash"], s["hash"]);
        assert_eq!(
            reply(&mut w, "project.hash", json!({})).unwrap()["hash"],
            s["hash"]
        );
        assert_eq!(
            code(reply(
                &mut w,
                "snapshot.restore",
                json!({"snapshot_id": "snap-99"})
            )),
            ErrorCode::NotFound
        );
    }

    #[test]
    fn rfc3339_utc_known_values() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339_utc(1_796_731_199), "2026-12-08T11:59:59Z");
    }

    #[test]
    fn m2_writes_dry_run_failures_snapshots_and_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = with_project();
        reply(
            &mut w,
            "session.configure",
            json!({"export_dir": dir.path().to_str().unwrap()}),
        )
        .unwrap();
        let hash = |w: &mut Worker| reply(w, "project.hash", json!({})).unwrap()["hash"].clone();
        let h0 = hash(&mut w);
        let t = "PLC_1/PLC tags/Default tag table";
        for (m, p) in [
            (
                "tags.create_table",
                json!({"plc":"PLC_1","name":"T","dry_run":true}),
            ),
            (
                "tags.delete_tags_bulk",
                json!({"table":t,"names":["Start","Stop"],"dry_run":true}),
            ),
            (
                "udt.delete",
                json!({"path":"PLC_1/PLC data types/UDT_Motor","dry_run":true}),
            ),
            (
                "blocks.delete",
                json!({"path":"PLC_1/Program blocks/Main","dry_run":true}),
            ),
        ] {
            assert_eq!(reply(&mut w, m, p).unwrap()["changed"], true, "{m}");
        }
        // A failing bulk delete leaves no partial result behind.
        assert_eq!(
            code(reply(
                &mut w,
                "tags.delete_tags_bulk",
                json!({"table":t,"names":["Start","Nope"]})
            )),
            ErrorCode::NotFound
        );
        assert_eq!(hash(&mut w), h0);
        assert_eq!(
            reply(&mut w, "session.status", json!({})).unwrap()["project"]["modified"],
            false
        );
        // import_xml: exactly one source; paths outside the export folder are refused.
        assert_eq!(
            code(reply(
                &mut w,
                "blocks.import_xml",
                json!({"plc":"PLC_1","export_id":"x-1","path":"C:\\x.xml"})
            )),
            ErrorCode::ValidationFailed
        );
        let outside = tempfile::NamedTempFile::new().unwrap();
        assert_eq!(
            code(reply(
                &mut w,
                "blocks.import_xml",
                json!({"plc":"PLC_1","path": outside.path().to_str().unwrap()})
            )),
            ErrorCode::ValidationFailed
        );
        // snapshot.list in creation order.
        for label in ["a", "b"] {
            reply(&mut w, "snapshot.create", json!({ "label": label })).unwrap();
        }
        let list = reply(&mut w, "snapshot.list", json!({})).unwrap();
        let labels: Vec<&str> = list["snapshots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, ["a", "b"]);
        assert_eq!(list["snapshots"][0]["hash"], h0);
        // save reports whether there was something to save.
        assert_eq!(
            reply(&mut w, "session.save", json!({})).unwrap()["changed"],
            false
        );
        reply(&mut w, "tags.delete_tag", json!({"table":t,"name":"Stop"})).unwrap();
        assert_eq!(reply(&mut w, "session.save", json!({})).unwrap()["changed"], true);
    }

    #[test]
    fn shutdown_exits() {
        let mut w = ready(FaultConfig::default());
        match w.handle(&req(9, "worker.shutdown", json!({}))) {
            Action::Exit(r) => assert!(matches!(r.outcome, Outcome::Result(_))),
            other => panic!("expected exit, got {other:?}"),
        }
    }

    /// ADR-0027: `keep_unsaved` leaves a launched TIA with unsaved changes running; without changes
    /// (or without the flag) it is closed as before.
    #[test]
    fn shutdown_keeps_a_launched_tia_with_unsaved_changes() {
        let unsaved = |keep: bool| {
            let mut w = ready(FaultConfig::default());
            let st = reply(&mut w, "session.launch", json!({"ui": true})).unwrap();
            let pid = st["tia_pid"].clone();
            reply(
                &mut w,
                "session.open_project",
                json!({"path": r"C:\fixtures\Sample.ap21"}),
            )
            .unwrap();
            let t = "PLC_1/PLC tags/Default tag table";
            reply(&mut w, "tags.delete_tag", json!({"table":t,"name":"Stop"})).unwrap();
            let params = if keep {
                json!({"keep_unsaved": true})
            } else {
                json!({})
            };
            match w.handle(&req(9, "worker.shutdown", params)) {
                Action::Exit(r) => match r.outcome {
                    Outcome::Result(v) => (v, pid),
                    other => panic!("expected a result, got {other:?}"),
                },
                other => panic!("expected exit, got {other:?}"),
            }
        };
        let (v, pid) = unsaved(true);
        assert_eq!(
            v,
            json!({"closed": "kept_open", "tia_pid": pid, "unsaved_changes": true})
        );
        let (v, pid) = unsaved(false);
        assert_eq!(v, json!({"closed": "clean", "tia_pid": pid}));
        // Saved project: closed even with the flag.
        let mut w = ready(FaultConfig::default());
        let st = reply(&mut w, "session.launch", json!({"ui": false})).unwrap();
        let pid = st["tia_pid"].clone();
        match w.handle(&req(9, "worker.shutdown", json!({"keep_unsaved": true}))) {
            Action::Exit(r) => match r.outcome {
                Outcome::Result(v) => assert_eq!(v, json!({"closed": "clean", "tia_pid": pid})),
                other => panic!("expected a result, got {other:?}"),
            },
            other => panic!("expected exit, got {other:?}"),
        }
    }

    /// Field log 2026-12-15: `IsModified` unreadable at the stop (the project object was disposed): the result says
    /// `unsaved_unknown`, never `unsaved_changes`; the action stays the conservative one (kept open / lost).
    #[test]
    fn shutdown_with_unreadable_modified_state_reports_unknown() {
        let stop = |ui: bool, params: Value| {
            let mut w = ready(FaultConfig {
                modified_unreadable: true,
                ..FaultConfig::default()
            });
            let pid = reply(&mut w, "session.launch", json!({"ui": ui})).unwrap()["tia_pid"].clone();
            reply(
                &mut w,
                "session.open_project",
                json!({"path": r"C:\fixtures\Sample.ap21"}),
            )
            .unwrap();
            match w.handle(&req(9, "worker.shutdown", params)) {
                Action::Exit(r) => match r.outcome {
                    Outcome::Result(v) => (v, pid),
                    other => panic!("expected a result, got {other:?}"),
                },
                other => panic!("expected exit, got {other:?}"),
            }
        };
        let (v, pid) = stop(true, json!({"keep_unsaved": true, "keep_ui": true}));
        assert_eq!(
            v,
            json!({"closed": "kept_open", "tia_pid": pid, "unsaved_unknown": true})
        );
        let (v, pid) = stop(true, json!({"keep_unsaved": true}));
        assert_eq!(
            v,
            json!({"closed": "kept_open", "tia_pid": pid, "unsaved_unknown": true})
        );
        let (v, pid) = stop(false, json!({"keep_unsaved": true, "keep_ui": true}));
        assert_eq!(
            v,
            json!({"closed": "clean", "tia_pid": pid, "unsaved_lost": true, "unsaved_unknown": true})
        );
    }

    /// ADR-0027 amendment 2026-12-10: with `keep_ui` a launched TIA WITH user interface stays open
    /// with or without unsaved changes and without a project; a headless one is closed as before;
    /// `--no-feature` hides the feature like an older installed worker.
    #[test]
    fn shutdown_keep_ui_always_leaves_a_ui_instance_running() {
        let stop = |w: &mut Worker, params: Value| match w.handle(&req(9, "worker.shutdown", params)) {
            Action::Exit(r) => match r.outcome {
                Outcome::Result(v) => v,
                other => panic!("expected a result, got {other:?}"),
            },
            other => panic!("expected exit, got {other:?}"),
        };
        let both = json!({"keep_unsaved": true, "keep_ui": true});
        // UI, no project.
        let mut w = ready(FaultConfig::default());
        let pid = reply(&mut w, "session.launch", json!({"ui": true})).unwrap()["tia_pid"].clone();
        assert_eq!(
            stop(&mut w, both.clone()),
            json!({"closed": "kept_open", "tia_pid": pid})
        );
        // UI, project open and saved.
        let mut w = ready(FaultConfig::default());
        let pid = reply(&mut w, "session.launch", json!({"ui": true})).unwrap()["tia_pid"].clone();
        reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
        .unwrap();
        assert_eq!(
            stop(&mut w, both.clone()),
            json!({"closed": "kept_open", "tia_pid": pid})
        );
        // UI with unsaved changes: kept, and the answer says so.
        let mut w = ready(FaultConfig::default());
        let pid = reply(&mut w, "session.launch", json!({"ui": true})).unwrap()["tia_pid"].clone();
        reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
        .unwrap();
        let t = "PLC_1/PLC tags/Default tag table";
        reply(&mut w, "tags.delete_tag", json!({"table":t,"name":"Stop"})).unwrap();
        assert_eq!(
            stop(&mut w, both.clone()),
            json!({"closed": "kept_open", "tia_pid": pid, "unsaved_changes": true})
        );
        // Headless: unchanged (clean -> closed; unsaved -> closed, lost).
        let mut w = ready(FaultConfig::default());
        let pid = reply(&mut w, "session.launch", json!({"ui": false})).unwrap()["tia_pid"].clone();
        assert_eq!(
            stop(&mut w, both.clone()),
            json!({"closed": "clean", "tia_pid": pid})
        );
        let mut w = ready(FaultConfig::default());
        let pid = reply(&mut w, "session.launch", json!({"ui": false})).unwrap()["tia_pid"].clone();
        reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
        .unwrap();
        reply(&mut w, "tags.delete_tag", json!({"table":t,"name":"Stop"})).unwrap();
        assert_eq!(
            stop(&mut w, both),
            json!({"closed": "clean", "tia_pid": pid, "unsaved_lost": true})
        );
        // The features, and an older worker without keep_ui.
        let mut w = Worker::new(FaultConfig::default());
        let h = reply(
            &mut w,
            "worker.hello",
            json!({"protocol_version": PROTOCOL_VERSION, "client": "t"}),
        )
        .unwrap();
        assert!(
            h["features"]
                .as_array()
                .unwrap()
                .contains(&json!("shutdown_keep_ui"))
        );
        let mut w = Worker::new(FaultConfig {
            no_feature: ["shutdown_keep_ui".to_owned()].into_iter().collect(),
            ..FaultConfig::default()
        });
        let h = reply(
            &mut w,
            "worker.hello",
            json!({"protocol_version": PROTOCOL_VERSION, "client": "t"}),
        )
        .unwrap();
        let f = h["features"].as_array().unwrap();
        assert!(!f.contains(&json!("shutdown_keep_ui")) && f.contains(&json!("shutdown_keep_unsaved")));
    }

    #[test]
    fn shutdown_reports_how_the_launched_tia_was_closed() {
        let mut w = ready(FaultConfig::default());
        let st = reply(&mut w, "session.launch", json!({"ui": false})).unwrap();
        let pid = st["tia_pid"].clone();
        match w.handle(&req(9, "worker.shutdown", json!({}))) {
            Action::Exit(r) => match r.outcome {
                Outcome::Result(v) => assert_eq!(v, json!({"closed": "clean", "tia_pid": pid})),
                other => panic!("expected a result, got {other:?}"),
            },
            other => panic!("expected exit, got {other:?}"),
        }
    }

    #[test]
    fn show_in_editor_needs_ui_and_records_the_object() {
        // Headless: refused with the stable reason.
        let mut w = with_project();
        let e = reply(
            &mut w,
            "ui.show_in_editor",
            json!({"path":"PLC_1/Program blocks/Main"}),
        )
        .unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::UnsupportedByApi);
        assert_eq!(
            e.data.as_ref().unwrap().details.as_ref().unwrap()["reason"],
            "no_ui"
        );
        assert!(w.shown_in_editor().is_empty());
        // With UI: the object, or its nearest showable ancestor.
        let mut w = ready(FaultConfig::default());
        reply(&mut w, "session.launch", json!({"ui":true})).unwrap();
        assert_eq!(
            code(reply(
                &mut w,
                "ui.show_in_editor",
                json!({"path":"PLC_1/Program blocks/Main"})
            )),
            ErrorCode::NoProjectOpen
        );
        reply(
            &mut w,
            "session.open_project",
            json!({"path": "C:/fixtures/Sample.ap21"}),
        )
        .unwrap();
        let r = reply(
            &mut w,
            "ui.show_in_editor",
            json!({"path":"PLC_1/Program blocks/Main"}),
        )
        .unwrap();
        // Foreground report (ADR-0018 amendment 2026-12-15): focus by default, the first call brings TIA up.
        assert_eq!(r["focused"], true);
        assert_eq!(
            r["foreground"],
            json!({"requested":true,"before":false,"after_show":false,"focused":true,"method":"set_foreground"})
        );
        let strip = |mut r: Value| {
            let m = r.as_object_mut().unwrap();
            m.remove("focused");
            m.remove("foreground");
            r
        };
        assert_eq!(
            strip(r),
            json!({"shown":"PLC_1/Program blocks/Main","kind":"block"})
        );
        let r = reply(
            &mut w,
            "ui.show_in_editor",
            json!({"path":"PLC_1/Program blocks/Main","focus":false}),
        )
        .unwrap();
        assert_eq!(r["foreground"]["requested"], false);
        assert_eq!(r["foreground"]["before"], true);
        assert!(r["foreground"].get("method").is_none());
        let t = "PLC_1/PLC tags/Default tag table";
        let r = reply(
            &mut w,
            "ui.show_in_editor",
            json!({ "path": format!("{t}/Start") }),
        )
        .unwrap();
        assert_eq!(strip(r), json!({"shown":t,"kind":"tag_table"}));
        let r = reply(
            &mut w,
            "ui.show_in_editor",
            json!({"path":"PLC_1/PLC data types/UDT_Motor"}),
        )
        .unwrap();
        assert_eq!(r["kind"], "plc_type");
        let r = reply(
            &mut w,
            "ui.show_in_editor",
            json!({"path":"Devices/PLC_1","view":"network"}),
        )
        .unwrap();
        assert_eq!(
            strip(r),
            json!({"shown":"Devices/PLC_1","kind":"device","view":"network"})
        );
        let r = reply(&mut w, "ui.show_in_editor", json!({"view":"topology"})).unwrap();
        assert_eq!(r["foreground"]["method"], "already");
        assert_eq!(strip(r), json!({"kind":"hw_editor","view":"topology"}));
        // Not showable, view on a non-device, missing object, nothing given.
        for p in [
            json!({"path":"PLC_1"}),
            json!({"path":"PLC_1/Program blocks/Main","view":"device"}),
            json!({}),
        ] {
            assert_eq!(
                code(reply(&mut w, "ui.show_in_editor", p.clone())),
                ErrorCode::ValidationFailed,
                "{p}"
            );
        }
        assert_eq!(
            code(reply(
                &mut w,
                "ui.show_in_editor",
                json!({"path":"PLC_1/Program blocks/Nope"})
            )),
            ErrorCode::NotFound
        );
        assert_eq!(
            w.shown_in_editor(),
            [
                "PLC_1/Program blocks/Main",
                "PLC_1/Program blocks/Main",
                t,
                "PLC_1/PLC data types/UDT_Motor",
                "Devices/PLC_1",
                "hw_editor:topology"
            ]
        );
    }

    /// ADR-0020: with `session.configure.transactions` every write is counted, a failed one is
    /// rolled back, dry runs and reads are not counted, compile is `not_transactional`.
    #[test]
    fn transactions_count_writes_and_roll_back_failures() {
        let mut w = with_project();
        let st = reply(&mut w, "session.status", json!({})).unwrap();
        assert_eq!(st["transactions"]["enabled"], false);
        let dir = std::env::temp_dir().join(format!("fake-tx-{}", std::process::id()));
        reply(
            &mut w,
            "session.configure",
            json!({"export_dir": dir.display().to_string(), "transactions": true}),
        )
        .unwrap();
        let table = "PLC_1/PLC tags/Default tag table";
        reply(
            &mut w,
            "tags.create_tag",
            json!({"table": table, "name": "TxA", "datatype": "Bool", "dry_run": true}),
        )
        .unwrap();
        reply(
            &mut w,
            "tags.create_tag",
            json!({"table": table, "name": "TxA", "datatype": "Bool"}),
        )
        .unwrap();
        let st = reply(&mut w, "session.status", json!({})).unwrap();
        let t = &st["transactions"];
        assert_eq!(t["enabled"], true);
        assert_eq!(t["committed"], 1, "{t}");
        assert_eq!(
            t["last"]["label"],
            format!("tia-mcp: tags.create_tag {table} TxA")
        );
        assert_eq!(t["last"]["outcome"], "committed");
        // A failing write: rolled back, nothing changed.
        let hash = reply(&mut w, "project.hash", json!({})).unwrap();
        assert_eq!(
            code(reply(
                &mut w,
                "tags.create_tag",
                json!({"table": table, "name": "TxA", "datatype": "Bool"})
            )),
            ErrorCode::AlreadyExists
        );
        assert_eq!(reply(&mut w, "project.hash", json!({})).unwrap(), hash);
        let st = reply(&mut w, "session.status", json!({})).unwrap();
        assert_eq!(st["transactions"]["rolled_back"], 1);
        assert_eq!(st["transactions"]["last"]["outcome"], "rolled_back");
        reply(&mut w, "plc.compile", json!({"path": "PLC_1"})).unwrap();
        let st = reply(&mut w, "session.status", json!({})).unwrap();
        assert_eq!(st["transactions"]["not_transactional"], 1);
        assert_eq!(st["transactions"]["last"]["method"], "plc.compile");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod plc_online_tests {
    use super::*;
    use serde_json::{Value, json};

    fn reply(w: &mut Worker, method: &str, params: Value) -> Result<Value, RpcError> {
        let r = Request {
            jsonrpc: tia_protocol::JsonRpcVersion,
            id: 1,
            method: method.into(),
            params,
        };
        match w.handle(&r) {
            Action::Reply(r) | Action::Exit(r) => r.into_result(),
            Action::Hang => panic!("unexpected hang"),
        }
    }

    fn project(plc_online: bool, dir: &Path) -> Worker {
        let mut w = Worker::new(FaultConfig {
            plc_online,
            ..FaultConfig::default()
        });
        reply(
            &mut w,
            "worker.hello",
            json!({"protocol_version":1,"client":"test/0"}),
        )
        .unwrap();
        reply(&mut w, "session.launch", json!({"ui":false})).unwrap();
        reply(
            &mut w,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
        .unwrap();
        reply(
            &mut w,
            "session.configure",
            json!({"export_dir": dir.to_str().unwrap()}),
        )
        .unwrap();
        w
    }

    /// dry_run of go_offline / go_online reports the current state and changes nothing.
    #[test]
    fn go_offline_and_go_online_dry_run_change_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = project(true, dir.path());
        let r = reply(
            &mut w,
            "online.go_offline",
            json!({"plc": "PLC_1", "dry_run": true}),
        )
        .unwrap();
        assert_eq!(r["changed"], false);
        assert_eq!(r["online_state"], "online");
        assert!(w.is_plc_online("PLC_1"));
        let r = reply(&mut w, "online.go_offline", json!({"plc": "PLC_1"})).unwrap();
        assert_eq!(r["changed"], true);
        assert_eq!(r["online_state"], "offline");
        let r = reply(
            &mut w,
            "online.go_online",
            json!({"plc": "PLC_1", "target": {"kind": "plcsim", "instance": "nope"}, "dry_run": true}),
        )
        .unwrap();
        assert_eq!(r["changed"], false);
        assert_eq!(r["online_state"], "offline");
        assert!(!w.is_plc_online("PLC_1"));
        let e = reply(
            &mut w,
            "online.go_offline",
            json!({"plc": "Nope", "dry_run": true}),
        )
        .unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::NotFound);
    }

    /// ADR-0026: TIA refuses block exports while the project is online with the PLC (verified on V21): the fake
    /// answers PLC_ONLINE with the go-offline hint, per item in export_many, and reports the online state.
    #[test]
    fn exports_of_an_online_plc_fail_with_plc_online() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = project(true, dir.path());
        let path = "PLC_1/Program blocks/Motors/FB_Motor";
        let e = reply(&mut w, "blocks.export", json!({"path": path, "format": "xml"})).unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::PlcOnline);
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["data"]["hint"], tia_protocol::PLC_ONLINE_HINT);
        assert_eq!(v["data"]["retryable"], true);
        assert_eq!(v["data"]["details"]["plc"], "PLC_1");
        assert!(e.message.contains("online mode"), "{}", e.message);
        // NOT_FOUND still comes first.
        let e = reply(
            &mut w,
            "blocks.export",
            json!({"path": "PLC_1/Program blocks/Nope", "format": "xml"}),
        )
        .unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::NotFound);
        let r = reply(
            &mut w,
            "blocks.export_many",
            json!({"items": [{"path": path, "formats": ["xml"]}, {"path": "PLC_1/Program blocks/Main", "formats": ["scl_source", "xml"]}]}),
        )
        .unwrap();
        for it in r["items"].as_array().unwrap() {
            assert_eq!(it["error"]["code"], "PLC_ONLINE", "{it}");
            assert!(it["export"].is_null());
        }
        let c = reply(&mut w, "online.configuration", json!({"plc": "PLC_1"})).unwrap();
        assert_eq!(c["online_state"], "online");
        // Offline: the same export works and the state is offline.
        let dir2 = tempfile::tempdir().unwrap();
        let mut w = project(false, dir2.path());
        reply(&mut w, "blocks.export", json!({"path": path, "format": "xml"})).unwrap();
        let c = reply(&mut w, "online.configuration", json!({"plc": "PLC_1"})).unwrap();
        assert_eq!(c["online_state"], "offline");
    }

    /// ADR-0026: after its own download the worker goes offline again when the project was offline before, and
    /// keeps a project online that was online before (decision `post / OnlineProvider`).
    #[test]
    fn download_records_the_online_state_after_it() {
        for (online, expected) in [
            (false, tia_protocol::ONLINE_STATE_WENT_OFFLINE),
            (true, tia_protocol::ONLINE_STATE_KEPT_ONLINE),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut w = project(online, dir.path());
            reply(
                &mut w,
                "sim.start",
                json!({"instance": "s1", "cpu_type": "CPU1511"}),
            )
            .unwrap();
            let r = reply(
                &mut w,
                "online.download",
                json!({"plc": "PLC_1", "target": {"kind": "plcsim", "instance": "s1"}, "stop_cpu": true, "start_cpu": true}),
            )
            .unwrap();
            assert_eq!(r["downloaded"], true, "{r}");
            let d = r["decisions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|d| d["kind"] == tia_protocol::ONLINE_STATE_DECISION_KIND)
                .unwrap_or_else(|| panic!("{r}"));
            assert_eq!(d["phase"], "post");
            assert_eq!(d["decision"], expected);
        }
    }
}
