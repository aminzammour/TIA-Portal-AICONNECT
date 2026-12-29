//! Stable error codes (`docs/worker-protocol.md` §2, SPEC §5.1).

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Stable error code carried in `data.tia_code` (worker protocol) and `error.code` (MCP envelope).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    NotConnected,
    NoProjectOpen,
    NotFound,
    AlreadyExists,
    UnsupportedOnVersion,
    UnsupportedByApi,
    PermissionMode,
    ConfirmationRequired,
    PlanStale,
    CompileFailed,
    ImportFailed,
    ValidationFailed,
    OpennessException,
    AwaitingUserApproval,
    TiaDialogBlocked,
    Timeout,
    Internal,
    /// The target asks for a PLC password and none was entered (no `interactive_password`, or no desktop for the
    /// dialog). ADR-0023.
    PasswordRequired,
    /// The person at the PC cancelled the tia-mcp password dialog, or it timed out. ADR-0023.
    PasswordCancelled,
    /// The project is connected online to the PLC in TIA Portal and the operation is not available in online
    /// mode (block export: "This function is not supported in online mode."). Not a degraded session: go
    /// offline, then retry the same call. ADR-0026.
    PlcOnline,
}

impl ErrorCode {
    /// Every code, in documentation order.
    pub const ALL: [ErrorCode; 20] = [
        ErrorCode::NotConnected,
        ErrorCode::NoProjectOpen,
        ErrorCode::NotFound,
        ErrorCode::AlreadyExists,
        ErrorCode::UnsupportedOnVersion,
        ErrorCode::UnsupportedByApi,
        ErrorCode::PermissionMode,
        ErrorCode::ConfirmationRequired,
        ErrorCode::PlanStale,
        ErrorCode::CompileFailed,
        ErrorCode::ImportFailed,
        ErrorCode::ValidationFailed,
        ErrorCode::OpennessException,
        ErrorCode::AwaitingUserApproval,
        ErrorCode::TiaDialogBlocked,
        ErrorCode::Timeout,
        ErrorCode::Internal,
        ErrorCode::PasswordRequired,
        ErrorCode::PasswordCancelled,
        ErrorCode::PlcOnline,
    ];

    /// The stable wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::NotConnected => "NOT_CONNECTED",
            ErrorCode::NoProjectOpen => "NO_PROJECT_OPEN",
            ErrorCode::NotFound => "NOT_FOUND",
            ErrorCode::AlreadyExists => "ALREADY_EXISTS",
            ErrorCode::UnsupportedOnVersion => "UNSUPPORTED_ON_VERSION",
            ErrorCode::UnsupportedByApi => "UNSUPPORTED_BY_API",
            ErrorCode::PermissionMode => "PERMISSION_MODE",
            ErrorCode::ConfirmationRequired => "CONFIRMATION_REQUIRED",
            ErrorCode::PlanStale => "PLAN_STALE",
            ErrorCode::CompileFailed => "COMPILE_FAILED",
            ErrorCode::ImportFailed => "IMPORT_FAILED",
            ErrorCode::ValidationFailed => "VALIDATION_FAILED",
            ErrorCode::OpennessException => "OPENNESS_EXCEPTION",
            ErrorCode::AwaitingUserApproval => "AWAITING_USER_APPROVAL",
            ErrorCode::TiaDialogBlocked => "TIA_DIALOG_BLOCKED",
            ErrorCode::Timeout => "TIMEOUT",
            ErrorCode::Internal => "INTERNAL",
            ErrorCode::PasswordRequired => "PASSWORD_REQUIRED",
            ErrorCode::PasswordCancelled => "PASSWORD_CANCELLED",
            ErrorCode::PlcOnline => "PLC_ONLINE",
        }
    }

    /// Whether a caller may reasonably retry the same call later without changing it.
    pub const fn retryable_default(self) -> bool {
        matches!(
            self,
            ErrorCode::Timeout
                | ErrorCode::AwaitingUserApproval
                | ErrorCode::TiaDialogBlocked
                | ErrorCode::NotConnected
                | ErrorCode::PlcOnline
        )
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when a string is not one of the stable codes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown error code `{0}`")]
pub struct UnknownErrorCode(pub String);

impl FromStr for ErrorCode {
    type Err = UnknownErrorCode;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        ErrorCode::ALL
            .into_iter()
            .find(|c| c.as_str() == s)
            .ok_or_else(|| UnknownErrorCode(s.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verbatim from docs/worker-protocol.md §2 "ErrorCode (stable strings)".
    const DOC_LIST: &str = "NOT_CONNECTED, NO_PROJECT_OPEN, NOT_FOUND, ALREADY_EXISTS, UNSUPPORTED_ON_VERSION, \
        UNSUPPORTED_BY_API, PERMISSION_MODE, CONFIRMATION_REQUIRED, PLAN_STALE, COMPILE_FAILED, IMPORT_FAILED, \
        VALIDATION_FAILED, OPENNESS_EXCEPTION, AWAITING_USER_APPROVAL, TIA_DIALOG_BLOCKED, TIMEOUT, INTERNAL, PASSWORD_REQUIRED, PASSWORD_CANCELLED, \
        PLC_ONLINE";

    #[test]
    fn all_20_codes_match_doc_strings() {
        let doc: Vec<&str> = DOC_LIST.split(',').map(str::trim).collect();
        assert_eq!(doc.len(), 20);
        let ours: Vec<&str> = ErrorCode::ALL.iter().map(|c| c.as_str()).collect();
        assert_eq!(ours, doc);
        for code in ErrorCode::ALL {
            let json = serde_json::to_string(&code).unwrap();
            assert_eq!(json, format!("\"{}\"", code.as_str()));
            assert_eq!(serde_json::from_str::<ErrorCode>(&json).unwrap(), code);
            assert_eq!(code.to_string(), code.as_str());
            assert_eq!(code.as_str().parse::<ErrorCode>().unwrap(), code);
        }
    }

    #[test]
    fn retryable_set() {
        let retryable: Vec<&str> = ErrorCode::ALL
            .iter()
            .filter(|c| c.retryable_default())
            .map(|c| c.as_str())
            .collect();
        assert_eq!(
            retryable,
            [
                "NOT_CONNECTED",
                "AWAITING_USER_APPROVAL",
                "TIA_DIALOG_BLOCKED",
                "TIMEOUT",
                "PLC_ONLINE"
            ]
        );
    }

    #[test]
    fn unknown_code_rejected() {
        assert!("not_found".parse::<ErrorCode>().is_err());
        assert!(serde_json::from_str::<ErrorCode>("\"BOOM\"").is_err());
    }
}
