//! Classification rules for `seed` (`coverage/rules.toml`).
//!
//! ```toml
//! [[rule]]
//! pattern = "M:*.GetHashCode()"   # glob over the member id: * any sequence, ? one char
//! kind = "method"                 # optional member-kind filter
//! class = "excluded"              # "excluded" (reason required) or "generic"
//! reason = "object infrastructure"
//! ```
//! The first matching rule (file order) wins.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, parse_toml, read_file};
use crate::glob::glob_match;
use crate::inventory::{Member, MemberKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleClass {
    Generic,
    Excluded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassRule {
    pub pattern: String,
    #[serde(default)]
    pub kind: Option<MemberKind>,
    pub class: RuleClass,
    #[serde(default)]
    pub reason: Option<String>,
}

impl ClassRule {
    pub fn matches(&self, member: &Member) -> bool {
        self.kind.is_none_or(|k| k == member.kind) && glob_match(&self.pattern, &member.id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassRules {
    #[serde(default, rename = "rule")]
    pub rules: Vec<ClassRule>,
}

impl ClassRules {
    pub fn load(path: &Path) -> Result<Self> {
        let r: ClassRules = parse_toml(path, &read_file(path)?)?;
        r.validate()
            .map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))?;
        Ok(r)
    }

    pub fn from_toml_str(text: &str) -> Result<Self> {
        let r: ClassRules = parse_toml(Path::new("<string>"), text)?;
        r.validate().map_err(Error::Invalid)?;
        Ok(r)
    }

    fn validate(&self) -> std::result::Result<(), String> {
        for r in &self.rules {
            if r.pattern.trim().is_empty() {
                return Err("rule with empty pattern".into());
            }
            if r.class == RuleClass::Excluded && r.reason.as_deref().is_none_or(|s| s.trim().is_empty()) {
                return Err(format!("excluded rule {} has no reason", r.pattern));
            }
        }
        Ok(())
    }

    /// First rule matching `member`, if any.
    pub fn classify(&self, member: &Member) -> Option<&ClassRule> {
        self.rules.iter().find(|r| r.matches(member))
    }
}
