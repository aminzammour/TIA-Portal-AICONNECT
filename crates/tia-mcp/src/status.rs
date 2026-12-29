//! Local status channel for the control app `tia-mcp-control` (ADR-0024).
//!
//! Every running server keeps one small JSON file, `<data dir>/status/<pid>.json`
//! (default `%LOCALAPPDATA%\tia-mcp\status\`), rewritten atomically (temp file + rename) when its
//! content changes and at least every [`HEARTBEAT`]. The file is removed when the server stops; a file
//! whose heartbeat is older than [`ORPHAN_AFTER`] belongs to a server that died and is removed by the
//! next server or by the app. Nothing leaves the machine: no socket, no pipe, only a file in the user's
//! own profile folder (inherits the per-user ACL of `%LOCALAPPDATA%`).
//!
//! Content: what the server already knows without asking the worker (mode, strategy, worker health,
//! the TIA session learned from the answers, open project and unsaved changes, export builds, the
//! PLCSIM instances it started, the last error, and the situations that need a human). Never tool
//! arguments, never passwords: an error message is cut to [`MAX_MESSAGE_CHARS`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tia_protocol::{Envelope, ErrorCode};
use tia_supervisor::SessionHealth;

use crate::core::Core;

/// Version of the file format (readers ignore unknown fields; see `#[serde(default)]`).
pub const SCHEMA: u32 = 1;
/// Folder below the data dir.
pub const STATUS_SUBDIR: &str = "status";
/// How often the server looks for changes.
pub const PUBLISH_EVERY: Duration = Duration::from_secs(1);
/// The file is rewritten at least this often (heartbeat).
pub const HEARTBEAT: Duration = Duration::from_secs(3);
/// A file not refreshed for this long: the server does not answer (or was killed).
pub const STALE_AFTER: Duration = Duration::from_secs(15);
/// A file not refreshed for this long belongs to a dead server and is removed.
pub const ORPHAN_AFTER: Duration = Duration::from_secs(120);
/// An attention item older than this is dropped (the user has dealt with it, or nobody retried).
pub const ATTENTION_TTL: Duration = Duration::from_secs(10 * 60);
/// Longest error / attention message written.
pub const MAX_MESSAGE_CHARS: usize = 300;
/// Readers look at no more than this many files, and skip files larger than [`MAX_FILE_BYTES`].
pub const MAX_FILES: usize = 256;
pub const MAX_FILE_BYTES: u64 = 256 * 1024;

/// Set while a native password window of this server is open (download password, ADR of the online
/// actions). Only the fact is published, never the password.
static PASSWORD_PROMPT_SINCE: AtomicU64 = AtomicU64::new(0);

/// Wakes the publisher when the password window opens or closes: the control app learns it at once,
/// not at the next 1 s round.
static PASSWORD_PROMPT_CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Environment variable the server gives its worker: the status folder, where the control app drops
/// focus requests for the worker's password window (ADR-0023, amendment 2026-12-10).
pub const STATUS_DIR_ENV: &str = "TIA_MCP_STATUS_DIR";
/// `<status dir>/<worker pid>.password-focus`: "bring your password window to the front".
pub const PASSWORD_FOCUS_SUFFIX: &str = ".password-focus";

/// Tell the status channel that a password window of this process is open (`true`) or closed.
pub fn set_password_prompt(open: bool) {
    PASSWORD_PROMPT_SINCE.store(if open { now_ms().max(1) } else { 0 }, Ordering::SeqCst);
    PASSWORD_PROMPT_CHANGED.notify_one();
}

/// Resolves at the next [`set_password_prompt`] (or at once if one happened since the last wait).
pub async fn password_prompt_changed() {
    PASSWORD_PROMPT_CHANGED.notified().await;
}

/// The focus request file of the password window of worker `worker_pid`.
pub fn password_focus_file(dir: &Path, worker_pid: u32) -> PathBuf {
    dir.join(format!("{worker_pid}{PASSWORD_FOCUS_SUFFIX}"))
}

/// Ask the password window of worker `worker_pid` to come to the front (the control app, when the
/// user clicks the notification or "Show password window"). The dialog polls for this file.
pub fn request_password_focus(dir: &Path, worker_pid: u32) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(password_focus_file(dir, worker_pid), now_ms().to_string())
}

/// `<data dir>/status`.
pub fn status_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(STATUS_SUBDIR)
}

/// File of the server with process id `pid`.
pub fn status_file(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("{pid}.json"))
}

/// Stop request of the control app for server `pid` (ADR-0027): an empty file the server looks for
/// every [`PUBLISH_EVERY`] and removes.
pub fn stop_request_file(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("{pid}.stop"))
}

/// How server `pid` stopped (`crate::lifetime::StopReport`), written when it exits.
pub fn stop_report_file(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("{pid}.stopped.json"))
}

/// Ask server `pid` to stop (the control app). Only a file in the user's own status folder: the
/// server checks it within [`PUBLISH_EVERY`].
pub fn request_stop(dir: &Path, pid: u32) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(stop_request_file(dir, pid), now_ms().to_string())
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn cut(s: &str) -> String {
    if s.chars().count() <= MAX_MESSAGE_CHARS {
        return s.to_owned();
    }
    let mut t: String = s.chars().take(MAX_MESSAGE_CHARS).collect();
    t.push_str("...");
    t
}

// ---------------------------------------------------------------------------------------------
// File format

/// One server, as written to `<pid>.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerStatus {
    pub schema: u32,
    pub pid: u32,
    pub session_id: String,
    /// tia-mcp version.
    pub version: String,
    pub exe: String,
    pub started_ms: u64,
    /// Heartbeat.
    pub updated_ms: u64,
    /// The MCP client (from `initialize`), e.g. `claude-code`.
    pub client: Option<ClientInfo>,
    pub mode: String,
    /// Where `mode` comes from (ADR-0029): `command_line` (argument or environment), `config`
    /// (`config.toml`), `default`, `person` (a per-server change of the control app / `tia-mcp config --pid`).
    pub mode_source: String,
    /// Online targets in force (`plcsim:<instance>`, `device:<ip>/<pn_name>`; entries of an
    /// `--online-allowlist` file included).
    pub allowed_targets: Vec<String>,
    /// Where the targets come from (same values as `mode_source`).
    pub targets_source: String,
    /// The configuration file this server follows (ADR-0029).
    pub config_file: Option<String>,
    /// The configuration file could not be read: the server keeps its last good mode and targets.
    pub config_error: Option<String>,
    /// When mode or targets last changed while the server ran.
    pub policy_changed_ms: Option<u64>,
    /// Settings changed in `config.toml` that apply only at the next start (`edit_strategy`, `allowed_roots`).
    pub restart_needed: Vec<String>,
    pub edit_strategy: String,
    pub tia_version: Option<String>,
    pub allowed_roots: Vec<String>,
    pub data_dir: String,
    /// Log file of this server, if file logging is on.
    pub log_file: Option<String>,
    pub worker: WorkerStatus,
    /// The TIA Portal the worker is connected to (`None`: not connected / unknown).
    pub tia: Option<TiaStatus>,
    pub project: Option<ProjectStatus>,
    /// Export set builds (ADR-0021).
    pub exports: Vec<ExportStatus>,
    /// PLCSIM Advanced instances started by this server.
    pub plcsim: Vec<PlcsimStatus>,
    pub calls: CallStats,
    pub last_error: Option<LastError>,
    /// Situations that need the user (approval prompt, blocking dialog, confirmation, password window).
    pub attention: Vec<Attention>,
    /// Set while the server stops (ADR-0027).
    pub stopping: Option<Stopping>,
    /// The process that started the server (the MCP client), if known (ADR-0027).
    pub parent: Option<ParentInfo>,
    /// The worker's password window is open (visible) right now (ADR-0023).
    pub password_window: Option<PasswordWindow>,
}

/// An open password window of the worker. Only the fact, never anything typed in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PasswordWindow {
    /// When it became visible.
    pub since_ms: u64,
    /// The worker process that shows it (target of [`request_password_focus`]).
    pub worker_pid: Option<u32>,
}

/// The server is stopping (ADR-0027).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stopping {
    pub since_ms: u64,
    /// `stdin_closed`, `stop_request`, `parent_exited`, `interrupted`.
    pub reason: String,
    /// `waiting_for_call` (a call still runs in TIA Portal), `closing_worker`, `exiting`.
    pub phase: String,
}

/// The parent process of a server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParentInfo {
    pub pid: u32,
    /// Image name (`claude.exe`, `node.exe`, ...).
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientInfo {
    pub name: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkerStatus {
    /// `none` (not started yet), `starting`, `ready`, `working` (a call is running), `busy` (soft
    /// timeout, ADR-0019), `degraded`, `dead`, `unavailable` (no worker found).
    pub state: String,
    /// Method / reason for busy, degraded and dead.
    pub detail: Option<String>,
    /// Worker executable.
    pub program: Option<String>,
    /// Worker process id (force stop of the control app, ADR-0027).
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TiaStatus {
    /// `launched` (by this server) or `attached`.
    pub connection: String,
    pub pid: Option<u32>,
    /// TIA Portal has a user interface (`None`: unknown yet).
    pub ui: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectStatus {
    pub path: String,
    pub unsaved_changes: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportStatus {
    pub plc: String,
    pub phase: String,
    pub exported: u64,
    pub to_export: u64,
    pub elapsed_s: Option<f64>,
    pub eta_s: Option<f64>,
    pub running: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlcsimStatus {
    pub instance: String,
    /// Operating state (`run`, `stop`, ...), if known.
    pub state: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallStats {
    pub total: u64,
    pub failed: u64,
    pub in_flight: Vec<InFlight>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InFlight {
    pub tool: String,
    pub action: String,
    pub since_ms: u64,
    /// The call passed `interactive_password:true`: the worker may show its password window (ADR-0023).
    pub may_ask_password: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastError {
    pub at_ms: u64,
    pub tool: String,
    pub action: String,
    /// Error code (`TIA_DIALOG_BLOCKED`, ...).
    pub code: String,
    pub message: String,
}

/// What needs the user.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    /// TIA Portal shows the Openness access prompt (`AWAITING_USER_APPROVAL`).
    OpennessApproval,
    /// A TIA Portal dialog blocks the session (`TIA_DIALOG_BLOCKED`).
    TiaDialog,
    /// A class X action waits for `confirm` (the agent asks the user).
    Confirmation,
    /// A class D action needs a one-time token (the agent asks the user).
    Token,
    /// A tia-mcp password window is open.
    PasswordPrompt,
    /// A kind written by a newer server.
    #[default]
    #[serde(other)]
    Other,
}

impl AttentionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AttentionKind::OpennessApproval => "openness_approval",
            AttentionKind::TiaDialog => "tia_dialog",
            AttentionKind::Confirmation => "confirmation",
            AttentionKind::Token => "token",
            AttentionKind::PasswordPrompt => "password_prompt",
            AttentionKind::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Attention {
    pub kind: AttentionKind,
    /// The server's message (English), cut.
    pub message: String,
    pub since_ms: u64,
    pub tool: String,
    pub action: String,
}

// ---------------------------------------------------------------------------------------------
// What the server records per call

/// Call bookkeeping of the session (kept in [`Core`]).
#[derive(Debug, Default)]
pub struct Activity {
    pub client: Option<ClientInfo>,
    next_id: u64,
    in_flight: BTreeMap<u64, InFlight>,
    total: u64,
    failed: u64,
    last_error: Option<LastError>,
    attention: Vec<Attention>,
    /// Instance -> operating state, for the instances this server started.
    plcsim: BTreeMap<String, Option<String>>,
}

impl Activity {
    /// A call starts; returns its id for [`Activity::end`]. Of `args` only the flag
    /// `interactive_password` is looked at.
    pub fn begin(&mut self, tool: &str, action: &str, args: &Value, now: u64) -> u64 {
        self.next_id += 1;
        self.in_flight.insert(
            self.next_id,
            InFlight {
                tool: tool.to_owned(),
                action: action.to_owned(),
                since_ms: now,
                may_ask_password: args
                    .get("interactive_password")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            },
        );
        self.next_id
    }

    /// A call ended with `env`. `args` are only looked at for `tia_plcsim` (the instance name).
    pub fn end(&mut self, id: u64, tool: &str, action: &str, args: &Value, env: &Envelope, now: u64) {
        self.in_flight.remove(&id);
        self.total += 1;
        // A confirmation request is answered (or dropped) by the next call.
        self.attention
            .retain(|a| !matches!(a.kind, AttentionKind::Confirmation | AttentionKind::Token));
        match (&env.error, env.ok) {
            (Some(e), false) => {
                self.failed += 1;
                self.last_error = Some(LastError {
                    at_ms: now,
                    tool: tool.to_owned(),
                    action: action.to_owned(),
                    code: e.code.as_str().to_owned(),
                    message: cut(&e.message),
                });
                let kind = match e.code {
                    ErrorCode::AwaitingUserApproval => Some(AttentionKind::OpennessApproval),
                    ErrorCode::TiaDialogBlocked => Some(AttentionKind::TiaDialog),
                    // ADR-0023: the target wants a PLC password that was not entered.
                    c if c.as_str() == "PASSWORD_REQUIRED" => Some(AttentionKind::PasswordPrompt),
                    ErrorCode::ConfirmationRequired => {
                        let token =
                            e.hint.as_deref().unwrap_or("").contains("token") || e.message.contains("token");
                        Some(if token {
                            AttentionKind::Token
                        } else {
                            AttentionKind::Confirmation
                        })
                    }
                    _ => None,
                };
                if let Some(kind) = kind {
                    self.attention.retain(|a| a.kind != kind);
                    self.attention.push(Attention {
                        kind,
                        message: cut(&e.message),
                        since_ms: now,
                        tool: tool.to_owned(),
                        action: action.to_owned(),
                    });
                }
            }
            _ => {
                // The worker answered: no approval prompt or dialog is blocking any more.
                self.attention.retain(|a| {
                    !matches!(a.kind, AttentionKind::OpennessApproval | AttentionKind::TiaDialog)
                });
                if tool == "tia_plcsim" {
                    self.learn_plcsim(action, args, env.data.as_ref());
                }
            }
        }
    }

    fn learn_plcsim(&mut self, action: &str, args: &Value, data: Option<&Value>) {
        let state = |i: &Value| {
            i.get("operating_state")
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        match action {
            "start" => {
                if let Some(i) = data.and_then(|d| d.get("instance"))
                    && let Some(name) = i.get("name").and_then(Value::as_str)
                {
                    self.plcsim.insert(name.to_owned(), state(i));
                }
            }
            "stop" => {
                if let Some(name) = args.get("instance").and_then(Value::as_str) {
                    self.plcsim.remove(name);
                }
            }
            "status" => {
                if let Some(list) = data.and_then(|d| d.get("instances")).and_then(Value::as_array) {
                    self.plcsim = list
                        .iter()
                        .filter(|i| i.get("owned").and_then(Value::as_bool).unwrap_or(false))
                        .filter_map(|i| Some((i.get("name")?.as_str()?.to_owned(), state(i))))
                        .collect();
                }
            }
            _ => {}
        }
    }

    /// The call part of a [`ServerStatus`], with attention items older than [`ATTENTION_TTL`] dropped.
    fn fill(&mut self, s: &mut ServerStatus, now: u64) {
        let ttl = u64::try_from(ATTENTION_TTL.as_millis()).unwrap_or(u64::MAX);
        self.attention.retain(|a| now.saturating_sub(a.since_ms) < ttl);
        s.client = self.client.clone();
        s.calls = CallStats {
            total: self.total,
            failed: self.failed,
            in_flight: self.in_flight.values().cloned().collect(),
        };
        s.last_error = self.last_error.clone();
        s.attention = self.attention.clone();
        s.plcsim = self
            .plcsim
            .iter()
            .map(|(k, v)| PlcsimStatus {
                instance: k.clone(),
                state: v.clone(),
            })
            .collect();
    }
}

/// One tool call in [`Activity`]: recorded as in flight from [`CallGuard::begin`] until
/// [`CallGuard::finish`]; a call whose future is dropped (client cancelled) just leaves the list.
pub struct CallGuard {
    core: Arc<Core>,
    id: u64,
    tool: String,
    action: String,
    done: bool,
}

impl CallGuard {
    pub fn begin(core: &Arc<Core>, tool: &str, args: &Value) -> CallGuard {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(64)
            .collect::<String>();
        let tool: String = tool.chars().take(64).collect();
        let id = core
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .begin(&tool, &action, args, now_ms());
        CallGuard {
            core: core.clone(),
            id,
            tool,
            action,
            done: false,
        }
    }

    pub fn finish(mut self, args: &Value, env: &Envelope) {
        self.done = true;
        self.core
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .end(self.id, &self.tool, &self.action, args, env, now_ms());
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        if !self.done {
            self.core
                .activity
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .in_flight
                .remove(&self.id);
        }
    }
}

fn health(h: &SessionHealth) -> (&'static str, Option<String>) {
    match h {
        SessionHealth::Starting => ("starting", None),
        SessionHealth::Ready => ("ready", None),
        SessionHealth::Busy { method, .. } => ("busy", Some(method.clone())),
        SessionHealth::Degraded { reason } => ("degraded", Some(cut(reason))),
        SessionHealth::Dead { reason } => ("dead", Some(cut(reason))),
    }
}

impl Core {
    /// The MCP client of this session, for the status file: from `initialize`, or from the `_meta`
    /// of each request when the client skips `initialize` (MCP 2026-07-28). True when the recorded
    /// client changed.
    pub fn set_status_client(&self, name: &str, version: &str) -> bool {
        let cut64 = |s: &str| s.chars().take(64).collect::<String>();
        let client = Some(ClientInfo {
            name: cut64(name),
            version: (!version.is_empty()).then(|| cut64(version)),
        });
        let mut activity = self
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = activity.client != client;
        activity.client = client;
        changed
    }

    /// The status of this server now. Never waits for the worker: what is locked right now keeps the
    /// value of `prev`.
    pub fn status_snapshot(&self, prev: Option<&ServerStatus>, log_file: Option<&Path>) -> ServerStatus {
        let now = now_ms();
        let started_ms = now.saturating_sub(u64::try_from(self.started.elapsed().as_millis()).unwrap_or(0));
        let (policy, config_file, config_error, policy_changed_ms, restart_needed) = {
            let live = self.live_policy();
            (
                live.current().clone(),
                live.config_file().map(|f| f.display().to_string()),
                live.config_error().map(cut),
                live.changed_ms(),
                live.restart_needed().to_vec(),
            )
        };
        let mut s = ServerStatus {
            schema: SCHEMA,
            pid: std::process::id(),
            session_id: self.cfg.session_id.clone(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            exe: std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            started_ms: prev.map_or(started_ms, |p| p.started_ms),
            updated_ms: now,
            mode: policy.mode.as_str().to_owned(),
            mode_source: policy.mode_source.as_str().to_owned(),
            allowed_targets: policy.targets(),
            targets_source: policy.targets_source.as_str().to_owned(),
            config_file,
            config_error,
            policy_changed_ms,
            restart_needed,
            edit_strategy: self.cfg.edit_strategy.as_str().to_owned(),
            tia_version: self.cfg.tia_version.clone(),
            allowed_roots: self
                .cfg
                .allowed_roots
                .iter()
                .map(|p| p.display().to_string())
                .collect(),
            data_dir: self.cfg.data_dir.display().to_string(),
            log_file: log_file.map(|p| p.display().to_string()),
            ..ServerStatus::default()
        };
        let desc = self.worker.factory_description();
        let program = desc["program"].as_str().map(str::to_owned);
        s.worker = match self.worker.health_now() {
            Some(Some(h)) => {
                let (state, detail) = health(&h);
                let state = if state == "ready" && self.worker.busy() {
                    "working"
                } else {
                    state
                };
                WorkerStatus {
                    state: state.to_owned(),
                    detail,
                    program,
                    pid: None,
                }
            }
            Some(None) if program.is_none() => WorkerStatus {
                state: "unavailable".to_owned(),
                detail: desc["discovery_error"]["message"].as_str().map(cut),
                program,
                pid: None,
            },
            Some(None) => WorkerStatus {
                state: "none".to_owned(),
                detail: None,
                program,
                pid: None,
            },
            None => prev.map(|p| p.worker.clone()).unwrap_or(WorkerStatus {
                state: "starting".to_owned(),
                detail: None,
                program,
                pid: None,
            }),
        };
        s.worker.pid = match self.worker.pid_now() {
            Some(pid) => pid,
            None => prev.and_then(|p| p.worker.pid),
        };
        s.stopping = self.lifetime.stopping();
        s.parent = self.lifetime.parent();
        let known = self.worker.known_session();
        let connected = known.mode.as_deref().is_some_and(|m| m != "none");
        if connected {
            s.tia = Some(TiaStatus {
                connection: known.mode.clone().unwrap_or_default(),
                pid: known.tia_pid,
                ui: *self
                    .ui_session
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            });
            s.project = known.project.as_ref().map(|p| ProjectStatus {
                path: p.clone(),
                unsaved_changes: known.modified,
            });
        }
        match self.code.try_lock() {
            Ok(code) => {
                s.exports = code
                    .jobs
                    .iter()
                    .map(|(plc, job)| {
                        let p = job.progress.snapshot();
                        ExportStatus {
                            plc: plc.clone(),
                            phase: p["phase"].as_str().unwrap_or("").to_owned(),
                            exported: p["exported"].as_u64().unwrap_or(0),
                            to_export: p["to_export"].as_u64().unwrap_or(0),
                            elapsed_s: p["elapsed_s"].as_f64(),
                            eta_s: p["eta_s"].as_f64(),
                            running: job.running(),
                        }
                    })
                    .collect();
            }
            Err(_) => s.exports = prev.map(|p| p.exports.clone()).unwrap_or_default(),
        }
        self.activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fill(&mut s, now);
        let asking = s.calls.in_flight.iter().find(|c| c.may_ask_password).cloned();
        let window_since = PASSWORD_PROMPT_SINCE.load(Ordering::SeqCst);
        if window_since > 0 {
            s.password_window = Some(PasswordWindow {
                since_ms: window_since.min(now),
                worker_pid: s.worker.pid,
            });
        }
        if window_since > 0 || asking.is_some() {
            let c = asking.unwrap_or_default();
            s.attention.retain(|a| a.kind != AttentionKind::PasswordPrompt);
            // Open window: TIA Portal asks now (the app notifies, keyed on the opening time). Only a
            // call with interactive_password: TIA Portal may ask later (the app shows it quietly).
            let (message, since_ms) = if window_since > 0 {
                (
                    "TIA Portal asks for a password: type it in the tia-mcp password window",
                    window_since.min(now),
                )
            } else {
                (
                    "TIA Portal may ask for a password during this call: the tia-mcp password window opens then",
                    c.since_ms.max(1),
                )
            };
            s.attention.push(Attention {
                kind: AttentionKind::PasswordPrompt,
                message: message.to_owned(),
                since_ms,
                tool: c.tool,
                action: c.action,
            });
        }
        s
    }
}

// ---------------------------------------------------------------------------------------------
// Writing

/// Write `status` to `<dir>/<pid>.json` atomically (temp file in the same folder, then rename).
pub fn write_status(dir: &Path, status: &ServerStatus) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = status_file(dir, status.pid);
    let tmp = dir.join(format!("{}.json.tmp", status.pid));
    let bytes = serde_json::to_vec_pretty(status).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(path)
}

/// The background task that keeps this server's status file up to date.
pub struct Publisher {
    stop: Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
    path: PathBuf,
}

impl Publisher {
    /// Start publishing into `<data dir>/status` (also removes orphaned files of dead servers).
    pub fn start(core: Arc<Core>, log_file: Option<PathBuf>) -> Publisher {
        let dir = status_dir(&core.config().data_dir);
        let path = status_file(&dir, std::process::id());
        let removed = sweep_orphans(&dir, now_ms(), Some(std::process::id()));
        if removed > 0 {
            tracing::info!(
                removed,
                "removed status files of servers that are no longer running"
            );
        }
        let stop = Arc::new(tokio::sync::Notify::new());
        let stop2 = stop.clone();
        let task = tokio::spawn(async move {
            let mut prev: Option<ServerStatus> = None;
            let mut last_write = 0u64;
            let mut warned = false;
            loop {
                // ADR-0029: what a person changed (config.toml, a per-server mode request).
                core.poll_policy(&dir);
                let s = core.status_snapshot(prev.as_ref(), log_file.as_deref());
                let changed = prev.as_ref().is_none_or(|p| {
                    let mut p = p.clone();
                    p.updated_ms = s.updated_ms;
                    p != s
                });
                let hb = u64::try_from(HEARTBEAT.as_millis()).unwrap_or(3000);
                if changed || s.updated_ms.saturating_sub(last_write) >= hb {
                    match write_status(&dir, &s) {
                        Ok(_) => {
                            last_write = s.updated_ms;
                            warned = false;
                        }
                        Err(e) if !warned => {
                            tracing::warn!("cannot write the status file in {}: {e}", dir.display());
                            warned = true;
                        }
                        Err(_) => {}
                    }
                }
                prev = Some(s);
                // Stop request of the control app (ADR-0027).
                let stop_file = stop_request_file(&dir, std::process::id());
                if stop_file.exists() {
                    let _ = std::fs::remove_file(&stop_file);
                    core.lifetime
                        .request_stop(crate::lifetime::StopReason::StopRequest);
                }
                tokio::select! {
                    _ = stop2.notified() => break,
                    _ = tokio::time::sleep(PUBLISH_EVERY) => {}
                    // ADR-0023: the password window opened / closed: publish now.
                    () = password_prompt_changed() => {}
                }
            }
        });
        Publisher { stop, task, path }
    }

    /// The status file of this server.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stop publishing and remove the file.
    pub async fn stop(self) {
        self.stop.notify_one();
        let _ = self.task.await;
        let _ = std::fs::remove_file(&self.path);
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::remove_file(stop_request_file(dir, std::process::id()));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Reading (the control app)

/// How alive a status file looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    /// Refreshed within [`STALE_AFTER`].
    Live,
    /// Not refreshed for [`STALE_AFTER`]: hanging or killed.
    Stale,
    /// Not refreshed for [`ORPHAN_AFTER`]: dead (the file can be removed).
    Orphan,
}

/// Classify a heartbeat age.
pub fn liveness(age: Duration) -> Liveness {
    if age >= ORPHAN_AFTER {
        Liveness::Orphan
    } else if age >= STALE_AFTER {
        Liveness::Stale
    } else {
        Liveness::Live
    }
}

/// One status file read from the folder.
#[derive(Debug, Clone)]
pub struct Entry {
    pub path: PathBuf,
    /// Process id from the file name.
    pub pid: u32,
    /// The parsed content, or why it could not be read.
    pub status: Result<ServerStatus, String>,
    /// Time since the last heartbeat (file content, else file time).
    pub age: Duration,
    pub liveness: Liveness,
}

fn file_age_ms(path: &Path, now: u64) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(u64::MAX, |d| {
            now.saturating_sub(u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        })
}

/// Every `<pid>.json` in `dir`, sorted by process id. At most [`MAX_FILES`]; larger files are reported
/// as unreadable.
pub fn read_all(dir: &Path, now: u64) -> Vec<Entry> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten().take(MAX_FILES * 4) {
        let path = e.path();
        let Some(pid) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".json"))
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if out.len() >= MAX_FILES {
            break;
        }
        let status = match std::fs::metadata(&path) {
            Ok(m) if m.len() > MAX_FILE_BYTES => Err(format!("file larger than {MAX_FILE_BYTES} bytes")),
            Ok(_) => std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice::<ServerStatus>(&b).map_err(|e| e.to_string())),
            Err(e) => Err(e.to_string()),
        };
        let age_ms = match &status {
            Ok(s) if s.updated_ms > 0 => now.saturating_sub(s.updated_ms),
            _ => file_age_ms(&path, now),
        };
        let age = Duration::from_millis(age_ms);
        out.push(Entry {
            path,
            pid,
            status,
            age,
            liveness: liveness(age),
        });
    }
    out.sort_by_key(|e| e.pid);
    out
}

/// Remove the status files (and leftover temp files) of servers whose heartbeat is older than
/// [`ORPHAN_AFTER`]; `keep` (the caller's own pid) is never removed. Returns how many were removed.
pub fn sweep_orphans(dir: &Path, now: u64, keep: Option<u32>) -> usize {
    let mut removed = 0;
    for e in read_all(dir, now) {
        if Some(e.pid) != keep && e.liveness == Liveness::Orphan && std::fs::remove_file(&e.path).is_ok() {
            removed += 1;
        }
    }
    let orphan = u64::try_from(ORPHAN_AFTER.as_millis()).unwrap_or(u64::MAX);
    for e in std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .take(MAX_FILES * 4)
    {
        let p = e.path();
        // Temp files, stop requests nobody took, stop reports nobody read (ADR-0027).
        let is_tmp = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            [
                ".json.tmp",
                ".stop",
                ".stopped.json",
                ".stopped.tmp",
                crate::user_config::MODE_REQUEST_SUFFIX,
                ".mode.tmp",
                PASSWORD_FOCUS_SUFFIX,
            ]
            .iter()
            .any(|s| n.ends_with(s))
        });
        if is_tmp && file_age_ms(&p, now) >= orphan && std::fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tia_protocol::EnvelopeError;

    fn err(code: ErrorCode, msg: &str, hint: Option<&str>) -> Envelope {
        let mut e = EnvelopeError::new(code, msg);
        e.hint = hint.map(str::to_owned);
        Envelope::failure(e)
    }

    fn ok(data: Value) -> Envelope {
        Envelope::success(data)
    }

    #[test]
    fn attention_follows_the_calls() {
        let mut a = Activity::default();
        let id = a.begin("tia_session", "launch", &json!({}), 1);
        let mut s = ServerStatus::default();
        a.fill(&mut s, 2);
        assert_eq!(s.calls.in_flight.len(), 1);
        a.end(
            id,
            "tia_session",
            "launch",
            &json!({}),
            &err(ErrorCode::AwaitingUserApproval, "waiting for approval", None),
            3,
        );
        a.fill(&mut s, 4);
        assert!(s.calls.in_flight.is_empty());
        assert_eq!(s.calls.failed, 1);
        assert_eq!(s.attention.len(), 1);
        assert_eq!(s.attention[0].kind, AttentionKind::OpennessApproval);
        assert_eq!(s.last_error.as_ref().unwrap().code, "AWAITING_USER_APPROVAL");
        // A confirmation request is added and replaced by the next call; the approval stays.
        let id = a.begin("tia_tags", "delete_tag", &json!({}), 5);
        a.end(
            id,
            "tia_tags",
            "delete_tag",
            &json!({}),
            &err(ErrorCode::ConfirmationRequired, "needs confirm:true", None),
            6,
        );
        a.fill(&mut s, 7);
        let kinds: Vec<_> = s.attention.iter().map(|x| x.kind).collect();
        assert_eq!(
            kinds,
            [AttentionKind::OpennessApproval, AttentionKind::Confirmation]
        );
        let id = a.begin("tia_online", "download", &json!({}), 8);
        a.end(
            id,
            "tia_online",
            "download",
            &json!({}),
            &err(
                ErrorCode::ConfirmationRequired,
                "class D",
                Some(tia_policy::TOKEN_HINT),
            ),
            9,
        );
        a.fill(&mut s, 10);
        let kinds: Vec<_> = s.attention.iter().map(|x| x.kind).collect();
        assert_eq!(kinds, [AttentionKind::OpennessApproval, AttentionKind::Token]);
        // A successful call clears everything (the worker answers again).
        let id = a.begin("tia_session", "status", &json!({}), 11);
        a.end(id, "tia_session", "status", &json!({}), &ok(json!({})), 12);
        a.fill(&mut s, 13);
        assert!(s.attention.is_empty());
        assert_eq!(s.calls.total, 4);
        // Attention expires.
        let id = a.begin("tia_session", "attach", &json!({}), 20);
        a.end(
            id,
            "tia_session",
            "attach",
            &json!({}),
            &err(ErrorCode::TiaDialogBlocked, "a dialog blocks", None),
            20,
        );
        a.fill(&mut s, 21);
        assert_eq!(s.attention[0].kind, AttentionKind::TiaDialog);
        a.fill(&mut s, 21 + u64::try_from(ATTENTION_TTL.as_millis()).unwrap());
        assert!(s.attention.is_empty());
    }

    #[test]
    fn long_messages_are_cut() {
        let mut a = Activity::default();
        let id = a.begin("t", "a", &json!({}), 1);
        a.end(
            id,
            "t",
            "a",
            &json!({}),
            &err(ErrorCode::Internal, &"x".repeat(5000), None),
            2,
        );
        let mut s = ServerStatus::default();
        a.fill(&mut s, 3);
        assert!(s.last_error.unwrap().message.chars().count() <= MAX_MESSAGE_CHARS + 3);
    }

    #[test]
    fn plcsim_instances_of_this_server() {
        let mut a = Activity::default();
        let id = a.begin("tia_plcsim", "start", &json!({}), 1);
        a.end(
            id,
            "tia_plcsim",
            "start",
            &json!({"instance":"s1"}),
            &ok(json!({"instance":{"name":"s1","operating_state":"run","owned":true}})),
            2,
        );
        let mut s = ServerStatus::default();
        a.fill(&mut s, 3);
        assert_eq!(
            s.plcsim,
            [PlcsimStatus {
                instance: "s1".into(),
                state: Some("run".into())
            }]
        );
        let id = a.begin("tia_plcsim", "status", &json!({}), 4);
        a.end(
            id,
            "tia_plcsim",
            "status",
            &json!({}),
            &ok(json!({"available":true,"instances":[
                {"name":"s1","operating_state":"stop","owned":true},
                {"name":"other","owned":false}]})),
            5,
        );
        a.fill(&mut s, 6);
        assert_eq!(
            s.plcsim,
            [PlcsimStatus {
                instance: "s1".into(),
                state: Some("stop".into())
            }]
        );
        let id = a.begin("tia_plcsim", "stop", &json!({}), 7);
        a.end(
            id,
            "tia_plcsim",
            "stop",
            &json!({"instance":"s1"}),
            &ok(json!({})),
            8,
        );
        a.fill(&mut s, 9);
        assert!(s.plcsim.is_empty());
    }

    #[test]
    fn write_read_and_sweep() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("status");
        let now = now_ms();
        let live = ServerStatus {
            schema: SCHEMA,
            pid: 11,
            updated_ms: now,
            mode: "edit".into(),
            ..ServerStatus::default()
        };
        let stale = ServerStatus {
            pid: 12,
            updated_ms: now - 20_000,
            ..live.clone()
        };
        let dead = ServerStatus {
            pid: 13,
            updated_ms: now - 200_000,
            ..live.clone()
        };
        for s in [&live, &stale, &dead] {
            write_status(&dir, s).unwrap();
        }
        std::fs::write(dir.join("14.json"), b"{not json").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        // Unknown fields (newer server) are ignored.
        std::fs::write(
            dir.join("15.json"),
            serde_json::to_vec(&json!({"pid":15,"updated_ms":now,"future":1,
                "attention":[{"kind":"something_new","message":"m"}]}))
            .unwrap(),
        )
        .unwrap();
        let all = read_all(&dir, now);
        let pids: Vec<u32> = all.iter().map(|e| e.pid).collect();
        assert_eq!(pids, [11, 12, 13, 14, 15]);
        assert_eq!(all[0].liveness, Liveness::Live);
        assert_eq!(all[0].status.as_ref().unwrap().mode, "edit");
        assert_eq!(all[1].liveness, Liveness::Stale);
        assert_eq!(all[2].liveness, Liveness::Orphan);
        assert!(all[3].status.is_err());
        assert_eq!(
            all[4].status.as_ref().unwrap().attention[0].kind,
            AttentionKind::Other
        );
        // The orphan goes; the own pid is kept even when old.
        assert_eq!(sweep_orphans(&dir, now, Some(13)), 0);
        assert_eq!(sweep_orphans(&dir, now, None), 1);
        assert!(!status_file(&dir, 13).exists());
        assert!(status_file(&dir, 12).exists());
        // ADR-0027: a stop request / report is not a status file; old ones are swept, new ones kept.
        request_stop(&dir, 11).unwrap();
        std::fs::write(stop_report_file(&dir, 99), b"{}").unwrap();
        let pids: Vec<u32> = read_all(&dir, now).iter().map(|e| e.pid).collect();
        assert_eq!(pids, [11, 12, 14, 15]);
        assert_eq!(sweep_orphans(&dir, now, None), 0);
        assert_eq!(sweep_orphans(&dir, now + 200_000, Some(11)), 5);
        assert!(!stop_request_file(&dir, 11).exists() && !stop_report_file(&dir, 99).exists());
    }

    #[test]
    fn liveness_thresholds() {
        assert_eq!(liveness(Duration::from_secs(1)), Liveness::Live);
        assert_eq!(liveness(STALE_AFTER), Liveness::Stale);
        assert_eq!(liveness(ORPHAN_AFTER), Liveness::Orphan);
    }

    #[test]
    fn password_prompt_flag_is_published_without_details() {
        let t = tempfile::tempdir().unwrap();
        let cfg = crate::Config::new(
            tia_policy::Mode::Readonly,
            t.path().to_path_buf(),
            vec![],
            None,
            vec![],
        );
        struct NoWorker;
        impl crate::worker::WorkerFactory for NoWorker {
            fn spawn(
                &self,
            ) -> tia_supervisor::BoxFuture<
                '_,
                Result<Arc<dyn tia_supervisor::WorkerConnection>, tia_supervisor::CallError>,
            > {
                Box::pin(async { Err(tia_supervisor::CallError::internal("no worker")) })
            }
            fn describe(&self) -> Value {
                json!({"program": null, "discovery_error": {"message": "no worker for V21", "hint": "h"}})
            }
        }
        let core = Core::new(cfg, Box::new(NoWorker)).unwrap();
        let s = core.status_snapshot(None, None);
        assert_eq!(s.worker.state, "unavailable");
        assert_eq!(s.worker.detail.as_deref(), Some("no worker for V21"));
        assert!(s.tia.is_none() && s.project.is_none());
        assert!(s.password_window.is_none());
        set_password_prompt(true);
        let s = core.status_snapshot(Some(&s), None);
        set_password_prompt(false);
        assert_eq!(s.attention.len(), 1);
        assert_eq!(s.attention[0].kind, AttentionKind::PasswordPrompt);
        assert!(!serde_json::to_string(&s).unwrap().contains("password\":"));
        // The open window itself is published: the app notifies only for an open window (not for a
        // call that may ask) and can ask the dialog to come to the front.
        let w = s.password_window.clone().expect("password window published");
        assert!(w.since_ms > 0);
        assert_eq!(s.attention[0].since_ms, w.since_ms);
        assert!(s.attention[0].message.contains("password window"));
        // A call with interactive_password:true may open the worker's password window (ADR-0023).
        let id = core.activity.lock().unwrap().begin(
            "tia_online",
            "download",
            &json!({"interactive_password": true, "plc": "PLC_1"}),
            now_ms(),
        );
        let s = core.status_snapshot(Some(&s), None);
        assert_eq!(s.attention.len(), 1);
        assert_eq!(s.attention[0].kind, AttentionKind::PasswordPrompt);
        assert_eq!(s.attention[0].action, "download");
        assert!(s.calls.in_flight[0].may_ask_password);
        // Only the call runs: TIA Portal has not asked yet, no window is open.
        assert!(s.password_window.is_none());
        core.activity.lock().unwrap().end(
            id,
            "tia_online",
            "download",
            &json!({}),
            &Envelope::success(json!({})),
            now_ms(),
        );
        let s = core.status_snapshot(Some(&s), None);
        assert!(s.attention.is_empty());
    }

    #[tokio::test]
    async fn a_password_window_change_wakes_the_publisher() {
        // The publisher waits on this between its 1 s rounds, so the change reaches the file at once.
        let woke = tokio::time::timeout(Duration::from_secs(2), async {
            let w = tokio::spawn(password_prompt_changed());
            tokio::task::yield_now().await;
            set_password_prompt(false);
            w.await
        })
        .await;
        assert!(matches!(woke, Ok(Ok(()))), "publisher not woken");
    }

    #[test]
    fn focus_requests_are_files_the_worker_dialog_looks_for() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("status");
        request_password_focus(&dir, 4711).unwrap();
        let f = password_focus_file(&dir, 4711);
        assert_eq!(f.file_name().unwrap(), "4711.password-focus");
        assert!(f.exists());
        // A request nobody took (the worker is gone) is swept like the other leftovers.
        let later = now_ms() + u64::try_from(ORPHAN_AFTER.as_millis()).unwrap() + 1000;
        assert_eq!(sweep_orphans(&dir, later, None), 1);
        assert!(!f.exists());
    }

    /// Contract with the C# dialog (workers/Worker.V21.Handlers/Handlers/PasswordDialog.cs): it takes
    /// the status folder from [`STATUS_DIR_ENV`], polls `<worker pid>.password-focus` in it, and says
    /// `password_prompt:open` only once its window is visible.
    #[test]
    fn focus_request_contract_matches_the_worker_dialog() {
        let cs = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../workers/Worker.V21.Handlers/Handlers/PasswordDialog.cs");
        let src = std::fs::read_to_string(&cs).expect("PasswordDialog.cs");
        assert!(src.contains(&format!("\"{STATUS_DIR_ENV}\"")), "env name");
        assert!(
            src.contains(&format!("\"{PASSWORD_FOCUS_SUFFIX}\"")),
            "file suffix"
        );
        let common = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../workers/Tia.Worker.Common/DtosM5.cs");
        let common = std::fs::read_to_string(&common).expect("DtosM5.cs");
        assert!(common.contains(&format!("\"{}\"", tia_protocol::PASSWORD_PROGRESS_OPEN)));
        assert!(src.contains("Notify(ctx, PasswordOutcomes.ProgressOpen)"));
    }
}
