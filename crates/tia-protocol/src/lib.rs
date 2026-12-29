//! tia-protocol — worker JSON-RPC types, error codes, capability keys, object paths, envelope
//! and pagination types. Source of truth for `docs/worker-protocol.md`; see also
//! `docs/mcp-design.md`. No I/O except the schema generator used by the `gen-schemas` binary.

pub mod capability;
pub mod compile;
pub mod editor;
pub mod envelope;
pub mod error_code;
pub mod hw;
pub mod jsonrpc;
pub mod m6;
pub mod methods;
pub mod online;
pub mod page;
pub mod path;
pub mod schema_gen;
pub mod types;
pub mod ui_probe;
pub mod xref;

pub use capability::{CAPABILITY_KEYS, Capability, CapabilityStatus, is_capability_key};
pub use compile::{
    CompileListing, CompileMessageSelector, CompileSeverityFilter, MAX_COMPILE_MESSAGES, SeverityCounts,
};
pub use editor::{HwView, ShowForeground, ShowInEditorParams, ShowInEditorResult, ShownKind};
pub use envelope::{Diagnostic, Envelope, EnvelopeError, Meta, Severity, Warning};
pub use error_code::ErrorCode;
pub use hw::*;
pub use jsonrpc::{
    DOMAIN_ERROR, ErrorData, Incoming, JsonRpcVersion, LineError, MAX_LINE_BYTES, Notification, Outcome,
    Request, Response, RpcError, WorkerInbound, classify_supervisor_line, classify_worker_line, decode_line,
    encode_line,
};
pub use m6::*;
pub use methods::{
    INVOKE_NON_TRANSACTIONAL_PREFIXES, MAX_TRANSACTION_LABEL, METHODS, MethodSpec, NON_TRANSACTIONAL_WRITES,
    RpcMethod, SafetyClass, TRANSACTIONAL_METHODS, TimeoutClass, TransactionUse, method_spec,
    transaction_label, transaction_use,
};
pub use online::*;
pub use page::{CursorError, Page, decode_cursor, encode_cursor};
pub use path::{ObjectPath, PathError, RootKind};
pub use types::*;
pub use ui_probe::{FEATURE_UI_PROBE, MAX_PROBE_WINDOWS, PROBE_UI, UiProbeParams, UiProbeResult, UiWindow};
pub use xref::*;
