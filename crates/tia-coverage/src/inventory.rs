//! Raw inventory written by `Worker.Inspect` (`coverage/raw/<version>.inventory.json`).

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, parse_json, read_file};

/// Kind of a reflected public member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    Type,
    Property,
    Method,
    Event,
    Constructor,
    Field,
}

impl MemberKind {
    pub const ALL: [MemberKind; 6] = [
        MemberKind::Type,
        MemberKind::Property,
        MemberKind::Method,
        MemberKind::Event,
        MemberKind::Constructor,
        MemberKind::Field,
    ];

    /// The C# XML-doc id prefix used for this kind (`T:`, `P:`, `M:`, `E:`, `F:`).
    pub fn id_prefix(self) -> &'static str {
        match self {
            MemberKind::Type => "T:",
            MemberKind::Property => "P:",
            MemberKind::Method | MemberKind::Constructor => "M:",
            MemberKind::Event => "E:",
            MemberKind::Field => "F:",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MemberKind::Type => "type",
            MemberKind::Property => "property",
            MemberKind::Method => "method",
            MemberKind::Event => "event",
            MemberKind::Constructor => "constructor",
            MemberKind::Field => "field",
        }
    }

    /// True for kinds that are invoked and therefore need a policy class (R/W/X/D).
    pub fn is_invocable(self) -> bool {
        matches!(self, MemberKind::Method | MemberKind::Constructor)
    }
}

/// True if `id` starts with a known XML-doc id prefix and has a non-empty name.
pub fn is_valid_member_id(id: &str) -> bool {
    ["T:", "P:", "M:", "E:", "F:"]
        .iter()
        .any(|p| id.len() > p.len() && id.starts_with(p))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assembly {
    pub name: String,
    pub version: String,
}

/// One public member found by reflection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// Stable XML-doc style id, e.g. `M:Ns.Type.Name(System.String)`.
    pub id: String,
    pub assembly: String,
    /// Full name of the reflected type that exposes the member (used for domain assignment).
    #[serde(rename = "type")]
    pub type_name: String,
    pub kind: MemberKind,
    pub name: String,
    #[serde(default)]
    pub signature: String,
    #[serde(default)]
    pub declaring_type: String,
    #[serde(default)]
    pub is_static: bool,
    #[serde(default)]
    pub obsolete: bool,
}

/// The whole raw inventory of one TIA version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawInventory {
    pub tia_version: String,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub assemblies: Vec<Assembly>,
    pub members: Vec<Member>,
}

impl RawInventory {
    /// Loads and validates an inventory file.
    pub fn load(path: &Path) -> Result<Self> {
        let inv: RawInventory = parse_json(path, &read_file(path)?)?;
        inv.validate().map_err(|errs| {
            Error::Invalid(format!(
                "invalid inventory {}:\n  {}",
                path.display(),
                errs.join("\n  ")
            ))
        })?;
        Ok(inv)
    }

    /// Structural checks: version present, ids well-formed, prefix matches kind, ids unique.
    pub fn validate(&self) -> std::result::Result<(), Vec<String>> {
        let mut errs = Vec::new();
        if self.tia_version.trim().is_empty() {
            errs.push("tia_version is empty".to_string());
        }
        let mut seen = BTreeSet::new();
        for m in &self.members {
            if !is_valid_member_id(&m.id) {
                errs.push(format!("{}: malformed member id", m.id));
            } else if !m.id.starts_with(m.kind.id_prefix()) {
                errs.push(format!(
                    "{}: id prefix does not match kind {}",
                    m.id,
                    m.kind.as_str()
                ));
            }
            if m.type_name.trim().is_empty() {
                errs.push(format!("{}: empty type", m.id));
            }
            if !seen.insert(m.id.as_str()) {
                errs.push(format!("{}: duplicate member id", m.id));
            }
        }
        if errs.is_empty() { Ok(()) } else { Err(errs) }
    }
}
