//! Tool outcomes → uniform envelope → `CallToolResult`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rmcp::model::CallToolResult;
use serde_json::Value;
use tia_policy::Denial;
use tia_protocol::{Diagnostic, Envelope, EnvelopeError, ErrorCode, Warning};
use tia_supervisor::CallError;

/// Bound on the serialized `data` of one response; larger data becomes an export.
pub const MAX_DATA_BYTES: usize = 64 * 1024;
/// Bound on the serialized `error.details` of one failed response.
pub const MAX_DETAILS_BYTES: usize = 8 * 1024;

/// A failed call, before it becomes an envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: Option<String>,
    pub retryable: bool,
    pub incident_id: Option<String>,
    /// Snapshot taken before the failed write (audit only; not part of the envelope).
    pub snapshot_id: Option<String>,
    /// Diagnostics of the failure (e.g. compile messages of a rolled-back write); envelope `diagnostics`.
    pub diagnostics: Option<Box<Vec<Diagnostic>>>,
    /// Envelope `error.details` (dropped when larger than [`MAX_DETAILS_BYTES`]).
    pub details: Option<Box<Value>>,
}

impl ToolError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ToolError {
            code,
            message: message.into(),
            hint: None,
            retryable: code.retryable_default(),
            incident_id: None,
            snapshot_id: None,
            diagnostics: None,
            details: None,
        }
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ValidationFailed, message)
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Set one key of `error.details` (an object), keeping the others.
    pub fn with_detail(mut self, key: &str, value: Value) -> Self {
        let d = self
            .details
            .get_or_insert_with(|| Box::new(Value::Object(serde_json::Map::new())));
        if !d.is_object() {
            **d = Value::Object(serde_json::Map::new());
        }
        if let Value::Object(m) = &mut **d {
            m.insert(key.to_owned(), value);
        }
        self
    }

    /// The value of one key of `error.details`.
    pub fn detail(&self, key: &str) -> Option<&Value> {
        self.details.as_ref().and_then(|d| d.get(key))
    }

    /// `INTERNAL` with a fresh incident id; `detail` goes to the stderr log only.
    pub fn internal(context: &str, detail: &dyn std::fmt::Display) -> Self {
        let incident = new_incident_id();
        tracing::error!(incident_id = %incident, "{context}: {detail}");
        ToolError {
            code: ErrorCode::Internal,
            message: format!("internal error ({context})"),
            hint: Some(format!("see the server log (stderr) for incident {incident}")),
            retryable: false,
            incident_id: Some(incident),
            snapshot_id: None,
            diagnostics: None,
            details: None,
        }
    }

    pub fn into_envelope_error(self) -> EnvelopeError {
        EnvelopeError {
            code: self.code,
            message: self.message,
            hint: self.hint,
            retryable: self.retryable,
            incident_id: self.incident_id,
            // Bounded: oversized details are dropped (message and hint still say what happened).
            details: self
                .details
                .map(|d| *d)
                .filter(|d| serde_json::to_vec(d).is_ok_and(|b| b.len() <= MAX_DETAILS_BYTES)),
        }
    }
}

impl From<CallError> for ToolError {
    fn from(e: CallError) -> Self {
        let incident_id = e
            .details
            .as_ref()
            .and_then(|d| d.get("incident_id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        // Supervisor timeouts already carry the `tia_session(action=status)` restart hint
        // (tia_supervisor::DEGRADED_HINT); a TIMEOUT reported by the worker itself keeps its own.
        // Field report 2026-12-14: an import failure said only "Error when calling method 'Import'";
        // TIA's reason was in `details.messages` only.
        let mut message = strip_trace(&e.message);
        if e.code == ErrorCode::ImportFailed
            && let Some(reason) = import_reason(e.details.as_ref(), &message)
        {
            message = format!("{message}: {reason}");
        }
        ToolError {
            code: e.code,
            message,
            hint: e.hint,
            retryable: e.retryable,
            incident_id,
            snapshot_id: None,
            diagnostics: None,
            details: None,
        }
    }
}

impl From<Denial> for ToolError {
    fn from(d: Denial) -> Self {
        ToolError::new(d.code, d.message).with_hint(d.hint)
    }
}

/// Keep only the first line of a message; drop anything that looks like a stack trace.
fn strip_trace(msg: &str) -> String {
    let first = msg.lines().next().unwrap_or("").trim();
    let cut = first
        .find("   at ")
        .or_else(|| first.find("stack backtrace"))
        .unwrap_or(first.len());
    let mut s: String = first[..cut].chars().take(2000).collect();
    if s.is_empty() {
        s = "error".to_owned();
    }
    s
}

/// Characters of TIA's import reason added to an error message.
const MAX_IMPORT_REASON_CHARS: usize = 600;

/// The lines of `details.messages` of a failed import that say why: not TIA's generic "Error when
/// calling method ..." lines, not stack frames, not lines `already` holds; at most three, joined and bounded.
pub(crate) fn import_reason(details: Option<&Value>, already: &str) -> Option<String> {
    let lines = details?.get("messages")?.as_array()?;
    let why: Vec<&str> = lines
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with("Error when calling method")
                && !l.starts_with("in ")
                && !l.starts_with("at ")
                && !already.contains(l)
        })
        .take(3)
        .collect();
    (!why.is_empty()).then(|| why.join(" ").chars().take(MAX_IMPORT_REASON_CHARS).collect())
}

/// A successful call, before it becomes an envelope.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolOutput {
    pub data: Value,
    pub warnings: Vec<Warning>,
    pub diagnostics: Vec<Diagnostic>,
    pub next_hints: Vec<String>,
    pub truncated: bool,
    /// Snapshot taken before this write (also inserted into `data`; recorded in the audit log).
    pub snapshot_id: Option<String>,
}

impl ToolOutput {
    pub fn new(data: Value) -> Self {
        ToolOutput {
            data,
            ..Default::default()
        }
    }

    pub fn hint(mut self, h: impl Into<String>) -> Self {
        self.next_hints.push(h.into());
        self
    }

    pub fn warn(mut self, code: &str, message: impl Into<String>) -> Self {
        self.warnings.push(Warning {
            code: code.to_owned(),
            message: message.into(),
        });
        self
    }
}

pub type ToolResult = Result<ToolOutput, ToolError>;

/// Build the envelope (meta filled by the caller).
pub fn to_envelope(r: ToolResult) -> Envelope {
    match r {
        Ok(o) => {
            let mut e = Envelope::success(o.data);
            e.warnings = o.warnings;
            e.diagnostics = o.diagnostics;
            e.next_hints = o.next_hints;
            e.meta.truncated = o.truncated;
            e
        }
        Err(mut err) => {
            let diagnostics = err.diagnostics.take();
            let mut e = Envelope::failure(err.into_envelope_error());
            e.diagnostics = diagnostics.map(|d| *d).unwrap_or_default();
            e
        }
    }
}

/// `structured_content` = envelope, one text content = compact envelope, `is_error = !ok`.
pub fn to_call_result(env: &Envelope) -> CallToolResult {
    let v = serde_json::to_value(env).unwrap_or_else(|_| {
        serde_json::json!({"ok":false,"error":{"code":"INTERNAL","message":"envelope serialization failed","retryable":false},
            "warnings":[],"diagnostics":[],"next_hints":[],"meta":{}})
    });
    if env.ok {
        CallToolResult::structured(v)
    } else {
        CallToolResult::structured_error(v)
    }
}

static INCIDENTS: AtomicU64 = AtomicU64::new(0);

/// `inc-<unix-seconds hex>-<pid hex>-<counter>`.
pub fn new_incident_id() -> String {
    let n = INCIDENTS.fetch_add(1, Ordering::Relaxed) + 1;
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("inc-{secs:x}-{:x}-{n}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn call_error_maps_code_hint_and_incident() {
        let e = CallError::new(ErrorCode::NotFound, "no block `X`")
            .with_hint("check the path")
            .with_details(json!({"incident_id":"inc-7"}));
        let t = ToolError::from(e);
        assert_eq!(t.code, ErrorCode::NotFound);
        assert_eq!(t.hint.as_deref(), Some("check the path"));
        assert_eq!(t.incident_id.as_deref(), Some("inc-7"));
        assert!(!t.retryable);
    }

    #[test]
    fn timeout_gets_recover_hint() {
        let t = ToolError::from(CallError::timeout("project.tree timed out"));
        assert_eq!(t.code, ErrorCode::Timeout);
        assert!(t.retryable);
        assert!(t.hint.unwrap().contains("tia_session(action=status)"));
        // A TIMEOUT reported by the worker itself (no supervisor degradation) keeps its own hint.
        let t = ToolError::from(
            CallError::new(ErrorCode::Timeout, "Openness call timed out").with_hint("retry later"),
        );
        assert_eq!(t.hint.as_deref(), Some("retry later"));
    }

    #[test]
    fn stack_traces_are_stripped() {
        let e = CallError::new(
            ErrorCode::OpennessException,
            "boom   at Siemens.Engineering.Foo()\n   at Bar()",
        );
        let t = ToolError::from(e);
        assert_eq!(t.message, "boom");
    }

    #[test]
    fn denial_maps() {
        let d = Denial::new(ErrorCode::PermissionMode, "no", "restart");
        let t = ToolError::from(d);
        assert_eq!(t.code, ErrorCode::PermissionMode);
        assert_eq!(t.hint.as_deref(), Some("restart"));
    }

    #[test]
    fn envelope_and_call_result_shape() {
        let env = to_envelope(Err(ToolError::validation("bad")));
        let r = to_call_result(&env);
        assert_eq!(r.is_error, Some(true));
        let sc = r.structured_content.unwrap();
        assert_eq!(sc["ok"], false);
        assert_eq!(sc["error"]["code"], "VALIDATION_FAILED");
        let env = to_envelope(Ok(ToolOutput::new(json!({"a":1})).hint("next")));
        let r = to_call_result(&env);
        assert_eq!(r.is_error, Some(false));
        assert_eq!(r.structured_content.unwrap()["next_hints"][0], "next");
        assert_eq!(r.content.len(), 1);
    }

    #[test]
    fn details_reach_the_envelope_and_stay_bounded() {
        let e = ToolError::validation("x")
            .with_detail("allowed_roots", json!(["C:\\a"]))
            .with_detail("suggestions", json!(["b"]));
        assert_eq!(e.detail("suggestions"), Some(&json!(["b"])));
        let env = to_envelope(Err(e));
        let v = serde_json::to_value(&env).unwrap();
        assert_eq!(v["error"]["details"]["allowed_roots"][0], "C:\\a");
        // No details: the key is absent (the shape of older envelopes is unchanged).
        let v = serde_json::to_value(to_envelope(Err(ToolError::validation("y")))).unwrap();
        assert!(v["error"].get("details").is_none(), "{v}");
        // Oversized details are dropped, never sent unbounded.
        let big = ToolError::validation("z").with_detail("blob", json!("x".repeat(MAX_DETAILS_BYTES + 1)));
        let v = serde_json::to_value(to_envelope(Err(big))).unwrap();
        assert!(v["error"].get("details").is_none());
    }

    #[test]
    fn internal_has_incident_and_no_detail() {
        let t = ToolError::internal("dispatch", &"secret detail at line 3");
        assert_eq!(t.code, ErrorCode::Internal);
        assert!(t.incident_id.as_deref().unwrap().starts_with("inc-"));
        assert!(!t.message.contains("secret"));
    }

    #[test]
    fn import_failures_carry_tia_s_reason_once() {
        let d = serde_json::json!({"messages": [
            "Error when calling method 'Import' of type 'X'.",
            "Line 1: refused.",
            "The node 'TemplateValue' is invalid at the element 'Sub'.",
            "   in Siemens.Engineering.X.Import()",
        ]});
        assert_eq!(
            import_reason(Some(&d), "importing failed: Line 1: refused.").as_deref(),
            Some("The node 'TemplateValue' is invalid at the element 'Sub'.")
        );
        assert_eq!(import_reason(None, ""), None);
    }
}
