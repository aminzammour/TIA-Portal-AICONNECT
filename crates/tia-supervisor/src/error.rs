//! Error returned by every worker call.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tia_protocol::{ErrorCode, RpcError};

/// Hint for a dead worker: how the MCP client gets a fresh one (`tia_session(action=status)`
/// replaces a degraded or dead worker; `docs/worker-protocol.md` §7).
pub const RESTART_HINT: &str = "call tia_session(action=status) to restart the worker";
/// Hint for a degraded worker (a call ran past the long watchdog; ADR-0019).
pub const DEGRADED_HINT: &str = "a TIA Portal call has been running past the watchdog; the worker becomes ready \
     by itself if it ends (tia_session(action=status) shows the state). To give up on it, call \
     tia_session(action=status, restart=true, confirm=true): this replaces the worker and closes a TIA Portal \
     the server launched (unsaved changes are lost)";
/// Hint of a supervisor soft timeout: the call goes on in TIA Portal (ADR-0019).
pub const SOFT_TIMEOUT_HINT: &str = "TIA Portal is still working on it (an Openness call cannot be cancelled); \
     no restart is needed: wait a little and retry - the worker becomes ready by itself when the call ends \
     (tia_session(action=status) shows the state)";
/// Hint of a call refused because an earlier call is still running in TIA Portal (ADR-0019).
pub const BUSY_HINT: &str = "wait until the running call ends, then retry (tia_session(action=status) shows \
     the worker state); do not restart the worker: that would close a TIA Portal the server launched";
/// Hint when a request could not be written to the worker.
pub const EXITED_HINT: &str =
    "the worker may have exited; call tia_session(action=status) to restart the worker";

/// A failed worker call, already mapped to the stable error codes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct CallError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: Option<String>,
    pub retryable: bool,
    pub details: Option<Value>,
}

impl CallError {
    /// Error with the default retryability of `code` and no hint or details.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        CallError {
            code,
            message: message.into(),
            hint: None,
            retryable: code.retryable_default(),
            details: None,
        }
    }

    /// `INTERNAL` error (transport failures, protocol violations).
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    /// `TIMEOUT` error raised by the supervisor (the session is degraded); carries [`DEGRADED_HINT`].
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Timeout, message).with_hint(DEGRADED_HINT)
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }
}

impl From<RpcError> for CallError {
    /// Domain errors keep their `tia_code`; standard JSON-RPC errors use the code carried in
    /// `data` (or `INTERNAL` / `VALIDATION_FAILED` when `data` is missing).
    fn from(e: RpcError) -> Self {
        let code = e.tia_code();
        match e.data {
            Some(d) => CallError {
                code,
                message: e.message,
                hint: d.hint,
                retryable: d.retryable,
                details: d.details,
            },
            None => CallError::new(code, e.message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn domain_error_maps_tia_code() {
        let e = RpcError::domain(ErrorCode::NotFound, "missing", Some("check".into()))
            .with_details(json!({"incident_id":"i1"}));
        let c = CallError::from(e);
        assert_eq!(c.code, ErrorCode::NotFound);
        assert_eq!(c.message, "missing");
        assert_eq!(c.hint.as_deref(), Some("check"));
        assert!(!c.retryable);
        assert_eq!(c.details, Some(json!({"incident_id":"i1"})));
    }

    #[test]
    fn standard_errors_map() {
        let c = CallError::from(RpcError::method_not_found("x.y"));
        assert_eq!(c.code, ErrorCode::Internal);
        let c = CallError::from(RpcError::invalid_params("bad"));
        assert_eq!(c.code, ErrorCode::ValidationFailed);
        let bare = RpcError {
            code: -32603,
            message: "boom".into(),
            data: None,
        };
        let c = CallError::from(bare);
        assert_eq!(c.code, ErrorCode::Internal);
        assert!(!c.retryable);
        assert_eq!(c.to_string(), "INTERNAL: boom");
    }
}
