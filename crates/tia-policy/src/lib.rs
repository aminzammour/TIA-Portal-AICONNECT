//! tia-policy — permission modes, safety-class decisions, one-time confirmation tokens for
//! class D, path safety, audit log and the generic-layer method policy.
//!
//! See SPEC.md §5.2 / §9 and docs/mcp-design.md ("Policy flow per call"). The crate is pure
//! Rust (no Siemens types) and builds on every platform.

pub mod audit;
pub mod clock;
pub mod decide;
pub mod denial;
pub mod method_policy;
pub mod mode;
pub mod online_allowlist;
pub mod path_guard;
pub mod redact;
pub mod strategy;
pub mod time_fmt;
pub mod token;

pub use audit::{AuditEntry, AuditLog};
pub use clock::{Clock, ManualClock, SystemClock};
pub use decide::{TOKEN_HINT, TokenContext, decide};
pub use denial::Denial;
pub use method_policy::{MethodPolicy, MethodPolicyError};
pub use mode::{InvalidMode, Mode};
pub use online_allowlist::{ALLOWLIST_HINT, AllowEntry, AllowlistError, OnlineAllowlist};
pub use path_guard::{PathGuard, PathStyle};
pub use redact::redact;
pub use strategy::{EditStrategy, InvalidEditStrategy, decide_in};
pub use time_fmt::rfc3339_utc;
pub use token::{TOKEN_TTL, Token, TokenStore};

pub use tia_protocol::{ErrorCode, SafetyClass};
