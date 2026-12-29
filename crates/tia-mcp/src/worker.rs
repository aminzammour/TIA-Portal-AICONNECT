//! Lazily started worker connection. The MCP layer only sees `dyn WorkerConnection`, so tests
//! can plug in in-process doubles through [`WorkerFactory`].

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tia_protocol::{ErrorCode, HelloResult};
use tia_supervisor::{
    BoxFuture, CallError, ProcessWorker, SessionHealth, SupervisorConfig, TimeoutConfig, WorkerCommand,
    WorkerConnection,
};
use tokio::sync::Mutex;

/// Creates worker connections.
pub trait WorkerFactory: Send + Sync {
    fn spawn(&self) -> BoxFuture<'_, Result<Arc<dyn WorkerConnection>, CallError>>;
    /// Short description for `info` (program path).
    fn describe(&self) -> Value;
}

/// Spawns a real worker process through `tia-supervisor`.
#[derive(Debug, Clone)]
pub struct ProcessFactory {
    pub command: WorkerCommand,
    pub export_dir: PathBuf,
    pub timeouts: TimeoutConfig,
    /// How the worker was discovered (ADR-0017), shown by `tia_server(info)`; `None` = `--worker` / `--fake`.
    pub discovery: Option<Value>,
    /// ADR-0020: the worker wraps write calls in Openness transactions (edit strategy `direct`).
    pub transactions: bool,
}

impl ProcessFactory {
    /// Timeouts scaled by `scale` (tests use < 1).
    pub fn scaled_timeouts(scale: f64) -> TimeoutConfig {
        let base = TimeoutConfig::default();
        let s = |d: Duration| Duration::from_secs_f64((d.as_secs_f64() * scale).max(0.05));
        TimeoutConfig {
            fast: s(base.fast),
            normal: s(base.normal),
            long: s(base.long),
        }
    }
}

impl WorkerFactory for ProcessFactory {
    fn spawn(&self) -> BoxFuture<'_, Result<Arc<dyn WorkerConnection>, CallError>> {
        Box::pin(async move {
            std::fs::create_dir_all(&self.export_dir)
                .map_err(|e| CallError::internal(format!("cannot create the export folder: {e}")))?;
            let mut cfg = SupervisorConfig::new(self.export_dir.clone());
            cfg.timeouts = self.timeouts;
            cfg.transactions = self.transactions;
            // The watchdog probe period (AC-021) scales with the timeouts (TIA_MCP_TIMEOUT_SCALE).
            let scale = self.timeouts.fast.as_secs_f64() / TimeoutConfig::default().fast.as_secs_f64();
            cfg.ui_probe_interval = Duration::from_secs_f64(
                (tia_supervisor::DEFAULT_UI_PROBE_INTERVAL.as_secs_f64() * scale).max(0.05),
            );
            let w = ProcessWorker::spawn(self.command.clone(), cfg).await?;
            tracing::info!(pid = ?w.pid(), "worker started");
            // ADR-0023: the worker reports its password dialog through $/progress; the status channel shows it.
            tokio::spawn(watch_password_prompt(w.subscribe_progress()));
            Ok(Arc::new(w) as Arc<dyn WorkerConnection>)
        })
    }

    fn describe(&self) -> Value {
        json!({
            "program": self.command.program.display().to_string(),
            "args": self.command.args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>(),
            "discovery": self.discovery,
        })
    }
}

/// ADR-0023: turns the worker's `password_prompt:open` / `:closed` progress messages into
/// [`crate::status::set_password_prompt`]. Ends (with the flag cleared) when the worker is gone.
pub(crate) async fn watch_password_prompt(
    mut rx: tokio::sync::broadcast::Receiver<tia_supervisor::ProgressParams>,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match rx.recv().await {
            Ok(p) => {
                if let Some(open) = password_progress(&p.message) {
                    crate::status::set_password_prompt(open);
                }
            }
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => break,
        }
    }
    crate::status::set_password_prompt(false);
}

/// `Some(true)` / `Some(false)` for the two password progress messages; `None` for any other.
pub(crate) fn password_progress(message: &str) -> Option<bool> {
    match message {
        tia_protocol::PASSWORD_PROGRESS_OPEN => Some(true),
        tia_protocol::PASSWORD_PROGRESS_CLOSED => Some(false),
        _ => None,
    }
}
/// Decrements the in-flight counter when a call ends (also when its future is dropped).
struct BusyGuard<'a>(&'a AtomicUsize);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What the server knows about the TIA Portal session of the current worker, learned from the
/// answers that went through it (ADR-0019). Used to tell, without asking a busy worker, whether
/// replacing it would close a TIA Portal the server launched with a project that may be unsaved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownSession {
    /// `launched`, `attached` or `none` (last answer that carried it).
    pub mode: Option<String>,
    pub tia_pid: Option<u32>,
    /// Path of the open project, if any.
    pub project: Option<String>,
    /// The project has changes not saved: from the last `session.status` (`project.modified`) or
    /// because a write succeeded after it.
    pub modified: bool,
}

impl KnownSession {
    fn learn(&mut self, method: &str, params: &Value, result: &Value) {
        use tia_protocol::methods::{SESSION_CLOSE_PROJECT, SESSION_DISCONNECT, SESSION_SAVE};
        if let Some(mode) = result.get("mode").and_then(Value::as_str)
            && result.get("connected").is_some()
        {
            self.mode = Some(mode.to_owned());
            self.tia_pid = result
                .get("tia_pid")
                .and_then(Value::as_u64)
                .and_then(|p| u32::try_from(p).ok());
            match result.get("project") {
                Some(Value::Object(p)) => {
                    self.project = p.get("path").and_then(Value::as_str).map(str::to_owned);
                    self.modified = p.get("modified").and_then(Value::as_bool).unwrap_or(false);
                }
                _ => {
                    self.project = None;
                    self.modified = false;
                }
            }
            return;
        }
        match method {
            SESSION_SAVE => self.modified = false,
            SESSION_CLOSE_PROJECT => {
                self.project = None;
                self.modified = false;
            }
            SESSION_DISCONNECT => *self = KnownSession::default(),
            _ => {
                let write = tia_protocol::method_spec(method).is_some_and(|m| m.class.is_write());
                let dry = params.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
                if write && !dry {
                    self.modified = true;
                }
            }
        }
    }
}

/// A worker connection that counts its calls in flight, so code analysis can tell that the single
/// Openness call slot is taken (AC-053) without queueing a request behind it; it also records
/// what the answers say about the TIA Portal session ([`KnownSession`]).
struct Tracked {
    inner: Arc<dyn WorkerConnection>,
    busy: Arc<AtomicUsize>,
    known: Arc<std::sync::Mutex<KnownSession>>,
}

impl WorkerConnection for Tracked {
    fn call<'a>(&'a self, method: &'a str, params: Value) -> BoxFuture<'a, Result<Value, CallError>> {
        Box::pin(async move {
            self.busy.fetch_add(1, Ordering::SeqCst);
            let _guard = BusyGuard(&self.busy);
            let dry = json!({"dry_run": params.get("dry_run").and_then(Value::as_bool).unwrap_or(false)});
            let interactive = params.get("interactive_password").and_then(Value::as_bool) == Some(true);
            let r = self.inner.call(method, params).await;
            if interactive {
                // Never leave the "look at the password window" notice behind a lost :closed message.
                crate::status::set_password_prompt(false);
            }
            if let Ok(v) = &r {
                self.known
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .learn(method, &dry, v);
            }
            r
        })
    }

    fn state(&self) -> SessionHealth {
        self.inner.state()
    }

    fn hello(&self) -> Option<&HelloResult> {
        self.inner.hello()
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        self.inner.shutdown()
    }

    fn shutdown_keep_unsaved(&self) -> BoxFuture<'_, Option<tia_protocol::DisconnectResult>> {
        self.inner.shutdown_keep_unsaved()
    }

    fn pid(&self) -> Option<u32> {
        self.inner.pid()
    }
}

/// The session's worker, started on first use.
pub struct WorkerSlot {
    factory: Box<dyn WorkerFactory>,
    current: Mutex<Option<Arc<dyn WorkerConnection>>>,
    /// Worker calls in flight (all connections of this slot).
    busy: Arc<AtomicUsize>,
    /// What the current worker's answers said about its TIA Portal session.
    known: Arc<std::sync::Mutex<KnownSession>>,
}

/// Outcome of [`WorkerSlot::recover`].
#[derive(Debug, Clone, Default)]
pub struct Recovery {
    /// A new worker was started.
    pub restarted: bool,
    /// State of the worker before the call (`None`: no worker yet).
    pub previous: Option<SessionHealth>,
    /// The degraded worker was kept: replacing it needs `confirm` (message and risk).
    pub needs_confirm: Option<Value>,
    /// The restart closed this TIA Portal launched by the server (`tia_pid`, `project`).
    pub closed_tia: Option<Value>,
}

impl WorkerSlot {
    pub fn new(factory: Box<dyn WorkerFactory>) -> Self {
        WorkerSlot {
            factory,
            current: Mutex::new(None),
            busy: Arc::new(AtomicUsize::new(0)),
            known: Arc::new(std::sync::Mutex::new(KnownSession::default())),
        }
    }

    pub fn factory_description(&self) -> Value {
        self.factory.describe()
    }

    /// True while a worker call is in flight (e.g. a compile), or while a call that passed its
    /// timeout is still running in TIA Portal (ADR-0019): the Openness slot is taken.
    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst) > 0
            || self
                .current
                .try_lock()
                .ok()
                .and_then(|g| g.as_ref().map(|w| w.state().is_busy()))
                .unwrap_or(false)
    }

    async fn spawn(&self) -> Result<Arc<dyn WorkerConnection>, CallError> {
        let inner = self.factory.spawn().await?;
        *self
            .known
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = KnownSession::default();
        Ok(Arc::new(Tracked {
            inner,
            busy: self.busy.clone(),
            known: self.known.clone(),
        }))
    }

    /// The running worker, if any (never starts one).
    pub async fn peek(&self) -> Option<Arc<dyn WorkerConnection>> {
        self.current.lock().await.clone()
    }

    /// The worker, starting it if needed (see [`WorkerSlot::get_or_restart`]).
    pub async fn get(&self) -> Result<Arc<dyn WorkerConnection>, CallError> {
        self.get_or_restart().await.map(|(w, _)| w)
    }

    /// The worker, starting it if needed. A **dead** worker (process gone: crash, kill) is
    /// replaced by a fresh one — there is no state left to preserve; the flag tells the caller
    /// to warn that the TIA connection was lost. A **degraded** worker (timeout; TIA may still be
    /// busy) is returned as is (calls fail fast) until [`WorkerSlot::recover`].
    pub async fn get_or_restart(&self) -> Result<(Arc<dyn WorkerConnection>, bool), CallError> {
        let mut guard = self.current.lock().await;
        let mut restarted = false;
        if let Some(w) = guard.as_ref() {
            if !matches!(w.state(), SessionHealth::Dead { .. }) {
                return Ok((w.clone(), false));
            }
            tracing::warn!(state = ?w.state(), "the worker died; starting a new one");
            if let Some(old) = guard.take() {
                old.shutdown().await;
            }
            restarted = true;
        }
        let w = self.spawn().await?;
        *guard = Some(w.clone());
        Ok((w, restarted))
    }

    /// Health of the current worker without waiting (status channel, ADR-0024): `None` = the slot is
    /// locked right now (a worker is being started or looked up), `Some(None)` = no worker started yet.
    pub fn health_now(&self) -> Option<Option<SessionHealth>> {
        self.current
            .try_lock()
            .ok()
            .map(|g| g.as_ref().map(|w| w.state()))
    }

    /// What the answers so far say about the TIA Portal session of the current worker.
    pub fn known_session(&self) -> KnownSession {
        self.known
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Replacing the worker in `state` would close a TIA Portal the server launched, with an open
    /// project that has (or, while the worker cannot be asked, may have) unsaved changes.
    fn restart_risk(&self, state: &SessionHealth) -> Option<Value> {
        let k = self.known_session();
        if k.mode.as_deref() != Some("launched") {
            return None;
        }
        let project = k.project?;
        let unsaved = if k.modified {
            Some(true)
        } else if state.is_ready() {
            Some(false)
        } else {
            None
        };
        if unsaved == Some(false) {
            return None;
        }
        Some(json!({
            "tia_pid": k.tia_pid,
            "project": project,
            "unsaved_changes": unsaved.map_or(json!("unknown"), Value::from),
        }))
    }

    /// `tia_session(action=status)` (ADR-0019). Replaces the worker only when its process is dead,
    /// when it ran past the long watchdog (degraded), or when `restart` asks for it; a worker that
    /// is only busy (a call past its soft timeout) is kept. A restart that would close a TIA Portal
    /// the server launched with a possibly unsaved project needs `confirm`: an explicit `restart`
    /// fails with `CONFIRMATION_REQUIRED`, the automatic one is skipped and reported.
    pub async fn recover(&self, restart: bool, confirm: bool) -> Result<Recovery, CallError> {
        let mut guard = self.current.lock().await;
        let Some(w) = guard.clone() else {
            return Ok(Recovery::default());
        };
        let state = w.state();
        let dead = matches!(state, SessionHealth::Dead { .. });
        let degraded = matches!(state, SessionHealth::Degraded { .. });
        let mut out = Recovery {
            previous: Some(state.clone()),
            ..Recovery::default()
        };
        if !(dead || degraded || restart) {
            return Ok(out);
        }
        if !dead {
            if restart && state.is_ready() {
                // Idle: ask TIA Portal whether the project is modified (also UI edits).
                let _ = w.call(tia_protocol::methods::SESSION_STATUS, json!({})).await;
            }
            if let Some(risk) = self.restart_risk(&w.state())
                && !confirm
            {
                let unsaved = match risk["unsaved_changes"].as_bool() {
                    Some(true) => "has unsaved changes",
                    _ => "may have unsaved changes (the worker is busy and cannot be asked)",
                };
                let message = format!(
                    "restarting the worker would close the TIA Portal the server launched (pid {}); its project {} {unsaved}",
                    risk["tia_pid"], risk["project"]
                );
                if restart {
                    return Err(CallError::new(ErrorCode::ConfirmationRequired, message)
                        .with_hint(
                            "if the worker is ready, save first (tia_session(action=save)); otherwise wait for the \
                             running call, or repeat with restart=true, confirm=true to accept losing the unsaved work",
                        )
                        .with_details(risk));
                }
                out.needs_confirm = Some(json!({"message": message, "risk": risk}));
                return Ok(out);
            }
        }
        let known = self.known_session();
        if let Some(old) = guard.take() {
            tracing::warn!(state = ?old.state(), restart, "replacing the worker");
            old.shutdown().await;
        }
        if !dead && known.mode.as_deref() == Some("launched") {
            out.closed_tia = Some(json!({"tia_pid": known.tia_pid, "project": known.project}));
        }
        let w = self.spawn().await?;
        *guard = Some(w);
        out.restarted = true;
        Ok(out)
    }

    /// Shut the worker down (server exit).
    pub async fn shutdown(&self) {
        if let Some(w) = self.current.lock().await.take() {
            w.shutdown().await;
        }
    }

    /// Server stop (ADR-0027 and amendment 2026-12-10): shut the worker down, leaving a TIA Portal it
    /// launched with user interface open (an older worker: only with unsaved changes). Returns (there was a worker, its pid, its answer).
    pub async fn shutdown_keep_unsaved(&self) -> (bool, Option<u32>, Option<tia_protocol::DisconnectResult>) {
        match self.current.lock().await.take() {
            Some(w) => {
                let pid = w.pid();
                let r = w.shutdown_keep_unsaved().await;
                (true, pid, r)
            }
            None => (false, None, None),
        }
    }

    /// Process id of the current worker (`None`: none, or the slot is busy right now).
    pub fn pid_now(&self) -> Option<Option<u32>> {
        self.current
            .try_lock()
            .ok()
            .map(|g| g.as_ref().and_then(|w| w.pid()))
    }
}

/// `tia_session(action=status)` data for a busy worker (a call still running in TIA Portal past its
/// timeout, ADR-0019): built from [`KnownSession`], the worker is not asked.
pub(crate) fn busy_status(state: &SessionHealth, known: &KnownSession) -> crate::respond::ToolOutput {
    let mode = known.mode.clone().unwrap_or_else(|| "none".to_owned());
    let project = known.project.as_ref().map(|p| {
        let name = std::path::Path::new(p)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned());
        json!({"name": name, "path": p, "modified": known.modified})
    });
    let running = match state {
        SessionHealth::Busy { method, .. } => format!("`{method}`"),
        _ => "a call".to_owned(),
    };
    crate::respond::ToolOutput::new(json!({
        "connected": mode != "none",
        "mode": mode,
        "tia_pid": known.tia_pid,
        "project": project,
        "from_cache": true,
    }))
    .hint(format!(
        "TIA Portal is still running {running}; the session data above is the last known one. Wait and call \
         tia_session(action=status) again: the worker becomes ready by itself. restart=true replaces it (closes a \
         TIA Portal the server launched)"
    ))
}

/// Add the worker state and the outcome of [`WorkerSlot::recover`] to a status result.
pub(crate) fn annotate_status(out: &mut crate::respond::ToolOutput, rec: &Recovery, state: &SessionHealth) {
    use tia_protocol::Warning;
    if let Value::Object(m) = &mut out.data {
        m.insert("recovered".into(), json!(rec.restarted));
        m.insert(
            "worker".into(),
            serde_json::to_value(state).unwrap_or(Value::Null),
        );
    }
    match state {
        SessionHealth::Busy { reason, .. } => out.warnings.push(Warning {
            code: "WORKER_BUSY".into(),
            message: format!("{reason}; calls wait for it (an Openness call cannot be cancelled)"),
        }),
        SessionHealth::Degraded { reason } => out.warnings.push(Warning {
            code: "WORKER_DEGRADED".into(),
            message: format!("{reason}; calls fail until it ends or the worker is restarted"),
        }),
        _ => {}
    }
    if let Some(n) = &rec.needs_confirm {
        out.warnings.push(Warning {
            code: "WORKER_RESTART_NEEDS_CONFIRM".into(),
            message: n["message"].as_str().unwrap_or_default().to_owned(),
        });
        out.next_hints.push(
            "the worker was NOT restarted: wait for the running call, or call tia_session(action=status, \
             restart=true, confirm=true) to give up on it and lose the unsaved changes"
                .into(),
        );
    }
    if let Some(c) = &rec.closed_tia {
        out.warnings.push(Warning {
            code: "TIA_CLOSED".into(),
            message: format!(
                "the restart closed the TIA Portal the server launched (pid {}, project {}); changes not saved are lost",
                c["tia_pid"], c["project"]
            ),
        });
    }
}

#[cfg(test)]
mod password_progress_tests {
    use super::password_progress;

    #[test]
    fn only_the_two_password_messages_change_the_status_flag() {
        assert_eq!(
            password_progress(tia_protocol::PASSWORD_PROGRESS_OPEN),
            Some(true)
        );
        assert_eq!(
            password_progress(tia_protocol::PASSWORD_PROGRESS_CLOSED),
            Some(false)
        );
        assert_eq!(password_progress("compiling"), None);
        assert_eq!(password_progress("password_prompt:opened"), None);
    }
}
