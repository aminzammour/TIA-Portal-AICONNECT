//! The committed coverage ledger `coverage/<version>.json`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, parse_json, read_file};
use crate::inventory::MemberKind;

pub const SCHEMA_VERSION: u32 = 1;

/// Coverage classification of a member (SPEC §5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageClass {
    /// Reached by a typed tool action (`tool` + `tests` required).
    Typed,
    /// Reachable and policy-classified through `tia_object`.
    Generic,
    /// Deliberately not exposed (`reason` required).
    Excluded,
    /// Not yet classified; fails `check`.
    Todo,
}

impl CoverageClass {
    pub fn as_str(self) -> &'static str {
        match self {
            CoverageClass::Typed => "typed",
            CoverageClass::Generic => "generic",
            CoverageClass::Excluded => "excluded",
            CoverageClass::Todo => "todo",
        }
    }
}

/// Reporting domain, assigned from `coverage/domains.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Project,
    Hardware,
    PlcSoftware,
    Tags,
    Libraries,
    Hmi,
    Drives,
    Safety,
    Online,
    Addin,
    Other,
}

impl Domain {
    pub const ALL: [Domain; 11] = [
        Domain::Project,
        Domain::Hardware,
        Domain::PlcSoftware,
        Domain::Tags,
        Domain::Libraries,
        Domain::Hmi,
        Domain::Drives,
        Domain::Safety,
        Domain::Online,
        Domain::Addin,
        Domain::Other,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Domain::Project => "project",
            Domain::Hardware => "hardware",
            Domain::PlcSoftware => "plc_software",
            Domain::Tags => "tags",
            Domain::Libraries => "libraries",
            Domain::Hmi => "hmi",
            Domain::Drives => "drives",
            Domain::Safety => "safety",
            Domain::Online => "online",
            Domain::Addin => "addin",
            Domain::Other => "other",
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One ledger entry, keyed by member id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub class: CoverageClass,
    /// `tia_<domain>.<action>`, only for `typed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Why the member is excluded (required for `excluded`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Test ids proving the coverage (required non-empty for `typed`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<String>,
    pub domain: Domain,
    /// Member kind, copied from the inventory by `seed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<MemberKind>,
    /// Signature, copied from the inventory by `seed` (used by `diff`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub obsolete: bool,
    /// `true` while the class was assigned by `seed` (rules/defaults); `seed` re-evaluates such
    /// entries on every run. Remove it when classifying by hand so the choice is kept.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto: bool,
}

/// A whole ledger file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ledger {
    pub tia_version: String,
    pub schema_version: u32,
    pub entries: BTreeMap<String, Entry>,
}

impl Ledger {
    pub fn new(tia_version: impl Into<String>) -> Self {
        Ledger {
            tia_version: tia_version.into(),
            schema_version: SCHEMA_VERSION,
            entries: BTreeMap::new(),
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        parse_json(path, &read_file(path)?)
    }

    /// Canonical JSON: pretty, keys sorted (BTreeMap), trailing newline.
    pub fn to_json(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).expect("ledger serializes");
        s.push('\n');
        s
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|source| Error::Io {
                path: dir.to_path_buf(),
                source,
            })?;
        }
        std::fs::write(path, self.to_json()).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// Lists ledger files (`*.json`, top level only, sorted) in `dir`. A missing dir yields none.
pub fn ledger_files(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let rd = std::fs::read_dir(dir).map_err(|source| Error::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut files = Vec::new();
    for e in rd {
        let e = e.map_err(|source| Error::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let p = e.path();
        if p.is_file() && p.extension().is_some_and(|x| x == "json") {
            files.push(p);
        }
    }
    files.sort();
    Ok(files)
}
