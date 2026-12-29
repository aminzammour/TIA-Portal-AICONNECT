//! [`ProcessWorker`]: one supervised worker child process (`docs/worker-protocol.md` §1–§3, §7).
//!
//! Layout per child ("session"):
//! * the request path holds the stdin lock for the whole request, so exactly one request is in
//!   flight (the worker is single-threaded); ids increase monotonically across restarts;
//! * a reader task decodes stdout lines, routes responses to the pending request by id and
//!   forwards `$/progress` notifications to a broadcast channel;
//! * a stderr task forwards worker logs to `tracing::debug!`;
//! * a monitor task owns the `Child`; it kills it on request (or when the session is dropped),
//!   and on exit marks the session dead and fails pending requests.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tia_protocol::jsonrpc::{NOTIFY_PROGRESS, ProgressParams};
use tia_protocol::methods::{SESSION_CONFIGURE, WORKER_HELLO, WORKER_SHUTDOWN};
use tia_protocol::{
    ConfigureParams, DisconnectResult, ErrorCode, FEATURE_SHUTDOWN_KEEP_UI, FEATURE_SHUTDOWN_KEEP_UNSAVED,
    FEATURE_UI_PROBE, HelloParams, HelloResult, Incoming, JsonRpcVersion, MAX_LINE_BYTES, Notification,
    PROBE_UI, PROTOCOL_VERSION, Request, Response, ShutdownParams, UiProbeParams, UiProbeResult,
    classify_worker_line, encode_line,
};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{Mutex, broadcast, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use tracing::{debug, warn};

use crate::config::{SupervisorConfig, WorkerCommand};
use crate::connection::{BoxFuture, SessionHealth, WorkerConnection};
use crate::error::{BUSY_HINT, CallError, SOFT_TIMEOUT_HINT};
use crate::lineio::{Line, read_line_bounded};
use crate::uiwatch::{self, Blocker};

/// How long to wait for a killed worker to be reaped.
const KILL_WAIT: Duration = Duration::from_secs(5);
/// How long the monitor waits for the stdout reader to drain after the process exited.
const READER_DRAIN: Duration = Duration::from_secs(1);
/// Upper bound for writing a `$/cancel` after a timeout.
const CANCEL_WRITE: Duration = Duration::from_secs(1);
/// Upper bound for taking the request lock to send a watchdog `$/cancel` from the background.
const CANCEL_LOCK: Duration = Duration::from_secs(5);
/// Shutdown grace for a worker whose Openness thread is still busy: it cannot process
/// `worker.shutdown` before the running call ends, so waiting the full grace is pointless.
const BUSY_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// Maximum length of a stderr log line kept (longer lines are dropped).
const MAX_STDERR_LINE: usize = 64 * 1024;
/// Buffered progress notifications per subscriber.
const PROGRESS_CAPACITY: usize = 256;
const RECOVER_HINT: &str = crate::error::DEGRADED_HINT;
/// Upper bound for one `$/probe_ui` round trip.
const MAX_PROBE_WAIT: Duration = Duration::from_secs(3);
/// Lower bound for one `$/probe_ui` round trip (scaled test intervals can be tiny).
const MIN_PROBE_WAIT: Duration = Duration::from_millis(250);

/// Time limits of one request (ADR-0019).
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Soft timeout: past it the caller gets a retryable `TIMEOUT`, the call goes on (`Busy`).
    timeout: Duration,
    /// Long watchdog, from the start of the call: past it the session is `Degraded`.
    watchdog: Duration,
    /// How long the request waits for an earlier call still running before it gives up unsent.
    patience: Duration,
}

impl Limits {
    /// Handshake requests: no soft phase.
    fn strict(timeout: Duration) -> Self {
        Limits {
            timeout,
            watchdog: timeout,
            patience: timeout,
        }
    }
}

/// Watchdog probing of one request (only for workers that advertise `ui_probe`).
#[derive(Debug, Clone, Copy)]
struct Watch {
    interval: Duration,
    /// The worker's own pid: a window there is shown by Openness inside the worker.
    worker_pid: u32,
}

impl Watch {
    fn for_worker(hello: &HelloResult, interval: Duration) -> Option<Watch> {
        (!interval.is_zero() && hello.features.iter().any(|f| f == FEATURE_UI_PROBE)).then_some(Watch {
            interval,
            worker_pid: hello.pid,
        })
    }

    fn probe_timeout(self) -> Duration {
        self.interval.clamp(MIN_PROBE_WAIT, MAX_PROBE_WAIT)
    }
}

type Reply = Result<Response, CallError>;

fn lock<T>(m: &StdMutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How [`ProcessWorker::shutdown_with_outcome`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownOutcome {
    /// The worker exited on its own within the grace period.
    Exited { code: Option<i32> },
    /// The worker did not exit within the grace period and was killed.
    Killed,
    /// The worker had already exited before shutdown was requested.
    AlreadyExited { code: Option<i32> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExitInfo {
    code: Option<i32>,
}

/// A request that passed its (soft) timeout and is still running in the worker (ADR-0019).
#[derive(Debug, Clone)]
struct InFlight {
    id: u64,
    method: String,
    started: Instant,
}

/// State shared between the request path and the background tasks of one child.
struct Shared {
    state: StdMutex<SessionHealth>,
    pending: StdMutex<HashMap<u64, oneshot::Sender<Reply>>>,
    /// Set before an intentional kill / shutdown: becomes the `Dead` reason.
    closing: StdMutex<Option<String>>,
    /// The request still running after its soft timeout, if any.
    inflight: StdMutex<Option<InFlight>>,
    /// Bumped on every state change, so waiting calls re-check the state.
    changes: watch::Sender<u64>,
}

impl Shared {
    fn new() -> Self {
        Shared {
            state: StdMutex::new(SessionHealth::Starting),
            pending: StdMutex::new(HashMap::new()),
            closing: StdMutex::new(None),
            inflight: StdMutex::new(None),
            changes: watch::Sender::new(0),
        }
    }

    fn state(&self) -> SessionHealth {
        lock(&self.state).clone()
    }

    fn changed(&self) {
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn set_ready(&self) {
        let mut s = lock(&self.state);
        if matches!(*s, SessionHealth::Starting) {
            *s = SessionHealth::Ready;
        }
        drop(s);
        self.changed();
    }

    fn degrade(&self, reason: String) {
        let mut s = lock(&self.state);
        if matches!(
            *s,
            SessionHealth::Starting | SessionHealth::Ready | SessionHealth::Busy { .. }
        ) {
            *s = SessionHealth::Degraded { reason };
        }
        drop(s);
        self.changed();
    }

    /// A request passed its soft timeout and goes on in the background.
    fn set_busy(&self, flight: InFlight, reason: String) {
        let method = flight.method.clone();
        *lock(&self.inflight) = Some(flight);
        let mut s = lock(&self.state);
        if matches!(*s, SessionHealth::Starting | SessionHealth::Ready) {
            *s = SessionHealth::Busy { method, reason };
        }
        drop(s);
        self.changed();
    }

    /// The background request `id` ended (answered, or failed because the worker exited):
    /// a busy or degraded session is ready again; a dead one stays dead.
    fn finish_inflight(&self, id: u64) {
        {
            let mut f = lock(&self.inflight);
            if f.as_ref().is_some_and(|f| f.id == id) {
                *f = None;
            }
        }
        let mut s = lock(&self.state);
        if matches!(*s, SessionHealth::Busy { .. } | SessionHealth::Degraded { .. }) {
            *s = SessionHealth::Ready;
        }
        drop(s);
        self.changed();
    }

    fn inflight(&self) -> Option<InFlight> {
        lock(&self.inflight).clone()
    }

    fn set_closing(&self, reason: &str) {
        lock(&self.closing).get_or_insert_with(|| reason.to_owned());
    }

    fn remove_pending(&self, id: u64) {
        lock(&self.pending).remove(&id);
    }

    /// Deliver a response to its request.
    fn route(&self, resp: Response, pid: Option<u32>) {
        let mut pending = lock(&self.pending);
        match resp.id {
            Some(id) => match pending.remove(&id) {
                Some(tx) => {
                    let _ = tx.send(Ok(resp));
                }
                None => warn!(?pid, id, "response for unknown request id ignored"),
            },
            // An error the worker could not attribute (e.g. it failed to parse our request). With
            // one request in flight at a time it belongs to that request.
            None if pending.len() == 1 => {
                let id = *pending.keys().next().expect("one pending entry");
                if let Some(tx) = pending.remove(&id) {
                    let _ = tx.send(Ok(resp));
                }
            }
            None => warn!(?pid, "error response without id ignored: {:?}", resp.outcome),
        }
    }

    /// Fail the single in-flight request (if exactly one) with `err`.
    fn fail_single_pending(&self, err: CallError) -> bool {
        let mut pending = lock(&self.pending);
        if pending.len() != 1 {
            return false;
        }
        let id = *pending.keys().next().expect("one pending entry");
        if let Some(tx) = pending.remove(&id) {
            let _ = tx.send(Err(err));
        }
        true
    }

    fn fail_all_pending(&self, err: &CallError) {
        for (_, tx) in lock(&self.pending).drain() {
            let _ = tx.send(Err(err.clone()));
        }
    }
}

/// One spawned child and its background tasks.
struct Session {
    pid: Option<u32>,
    shared: Arc<Shared>,
    /// Request serialization lock; `None` once stdin was closed by shutdown.
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    /// Sending (or dropping) kills the child.
    kill_tx: StdMutex<Option<oneshot::Sender<()>>>,
    exit_rx: watch::Receiver<Option<ExitInfo>>,
}

impl Session {
    fn launch(
        command: &WorkerCommand,
        progress: broadcast::Sender<ProgressParams>,
    ) -> Result<Session, CallError> {
        // No console window: the worker is a console exe and the server may have no console (ADR-0027).
        let mut cmd = crate::spawn::tokio_command(&command.program);
        cmd.args(&command.args)
            .envs(command.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // We only ever kill workers we launched; this is one.
            .kill_on_drop(true);
        if let Some(cwd) = &command.cwd {
            cmd.current_dir(cwd);
        }
        let mut child = cmd.spawn().map_err(|e| {
            CallError::internal(format!(
                "failed to start worker `{}`: {e}",
                command.program.display()
            ))
            .with_hint("check the worker path and installation (tia_server doctor)")
        })?;
        let pid = child.id();
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(CallError::internal("worker pipes were not created"));
        };
        debug!(?pid, program = %command.program.display(), "worker started");

        let shared = Arc::new(Shared::new());
        let reader = tokio::spawn(read_stdout(stdout, shared.clone(), progress, pid));
        tokio::spawn(read_stderr(stderr, pid));
        let (kill_tx, kill_rx) = oneshot::channel();
        let (exit_tx, exit_rx) = watch::channel(None);
        tokio::spawn(monitor(child, kill_rx, exit_tx, shared.clone(), reader, pid));

        Ok(Session {
            pid,
            shared,
            stdin: Arc::new(Mutex::new(Some(stdin))),
            kill_tx: StdMutex::new(Some(kill_tx)),
            exit_rx,
        })
    }

    /// Send one request and wait for its response (or timeout / worker exit).
    async fn request(
        &self,
        next_id: &AtomicU64,
        method: &str,
        params: Value,
        limits: Limits,
        watch: Option<Watch>,
    ) -> Result<Value, CallError> {
        let Limits {
            timeout: limit,
            watchdog,
            patience,
        } = limits;
        let mut guard = self.stdin.lock().await;
        // The state may have changed while we waited for the previous request.
        if let Some(e) = self.shared.state().fast_fail_error() {
            return Err(e);
        }
        let Some(stdin) = guard.as_mut() else {
            return Err(CallError::internal("worker input is closed (shutting down)"));
        };
        // A previous request may still be running in TIA Portal (soft timeout): wait for it, up to
        // this request's own timeout, instead of queueing behind it in the worker.
        self.wait_idle(stdin, next_id, method, patience, watch).await?;
        let id = next_id.fetch_add(1, Ordering::SeqCst);
        let request = Request {
            jsonrpc: JsonRpcVersion,
            id,
            method: method.to_owned(),
            params,
        };
        let line = encode_line(&request).map_err(|e| {
            CallError::new(
                ErrorCode::ValidationFailed,
                format!("request `{method}` could not be encoded: {e}"),
            )
        })?;
        let (tx, rx) = oneshot::channel();
        lock(&self.shared.pending).insert(id, tx);
        // The monitor marks the session dead before failing pending requests: re-check so a request
        // registered just after that drain cannot hang.
        if let Some(e) = self.shared.state().fast_fail_error() {
            self.shared.remove_pending(id);
            return Err(e);
        }
        if let Err(e) = write_line(stdin, &line).await {
            self.shared.remove_pending(id);
            return Err(
                CallError::internal(format!("failed to send `{method}` to the worker: {e}"))
                    .with_hint(crate::error::EXITED_HINT),
            );
        }
        let started = Instant::now();
        let deadline = started + limit;
        let mut rx = rx;
        // Last blocker seen by a probe (a connection request fails early on two equal sightings).
        let mut seen: Option<Blocker> = None;
        loop {
            let wake = match watch {
                Some(w) => (Instant::now() + w.interval).min(deadline),
                None => deadline,
            };
            tokio::select! {
                r = &mut rx => return Self::reply(r, method),
                () = tokio::time::sleep_until(wake) => {}
            }
            let at_deadline = Instant::now() >= deadline;
            let probe = match watch {
                Some(w) => self.probe_ui(stdin, next_id, method, w).await,
                None => None,
            };
            // The response may have arrived while we probed.
            if let Ok(r) = rx.try_recv() {
                return Self::reply(Ok(r), method);
            }
            let found = match (watch, &probe) {
                (Some(w), Some(p)) => uiwatch::classify(method, p, w.worker_pid),
                _ => None,
            };
            let early = !at_deadline && uiwatch::is_connecting(method) && found.is_some() && found == seen;
            if !(at_deadline || early) {
                seen = found;
                continue;
            }
            // Soft timeout (ADR-0019): Openness cannot cancel a running call, and killing the
            // worker would close the TIA Portal it launched. The request goes on in the background;
            // the session is `Busy` until it answers (then `Ready` again), `Degraded` past the
            // long watchdog. Nothing is cancelled here.
            let past_watchdog = started.elapsed() >= watchdog;
            let flight = InFlight {
                id,
                method: method.to_owned(),
                started,
            };
            let err = match (found, probe) {
                (Some(blocker), Some(p)) => {
                    warn!(pid = ?self.pid, method, reason = %blocker.reason(), "watchdog: TIA Portal waits for the user");
                    let reason = blocker.reason();
                    if past_watchdog {
                        self.shared.degrade(reason);
                    } else {
                        self.shared.set_busy(flight.clone(), reason);
                    }
                    uiwatch::blocker_error(method, &blocker, started.elapsed(), at_deadline, &p)
                }
                _ if past_watchdog => {
                    self.shared.degrade(format!("timeout in {method}"));
                    CallError::timeout(format!(
                        "`{method}` did not complete within {} ms (watchdog)",
                        limit.as_millis()
                    ))
                    .with_hint(RECOVER_HINT)
                    .with_details(json!({"method": method, "timeout_ms": limit.as_millis() as u64,
                                         "still_running": true}))
                }
                _ => {
                    warn!(pid = ?self.pid, method, "soft timeout: the call goes on in TIA Portal");
                    self.shared.set_busy(
                        flight.clone(),
                        format!("`{method}` still running in TIA Portal after its timeout"),
                    );
                    CallError::new(
                        ErrorCode::Timeout,
                        format!(
                            "`{method}` did not complete within {} ms; the call is still running in TIA Portal \
                             (an Openness call cannot be cancelled) and its result will be discarded",
                            limit.as_millis()
                        ),
                    )
                    .with_hint(SOFT_TIMEOUT_HINT)
                    .with_retryable(true)
                    .with_details(json!({
                        "method": method,
                        "timeout_ms": limit.as_millis() as u64,
                        "still_running": true,
                        "watchdog_ms": watchdog.as_millis() as u64,
                    }))
                }
            };
            if past_watchdog {
                // Keep the in-flight record for status / busy errors.
                *lock(&self.shared.inflight) = Some(flight);
            }
            self.keep_waiting(id, method, rx, started + watchdog);
            return Err(err);
        }
    }

    /// Wait in the background for the answer of request `id`, which passed its soft timeout.
    /// Past `watchdog_at` the session is degraded and `$/cancel` is sent (best effort); the wait
    /// goes on until the answer arrives or the worker exits. Then the session is ready again.
    fn keep_waiting(&self, id: u64, method: &str, rx: oneshot::Receiver<Reply>, watchdog_at: Instant) {
        let shared = self.shared.clone();
        let stdin = self.stdin.clone();
        let pid = self.pid;
        let method = method.to_owned();
        tokio::spawn(async move {
            let mut rx = rx;
            let first = tokio::select! {
                r = &mut rx => Some(r),
                () = tokio::time::sleep_until(watchdog_at) => None,
            };
            let late = match first {
                Some(r) => r,
                None => {
                    warn!(
                        ?pid,
                        method, "watchdog: the call is still running; session degraded"
                    );
                    shared.degrade(format!("timeout in {method}"));
                    if let Ok(cancel) = encode_line(&Notification::cancel(id))
                        && let Ok(mut guard) = timeout(CANCEL_LOCK, stdin.lock()).await
                        && let Some(stdin) = guard.as_mut()
                        && !matches!(
                            timeout(CANCEL_WRITE, write_line(stdin, &cancel)).await,
                            Ok(Ok(()))
                        )
                    {
                        warn!(?pid, id, "could not send $/cancel");
                    }
                    rx.await
                }
            };
            match late {
                Ok(Ok(_)) => debug!(
                    ?pid,
                    id, method, "late answer received and discarded; worker ready"
                ),
                _ => debug!(?pid, id, method, "background call ended without an answer"),
            }
            shared.finish_inflight(id);
        });
    }

    /// Wait while an earlier request is still running after its soft timeout (state `Busy`), up to
    /// `limit`. Then fail with a retryable `TIMEOUT` (or the blocker the UI probe finds) without
    /// sending `method`.
    async fn wait_idle(
        &self,
        stdin: &mut ChildStdin,
        next_id: &AtomicU64,
        method: &str,
        limit: Duration,
        watch: Option<Watch>,
    ) -> Result<(), CallError> {
        let mut changes = self.shared.changes.subscribe();
        let deadline = Instant::now() + limit;
        loop {
            match self.shared.state() {
                SessionHealth::Busy { .. } => {}
                s => {
                    return match s.fast_fail_error() {
                        Some(e) => Err(e),
                        None => Ok(()),
                    };
                }
            }
            if tokio::time::timeout_at(deadline, changes.changed())
                .await
                .is_err()
            {
                break;
            }
        }
        let flight = self.shared.inflight();
        let running = flight
            .as_ref()
            .map_or("an earlier call", |f| f.method.as_str())
            .to_owned();
        let running_ms = flight
            .as_ref()
            .map_or(0, |f| f.started.elapsed().as_millis() as u64);
        if let Some(w) = watch
            && let Some(p) = self.probe_ui(stdin, next_id, &running, w).await
            && let Some(blocker) = uiwatch::classify(&running, &p, w.worker_pid)
        {
            let mut e =
                uiwatch::blocker_error(&running, &blocker, Duration::from_millis(running_ms), true, &p);
            e.message = format!("`{method}` was not sent: {}", e.message);
            return Err(e);
        }
        Err(CallError::new(
            ErrorCode::Timeout,
            format!(
                "`{method}` was not sent: TIA Portal is still running `{running}` (for {} s); \
                 an Openness call cannot be cancelled",
                running_ms / 1000
            ),
        )
        .with_hint(BUSY_HINT)
        .with_retryable(true)
        .with_details(json!({
            "method": method,
            "busy": true,
            "running": running,
            "running_ms": running_ms,
            "waited_ms": limit.as_millis() as u64,
        })))
    }

    fn reply(r: Result<Reply, oneshot::error::RecvError>, method: &str) -> Result<Value, CallError> {
        match r {
            Ok(Ok(resp)) => resp.into_result().map_err(CallError::from),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(CallError::internal(format!(
                "worker connection closed before `{method}` completed"
            ))),
        }
    }

    /// Ask the worker which TIA Portal windows are open (`$/probe_ui`, answered outside the
    /// Openness thread). `None` when the probe cannot be sent or is not answered in time.
    async fn probe_ui(
        &self,
        stdin: &mut ChildStdin,
        next_id: &AtomicU64,
        method: &str,
        watch: Watch,
    ) -> Option<UiProbeResult> {
        let id = next_id.fetch_add(1, Ordering::SeqCst);
        let params = serde_json::to_value(UiProbeParams {
            method: Some(method.to_owned()),
        })
        .ok()?;
        let line = encode_line(&Request {
            jsonrpc: JsonRpcVersion,
            id,
            method: PROBE_UI.to_owned(),
            params,
        })
        .ok()?;
        let (tx, rx) = oneshot::channel();
        lock(&self.shared.pending).insert(id, tx);
        let limit = watch.probe_timeout();
        if !matches!(timeout(limit, write_line(stdin, &line)).await, Ok(Ok(()))) {
            self.shared.remove_pending(id);
            return None;
        }
        match timeout(limit, rx).await {
            Ok(Ok(Ok(resp))) => match resp.into_result() {
                Ok(v) => serde_json::from_value(v)
                    .map_err(|e| warn!(pid = ?self.pid, "malformed $/probe_ui result: {e}"))
                    .ok(),
                Err(e) => {
                    warn!(pid = ?self.pid, "$/probe_ui failed: {}", e.message);
                    None
                }
            },
            Ok(_) => None,
            Err(_) => {
                self.shared.remove_pending(id);
                debug!(pid = ?self.pid, "$/probe_ui not answered within {} ms", limit.as_millis());
                None
            }
        }
    }

    fn exit_info(&self) -> Option<ExitInfo> {
        *self.exit_rx.borrow()
    }

    async fn wait_exit(&self, limit: Duration) -> Option<ExitInfo> {
        let mut rx = self.exit_rx.clone();
        match timeout(limit, rx.wait_for(Option::is_some)).await {
            Ok(Ok(info)) => *info,
            _ => self.exit_info(),
        }
    }

    fn kill(&self) {
        if let Some(tx) = lock(&self.kill_tx).take() {
            let _ = tx.send(());
        }
    }

    async fn kill_and_wait(&self, reason: &str) -> Option<ExitInfo> {
        self.shared.set_closing(reason);
        self.kill();
        self.wait_exit(KILL_WAIT).await
    }
}

async fn write_line(stdin: &mut ChildStdin, line: &str) -> std::io::Result<()> {
    stdin.write_all(line.as_bytes()).await?;
    stdin.flush().await
}

async fn read_stdout(
    stdout: ChildStdout,
    shared: Arc<Shared>,
    progress: broadcast::Sender<ProgressParams>,
    pid: Option<u32>,
) {
    let mut r = BufReader::with_capacity(64 * 1024, stdout);
    loop {
        // +1 for an optional `\r` before the `\n`; classify_worker_line enforces the exact limit.
        match read_line_bounded(&mut r, MAX_LINE_BYTES + 1).await {
            Ok(Line::Eof) => break,
            Err(e) => {
                warn!(?pid, error = %e, "reading worker stdout failed");
                break;
            }
            Ok(Line::TooLong(len)) => {
                warn!(?pid, len, "worker line exceeds {MAX_LINE_BYTES} bytes; ignored");
                shared.fail_single_pending(CallError::internal(format!(
                    "worker sent a line of {len} bytes; the maximum is {MAX_LINE_BYTES}"
                )));
            }
            Ok(Line::Ok(bytes)) => {
                let text = String::from_utf8_lossy(&bytes);
                if text.trim().is_empty() {
                    continue;
                }
                match classify_worker_line(&text) {
                    Ok(Incoming::Response(resp)) => shared.route(resp, pid),
                    Ok(Incoming::Notification(n)) if n.method == NOTIFY_PROGRESS => {
                        match n.params_as::<ProgressParams>() {
                            Ok(p) => {
                                // No subscribers is fine.
                                let _ = progress.send(p);
                            }
                            Err(e) => warn!(?pid, error = %e, "malformed $/progress ignored"),
                        }
                    }
                    Ok(Incoming::Notification(n)) => debug!(?pid, method = %n.method, "notification ignored"),
                    Err(e) => warn!(?pid, error = %e, "malformed line from worker ignored"),
                }
            }
        }
    }
    debug!(?pid, "worker stdout closed");
}

/// Level of a worker stderr line (`[prefix] <time> LEVEL [tN] message`); a line that does not start
/// with `[` continues the previous one (the stack trace of an incident), so it keeps that level.
fn stderr_level(text: &str, previous: tracing::Level) -> tracing::Level {
    if !text.starts_with('[') {
        return previous;
    }
    match text.split_whitespace().nth(2) {
        Some("ERROR") => tracing::Level::ERROR,
        Some("WARN") => tracing::Level::WARN,
        _ => tracing::Level::DEBUG,
    }
}

/// Worker errors and warnings (incidents with their stack trace) reach the server log at their
/// level, so an `incident_id` returned to a client can be looked up in the log file; the rest of
/// the worker log stays at `debug`.
async fn read_stderr(stderr: ChildStderr, pid: Option<u32>) {
    let mut r = BufReader::new(stderr);
    let mut level = tracing::Level::DEBUG;
    loop {
        match read_line_bounded(&mut r, MAX_STDERR_LINE).await {
            Ok(Line::Ok(bytes)) => {
                let text = String::from_utf8_lossy(&bytes);
                let text = text.trim_end();
                level = stderr_level(text, level);
                if level == tracing::Level::ERROR {
                    tracing::error!(target: "tia_supervisor::worker_stderr", ?pid, "{text}");
                } else if level == tracing::Level::WARN {
                    tracing::warn!(target: "tia_supervisor::worker_stderr", ?pid, "{text}");
                } else {
                    debug!(target: "tia_supervisor::worker_stderr", ?pid, "{text}");
                }
            }
            Ok(Line::TooLong(len)) => {
                debug!(target: "tia_supervisor::worker_stderr", ?pid, len, "long stderr line dropped")
            }
            Ok(Line::Eof) | Err(_) => break,
        }
    }
}

async fn monitor(
    mut child: Child,
    kill_rx: oneshot::Receiver<()>,
    exit_tx: watch::Sender<Option<ExitInfo>>,
    shared: Arc<Shared>,
    mut reader: JoinHandle<()>,
    pid: Option<u32>,
) {
    // A dropped sender (session dropped) also means "kill".
    let (status, killed) = tokio::select! {
        status = child.wait() => (status, false),
        _ = kill_rx => {
            let _ = child.start_kill();
            (child.wait().await, true)
        }
    };
    let code = status.ok().and_then(|s| s.code());
    // Let the reader deliver responses written right before the exit.
    if timeout(READER_DRAIN, &mut reader).await.is_err() {
        reader.abort();
    }
    let reason = match lock(&shared.closing).clone() {
        Some(r) => r,
        None if killed => "worker killed by the supervisor".to_owned(),
        None => match code {
            Some(c) => format!("worker exited (code {c})"),
            None => "worker exited (no exit code)".to_owned(),
        },
    };
    debug!(?pid, ?code, killed, %reason, "worker gone");
    // Order matters (each observer must see everything published before its own signal):
    // 1. state `Dead`  - whoever waits for the exit (shutdown, kill) then sees `Dead`;
    // 2. exit info     - whoever sees a failed call then also sees the exit (`AlreadyExited`);
    // 3. fail pending calls.
    *lock(&shared.state) = SessionHealth::Dead {
        reason: reason.clone(),
    };
    shared.changed();
    let _ = exit_tx.send(Some(ExitInfo { code }));
    shared.fail_all_pending(
        &CallError::internal(reason)
            .with_hint(crate::error::RESTART_HINT)
            .with_retryable(false),
    );
}

/// A supervised worker child process.
pub struct ProcessWorker {
    command: WorkerCommand,
    config: SupervisorConfig,
    next_id: AtomicU64,
    progress: broadcast::Sender<ProgressParams>,
    session: Session,
    hello: HelloResult,
}

impl std::fmt::Debug for ProcessWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessWorker")
            .field("program", &self.command.program)
            .field("pid", &self.session.pid)
            .field("state", &self.session.shared.state())
            .finish_non_exhaustive()
    }
}

impl ProcessWorker {
    /// Spawn the worker, run the `worker.hello` handshake and `session.configure`.
    /// On any failure the child is killed (it is ours) and the error returned.
    pub async fn spawn(command: WorkerCommand, config: SupervisorConfig) -> Result<ProcessWorker, CallError> {
        let (progress, _) = broadcast::channel(PROGRESS_CAPACITY);
        let next_id = AtomicU64::new(1);
        let (session, hello) = start_session(&command, &config, &next_id, &progress).await?;
        Ok(ProcessWorker {
            command,
            config,
            next_id,
            progress,
            session,
            hello,
        })
    }

    /// Receive `$/progress` notifications (from this and every later respawned child).
    pub fn subscribe_progress(&self) -> broadcast::Receiver<ProgressParams> {
        self.progress.subscribe()
    }

    /// OS process id of the current child.
    pub fn pid(&self) -> Option<u32> {
        self.session.pid
    }

    pub fn command(&self) -> &WorkerCommand {
        &self.command
    }

    pub fn config(&self) -> &SupervisorConfig {
        &self.config
    }

    /// Kill the current child (it is ours), spawn a new one with the same command and redo the
    /// handshake. On success the state is `Ready`; on failure the old (dead) session remains.
    pub async fn recover(&mut self) -> Result<(), CallError> {
        self.session.kill_and_wait("worker replaced by recover").await;
        let (session, hello) =
            start_session(&self.command, &self.config, &self.next_id, &self.progress).await?;
        self.session = session;
        self.hello = hello;
        Ok(())
    }

    /// Send `worker.shutdown`, close stdin, wait up to `shutdown_grace` for the exit, then kill.
    pub async fn shutdown_with_outcome(&self) -> ShutdownOutcome {
        self.shutdown_with_params(ShutdownParams::default()).await.0
    }

    /// [`ProcessWorker::shutdown_with_outcome`] with `params` (sent only as far as the worker
    /// supports them: `keep_unsaved` needs [`FEATURE_SHUTDOWN_KEEP_UNSAVED`], `keep_ui` needs
    /// [`FEATURE_SHUTDOWN_KEEP_UI`]); also returns the
    /// worker's answer (`None`: no answer before it exited / was killed, or it had already exited).
    pub async fn shutdown_with_params(
        &self,
        mut params: ShutdownParams,
    ) -> (ShutdownOutcome, Option<DisconnectResult>) {
        if let Some(info) = self.session.exit_info() {
            return (ShutdownOutcome::AlreadyExited { code: info.code }, None);
        }
        params = supported_shutdown_params(&self.hello.features, params);
        // A worker still busy with a call past its timeout cannot run `worker.shutdown` before that
        // call ends (single Openness thread): do not wait the full grace for it.
        let grace = if self.session.shared.state().is_busy() {
            self.config.shutdown_grace.min(BUSY_SHUTDOWN_GRACE)
        } else {
            self.config.shutdown_grace
        };
        self.session.shared.set_closing("worker shut down");
        let deadline = Instant::now() + grace;
        let mut reply_rx = None;
        // An in-flight request holds the lock; do not wait for it longer than the grace period.
        if let Ok(mut guard) = tokio::time::timeout_at(deadline, self.session.stdin.lock()).await
            && let Some(mut stdin) = guard.take()
        {
            let id = self.next_id.fetch_add(1, Ordering::SeqCst);
            let request = Request {
                jsonrpc: JsonRpcVersion,
                id,
                method: WORKER_SHUTDOWN.to_owned(),
                params: serde_json::to_value(&params).unwrap_or_else(|_| json!({})),
            };
            // Register the id: the reply says how TIA Portal was left (DisconnectResult).
            let (tx, rx) = oneshot::channel();
            lock(&self.session.shared.pending).insert(id, tx);
            if let Ok(line) = encode_line(&request) {
                let _ = tokio::time::timeout_at(deadline, write_line(&mut stdin, &line)).await;
                reply_rx = Some(rx);
            }
            // Dropping stdin closes it: the worker also sees EOF.
        }
        // The worker answers before it exits; a worker that dies first fails the pending request.
        let reply = match reply_rx {
            Some(rx) => match tokio::time::timeout_at(deadline, rx).await {
                Ok(Ok(Ok(Response {
                    outcome: tia_protocol::Outcome::Result(v),
                    ..
                }))) => serde_json::from_value::<DisconnectResult>(v).ok(),
                _ => None,
            },
            None => None,
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        let outcome = match self.session.wait_exit(remaining).await {
            Some(info) => ShutdownOutcome::Exited { code: info.code },
            None => {
                warn!(pid = ?self.session.pid, "worker did not exit within the grace period; killing it");
                self.session.kill_and_wait("worker shut down").await;
                ShutdownOutcome::Killed
            }
        };
        (outcome, reply)
    }
}

async fn start_session(
    command: &WorkerCommand,
    config: &SupervisorConfig,
    next_id: &AtomicU64,
    progress: &broadcast::Sender<ProgressParams>,
) -> Result<(Session, HelloResult), CallError> {
    let session = Session::launch(command, progress.clone())?;
    match handshake(&session, config, next_id).await {
        Ok(hello) => {
            session.shared.set_ready();
            Ok((session, hello))
        }
        Err(e) => {
            session.kill_and_wait("worker handshake failed").await;
            Err(e)
        }
    }
}

async fn handshake(
    session: &Session,
    config: &SupervisorConfig,
    next_id: &AtomicU64,
) -> Result<HelloResult, CallError> {
    let params = HelloParams {
        protocol_version: PROTOCOL_VERSION,
        client: config.client_name.clone(),
    };
    let params = serde_json::to_value(params).map_err(|e| CallError::internal(e.to_string()))?;
    let value = session
        .request(
            next_id,
            WORKER_HELLO,
            params,
            Limits::strict(config.timeouts.for_method(WORKER_HELLO)),
            None,
        )
        .await
        .map_err(|mut e| {
            e.message = format!("worker handshake failed: {}", e.message);
            e
        })?;
    // Check the version before decoding the rest: a newer protocol may change other fields.
    let version = value.get("protocol_version").and_then(Value::as_u64);
    if version != Some(u64::from(PROTOCOL_VERSION)) {
        return Err(CallError::internal(format!(
            "worker speaks protocol version {} but this supervisor requires {PROTOCOL_VERSION}",
            version.map_or_else(|| "<missing>".to_owned(), |v| v.to_string())
        ))
        .with_hint("install a worker build that matches this tia-mcp version")
        .with_retryable(false)
        .with_details(json!({
            "worker_protocol_version": version,
            "supervisor_protocol_version": PROTOCOL_VERSION,
        })));
    }
    let hello: HelloResult = serde_json::from_value(value)
        .map_err(|e| CallError::internal(format!("worker.hello returned a malformed result: {e}")))?;
    let params = ConfigureParams {
        export_dir: config.export_dir.to_string_lossy().into_owned(),
        timeouts: None,
        transactions: config.transactions.then_some(true),
    };
    let params = serde_json::to_value(params).map_err(|e| CallError::internal(e.to_string()))?;
    session
        .request(
            next_id,
            SESSION_CONFIGURE,
            params,
            Limits::strict(config.timeouts.for_method(SESSION_CONFIGURE)),
            None,
        )
        .await
        .map_err(|mut e| {
            e.message = format!("session.configure failed: {}", e.message);
            e
        })?;
    debug!(pid = ?session.pid, worker = %hello.worker, tia = %hello.tia_version, "worker ready");
    Ok(hello)
}

impl WorkerConnection for ProcessWorker {
    fn call<'a>(&'a self, method: &'a str, params: Value) -> BoxFuture<'a, Result<Value, CallError>> {
        Box::pin(async move {
            if let Some(e) = self.state().fast_fail_error() {
                return Err(e);
            }
            let limit = self.config.timeouts.for_method(method);
            let watch = Watch::for_worker(&self.hello, self.config.ui_probe_interval);
            // The long watchdog (ADR-0015 / ADR-0019): a call still running after the long timeout
            // degrades the session; before that a timeout is soft (the call goes on).
            let watchdog = self.config.timeouts.long.max(limit);
            // A call that finds the worker busy waits at least the normal timeout for it: a short
            // (fast) call must not give up while a slow list finishes.
            let patience = self.config.timeouts.normal.max(limit);
            self.session
                .request(
                    &self.next_id,
                    method,
                    params,
                    Limits {
                        timeout: limit,
                        watchdog,
                        patience,
                    },
                    watch,
                )
                .await
        })
    }

    fn state(&self) -> SessionHealth {
        self.session.shared.state()
    }

    fn hello(&self) -> Option<&HelloResult> {
        Some(&self.hello)
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.shutdown_with_outcome().await;
        })
    }

    fn shutdown_keep_unsaved(&self) -> BoxFuture<'_, Option<DisconnectResult>> {
        Box::pin(async move {
            self.shutdown_with_params(ShutdownParams {
                keep_unsaved: true,
                keep_ui: true,
            })
            .await
            .1
        })
    }

    fn pid(&self) -> Option<u32> {
        self.session.pid
    }
}

/// The shutdown options this worker understands (by its `worker.hello.features`): an old worker gets the
/// old meaning, so it behaves (and is reported) as before (ADR-0027).
pub fn supported_shutdown_params(features: &[String], mut params: ShutdownParams) -> ShutdownParams {
    let has = |f: &str| features.iter().any(|x| x == f);
    if !has(FEATURE_SHUTDOWN_KEEP_UNSAVED) {
        params.keep_unsaved = false;
    }
    if !has(FEATURE_SHUTDOWN_KEEP_UI) {
        params.keep_ui = false;
    }
    params
}

#[cfg(test)]
mod shutdown_params_tests {
    use super::*;

    #[test]
    fn options_are_sent_only_to_a_worker_that_knows_them() {
        let all = ShutdownParams {
            keep_unsaved: true,
            keep_ui: true,
        };
        let f = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            supported_shutdown_params(&f(&[]), all.clone()),
            ShutdownParams::default()
        );
        assert_eq!(
            supported_shutdown_params(&f(&[FEATURE_SHUTDOWN_KEEP_UNSAVED]), all.clone()),
            ShutdownParams {
                keep_unsaved: true,
                keep_ui: false
            },
            "a worker installed before the keep_ui feature keeps the old behaviour"
        );
        assert_eq!(
            supported_shutdown_params(
                &f(&[FEATURE_SHUTDOWN_KEEP_UNSAVED, FEATURE_SHUTDOWN_KEEP_UI]),
                all.clone()
            ),
            all
        );
    }
}

#[cfg(test)]
mod stderr_level_tests {
    use super::stderr_level;
    use tracing::Level;

    #[test]
    fn worker_errors_and_their_stack_trace_keep_the_error_level() {
        let e = "[worker] 2026-12-09T22:57:21.000Z ERROR [t5] incident inc-1 in blocks.export: System.Exception: x";
        assert_eq!(stderr_level(e, Level::DEBUG), Level::ERROR);
        assert_eq!(
            stderr_level("   at Siemens.Engineering.Foo()", Level::ERROR),
            Level::ERROR
        );
        let w = "[worker] 2026-12-09T22:57:21.000Z WARN [t5] slow";
        assert_eq!(stderr_level(w, Level::ERROR), Level::WARN);
        let i = "[worker] 2026-12-09T22:57:21.000Z INFO [t5] started";
        assert_eq!(stderr_level(i, Level::WARN), Level::DEBUG);
        assert_eq!(stderr_level("continuation", Level::DEBUG), Level::DEBUG);
    }
}
