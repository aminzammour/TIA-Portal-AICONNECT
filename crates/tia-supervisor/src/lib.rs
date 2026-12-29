//! tia-supervisor — owns worker child processes and talks line-delimited JSON-RPC 2.0 to them
//! (`docs/worker-protocol.md` §1–§3, §7; `docs/mcp-design.md`).
//!
//! * [`WorkerConnection`] is the object-safe interface the MCP layer uses (in-process doubles
//!   implement it in tests); [`WorkerConnectionExt::call_typed`] adds typed calls.
//! * [`ProcessWorker`] spawns and supervises one worker process: handshake, serialized requests,
//!   per-class timeouts, `$/cancel`, `degraded` / `dead` states, recover and shutdown.
//!   While a request is in flight it probes the TIA Portal windows (`$/probe_ui`) to report an
//!   Openness approval prompt or a modal dialog instead of a bare timeout (AC-021, `uiwatch.rs`).
//! * [`WorkerRegistry`] picks the worker command for a requested TIA version.
//! * [`spawn`]: every child process of the workspace starts without a console window.

mod config;
mod connection;
mod error;
mod lineio;
mod process;
mod registry;
pub mod spawn;
mod uiwatch;

pub use config::{
    DEFAULT_SHUTDOWN_GRACE, DEFAULT_UI_PROBE_INTERVAL, SupervisorConfig, TimeoutConfig, WorkerCommand,
};
pub use connection::{BoxFuture, SessionHealth, WorkerConnection, WorkerConnectionExt};
pub use error::{BUSY_HINT, CallError, DEGRADED_HINT, EXITED_HINT, RESTART_HINT, SOFT_TIMEOUT_HINT};
pub use process::{ProcessWorker, ShutdownOutcome};
pub use registry::{TiaVersion, WorkerRegistry};
pub use tia_protocol::jsonrpc::ProgressParams;
pub use uiwatch::{APPROVAL_HINT, Blocker, DIALOG_HINT, classify as classify_ui_probe, is_connecting};
