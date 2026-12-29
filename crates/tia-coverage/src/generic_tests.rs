//! Tests of the generic layer (`coverage/generic-tests.toml`, AC-082).
//!
//! A `generic` entry is reached through `tia_object` (describe / get / set / invoke, enum values by
//! name), not through its own tool, so its proof is a test of that mechanism in the entry's domain
//! for the entry's member kind:
//!
//! ```toml
//! in_scope = ["project", "hardware", "plc_software", "tags", "libraries"]
//!
//! [[test]]
//! domain = "tags"
//! kinds = ["type", "property", "method"]
//! tests = ["t2::e2e_m6::ac082_invoke_class_comes_from_the_resolved_member", "t3::object::t3-object"]
//! ```
//! With this file, `check` requires every non-excluded entry of an `in_scope` domain to have a test
//! (its own `tests`, or a matching `[[test]]` for generic entries), and `report` adds the `tested`
//! column. "Tested" for a generic entry means: the generic mechanism for that domain and kind is
//! exercised by the named tests, not that every member was called one by one.

use std::path::Path;

use serde::Deserialize;

use crate::error::{Error, Result, parse_toml, read_file};
use crate::inventory::MemberKind;
use crate::ledger::{CoverageClass, Domain, Entry};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenericTest {
    pub domain: Domain,
    pub kinds: Vec<MemberKind>,
    pub tests: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenericTests {
    /// Domains in which every non-excluded entry must have a test.
    #[serde(default)]
    pub in_scope: Vec<Domain>,
    #[serde(default, rename = "test")]
    pub tests: Vec<GenericTest>,
}

impl GenericTests {
    pub fn load(path: &Path) -> Result<Self> {
        Self::parse(path, &read_file(path)?)
    }

    pub fn from_toml_str(text: &str) -> Result<Self> {
        Self::parse(Path::new("<string>"), text)
    }

    fn parse(path: &Path, text: &str) -> Result<Self> {
        let g: GenericTests = parse_toml(path, text)?;
        for t in &g.tests {
            if t.kinds.is_empty() || t.tests.is_empty() || t.tests.iter().any(|s| s.trim().is_empty()) {
                return Err(Error::Invalid(format!(
                    "{}: [[test]] for {} needs non-empty kinds and tests",
                    path.display(),
                    t.domain.as_str()
                )));
            }
        }
        Ok(g)
    }

    pub fn is_in_scope(&self, d: Domain) -> bool {
        self.in_scope.contains(&d)
    }

    /// Test ids proving `e`: its own `tests`, or for a generic entry the matching `[[test]]` ids.
    pub fn tests_of<'a>(&'a self, e: &'a Entry) -> Vec<&'a str> {
        let mut out: Vec<&str> = e.tests.iter().map(String::as_str).collect();
        if e.class == CoverageClass::Generic
            && let Some(k) = e.kind
        {
            for t in &self.tests {
                if t.domain == e.domain && t.kinds.contains(&k) {
                    out.extend(t.tests.iter().map(String::as_str));
                }
            }
        }
        out
    }

    /// True when the entry counts as tested (excluded entries never do).
    pub fn is_tested(&self, e: &Entry) -> bool {
        e.class != CoverageClass::Excluded && !self.tests_of(e).is_empty()
    }
}
