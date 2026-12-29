//! Worker backends of the LAD loop: a real worker process driven through `tia-supervisor`, or the
//! in-process fake (`tia-fake-worker`), which only echoes SD documents (plumbing check, never
//! evidence about TIA).

use std::path::Path;

use serde_json::{Value, json};
use tia_fake_worker::{Action, FaultConfig, Worker};
use tia_protocol::{Outcome, PROTOCOL_VERSION, Request};
use tia_supervisor::{CallError, ProcessWorker, SupervisorConfig, WorkerCommand, WorkerConnection};

/// Identity of the worker a run talked to (from `worker.hello`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct WorkerInfo {
    pub worker: String,
    pub worker_version: String,
    pub tia_version: String,
    pub tia_build: Option<String>,
    /// The in-process fake: results prove the loop's plumbing only.
    pub fake: bool,
}

/// One synchronous request/response channel to a worker.
pub trait LadWorker {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError>;
    fn info(&self) -> &WorkerInfo;
    /// Ask the worker to exit (best effort).
    fn shutdown(&mut self);
}

/// The fake worker, in process (no binary needed; same model as `tia-fake-worker.exe`).
pub struct FakeBackend {
    worker: Worker,
    next_id: u64,
    info: WorkerInfo,
}

impl FakeBackend {
    /// Handshake + `session.configure` with `export_dir`.
    pub fn new(export_dir: &Path) -> Result<Self, CallError> {
        let mut b = Self {
            worker: Worker::new(FaultConfig::default()),
            next_id: 1,
            info: WorkerInfo {
                worker: String::new(),
                worker_version: String::new(),
                tia_version: String::new(),
                tia_build: None,
                fake: true,
            },
        };
        let hello = b.call(
            "worker.hello",
            json!({"protocol_version": PROTOCOL_VERSION, "client": "tia-verify/lad-loop"}),
        )?;
        b.info = info_from_hello(&hello, true);
        b.call("session.configure", json!({"export_dir": export_dir}))?;
        Ok(b)
    }
}

fn info_from_hello(v: &Value, fake: bool) -> WorkerInfo {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_owned();
    WorkerInfo {
        worker: s("worker"),
        worker_version: s("worker_version"),
        tia_version: s("tia_version"),
        tia_build: v["tia_build"].as_str().map(str::to_owned),
        fake,
    }
}

impl LadWorker for FakeBackend {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError> {
        let id = self.next_id;
        self.next_id += 1;
        let req = Request::new(id, method, &params).map_err(|e| CallError::internal(e.to_string()))?;
        match self.worker.handle(&req) {
            Action::Reply(r) | Action::Exit(r) => match r.outcome {
                Outcome::Result(v) => Ok(v),
                Outcome::Error(e) => Err(CallError::from(e)),
            },
            Action::Hang => Err(CallError::timeout(format!("fake worker hangs on `{method}`"))),
        }
    }

    fn info(&self) -> &WorkerInfo {
        &self.info
    }

    fn shutdown(&mut self) {
        let _ = self.call("worker.shutdown", json!({}));
    }
}

/// A real worker executable (e.g. `%LOCALAPPDATA%\tia-mcp\workers\V21\Worker.V21.exe`), supervised
/// by `tia-supervisor` with the protocol's per-class timeouts.
pub struct ProcessBackend {
    rt: tokio::runtime::Runtime,
    worker: ProcessWorker,
    info: WorkerInfo,
}

impl ProcessBackend {
    /// Spawns the worker (handshake + `session.configure {export_dir}` done by the supervisor).
    pub fn spawn(exe: &Path, export_dir: &Path) -> Result<Self, CallError> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| CallError::internal(format!("tokio runtime: {e}")))?;
        let mut config = SupervisorConfig::new(export_dir);
        config.client_name = concat!("tia-verify-lad-loop/", env!("CARGO_PKG_VERSION")).to_owned();
        let worker = rt.block_on(ProcessWorker::spawn(WorkerCommand::new(exe), config))?;
        let hello = worker
            .hello()
            .map(|h| serde_json::to_value(h).unwrap_or(Value::Null))
            .unwrap_or(Value::Null);
        Ok(Self {
            info: info_from_hello(&hello, false),
            rt,
            worker,
        })
    }
}

impl LadWorker for ProcessBackend {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError> {
        self.rt.block_on(self.worker.call(method, params))
    }

    fn info(&self) -> &WorkerInfo {
        &self.info
    }

    fn shutdown(&mut self) {
        self.rt.block_on(self.worker.shutdown());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_backend_handshakes_and_maps_errors() {
        let d = tempfile::tempdir().unwrap();
        let mut f = FakeBackend::new(d.path()).unwrap();
        assert!(f.info().fake);
        assert_eq!(f.info().worker, "tia-fake-worker");
        let e = f
            .call("session.open_project", json!({"path": "C:\\nope.ap21"}))
            .unwrap_err();
        assert_eq!(e.code.as_str(), "NOT_CONNECTED");
        f.shutdown();
    }
}
