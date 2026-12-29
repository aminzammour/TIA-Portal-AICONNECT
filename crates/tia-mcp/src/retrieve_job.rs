//! Detached `tia_session(action=retrieve_archive)` (field log 2026-12-15: a retrieve with upgrade V19 -> V21
//! ran 283 s without a word, the client gave up, the retrieve still finished and the project was open, and the
//! agent could not know).
//!
//! Like the export set builds (`export_job.rs`, ADR-0021):
//! * the retrieve runs as a task of the session, not inside the request: a call waits at most
//!   [`crate::export_job::export_wait`] (default 240 s, `TIA_MCP_EXPORT_WAIT_S`), then answers
//!   `status: "retrieve_in_progress"` (warning `RETRIEVE_IN_PROGRESS`) with the elapsed time and what TIA Portal
//!   is doing;
//! * the same call again (same archive, target_dir, upgrade) waits again and gets the result once it is there;
//!   `tia_session(action=status)` reports the running or finished retrieve without asking the busy worker;
//! * other calls that need the worker are refused with a retryable `TIMEOUT` while it runs (they would only
//!   queue behind it);
//! * the retrieve cannot be cancelled through tia-mcp: no `Retrieve` / `RetrieveWithUpgrade` overload of the
//!   installed V21 Openness takes a cancellation token or progress callback (docs/verified-facts.md, 2026-12-15),
//!   and a running Openness call cannot be interrupted from outside (verified-facts, 2026-12-09). When the client
//!   cancels, the retrieve continues in TIA Portal.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tia_protocol::methods::rpc;
use tia_protocol::{ErrorCode, RetrieveArchiveParams, Warning};
use tia_supervisor::WorkerConnection;

use crate::core::{Core, rpc_call, to_value};
use crate::export_job::{RESULT_FRESH, export_wait};
use crate::respond::{ToolError, ToolOutput, ToolResult};

/// Warning code (and `status`) of a retrieve still running.
pub(crate) const IN_PROGRESS: &str = "RETRIEVE_IN_PROGRESS";
/// Upper bound of directory entries looked at to measure the target folder.
const MAX_SIZE_ENTRIES: usize = 20_000;
/// The cancellation fact the answers repeat.
pub(crate) const NO_CANCEL: &str = "tia-mcp cannot cancel a retrieve (Openness offers no way to abort it): if the \
     client cancels or gives up, the retrieve continues in TIA Portal and its project ends up open";

type JobResult = Result<ToolOutput, ToolError>;

/// The archive retrieve of this session.
#[derive(Debug, Clone)]
pub(crate) struct RetrieveJob {
    pub params: RetrieveArchiveParams,
    started: Instant,
    started_ms: u64,
    finished_at: Arc<std::sync::OnceLock<Instant>>,
    rx: tokio::sync::watch::Receiver<Option<JobResult>>,
}

impl RetrieveJob {
    pub(crate) fn running(&self) -> bool {
        self.finished_at.get().is_none()
    }

    fn same(&self, p: &RetrieveArchiveParams) -> bool {
        self.params.archive == p.archive
            && self.params.target_dir == p.target_dir
            && self.params.upgrade == p.upgrade
    }

    /// What TIA Portal is doing (Openness reports no progress of a retrieve).
    fn phase(&self) -> &'static str {
        if self.params.upgrade {
            "TIA Portal is retrieving the archive and upgrading the project to its version (Openness reports no \
             progress)"
        } else {
            "TIA Portal is retrieving the archive (Openness reports no progress)"
        }
    }

    /// The job as status data (`state`: running / completed / failed).
    pub(crate) fn describe(&self) -> Value {
        let finished = self.finished_at.get().copied();
        let elapsed = finished.map_or_else(|| self.started.elapsed(), |t| t - self.started);
        let mut v = json!({
            "archive": self.params.archive,
            "target_dir": self.params.target_dir,
            "upgrade": self.params.upgrade,
            "started_ms": self.started_ms,
            "elapsed_s": elapsed.as_secs(),
        });
        match self.rx.borrow().as_ref() {
            None => {
                v["state"] = json!("running");
                v["phase"] = json!(self.phase());
                v["target_dir_bytes"] = json!(dir_bytes(std::path::Path::new(&self.params.target_dir)));
            }
            Some(Ok(out)) => {
                v["state"] = json!("completed");
                v["project"] = out.data.get("project").cloned().unwrap_or(Value::Null);
            }
            Some(Err(e)) => {
                v["state"] = json!("failed");
                v["error"] = json!({ "code": e.code, "message": e.message });
            }
        }
        v
    }
}

/// Bytes below `dir` (at most [`MAX_SIZE_ENTRIES`] entries looked at; 0 if it does not exist yet).
fn dir_bytes(dir: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let mut seen = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MAX_SIZE_ENTRIES {
                return total;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(_) => total += e.metadata().map(|m| m.len()).unwrap_or(0),
                Err(_) => {}
            }
        }
    }
    total
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The answer of a call that found the retrieve still running.
fn in_progress_output(job: &RetrieveJob, waited: Duration) -> ToolOutput {
    let mut data = job.describe();
    data["status"] = json!("retrieve_in_progress");
    data["waited_s"] = json!(waited.as_secs());
    let mut out = ToolOutput::new(data)
        .hint(
            "the retrieve goes on in TIA Portal in the background: repeat the same call (it waits again and returns \
             the opened project when done) or call tia_session(action=status) (field `retrieve`); other calls are \
             refused until it ends",
        )
        .hint(NO_CANCEL);
    out.warnings.push(Warning {
        code: IN_PROGRESS.into(),
        message: format!(
            "the retrieve of `{}` is still running after {} s ({})",
            job.params.archive,
            job.started.elapsed().as_secs(),
            job.phase()
        ),
    });
    out
}

/// `tia_session(action=status)` while the retrieve runs: the last known session, not asked from the worker.
pub(crate) fn busy_status(job: &RetrieveJob, known: &crate::worker::KnownSession) -> ToolOutput {
    let state = tia_supervisor::SessionHealth::Busy {
        method: tia_protocol::methods::SESSION_RETRIEVE_ARCHIVE.into(),
        reason: job.phase().into(),
    };
    let mut out = crate::worker::busy_status(&state, known);
    out.data["busy"] = json!("retrieve_archive");
    out.warnings.push(Warning {
        code: IN_PROGRESS.into(),
        message: format!(
            "TIA Portal is retrieving `{}` into `{}` for {} s ({})",
            job.params.archive,
            job.params.target_dir,
            job.started.elapsed().as_secs(),
            job.phase()
        ),
    });
    out.next_hints.push(NO_CANCEL.into());
    out
}

impl Core {
    fn retrieve_slot(&self) -> std::sync::MutexGuard<'_, Option<RetrieveJob>> {
        self.retrieve
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The retrieve job, while it runs.
    pub(crate) fn retrieve_running(&self) -> Option<RetrieveJob> {
        self.retrieve_slot().as_ref().filter(|j| j.running()).cloned()
    }

    /// The retrieve job (running, or finished and not yet delivered while fresh) as status data.
    pub(crate) fn retrieve_status(&self) -> Option<Value> {
        let mut slot = self.retrieve_slot();
        if slot
            .as_ref()
            .and_then(|j| j.finished_at.get())
            .is_some_and(|t| t.elapsed() >= RESULT_FRESH)
        {
            *slot = None;
        }
        slot.as_ref().map(RetrieveJob::describe)
    }

    /// The error of a call that needs the worker while the retrieve runs.
    pub(crate) fn retrieve_busy_error(&self, job: &RetrieveJob) -> ToolError {
        ToolError::new(
            ErrorCode::Timeout,
            format!(
                "TIA Portal is busy retrieving `{}` into `{}` for {} s; this call would only wait behind it",
                job.params.archive,
                job.params.target_dir,
                job.started.elapsed().as_secs()
            ),
        )
        .with_hint(
            "wait and call tia_session(action=status) (field `retrieve`) or repeat the retrieve_archive call; then \
             repeat this call",
        )
    }

    /// `tia_session(action=retrieve_archive)` (not a dry run): start the retrieve as a task of the session (or
    /// attach to the one running with the same arguments) and wait at most [`export_wait`].
    pub(crate) async fn retrieve_detached(
        &self,
        w: &dyn WorkerConnection,
        p: RetrieveArchiveParams,
    ) -> ToolResult {
        let me = self.code_state().me.as_ref().and_then(std::sync::Weak::upgrade);
        let Some(me) = me else {
            // No session core registered (unit tests): run inside the request.
            let r = run(w, &p).await;
            if let Ok(out) = &r {
                self.after_session_action("retrieve_archive", &mut out.clone())
                    .await;
            }
            return r;
        };
        let job = {
            let mut slot = self.retrieve_slot();
            match slot.as_ref() {
                Some(j) if j.running() && !j.same(&p) => {
                    return Err(ToolError::new(
                        ErrorCode::ValidationFailed,
                        format!(
                            "another retrieve is running (`{}` into `{}`, {} s)",
                            j.params.archive,
                            j.params.target_dir,
                            j.started.elapsed().as_secs()
                        ),
                    )
                    .with_hint("wait for it: tia_session(action=status) shows it (field `retrieve`)"));
                }
                // Running with the same arguments, or finished with them while fresh: attach / deliver.
                Some(j) if j.same(&p) && j.finished_at.get().is_none_or(|t| t.elapsed() < RESULT_FRESH) => {
                    j.clone()
                }
                _ => {
                    let (tx, rx) = tokio::sync::watch::channel(None);
                    let job = RetrieveJob {
                        params: p.clone(),
                        started: Instant::now(),
                        started_ms: now_ms(),
                        finished_at: Arc::default(),
                        rx,
                    };
                    *slot = Some(job.clone());
                    let (params, finished_at) = (p.clone(), job.finished_at.clone());
                    tokio::spawn(async move {
                        let r = match me.worker.get().await {
                            Ok(w) => run(&*w, &params).await,
                            Err(e) => Err(ToolError::from(e)),
                        };
                        // Another project is open now (or the old one may be gone): no project hash checked
                        // before stays trusted (call_hints.rs write epoch; the start call counted only itself).
                        me.bump_write_epoch();
                        let _ = finished_at.set(Instant::now());
                        match &r {
                            Ok(_) => tracing::info!("retrieve of {} finished", params.archive),
                            Err(e) => tracing::warn!("retrieve of {} failed: {}", params.archive, e.message),
                        }
                        let _ = tx.send(Some(r.clone()));
                        // Session bookkeeping (projects created by this session) once the project is open; after the
                        // result is published, so a call holding the write lock while it waits is never blocked.
                        if let Ok(mut out) = r {
                            me.after_session_action("retrieve_archive", &mut out).await;
                        }
                    });
                    job
                }
            }
        };
        let wait = export_wait();
        let mut rx = job.rx.clone();
        let waited = tokio::time::timeout(wait, async {
            loop {
                if let Some(r) = rx.borrow_and_update().clone() {
                    return r;
                }
                if rx.changed().await.is_err() {
                    return Err(ToolError::new(
                        ErrorCode::Internal,
                        "the retrieve task ended without a result",
                    ));
                }
            }
        })
        .await;
        match waited {
            Ok(r) => {
                // Delivered: the next call with the same arguments starts a new retrieve.
                let mut slot = self.retrieve_slot();
                if slot
                    .as_ref()
                    .is_some_and(|j| Arc::ptr_eq(&j.finished_at, &job.finished_at))
                {
                    *slot = None;
                }
                r
            }
            Err(_) => Ok(in_progress_output(&job, wait)),
        }
    }
}

/// The retrieve itself and its answer.
async fn run(w: &dyn WorkerConnection, p: &RetrieveArchiveParams) -> JobResult {
    let r = rpc_call::<rpc::SessionRetrieveArchive>(w, p).await?;
    Ok(ToolOutput::new(to_value(r))
        .hint("call tia_project(action=tree) or tia_project(action=list_plc_software) to explore it"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_bytes_counts_files_and_tolerates_missing() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(dir_bytes(&d.path().join("missing")), 0);
        std::fs::create_dir_all(d.path().join("a/b")).unwrap();
        std::fs::write(d.path().join("a/b/x.bin"), [0u8; 10]).unwrap();
        std::fs::write(d.path().join("y.bin"), [0u8; 5]).unwrap();
        assert_eq!(dir_bytes(d.path()), 15);
    }

    #[test]
    fn running_job_describes_itself_and_answers_in_progress() {
        let (_tx, rx) = tokio::sync::watch::channel(None);
        let job = RetrieveJob {
            params: RetrieveArchiveParams {
                archive: "C:/a/Plant.zap19".into(),
                target_dir: "C:/a/out".into(),
                upgrade: true,
                dry_run: false,
            },
            started: Instant::now(),
            started_ms: 1,
            finished_at: Arc::default(),
            rx,
        };
        assert!(job.running());
        let d = job.describe();
        assert_eq!(d["state"], "running");
        assert!(d["phase"].as_str().unwrap().contains("upgrading"));
        let out = in_progress_output(&job, Duration::from_secs(240));
        assert_eq!(out.data["status"], "retrieve_in_progress");
        assert_eq!(out.warnings[0].code, IN_PROGRESS);
        assert!(
            out.next_hints
                .iter()
                .any(|h| h.contains("continues in TIA Portal"))
        );
    }
}
