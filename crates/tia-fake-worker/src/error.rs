//! Domain errors of the fake worker, mapped onto `data.tia_code` of a JSON-RPC `-32000` error.

use std::fmt;

use serde_json::{Value, json};
use tia_protocol::{ErrorCode, RpcError};

/// A domain error (JSON-RPC `-32000`) with its stable code.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct FakeError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: Option<String>,
    pub details: Option<Value>,
}

impl FakeError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        FakeError {
            code,
            message: message.into(),
            hint: None,
            details: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// `NOT_FOUND` with the missing path in `details.path`.
    pub fn not_found(path: impl fmt::Display) -> Self {
        let path = path.to_string();
        FakeError::new(ErrorCode::NotFound, format!("object `{path}` not found"))
            .with_details(json!({ "path": path }))
    }

    pub fn validation(message: impl Into<String>) -> Self {
        FakeError::new(ErrorCode::ValidationFailed, message)
    }

    /// The wrong kind of object was addressed.
    pub fn wrong_kind(path: impl fmt::Display, expected: &str, actual: &str) -> Self {
        let path = path.to_string();
        FakeError::validation(format!("`{path}` is a {actual}, expected {expected}"))
            .with_details(json!({ "path": path, "expected": expected, "actual": actual }))
    }

    pub fn into_rpc(self) -> RpcError {
        let rpc = RpcError::domain(self.code, self.message, self.hint);
        match self.details {
            Some(d) => rpc.with_details(d),
            None => rpc,
        }
    }
}

pub type FakeResult<T> = Result<T, FakeError>;
