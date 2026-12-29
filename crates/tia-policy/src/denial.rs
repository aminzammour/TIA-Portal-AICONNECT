//! A refused call: stable error code + message + actionable hint (maps onto the envelope error).

use std::fmt;

use serde::{Deserialize, Serialize};
use tia_protocol::ErrorCode;

/// Why the policy refused a call. `code` is one of `PERMISSION_MODE`, `CONFIRMATION_REQUIRED`
/// or `VALIDATION_FAILED`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Denial {
    pub code: ErrorCode,
    pub message: String,
    pub hint: String,
}

impl Denial {
    pub fn new(code: ErrorCode, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Denial {
            code,
            message: message.into(),
            hint: hint.into(),
        }
    }
}

impl fmt::Display for Denial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Denial {}
