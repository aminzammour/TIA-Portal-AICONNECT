//! MCP tool-result envelope (`docs/mcp-design.md` "Envelope", SPEC §5.1).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error_code::ErrorCode;
use crate::jsonrpc::RpcError;

/// Diagnostic / message severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

/// Error part of a failed envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnvelopeError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incident_id: Option<String>,
    /// Small structured facts an agent can act on without a further call (e.g. `allowed_roots` of a
    /// refused path, `suggestions` of a `NOT_FOUND`, `running` of a `NOT_CONNECTED`); bounded by the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl EnvelopeError {
    /// Error with the default retryability of `code`.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        EnvelopeError {
            code,
            message: message.into(),
            hint: None,
            retryable: code.retryable_default(),
            incident_id: None,
            details: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_incident(mut self, incident_id: impl Into<String>) -> Self {
        self.incident_id = Some(incident_id.into());
        self
    }
}

impl From<&RpcError> for EnvelopeError {
    fn from(e: &RpcError) -> Self {
        let code = e.tia_code();
        EnvelopeError {
            code,
            message: e.message.clone(),
            hint: e.data.as_ref().and_then(|d| d.hint.clone()),
            retryable: e.data.as_ref().map_or(code.retryable_default(), |d| d.retryable),
            incident_id: e.incident_id().map(str::to_owned),
            details: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Warning {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Diagnostic {
    pub severity: Severity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Meta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tia_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub elapsed_ms: u64,
    #[serde(default)]
    pub truncated: bool,
}

/// Uniform tool response. On success `error` is absent; on failure `data` is absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Envelope {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<EnvelopeError>,
    #[serde(default)]
    pub warnings: Vec<Warning>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
    #[serde(default)]
    pub next_hints: Vec<String>,
    #[serde(default)]
    pub meta: Meta,
}

impl Envelope {
    pub fn success(data: Value) -> Self {
        Envelope {
            ok: true,
            data: Some(data),
            error: None,
            warnings: Vec::new(),
            diagnostics: Vec::new(),
            next_hints: Vec::new(),
            meta: Meta::default(),
        }
    }

    pub fn failure(error: EnvelopeError) -> Self {
        Envelope {
            ok: false,
            data: None,
            error: Some(error),
            warnings: Vec::new(),
            diagnostics: Vec::new(),
            next_hints: Vec::new(),
            meta: Meta::default(),
        }
    }

    pub fn with_meta(mut self, meta: Meta) -> Self {
        self.meta = meta;
        self
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.next_hints.push(hint.into());
        self
    }

    pub fn with_warning(mut self, code: impl Into<String>, message: impl Into<String>) -> Self {
        self.warnings.push(Warning {
            code: code.into(),
            message: message.into(),
        });
        self
    }

    pub fn with_diagnostic(mut self, d: Diagnostic) -> Self {
        self.diagnostics.push(d);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsonrpc::RpcError;
    use serde_json::json;

    #[test]
    fn success_has_no_error_key() {
        let e = Envelope::success(json!({"x":1})).with_meta(Meta {
            tia_version: Some("V21".into()),
            session_id: Some("s-1".into()),
            elapsed_ms: 3,
            truncated: false,
        });
        let v = serde_json::to_value(&e).unwrap();
        assert!(v.get("error").is_none());
        assert_eq!(
            v,
            json!({"ok":true,"data":{"x":1},"warnings":[],"diagnostics":[],"next_hints":[],
                   "meta":{"tia_version":"V21","session_id":"s-1","elapsed_ms":3,"truncated":false}})
        );
        assert_eq!(serde_json::from_value::<Envelope>(v).unwrap(), e);
    }

    #[test]
    fn failure_has_no_data_key() {
        let e = Envelope::failure(
            EnvelopeError::new(ErrorCode::PermissionMode, "readonly").with_hint("restart with --mode edit"),
        );
        let v = serde_json::to_value(&e).unwrap();
        assert!(v.get("data").is_none());
        assert_eq!(v["ok"], false);
        assert_eq!(
            v["error"],
            json!({"code":"PERMISSION_MODE","message":"readonly","hint":"restart with --mode edit","retryable":false})
        );
        assert_eq!(serde_json::from_value::<Envelope>(v).unwrap(), e);
    }

    #[test]
    fn diagnostics_and_warnings_shape() {
        let e = Envelope::success(json!({}))
            .with_warning("W1", "careful")
            .with_hint("call tia_blocks(action=compile) to verify")
            .with_diagnostic(Diagnostic {
                severity: Severity::Error,
                path: Some("Plc_1/Program blocks/FB_Motor".into()),
                line: Some(12),
                code: None,
                message: "bad".into(),
            });
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["warnings"], json!([{"code":"W1","message":"careful"}]));
        assert_eq!(
            v["diagnostics"],
            json!([{"severity":"error","path":"Plc_1/Program blocks/FB_Motor","line":12,"message":"bad"}])
        );
        assert_eq!(serde_json::from_value::<Envelope>(v).unwrap(), e);
    }

    #[test]
    fn from_rpc_error() {
        let rpc = RpcError::domain(ErrorCode::Timeout, "slow", Some("recover".into()))
            .with_details(json!({"incident_id":"inc-9"}));
        let e = EnvelopeError::from(&rpc);
        assert_eq!(e.code, ErrorCode::Timeout);
        assert!(e.retryable);
        assert_eq!(e.hint.as_deref(), Some("recover"));
        assert_eq!(e.incident_id.as_deref(), Some("inc-9"));
    }
}
