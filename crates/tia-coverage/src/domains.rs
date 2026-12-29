//! Namespace prefix → domain rules (`coverage/domains.toml`).
//!
//! ```toml
//! [[rule]]
//! prefix = "Siemens.Engineering.HW"
//! domain = "hardware"
//! ```
//! A prefix matches a type full name when it is equal to it or followed by `.` or `+`
//! (namespace / nested-type boundary). The longest matching prefix wins; no match → `other`.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, parse_toml, read_file};
use crate::ledger::Domain;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainRule {
    pub prefix: String,
    pub domain: Domain,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainRules {
    #[serde(default, rename = "rule")]
    pub rules: Vec<DomainRule>,
}

/// True if `prefix` matches `name` at a namespace or nested-type boundary.
pub fn prefix_matches(prefix: &str, name: &str) -> bool {
    match name.strip_prefix(prefix) {
        Some(rest) => rest.is_empty() || rest.starts_with('.') || rest.starts_with('+'),
        None => false,
    }
}

impl DomainRules {
    pub fn load(path: &Path) -> Result<Self> {
        let r: DomainRules = parse_toml(path, &read_file(path)?)?;
        r.validate()
            .map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))?;
        Ok(r)
    }

    pub fn from_toml_str(text: &str) -> Result<Self> {
        let r: DomainRules = parse_toml(Path::new("<string>"), text)?;
        r.validate().map_err(Error::Invalid)?;
        Ok(r)
    }

    fn validate(&self) -> std::result::Result<(), String> {
        let mut seen = std::collections::BTreeSet::new();
        for r in &self.rules {
            if r.prefix.trim().is_empty() {
                return Err("domain rule with empty prefix".into());
            }
            if !seen.insert(r.prefix.as_str()) {
                return Err(format!("duplicate domain prefix {}", r.prefix));
            }
        }
        Ok(())
    }

    /// Domain of a type full name (longest matching prefix, default `other`).
    pub fn domain_of(&self, type_name: &str) -> Domain {
        self.rules
            .iter()
            .filter(|r| prefix_matches(&r.prefix, type_name))
            .max_by_key(|r| r.prefix.len())
            .map_or(Domain::Other, |r| r.domain)
    }
}
