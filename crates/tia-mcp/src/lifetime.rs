//! How a server ends (ADR-0027): stdin of the MCP transport closed, a stop request of the control app
//! (`<data dir>/status/<pid>.stop`), the parent process (the MCP client) gone, or Ctrl+C. Every way
//! runs the same stop: wait (bounded) for a call still running in TIA Portal, shut the worker down
//! leaving a TIA Portal it launched WITH user interface open (always: the person may be working in it;
//! amendment 2026-12-10; a headless one is closed), write a short report
//! (`<pid>.stopped.json`) for the app, exit. A watchdog ends the process if the stop hangs.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tia_protocol::DisconnectClose;

use crate::core::Core;
use crate::status::{self, now_ms};

/// How long a stop waits for a worker call that is still running in TIA Portal (an Openness call
/// cannot be interrupted; shutting the worker down meanwhile would kill a TIA Portal it launched).
pub const BUSY_WAIT: Duration = Duration::from_secs(60);
/// Upper bound of a whole stop: the process exits even if the stop hangs.
pub const STOP_DEADLINE: Duration = Duration::from_secs(150);
/// How often the parent process is checked.
pub const PARENT_POLL: Duration = Duration::from_secs(5);
/// Turn the parent watch off (a launcher that exits while the client keeps the pipes open).
pub const NO_PARENT_WATCH_ENV: &str = "TIA_MCP_NO_PARENT_WATCH";

/// Why the server stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The MCP client closed stdin (EOF).
    #[default]
    StdinClosed,
    /// The control app asked (`<pid>.stop`).
    StopRequest,
    /// The parent process (the MCP client) is gone.
    ParentExited,
    /// Ctrl+C.
    Interrupted,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            StopReason::StdinClosed => "stdin_closed",
            StopReason::StopRequest => "stop_request",
            StopReason::ParentExited => "parent_exited",
            StopReason::Interrupted => "interrupted",
        }
    }
}

/// What happened to the TIA Portal of the session (`left`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TiaLeft {
    pub pid: Option<u32>,
    /// `launched` or `attached`.
    pub connection: String,
    pub project: Option<String>,
    /// `closed` (launched without user interface and no unsaved changes, or by an older worker: with user
    /// interface and no unsaved changes), `kept_open` (launched with user interface: always left running,
    /// the person may be working in it, ADR-0027 amendment 2026-12-10; an older worker keeps it only with
    /// unsaved changes), `closed_unsaved_lost` (launched WITHOUT user
    /// interface, unsaved changes: a headless TIA Portal cannot outlive the server, so it was closed and
    /// the changes are lost; ADR-0027), `detached` (attached: left running), `exited` (already gone), `failed`
    /// (could not be closed), `unknown` (the worker did not answer).
    pub left: String,
    /// The project had unsaved changes when the server stopped (as far as known).
    pub unsaved_changes: bool,
    /// Whether the project had unsaved changes is unknown: the worker could not read `IsModified` (its project
    /// object was disposed, e.g. the person or another server closed the project). `unsaved_changes` is then
    /// false and the summary says the state is unknown instead of claiming changes.
    pub unsaved_unknown: bool,
}

/// `<pid>.stopped.json`: how the server ended (read and removed by the control app).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StopReport {
    pub pid: u32,
    pub at_ms: u64,
    pub reason: StopReason,
    /// Worker process id, if one was running.
    pub worker_pid: Option<u32>,
    pub tia: Option<TiaLeft>,
    /// Waited for a call still running in TIA Portal and gave up after [`BUSY_WAIT`].
    pub busy_timeout: bool,
    /// English summary (also logged).
    pub message: String,
}

/// Stop state of the server, shared by the transport loop, the status publisher and the parent watch.
#[derive(Debug, Default)]
pub struct Lifetime {
    requested: Mutex<Option<StopReason>>,
    notify: tokio::sync::Notify,
    stopping: Mutex<Option<status::Stopping>>,
    parent: Mutex<Option<status::ParentInfo>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Lifetime {
    /// Ask the server to stop (the first reason wins).
    pub fn request_stop(&self, reason: StopReason) {
        let mut g = lock(&self.requested);
        if g.is_none() {
            tracing::info!(reason = reason.as_str(), "stop requested");
            *g = Some(reason);
        }
        drop(g);
        self.notify.notify_waiters();
        self.notify.notify_one();
    }

    /// The pending stop request, if any.
    pub fn requested_now(&self) -> Option<StopReason> {
        *lock(&self.requested)
    }

    /// Wait for a stop request.
    pub async fn requested(&self) -> StopReason {
        loop {
            let n = self.notify.notified();
            if let Some(r) = self.requested_now() {
                return r;
            }
            n.await;
        }
    }

    /// The status file shows the server as stopping in `phase`.
    pub fn set_phase(&self, reason: StopReason, phase: &str) {
        let mut g = lock(&self.stopping);
        let since_ms = g.as_ref().map_or_else(now_ms, |s| s.since_ms);
        *g = Some(status::Stopping {
            since_ms,
            reason: reason.as_str().to_owned(),
            phase: phase.to_owned(),
        });
    }

    pub fn stopping(&self) -> Option<status::Stopping> {
        lock(&self.stopping).clone()
    }

    pub fn parent(&self) -> Option<status::ParentInfo> {
        lock(&self.parent).clone()
    }

    fn set_parent(&self, p: Option<status::ParentInfo>) {
        *lock(&self.parent) = p;
    }
}

/// `left` of a headless TIA Portal launched by the server that had unsaved changes at the stop: closed,
/// changes lost (ADR-0027: a headless instance does not outlive its worker, T3 V21).
pub const LEFT_UNSAVED_LOST: &str = "closed_unsaved_lost";

/// `left` of [`TiaLeft`] from the worker's answer.
pub fn left_of(closed: Option<DisconnectClose>) -> &'static str {
    match closed {
        Some(DisconnectClose::KeptOpen) => "kept_open",
        Some(DisconnectClose::Clean | DisconnectClose::WindowClosed | DisconnectClose::Forced) => "closed",
        Some(DisconnectClose::Detached) => "detached",
        Some(DisconnectClose::Exited) => "exited",
        Some(DisconnectClose::Failed) => "failed",
        None => "unknown",
    }
}

impl Core {
    /// Stop the session: wait (at most [`BUSY_WAIT`]) for a worker call still running, shut the
    /// worker down (a TIA Portal it launched with user interface is left open; a headless one is
    /// closed), and report.
    /// The status file shows each phase meanwhile.
    pub async fn stop(&self, reason: StopReason) -> StopReport {
        self.lifetime.request_stop(reason);
        let mut report = StopReport {
            pid: std::process::id(),
            reason,
            ..StopReport::default()
        };
        let started = Instant::now();
        if self.worker.busy() {
            self.lifetime.set_phase(reason, "waiting_for_call");
            tracing::info!(
                "stop: waiting up to {} s for the running call",
                BUSY_WAIT.as_secs()
            );
            while self.worker.busy() && started.elapsed() < BUSY_WAIT {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            report.busy_timeout = self.worker.busy();
        }
        self.lifetime.set_phase(reason, "closing_worker");
        let known = self.worker.known_session();
        let (had_worker, worker_pid, closed) = self.worker.shutdown_keep_unsaved().await;
        report.worker_pid = worker_pid;
        let connected = known.mode.as_deref().is_some_and(|m| m != "none");
        if connected {
            let left = if had_worker && closed.as_ref().is_some_and(|c| c.unsaved_lost) {
                LEFT_UNSAVED_LOST
            } else if had_worker {
                left_of(closed.as_ref().and_then(|c| c.closed))
            } else {
                "unknown"
            };
            // The worker could not read IsModified (disposed project): what the server learned before
            // (`known.modified`) is stale too, so nothing is claimed either way.
            let unknown = closed.as_ref().is_some_and(|c| c.unsaved_unknown);
            report.tia = Some(TiaLeft {
                pid: closed.as_ref().and_then(|c| c.tia_pid).or(known.tia_pid),
                connection: known.mode.clone().unwrap_or_default(),
                project: known.project.clone(),
                left: left.to_owned(),
                unsaved_changes: !unknown
                    && (closed
                        .as_ref()
                        .is_some_and(|c| c.unsaved_changes || c.unsaved_lost)
                        || (known.modified && known.project.is_some())),
                unsaved_unknown: unknown,
            });
        }
        report.at_ms = now_ms();
        report.message = summary(&report);
        if report.tia.as_ref().is_some_and(|t| {
            (t.left == "kept_open" && (t.unsaved_changes || t.unsaved_unknown)) || t.left == LEFT_UNSAVED_LOST
        }) {
            tracing::warn!("{}", report.message);
        } else {
            tracing::info!("{}", report.message);
        }
        self.lifetime.set_phase(reason, "exiting");
        report
    }
}

/// English one-line summary of a stop.
pub fn summary(r: &StopReport) -> String {
    let why = match r.reason {
        StopReason::StdinClosed => "the MCP client closed the connection",
        StopReason::StopRequest => "stop requested by the control app",
        StopReason::ParentExited => "the MCP client process is gone",
        StopReason::Interrupted => "interrupted",
    };
    let mut s = format!("tia-mcp stopped ({why})");
    if r.busy_timeout {
        s.push_str(&format!(
            "; a call was still running in TIA Portal after {} s",
            BUSY_WAIT.as_secs()
        ));
    }
    if let Some(t) = &r.tia {
        let pid = t.pid.map_or_else(|| "?".to_owned(), |p| p.to_string());
        let project = t.project.as_deref().unwrap_or("no project");
        s.push_str(&match t.left.as_str() {
            "kept_open" if t.unsaved_unknown => format!(
                "; TIA Portal pid {pid} was left OPEN; whether {project} has unsaved changes is UNKNOWN (tia-mcp could \
                 not read its modified state: the project may have been closed in TIA Portal or by another server): \
                 check it there (tia-mcp never closes a TIA Portal with user interface)"
            ),
            LEFT_UNSAVED_LOST if t.unsaved_unknown => format!(
                "; TIA Portal pid {pid} (launched by this server WITHOUT user interface) was closed; whether {project} \
                 had unsaved changes is UNKNOWN (tia-mcp could not read its modified state): changes not saved before, \
                 if any, are lost"
            ),
            "kept_open" if t.unsaved_changes => format!(
                "; TIA Portal pid {pid} was left OPEN with the unsaved changes of {project}: save them there \
                 (tia-mcp never closes a TIA Portal with user interface)"
            ),
            "kept_open" => format!(
                "; TIA Portal pid {pid} ({project}) was left OPEN: tia-mcp never closes a TIA Portal with user \
                 interface, you may be working in it; a new tia-mcp server connects to it with \
                 tia_session(action=attach)"
            ),
            "closed" => format!("; TIA Portal pid {pid} (launched by this server) was closed"),
            LEFT_UNSAVED_LOST => format!(
                "; TIA Portal pid {pid} (launched by this server WITHOUT user interface) was closed and the unsaved \
                 changes of {project} are LOST: a TIA Portal without user interface cannot stay open after the server"
            ),
            "detached" => format!("; TIA Portal pid {pid} (attached) keeps running"),
            "exited" => format!("; TIA Portal pid {pid} had already exited"),
            "failed" => format!("; TIA Portal pid {pid} could not be closed"),
            _ => format!("; what happened to TIA Portal pid {pid} is unknown (the worker did not answer)"),
        });
    }
    s
}

/// Write the report next to the status file (atomic: temp file + rename).
pub fn write_report(dir: &Path, r: &StopReport) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = status::stop_report_file(dir, r.pid);
    let tmp = dir.join(format!("{}.stopped.tmp", r.pid));
    std::fs::write(&tmp, serde_json::to_vec_pretty(r).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Read a report (the control app). `None`: no (readable) report.
pub fn read_report(dir: &Path, pid: u32) -> Option<StopReport> {
    let path = status::stop_report_file(dir, pid);
    let meta = std::fs::metadata(&path).ok()?;
    if meta.len() > status::MAX_FILE_BYTES {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Exit the process after [`STOP_DEADLINE`] even if the stop hangs (a thread, not a task: it must
/// fire while the runtime is blocked).
pub fn arm_watchdog() {
    std::thread::spawn(|| {
        std::thread::sleep(STOP_DEADLINE);
        tracing::error!(
            "the stop did not finish within {} s; exiting",
            STOP_DEADLINE.as_secs()
        );
        std::process::exit(3);
    });
}

// ---------------------------------------------------------------------------------------------
// Parent watch

/// The parent process of this one: pid and image name (`None`: unknown or already gone).
#[cfg(unix)]
fn parent_of_self() -> Option<status::ParentInfo> {
    let pid = std::os::unix::process::parent_id();
    (pid > 1).then(|| status::ParentInfo {
        pid,
        name: std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .map(|s| s.trim().to_owned())
            .unwrap_or_default(),
    })
}

/// Windows has no safe std call for the parent pid (and `unsafe` is forbidden): asked once from
/// CIM through Windows PowerShell, without a window.
#[cfg(windows)]
fn parent_of_self() -> Option<status::ParentInfo> {
    let script = format!(
        "$p = Get-CimInstance Win32_Process -Filter 'ProcessId={}'; \
         $q = Get-CimInstance Win32_Process -Filter ('ProcessId=' + $p.ParentProcessId); \
         '{{0}}|{{1}}' -f $p.ParentProcessId, $q.Name",
        std::process::id()
    );
    let out = crate::spawn::command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    parse_parent(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(any(unix, windows)))]
fn parent_of_self() -> Option<status::ParentInfo> {
    None
}

/// `"<pid>|<name>"`; an empty name means the parent was already gone.
pub fn parse_parent(text: &str) -> Option<status::ParentInfo> {
    let line = text.lines().map(str::trim).find(|l| l.contains('|'))?;
    let (pid, name) = line.split_once('|')?;
    let pid: u32 = pid.trim().parse().ok()?;
    let name = name.trim();
    (pid > 0 && !name.is_empty()).then(|| status::ParentInfo {
        pid,
        name: name.to_owned(),
    })
}

/// Whether the recorded parent still runs (`None`: cannot tell).
fn parent_alive(p: &status::ParentInfo) -> Option<bool> {
    #[cfg(unix)]
    {
        Some(std::os::unix::process::parent_id() == p.pid)
    }
    #[cfg(not(unix))]
    {
        // Same pid AND same image name: a reused pid is not mistaken for the client.
        match crate::scenario::running_process(p.pid) {
            Ok(Some(name)) => Some(name.eq_ignore_ascii_case(&p.name)),
            Ok(None) => Some(false),
            Err(_) => None,
        }
    }
}

/// Watch the parent process; when it is gone, request a stop ([`StopReason::ParentExited`]).
/// Off with `TIA_MCP_NO_PARENT_WATCH=1`, and when the parent cannot be found at start.
pub fn watch_parent(core: std::sync::Arc<Core>) {
    if std::env::var_os(NO_PARENT_WATCH_ENV).is_some_and(|v| !v.is_empty() && v != "0") {
        tracing::info!("parent watch off ({NO_PARENT_WATCH_ENV})");
        return;
    }
    tokio::spawn(async move {
        let parent = tokio::task::spawn_blocking(parent_of_self).await.ok().flatten();
        let Some(parent) = parent else {
            tracing::info!("parent process unknown: parent watch off");
            return;
        };
        tracing::info!(pid = parent.pid, name = %parent.name, "watching the parent process");
        core.lifetime.set_parent(Some(parent.clone()));
        loop {
            tokio::time::sleep(PARENT_POLL).await;
            if core.lifetime.requested_now().is_some() {
                return;
            }
            let p = parent.clone();
            let alive = tokio::task::spawn_blocking(move || parent_alive(&p))
                .await
                .ok()
                .flatten();
            if alive == Some(false) {
                tracing::warn!(pid = parent.pid, "the parent process is gone");
                core.lifetime.request_stop(StopReason::ParentExited);
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_line_parsing() {
        assert_eq!(
            parse_parent("13300|claude.exe\r\n"),
            Some(status::ParentInfo {
                pid: 13300,
                name: "claude.exe".into()
            })
        );
        assert_eq!(parse_parent("13300|\r\n"), None, "parent already gone");
        assert_eq!(parse_parent(""), None);
        assert_eq!(parse_parent("x|y"), None);
    }

    #[test]
    fn summaries() {
        let mut r = StopReport {
            pid: 1,
            reason: StopReason::StopRequest,
            tia: Some(TiaLeft {
                pid: Some(77),
                connection: "launched".into(),
                project: Some("C:/p/Plant.ap21".into()),
                left: "kept_open".into(),
                unsaved_changes: true,
                unsaved_unknown: false,
            }),
            ..StopReport::default()
        };
        let s = summary(&r);
        assert!(s.contains("stop requested by the control app"), "{s}");
        assert!(s.contains("left OPEN") && s.contains("Plant.ap21"), "{s}");
        assert!(s.contains("unsaved changes") && s.contains("save them"), "{s}");
        // Amendment 2026-12-10: a UI instance without unsaved changes is left open too, and says why.
        r.tia.as_mut().unwrap().unsaved_changes = false;
        let s = summary(&r);
        assert!(s.contains("left OPEN") && s.contains("Plant.ap21"), "{s}");
        assert!(!s.contains("unsaved"), "{s}");
        assert!(
            s.contains("never closes a TIA Portal with user interface") && s.contains("action=attach"),
            "{s}"
        );
        r.tia.as_mut().unwrap().left = "closed".into();
        assert!(summary(&r).contains("was closed"));
        r.tia.as_mut().unwrap().left = LEFT_UNSAVED_LOST.into();
        let s = summary(&r);
        assert!(
            s.contains("LOST") && s.contains("WITHOUT user interface") && s.contains("Plant.ap21"),
            "{s}"
        );
        assert!(!s.contains("OPEN"), "{s}");
        // Field log 2026-12-15: IsModified unreadable (disposed project): the state is unknown, no changes claimed.
        let t = r.tia.as_mut().unwrap();
        t.unsaved_changes = false;
        t.unsaved_unknown = true;
        t.left = "kept_open".into();
        let s = summary(&r);
        assert!(
            s.contains("left OPEN") && s.contains("UNKNOWN") && s.contains("Plant.ap21"),
            "{s}"
        );
        assert!(
            !s.contains("with the unsaved changes") && !s.contains("save them"),
            "{s}"
        );
        r.tia.as_mut().unwrap().left = LEFT_UNSAVED_LOST.into();
        let s = summary(&r);
        assert!(s.contains("UNKNOWN") && s.contains("if any"), "{s}");
        assert!(!s.contains("the unsaved changes of"), "{s}");
        r.tia = None;
        r.busy_timeout = true;
        assert!(summary(&r).contains("still running"));
        assert_eq!(left_of(Some(DisconnectClose::WindowClosed)), "closed");
        assert_eq!(left_of(Some(DisconnectClose::KeptOpen)), "kept_open");
        assert_eq!(left_of(None), "unknown");
    }

    #[test]
    fn report_roundtrip() {
        let t = tempfile::tempdir().unwrap();
        let r = StopReport {
            pid: 42,
            at_ms: 5,
            reason: StopReason::ParentExited,
            worker_pid: Some(43),
            message: "m".into(),
            ..StopReport::default()
        };
        write_report(t.path(), &r).unwrap();
        assert_eq!(read_report(t.path(), 42), Some(r));
        assert_eq!(read_report(t.path(), 41), None);
        let text = std::fs::read_to_string(status::stop_report_file(t.path(), 42)).unwrap();
        assert!(text.contains("\"parent_exited\""), "{text}");
    }

    /// Once a stop is requested no call may start the worker again; a stop without worker reports
    /// no TIA.
    #[tokio::test]
    async fn calls_are_refused_while_stopping() {
        struct Spawned(std::sync::atomic::AtomicUsize);
        impl crate::worker::WorkerFactory for std::sync::Arc<Spawned> {
            fn spawn(
                &self,
            ) -> tia_supervisor::BoxFuture<
                '_,
                Result<std::sync::Arc<dyn tia_supervisor::WorkerConnection>, tia_supervisor::CallError>,
            > {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async { Err(tia_supervisor::CallError::internal("no worker")) })
            }
            fn describe(&self) -> serde_json::Value {
                serde_json::json!({"program": "w.exe"})
            }
        }
        let t = tempfile::tempdir().unwrap();
        let cfg = crate::Config::new(
            tia_policy::Mode::Readonly,
            t.path().to_path_buf(),
            vec![],
            None,
            vec![],
        );
        let spawned = std::sync::Arc::new(Spawned(Default::default()));
        let core = std::sync::Arc::new(Core::new(cfg, Box::new(spawned.clone())).unwrap());
        core.lifetime().request_stop(StopReason::StopRequest);
        let env = core
            .call("tia_session".into(), serde_json::json!({"action":"status"}))
            .await;
        let v = serde_json::to_value(&env).unwrap();
        assert_eq!(v["error"]["code"], "NOT_CONNECTED", "{v}");
        assert!(
            v["error"]["message"].as_str().unwrap().contains("stopping"),
            "{v}"
        );
        assert_eq!(spawned.0.load(std::sync::atomic::Ordering::SeqCst), 0);
        let r = core.stop(StopReason::StopRequest).await;
        assert!(
            r.tia.is_none() && r.worker_pid.is_none() && !r.busy_timeout,
            "{r:?}"
        );
        assert_eq!(core.lifetime().stopping().unwrap().phase, "exiting");
    }

    #[tokio::test]
    async fn first_stop_reason_wins() {
        let l = std::sync::Arc::new(Lifetime::default());
        let l2 = l.clone();
        let waiter = tokio::spawn(async move { l2.requested().await });
        tokio::task::yield_now().await;
        l.request_stop(StopReason::StopRequest);
        l.request_stop(StopReason::StdinClosed);
        assert_eq!(waiter.await.unwrap(), StopReason::StopRequest);
        assert_eq!(l.requested().await, StopReason::StopRequest);
        l.set_phase(StopReason::StopRequest, "closing_worker");
        let s = l.stopping().unwrap();
        assert_eq!(
            (s.reason.as_str(), s.phase.as_str()),
            ("stop_request", "closing_worker")
        );
    }
}
