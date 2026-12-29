//! The object-safe worker interface used by the MCP layer.

use std::future::Future;
use std::pin::Pin;

use serde::Serialize;
use serde_json::Value;
use tia_protocol::{ErrorCode, HelloResult, RpcMethod};

use crate::error::CallError;

/// Boxed, `Send` future returned by [`WorkerConnection`] methods (keeps the trait object-safe).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Health of a worker session (`docs/worker-protocol.md` §7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionHealth {
    /// Spawned, handshake not finished.
    Starting,
    Ready,
    /// A request passed its timeout (soft timeout, ADR-0019) but is still running in TIA Portal:
    /// Openness calls cannot be cancelled, so the supervisor keeps waiting for its answer in the
    /// background and goes back to `Ready` when it arrives. Further calls wait for it (up to their
    /// own timeout), then fail with a retryable `TIMEOUT`; the worker is not restarted.
    Busy {
        /// The method still running.
        method: String,
        reason: String,
    },
    /// A request ran past the long watchdog (or a Long-class request timed out). It may still
    /// answer (then the state returns to `Ready`); until then every call fails fast with
    /// `TIMEOUT`. Only an explicit restart replaces the worker.
    Degraded {
        reason: String,
    },
    /// The worker process is gone.
    Dead {
        reason: String,
    },
}

impl SessionHealth {
    pub fn is_ready(&self) -> bool {
        matches!(self, SessionHealth::Ready)
    }

    /// A call is still running in TIA Portal past its timeout (`Busy`) or past the watchdog
    /// (`Degraded`): the worker process is alive and may become ready by itself.
    pub fn is_busy(&self) -> bool {
        matches!(self, SessionHealth::Busy { .. } | SessionHealth::Degraded { .. })
    }

    /// The error a call fails fast with in this state, if any. `Busy` has none: a call waits for
    /// the running one (up to its own timeout) instead.
    pub fn fast_fail_error(&self) -> Option<CallError> {
        match self {
            SessionHealth::Starting | SessionHealth::Ready | SessionHealth::Busy { .. } => None,
            SessionHealth::Degraded { reason } => Some(
                CallError::new(ErrorCode::Timeout, format!("worker is degraded ({reason})"))
                    .with_hint(crate::error::DEGRADED_HINT),
            ),
            SessionHealth::Dead { reason } => Some(
                CallError::internal(format!("worker is not running ({reason})"))
                    .with_hint(crate::error::RESTART_HINT)
                    .with_retryable(false),
            ),
        }
    }
}

/// A connection to one worker. Implemented by [`crate::ProcessWorker`] and by test doubles.
pub trait WorkerConnection: Send + Sync {
    /// Send one request and wait for its result.
    fn call<'a>(&'a self, method: &'a str, params: Value) -> BoxFuture<'a, Result<Value, CallError>>;

    fn state(&self) -> SessionHealth;

    /// Result of the `worker.hello` handshake, once it succeeded.
    fn hello(&self) -> Option<&HelloResult>;

    /// Ask the worker to exit; kill it if it does not.
    fn shutdown(&self) -> BoxFuture<'_, ()>;

    /// Server stop (ADR-0027): like [`WorkerConnection::shutdown`], but a TIA Portal the worker
    /// launched WITH user interface is left running (`closed: "kept_open"`; amendment 2026-12-10), and
    /// with an older worker one whose project has unsaved changes, as far as the worker supports it. Returns the worker's answer (`None`: no answer, e.g. it had already
    /// exited or was killed after the grace period). Default: plain shutdown, no answer.
    fn shutdown_keep_unsaved(&self) -> BoxFuture<'_, Option<tia_protocol::DisconnectResult>> {
        Box::pin(async move {
            self.shutdown().await;
            None
        })
    }

    /// OS process id of the worker, if it is a process (status file, force stop of ADR-0027).
    fn pid(&self) -> Option<u32> {
        None
    }
}

/// Typed calls on any [`WorkerConnection`] (including `dyn WorkerConnection`).
pub trait WorkerConnectionExt: WorkerConnection {
    /// Call `M` with typed params and decode its typed result.
    fn call_typed<M: RpcMethod>(
        &self,
        params: &M::Params,
    ) -> impl Future<Output = Result<M::Result, CallError>> + Send + '_ {
        let encoded = serde_json::to_value(params);
        async move {
            let params = encoded.map_err(|e| {
                CallError::new(
                    ErrorCode::ValidationFailed,
                    format!("params of `{}` could not be encoded: {e}", M::NAME),
                )
            })?;
            let value = self.call(M::NAME, params).await?;
            serde_json::from_value(value).map_err(|e| {
                CallError::internal(format!(
                    "worker returned a malformed result for `{}`: {e}",
                    M::NAME
                ))
            })
        }
    }
}

impl<T: WorkerConnection + ?Sized> WorkerConnectionExt for T {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tia_protocol::methods::rpc;
    use tia_protocol::{EmptyParams, PROTOCOL_VERSION};

    /// In-process double answering `session.status` with a fixed value.
    struct Double;

    impl WorkerConnection for Double {
        fn call<'a>(&'a self, method: &'a str, _params: Value) -> BoxFuture<'a, Result<Value, CallError>> {
            Box::pin(async move {
                match method {
                    "session.status" => Ok(json!({"connected": false, "mode": "none"})),
                    "project.hash" => Ok(json!({"nope": 1})),
                    _ => Err(CallError::internal("unknown")),
                }
            })
        }
        fn state(&self) -> SessionHealth {
            SessionHealth::Ready
        }
        fn hello(&self) -> Option<&HelloResult> {
            None
        }
        fn shutdown(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    #[tokio::test]
    async fn call_typed_works_through_dyn() {
        let w: Box<dyn WorkerConnection> = Box::new(Double);
        let status = w
            .call_typed::<rpc::SessionStatusMethod>(&EmptyParams {})
            .await
            .unwrap();
        assert!(!status.connected);
        let err = w
            .call_typed::<rpc::ProjectHash>(&EmptyParams {})
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Internal);
        assert!(err.message.contains("malformed result"), "{}", err.message);
        assert_eq!(PROTOCOL_VERSION, 1);
    }

    #[test]
    fn fast_fail_errors() {
        assert!(SessionHealth::Ready.fast_fail_error().is_none());
        let e = SessionHealth::Degraded {
            reason: "timeout in x".into(),
        }
        .fast_fail_error()
        .unwrap();
        assert_eq!(e.code, ErrorCode::Timeout);
        assert_eq!(e.hint.as_deref(), Some(crate::error::DEGRADED_HINT));
        assert!(crate::error::DEGRADED_HINT.contains("restart=true"));
        let busy = SessionHealth::Busy {
            method: "blocks.list".into(),
            reason: "r".into(),
        };
        assert!(
            busy.fast_fail_error().is_none(),
            "busy calls wait, they do not fail fast"
        );
        assert!(busy.is_busy());
        assert!(!SessionHealth::Ready.is_busy());
        assert_eq!(
            serde_json::to_value(&busy).unwrap(),
            json!({"state":"busy","method":"blocks.list","reason":"r"})
        );
        let e = SessionHealth::Dead {
            reason: "gone".into(),
        }
        .fast_fail_error()
        .unwrap();
        assert_eq!(e.code, ErrorCode::Internal);
        assert_eq!(
            serde_json::to_value(SessionHealth::Degraded { reason: "r".into() }).unwrap(),
            json!({"state":"degraded","reason":"r"})
        );
    }
}
