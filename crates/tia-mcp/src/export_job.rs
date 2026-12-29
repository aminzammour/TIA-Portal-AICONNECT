//! Detached export set builds (ADR-0021).
//!
//! Exporting a large PLC can take longer than an MCP client waits for one tool call (observed: ~30
//! minutes for ~980 blocks before the export cache, and clients stop at 30 minutes). A build
//! therefore runs as a tokio task owned by the session, not inside the request future:
//! * one build per PLC; later calls attach to the running build or use the finished set;
//! * a call waits at most [`export_wait`] (default 240 s, env `TIA_MCP_EXPORT_WAIT_S`), then answers
//!   `status: "export_in_progress"` (warning `EXPORT_IN_PROGRESS`) with the progress (exported / to
//!   export, ETA) and the hint to repeat the same call;
//! * the build keeps going when the client cancels or times out, inserts its set into the session
//!   when done, and the export cache persists after every batch (an interrupted build loses nothing
//!   already exported);
//! * set folders of this session that no set references any more are removed after each build;
//!   at start, `code` folders of other sessions untouched for [`ORPHAN_AGE`] are removed.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tia_protocol::methods::rpc;
use tia_protocol::{EmptyParams, ErrorCode, Warning};
use tia_supervisor::WorkerConnection;

use crate::code::{ExportSet, partial_warning};
use crate::core::{Core, rpc_call};
use crate::export_cache::BuildProgress;
use crate::respond::{ToolError, ToolOutput};
use crate::tools::CacheMode;

/// Default bounded wait of a call for a running build (well below client tool timeouts).
pub(crate) const DEFAULT_EXPORT_WAIT: Duration = Duration::from_secs(240);
/// Session `code` folders of other sessions older than this are removed at start.
pub(crate) const ORPHAN_AGE: Duration = Duration::from_secs(24 * 3600);
/// A finished build is handed to the next call only within this time.
pub(crate) const RESULT_FRESH: Duration = Duration::from_secs(30 * 60);
/// Message prefix of the in-progress marker error (turned into a status result by `Core::code`).
const IN_PROGRESS: &str = "EXPORT_IN_PROGRESS";

type SetResult = Result<(Arc<ExportSet>, Vec<Warning>), ToolError>;

/// A running build of one PLC.
#[derive(Debug, Clone)]
pub(crate) struct BuildJob {
    pub progress: Arc<BuildProgress>,
    /// When the build ended (set once by the task).
    finished_at: Arc<std::sync::OnceLock<std::time::Instant>>,
    rx: tokio::sync::watch::Receiver<Option<SetResult>>,
}

impl BuildJob {
    /// The build task has not finished yet (status channel, ADR-0024).
    pub(crate) fn running(&self) -> bool {
        self.finished_at.get().is_none()
    }
}

/// How long a call waits for a running build (`TIA_MCP_EXPORT_WAIT_S`, 1..=3600).
pub(crate) fn export_wait() -> Duration {
    std::env::var("TIA_MCP_EXPORT_WAIT_S")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| (1..=3600).contains(s))
        .map_or(DEFAULT_EXPORT_WAIT, Duration::from_secs)
}

/// Default time a checked set is used by `cache=auto` without asking the worker for the project hash again.
pub(crate) const DEFAULT_REVALIDATE: Duration = Duration::from_secs(30);

/// How long a set whose project hash was just checked is reused by `cache=auto` without a new
/// `project.hash` (`TIA_MCP_REVALIDATE_S`, 0..=3600; 0 = check on every call). ADR-0014 amendment
/// 2026-12-15: `project.hash` walks the whole project on the real worker (4.3 s for 979 blocks).
pub(crate) fn revalidate_window() -> Duration {
    std::env::var("TIA_MCP_REVALIDATE_S")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| *s <= 3600)
        .map_or(DEFAULT_REVALIDATE, Duration::from_secs)
}

/// Whether `e` is the marker of a build that is still running.
pub(crate) fn is_in_progress(e: &ToolError) -> bool {
    e.code == ErrorCode::Timeout && e.message.starts_with(IN_PROGRESS)
}

/// The status result of a call that found the build still running.
pub(crate) fn in_progress_output(plc: &str, progress: Option<Value>, waited: Duration) -> ToolOutput {
    let mut out = ToolOutput::new(json!({
        "status": "export_in_progress",
        "plc": plc,
        "progress": progress,
        "waited_s": waited.as_secs(),
    }))
    .hint(
        "the export set is being built in the background and survives this call: repeat the same call to get \
         the result (each call waits again; the export cache keeps every block already exported)",
    );
    out.warnings.push(Warning {
        code: IN_PROGRESS.into(),
        message: format!(
            "the export of PLC `{plc}` is still running after {} s; nothing was lost, repeat the same call",
            waited.as_secs()
        ),
    });
    out
}

/// Remove the `code` folders of other sessions not touched for `age` (orphans of ended servers).
pub(crate) fn sweep_other_sessions(sessions: &Path, own: &Path, age: Duration) -> usize {
    let mut removed = 0;
    for s in std::fs::read_dir(sessions).into_iter().flatten().flatten() {
        let code = s.path().join("code");
        if code == own || !code.is_dir() {
            continue;
        }
        let old = std::fs::metadata(&code)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a > age);
        if old && std::fs::remove_dir_all(&code).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Remove `set-*` folders below `root` that are not in `keep`.
pub(crate) fn sweep_sets(root: &Path, keep: &[std::path::PathBuf]) -> usize {
    let mut removed = 0;
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let p = e.path();
        let is_set = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("set-"));
        if is_set && p.is_dir() && !keep.contains(&p) && std::fs::remove_dir_all(&p).is_ok() {
            removed += 1;
        }
    }
    removed
}

impl Core {
    /// Register the session core for detached builds and clean up orphans (called once by
    /// `TiaMcpServer::new`).
    pub fn enable_background_exports(self: &Arc<Self>) {
        self.code_state().me = Some(Arc::downgrade(self));
        let root = self.code_root();
        if let Some(sessions) = root.parent().and_then(Path::parent) {
            let n = sweep_other_sessions(sessions, &root, ORPHAN_AGE);
            if n > 0 {
                tracing::info!("removed {n} export set folder(s) of ended sessions");
            }
        }
    }

    /// Build (or attach to the build of) the export set of `plc`, waiting at most [`export_wait`].
    pub(crate) async fn code_set_detached(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        mode: CacheMode,
    ) -> SetResult {
        let me = self.code_state().me.as_ref().and_then(std::sync::Weak::upgrade);
        let Some(me) = me else {
            // No session core registered (unit tests): build inside the request.
            return self.build_now(w, plc, mode, None).await;
        };
        // A finished build is delivered once to the next call, with its warnings (e.g. the blocks compiled
        // for the export), while it is fresh and the project is still in the exported state.
        let finished = {
            let mut st = self.code_state();
            let done = st.jobs.get(plc).and_then(|j| {
                let r = j.rx.borrow().clone()?;
                Some((r, j.finished_at.get().is_some_and(|t| t.elapsed() < RESULT_FRESH)))
            });
            if done.is_some() {
                st.jobs.remove(plc);
            }
            done
        };
        if let Some((r, true)) = finished
            && mode != CacheMode::Refresh
        {
            match &r {
                Ok((set, _)) => {
                    let epoch = self.write_epoch();
                    let hash = rpc_call::<rpc::ProjectHash>(w, &EmptyParams {}).await?.hash;
                    if hash == set.project_hash {
                        set.mark_checked(epoch);
                        return r;
                    }
                }
                Err(_) => return r,
            }
        }
        let job = {
            let mut st = self.code_state();
            if let Some(j) = st.jobs.get(plc) {
                j.clone()
            } else {
                let (tx, rx) = tokio::sync::watch::channel(None);
                let job = BuildJob {
                    progress: Arc::new(BuildProgress::default()),
                    finished_at: Arc::default(),
                    rx,
                };
                st.jobs.insert(plc.to_owned(), job.clone());
                let (plc2, progress, finished_at) =
                    (plc.to_owned(), job.progress.clone(), job.finished_at.clone());
                tokio::spawn(async move {
                    let r = match me.worker.get().await {
                        Ok(w) => me.build_now(&*w, &plc2, mode, Some(progress)).await,
                        Err(e) => Err(ToolError::from(e)),
                    };
                    // Kept in `jobs` until a call takes the result (or a new build replaces it).
                    let _ = finished_at.set(std::time::Instant::now());
                    if let Err(e) = &r {
                        tracing::warn!("export set build of {plc2} failed: {}", e.message);
                    }
                    let _ = tx.send(Some(r));
                });
                job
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
                        "the export set build ended without a result",
                    ));
                }
            }
        })
        .await;
        match waited {
            Ok(r) => {
                // Delivered here: the next call must not get it again.
                let mut st = self.code_state();
                if st
                    .jobs
                    .get(plc)
                    .is_some_and(|j| Arc::ptr_eq(&j.finished_at, &job.finished_at))
                {
                    st.jobs.remove(plc);
                }
                r
            }
            Err(_) => Err(ToolError::new(
                ErrorCode::Timeout,
                format!("{IN_PROGRESS}: the export of {plc} is still running"),
            )
            .with_hint("repeat the same call")),
        }
    }

    /// Progress of the running build of `plc`, if any.
    pub(crate) fn build_progress(&self, plc: &str) -> Option<Value> {
        self.code_state().jobs.get(plc).map(|j| j.progress.snapshot())
    }

    /// The build itself: project hash (reuse a session set of the same state), compile of
    /// inconsistent blocks, set from the export cache, insert into the session.
    async fn build_now(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        mode: CacheMode,
        progress: Option<Arc<BuildProgress>>,
    ) -> SetResult {
        // One build at a time (the worker serializes the exports anyway).
        let _build = self.code_build.lock().await;
        if let Some(p) = &progress {
            p.set_phase("checking the project hash");
        }
        // Writes counted before the hash: a write after this point voids the check (Core::write_epoch).
        let epoch = self.write_epoch();
        let mut hash = rpc_call::<rpc::ProjectHash>(w, &EmptyParams {}).await?.hash;
        if mode != CacheMode::Refresh
            && let Some(s) = self.code_state().by_hash(plc, &hash)
        {
            s.mark_checked(epoch);
            let warnings = partial_warning(&s).into_iter().collect();
            return Ok((s, warnings));
        }
        // Inconsistent (not compiled) blocks cannot be exported by TIA: compile them first when the
        // session may write (on the working copy), else they are listed as skipped.
        if let Some(p) = &progress {
            p.set_phase("listing blocks");
        }
        let prepared = self.compile_inconsistent(w, plc).await?;
        if !prepared.0.is_empty() {
            hash = rpc_call::<rpc::ProjectHash>(w, &EmptyParams {}).await?.hash;
        }
        let force = mode == CacheMode::Refresh;
        let set = self.build_set(w, plc, &hash, prepared, force, progress).await?;
        set.mark_checked(epoch);
        let mut warnings: Vec<Warning> = partial_warning(&set).into_iter().collect();
        if !set.compiled.is_empty() {
            warnings.push(Warning {
                code: "BLOCKS_COMPILED_FOR_EXPORT".into(),
                message: format!(
                    "{} inconsistent block(s) were compiled before the export (in the open project; edit strategy \
                     copy: on the working copy; TIA cannot \
                     export a block that is not compiled): {}",
                    set.compiled.len(),
                    set.compiled.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                ),
            });
        }
        let gone = self.code_state().insert(set.clone());
        for d in gone {
            let _ = std::fs::remove_dir_all(d);
        }
        // Folders of sets that are no longer cached (e.g. left by an interrupted build).
        let keep = self.code_state().set_dirs();
        sweep_sets(&self.code_root(), &keep);
        Ok((set, warnings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweeps_only_unreferenced_sets_and_old_sessions() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("sessions/s1/code");
        for n in ["set-1-a", "set-2-b", "tmp"] {
            std::fs::create_dir_all(root.join(n)).unwrap();
        }
        assert_eq!(sweep_sets(&root, &[root.join("set-2-b")]), 1);
        assert!(!root.join("set-1-a").exists() && root.join("set-2-b").exists() && root.join("tmp").exists());
        std::fs::create_dir_all(d.path().join("sessions/s0/code/set-9")).unwrap();
        // Not old enough: kept; own session never touched.
        assert_eq!(
            sweep_other_sessions(&d.path().join("sessions"), &root, ORPHAN_AGE),
            0
        );
        assert_eq!(
            sweep_other_sessions(&d.path().join("sessions"), &root, Duration::ZERO),
            1
        );
        assert!(root.exists());
    }

    #[test]
    fn wait_and_marker() {
        assert!(export_wait() >= Duration::from_secs(1));
        let e = ToolError::new(ErrorCode::Timeout, format!("{IN_PROGRESS}: x"));
        assert!(is_in_progress(&e));
        assert!(!is_in_progress(&ToolError::new(ErrorCode::Timeout, "other")));
        let out = in_progress_output("PLC_1", Some(json!({"exported": 3})), Duration::from_secs(240));
        assert_eq!(out.data["status"], "export_in_progress");
        assert_eq!(out.warnings[0].code, IN_PROGRESS);
    }
}
