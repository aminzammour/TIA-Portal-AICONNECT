//! SimaticML (Openness XML) block documents: lossless IR, typed edit ops, validation.
//!
//! Design (ADR-0012): the store is a lossless XML tree ([`tree`]) so that
//! `write(parse(x)) == x` byte for byte, unknown elements/attributes survive by construction
//! and keep their position. The typed IR ([`model::BlockModel`]) is a view computed from the
//! tree; edits ([`spec::EditOp`]) are typed, validated and idempotent, change only the
//! affected subtrees (laid out in TIA's export style) and return a diff.
//!
//! ```no_run
//! use tia_ir::xml::{SimaticDocument, EditOp, NetworkRef};
//! let src = std::fs::read_to_string("block.xml").unwrap();
//! let mut doc = SimaticDocument::parse(&src).unwrap();
//! let out = doc.apply(&EditOp::SetNetworkTitle {
//!     network: NetworkRef::Index(0), culture: None, text: "Start".into() }).unwrap();
//! assert!(!out.changes.is_empty());
//! let xml = doc.write();
//! # let _ = xml;
//! ```

pub mod import_fix;
pub mod model;
pub mod ops;
pub mod spec;
pub mod tree;
pub mod validate;

pub use model::{BlockKind, BlockModel, NetworkBody};
pub use ops::{Change, ChangeKind, EditError, EditOutcome, IrError, SimaticDocument};
pub use spec::*;
pub use tree::{XmlDocument, XmlError};
pub use validate::{Issue, Severity, validate};

/// Result of [`roundtrip`] on one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundTrip {
    /// `write(parse(x)) == x`.
    ByteExact,
    /// Bytes differ but the typed IR of the re-parsed output equals the original IR.
    Semantic,
    Fail,
}

/// Classifies the round trip of one SimaticML text.
pub fn roundtrip(src: &str) -> (RoundTrip, Option<String>) {
    let doc = match SimaticDocument::parse(src) {
        Ok(d) => d,
        Err(e) => return (RoundTrip::Fail, Some(e.to_string())),
    };
    let out = doc.write();
    if out == src {
        return (RoundTrip::ByteExact, None);
    }
    match SimaticDocument::parse(&out) {
        Ok(d2) if d2.model() == doc.model() => (RoundTrip::Semantic, None),
        Ok(_) => (RoundTrip::Fail, Some("re-parsed IR differs".into())),
        Err(e) => (RoundTrip::Fail, Some(format!("re-parse failed: {e}"))),
    }
}
