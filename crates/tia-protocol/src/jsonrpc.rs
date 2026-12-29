//! JSON-RPC 2.0 message types and line framing (`docs/worker-protocol.md` §1–§2).

use schemars::JsonSchema;
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::error_code::ErrorCode;

/// JSON-RPC "parse error".
pub const PARSE_ERROR: i32 = -32700;
/// JSON-RPC "invalid request".
pub const INVALID_REQUEST: i32 = -32600;
/// JSON-RPC "method not found".
pub const METHOD_NOT_FOUND: i32 = -32601;
/// JSON-RPC "invalid params".
pub const INVALID_PARAMS: i32 = -32602;
/// JSON-RPC "internal error".
pub const INTERNAL_ERROR: i32 = -32603;
/// Code used for every domain error; the meaning is in `data.tia_code`.
pub const DOMAIN_ERROR: i32 = -32000;

/// Maximum length of one protocol line in bytes (excluding the terminating `\n`).
pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

/// Worker → supervisor progress notification.
pub const NOTIFY_PROGRESS: &str = "$/progress";
/// Supervisor → worker cancel notification.
pub const NOTIFY_CANCEL: &str = "$/cancel";

/// The literal `"2.0"`; anything else is rejected on deserialization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct JsonRpcVersion;

impl Serialize for JsonRpcVersion {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str("2.0")
    }
}

impl<'de> Deserialize<'de> for JsonRpcVersion {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s == "2.0" {
            Ok(JsonRpcVersion)
        } else {
            Err(D::Error::custom(format!("unsupported jsonrpc version `{s}`")))
        }
    }
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

/// Supervisor → worker request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub jsonrpc: JsonRpcVersion,
    pub id: u64,
    pub method: String,
    #[serde(default = "empty_object")]
    pub params: Value,
}

impl Request {
    /// Build a request from typed params.
    pub fn new<P: Serialize>(id: u64, method: &str, params: &P) -> Result<Self, serde_json::Error> {
        Ok(Request {
            jsonrpc: JsonRpcVersion,
            id,
            method: method.to_owned(),
            params: serde_json::to_value(params)?,
        })
    }

    /// Decode the params into a typed struct (params structs use `deny_unknown_fields`).
    pub fn params_as<P: DeserializeOwned>(&self) -> Result<P, serde_json::Error> {
        serde_json::from_value(self.params.clone())
    }
}

/// Notification (no id), either direction (`$/progress`, `$/cancel`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notification {
    pub jsonrpc: JsonRpcVersion,
    pub method: String,
    #[serde(default = "empty_object")]
    pub params: Value,
}

impl Notification {
    pub fn new<P: Serialize>(method: &str, params: &P) -> Result<Self, serde_json::Error> {
        Ok(Notification {
            jsonrpc: JsonRpcVersion,
            method: method.to_owned(),
            params: serde_json::to_value(params)?,
        })
    }

    pub fn progress(params: &ProgressParams) -> Self {
        Self::new(NOTIFY_PROGRESS, params).expect("ProgressParams serializes")
    }

    pub fn cancel(id: u64) -> Self {
        Self::new(NOTIFY_CANCEL, &CancelParams { id }).expect("CancelParams serializes")
    }

    pub fn params_as<P: DeserializeOwned>(&self) -> Result<P, serde_json::Error> {
        serde_json::from_value(self.params.clone())
    }
}

/// Params of `$/progress`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProgressParams {
    /// Id of the request this progress belongs to.
    pub id: u64,
    pub message: String,
    /// 0.0..=1.0, or absent/null when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f64>,
}

/// Params of `$/cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelParams {
    /// Id of the request to cancel.
    pub id: u64,
}

/// `error.data` of a failure response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorData {
    pub tia_code: ErrorCode,
    #[serde(default)]
    pub hint: Option<String>,
    pub retryable: bool,
    /// Structured details; never stack traces. May contain `incident_id`.
    #[serde(default)]
    pub details: Option<Value>,
}

/// JSON-RPC error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<ErrorData>,
}

impl RpcError {
    /// Domain error (`-32000`) with the default retryability of `tia_code`.
    pub fn domain(tia_code: ErrorCode, message: impl Into<String>, hint: Option<String>) -> Self {
        RpcError {
            code: DOMAIN_ERROR,
            message: message.into(),
            data: Some(ErrorData {
                tia_code,
                hint,
                retryable: tia_code.retryable_default(),
                details: None,
            }),
        }
    }

    /// Standard JSON-RPC error; `tia_code` is `VALIDATION_FAILED` for -32602, `INTERNAL` otherwise.
    pub fn standard(code: i32, message: impl Into<String>) -> Self {
        let tia_code = if code == INVALID_PARAMS {
            ErrorCode::ValidationFailed
        } else {
            ErrorCode::Internal
        };
        RpcError {
            code,
            message: message.into(),
            data: Some(ErrorData {
                tia_code,
                hint: None,
                retryable: false,
                details: None,
            }),
        }
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::standard(METHOD_NOT_FOUND, format!("unknown method `{method}`"))
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::standard(INVALID_PARAMS, message)
    }

    /// Attach structured details.
    pub fn with_details(mut self, details: Value) -> Self {
        if let Some(d) = self.data.as_mut() {
            d.details = Some(details);
        }
        self
    }

    /// The stable code: `data.tia_code`, or derived from the numeric code if `data` is missing.
    pub fn tia_code(&self) -> ErrorCode {
        match &self.data {
            Some(d) => d.tia_code,
            None if self.code == INVALID_PARAMS => ErrorCode::ValidationFailed,
            None => ErrorCode::Internal,
        }
    }

    /// `data.details.incident_id` if present.
    pub fn incident_id(&self) -> Option<&str> {
        self.data.as_ref()?.details.as_ref()?.get("incident_id")?.as_str()
    }
}

/// Outcome of a request: exactly one of `result` / `error`.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Result(Value),
    Error(RpcError),
}

/// Worker → supervisor response. `id` is `None` (serialized as `null`) only for errors where the
/// request id could not be determined (parse error / invalid request), as in JSON-RPC 2.0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawResponse", into = "RawResponse")]
pub struct Response {
    pub id: Option<u64>,
    pub outcome: Outcome,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Response {
            id: Some(id),
            outcome: Outcome::Result(result),
        }
    }

    /// Typed success response.
    pub fn ok_typed<R: Serialize>(id: u64, result: &R) -> Result<Self, serde_json::Error> {
        Ok(Self::ok(id, serde_json::to_value(result)?))
    }

    /// Domain error response (`-32000`).
    pub fn err(id: u64, code: ErrorCode, message: impl Into<String>, hint: Option<String>) -> Self {
        Response {
            id: Some(id),
            outcome: Outcome::Error(RpcError::domain(code, message, hint)),
        }
    }

    pub fn error(id: Option<u64>, error: RpcError) -> Self {
        Response {
            id,
            outcome: Outcome::Error(error),
        }
    }

    pub fn is_ok(&self) -> bool {
        matches!(self.outcome, Outcome::Result(_))
    }

    pub fn into_result(self) -> Result<Value, RpcError> {
        match self.outcome {
            Outcome::Result(v) => Ok(v),
            Outcome::Error(e) => Err(e),
        }
    }
}

fn some_value<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    // Distinguishes `"result": null` (Some(Null)) from a missing key (None).
    Value::deserialize(d).map(Some)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawResponse {
    jsonrpc: JsonRpcVersion,
    id: Option<u64>,
    #[serde(
        default,
        deserialize_with = "some_value",
        skip_serializing_if = "Option::is_none"
    )]
    result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

impl TryFrom<RawResponse> for Response {
    type Error = String;

    fn try_from(raw: RawResponse) -> Result<Self, String> {
        let outcome = match (raw.result, raw.error) {
            (Some(r), None) => Outcome::Result(r),
            (None, Some(e)) => Outcome::Error(e),
            (Some(_), Some(_)) => return Err("response has both `result` and `error`".into()),
            (None, None) => return Err("response has neither `result` nor `error`".into()),
        };
        if raw.id.is_none() && matches!(outcome, Outcome::Result(_)) {
            return Err("success response without id".into());
        }
        Ok(Response { id: raw.id, outcome })
    }
}

impl From<Response> for RawResponse {
    fn from(r: Response) -> Self {
        let (result, error) = match r.outcome {
            Outcome::Result(v) => (Some(v), None),
            Outcome::Error(e) => (None, Some(e)),
        };
        RawResponse {
            jsonrpc: JsonRpcVersion,
            id: r.id,
            result,
            error,
        }
    }
}

/// A line received by the supervisor from a worker.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Response(Response),
    Notification(Notification),
}

/// A line received by a worker from the supervisor.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerInbound {
    Request(Request),
    Notification(Notification),
}

/// Framing / classification failure for one line.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LineError {
    #[error("line is {len} bytes, maximum is {max}")]
    TooLong { len: usize, max: usize },
    #[error("line is not valid JSON: {0}")]
    Parse(String),
    #[error("line is not a valid JSON-RPC message: {0}")]
    Invalid(String),
    #[error("message could not be serialized: {0}")]
    Serialize(String),
}

impl LineError {
    /// JSON-RPC code to answer with, where an answer is possible.
    pub fn rpc_code(&self) -> i32 {
        match self {
            LineError::TooLong { .. } | LineError::Invalid(_) => INVALID_REQUEST,
            LineError::Parse(_) => PARSE_ERROR,
            LineError::Serialize(_) => INTERNAL_ERROR,
        }
    }

    pub fn to_rpc_error(&self) -> RpcError {
        RpcError::standard(self.rpc_code(), self.to_string())
    }
}

/// Serialize one message as compact JSON followed by `\n`.
pub fn encode_line<T: Serialize>(msg: &T) -> Result<String, LineError> {
    let mut s = serde_json::to_string(msg).map_err(|e| LineError::Serialize(e.to_string()))?;
    if s.len() > MAX_LINE_BYTES {
        return Err(LineError::TooLong {
            len: s.len(),
            max: MAX_LINE_BYTES,
        });
    }
    s.push('\n');
    Ok(s)
}

fn strip_eol(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

/// Parse one line (trailing `\n` / `\r\n` allowed) into `T`, enforcing [`MAX_LINE_BYTES`].
pub fn decode_line<T: DeserializeOwned>(line: &str) -> Result<T, LineError> {
    let value = decode_value(line)?;
    serde_json::from_value(value).map_err(|e| LineError::Invalid(e.to_string()))
}

fn decode_value(line: &str) -> Result<Value, LineError> {
    let line = strip_eol(line);
    if line.len() > MAX_LINE_BYTES {
        return Err(LineError::TooLong {
            len: line.len(),
            max: MAX_LINE_BYTES,
        });
    }
    serde_json::from_str(line).map_err(|e| LineError::Parse(e.to_string()))
}

fn has_key(v: &Value, k: &str) -> bool {
    v.as_object().is_some_and(|o| o.contains_key(k))
}

fn from_value<T: DeserializeOwned>(v: Value) -> Result<T, LineError> {
    serde_json::from_value(v).map_err(|e| LineError::Invalid(e.to_string()))
}

/// Classify a worker → supervisor line: with `id` → [`Incoming::Response`], else notification.
pub fn classify_worker_line(line: &str) -> Result<Incoming, LineError> {
    let v = decode_value(line)?;
    if !v.is_object() {
        return Err(LineError::Invalid("expected a JSON object".into()));
    }
    if has_key(&v, "id") {
        from_value(v).map(Incoming::Response)
    } else if has_key(&v, "method") {
        from_value(v).map(Incoming::Notification)
    } else {
        Err(LineError::Invalid("message has neither `id` nor `method`".into()))
    }
}

/// Classify a supervisor → worker line: with `id` → [`WorkerInbound::Request`], else notification.
pub fn classify_supervisor_line(line: &str) -> Result<WorkerInbound, LineError> {
    let v = decode_value(line)?;
    if !v.is_object() {
        return Err(LineError::Invalid("expected a JSON object".into()));
    }
    if has_key(&v, "id") {
        from_value(v).map(WorkerInbound::Request)
    } else if has_key(&v, "method") {
        from_value(v).map(WorkerInbound::Notification)
    } else {
        Err(LineError::Invalid("message has neither `id` nor `method`".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rt<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(v: &T) {
        let line = encode_line(v).unwrap();
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1);
        let back: T = decode_line(&line).unwrap();
        assert_eq!(&back, v);
    }

    #[test]
    fn request_shape_and_round_trip() {
        let r = Request::new(
            7,
            "worker.hello",
            &json!({"protocol_version":1,"client":"tia-mcp/0.1.0"}),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"jsonrpc":"2.0","id":7,"method":"worker.hello","params":{"client":"tia-mcp/0.1.0","protocol_version":1}}"#
        );
        rt(&r);
        let no_params: Request =
            decode_line(r#"{"jsonrpc":"2.0","id":1,"method":"session.status"}"#).unwrap();
        assert_eq!(no_params.params, json!({}));
    }

    #[test]
    fn wrong_version_rejected() {
        assert!(decode_line::<Request>(r#"{"jsonrpc":"1.0","id":1,"method":"x","params":{}}"#).is_err());
    }

    #[test]
    fn success_round_trip() {
        let r = Response::ok(3, json!({"a":1}));
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"jsonrpc":"2.0","id":3,"result":{"a":1}}"#
        );
        rt(&r);
        rt(&Response::ok(4, Value::Null));
    }

    #[test]
    fn error_with_data_round_trip() {
        let r = Response::error(
            Some(9),
            RpcError::domain(
                ErrorCode::NotFound,
                "no such block",
                Some("check the path".into()),
            )
            .with_details(json!({"incident_id":"inc-1"})),
        );
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(
            v,
            json!({"jsonrpc":"2.0","id":9,"error":{"code":-32000,"message":"no such block",
                "data":{"tia_code":"NOT_FOUND","hint":"check the path","retryable":false,
                        "details":{"incident_id":"inc-1"}}}})
        );
        rt(&r);
        let Outcome::Error(e) = &r.outcome else { panic!() };
        assert_eq!(e.incident_id(), Some("inc-1"));
        assert_eq!(e.tia_code(), ErrorCode::NotFound);
    }

    #[test]
    fn error_doc_example_with_nulls_parses() {
        let line = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"t","data":{"tia_code":"TIMEOUT","hint":null,"retryable":true,"details":null}}}"#;
        let r: Response = decode_line(line).unwrap();
        let e = r.into_result().unwrap_err();
        assert_eq!(e.tia_code(), ErrorCode::Timeout);
        assert!(e.data.unwrap().retryable);
    }

    #[test]
    fn response_err_helper_sets_retryable() {
        let r = Response::err(1, ErrorCode::TiaDialogBlocked, "dialog", None);
        let e = r.into_result().unwrap_err();
        assert_eq!(e.code, DOMAIN_ERROR);
        assert!(e.data.unwrap().retryable);
    }

    #[test]
    fn standard_errors_carry_tia_code() {
        assert_eq!(
            RpcError::invalid_params("x").tia_code(),
            ErrorCode::ValidationFailed
        );
        assert_eq!(RpcError::method_not_found("x.y").tia_code(), ErrorCode::Internal);
        assert_eq!(RpcError::method_not_found("x.y").code, METHOD_NOT_FOUND);
        let parse = Response::error(None, RpcError::standard(PARSE_ERROR, "bad json"));
        assert!(serde_json::to_string(&parse).unwrap().contains(r#""id":null"#));
        rt(&parse);
    }

    #[test]
    fn result_xor_error() {
        let both = r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":-32000,"message":"x"}}"#;
        assert!(decode_line::<Response>(both).is_err());
        assert!(decode_line::<Response>(r#"{"jsonrpc":"2.0","id":1}"#).is_err());
        assert!(decode_line::<Response>(r#"{"jsonrpc":"2.0","id":null,"result":{}}"#).is_err());
    }

    #[test]
    fn notifications_round_trip() {
        let p = Notification::progress(&ProgressParams {
            id: 5,
            message: "compiling".into(),
            fraction: Some(0.5),
        });
        assert_eq!(
            serde_json::to_string(&p).unwrap(),
            r#"{"jsonrpc":"2.0","method":"$/progress","params":{"fraction":0.5,"id":5,"message":"compiling"}}"#
        );
        rt(&p);
        let c = Notification::cancel(5);
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"jsonrpc":"2.0","method":"$/cancel","params":{"id":5}}"#
        );
        rt(&c);
        assert_eq!(c.params_as::<CancelParams>().unwrap().id, 5);
        let null_frac: ProgressParams =
            serde_json::from_value(json!({"id":1,"message":"m","fraction":null})).unwrap();
        assert_eq!(null_frac.fraction, None);
    }

    #[test]
    fn classify_worker_lines() {
        let resp = encode_line(&Response::ok(1, json!({}))).unwrap();
        assert!(matches!(
            classify_worker_line(&resp).unwrap(),
            Incoming::Response(_)
        ));
        let note = encode_line(&Notification::progress(&ProgressParams {
            id: 1,
            message: "m".into(),
            fraction: None,
        }))
        .unwrap();
        assert!(matches!(
            classify_worker_line(&note).unwrap(),
            Incoming::Notification(_)
        ));
        assert!(matches!(
            classify_worker_line("not json"),
            Err(LineError::Parse(_))
        ));
        assert!(matches!(classify_worker_line("[1]"), Err(LineError::Invalid(_))));
        assert!(matches!(
            classify_worker_line(r#"{"jsonrpc":"2.0"}"#),
            Err(LineError::Invalid(_))
        ));
        // A request is not a valid worker -> supervisor message.
        let req = encode_line(&Request::new(1, "x", &json!({})).unwrap()).unwrap();
        assert!(classify_worker_line(&req).is_err());
    }

    #[test]
    fn classify_supervisor_lines() {
        let req = encode_line(&Request::new(2, "session.status", &json!({})).unwrap()).unwrap();
        assert!(matches!(classify_supervisor_line(&req).unwrap(), WorkerInbound::Request(r) if r.id == 2));
        let cancel = encode_line(&Notification::cancel(2)).unwrap();
        assert!(matches!(
            classify_supervisor_line(&cancel).unwrap(),
            WorkerInbound::Notification(_)
        ));
        assert!(classify_supervisor_line("{}").is_err());
    }

    #[test]
    fn line_too_long_rejected() {
        let big = "x".repeat(MAX_LINE_BYTES);
        let err = encode_line(&json!({ "s": big })).unwrap_err();
        assert!(matches!(err, LineError::TooLong { .. }));
        let line = format!("\"{}\"", "y".repeat(MAX_LINE_BYTES - 1));
        assert!(matches!(
            decode_line::<Value>(&line),
            Err(LineError::TooLong { .. })
        ));
        assert_eq!(err.to_rpc_error().code, INVALID_REQUEST);
        // Exactly at the limit is fine.
        let ok = format!("\"{}\"", "y".repeat(MAX_LINE_BYTES - 2));
        assert!(decode_line::<Value>(&format!("{ok}\r\n")).is_ok());
    }

    #[test]
    fn encoded_lines_escape_newlines() {
        let r = Response::ok(1, json!({"text":"a\nb"}));
        let line = encode_line(&r).unwrap();
        assert_eq!(line.matches('\n').count(), 1);
    }
}
