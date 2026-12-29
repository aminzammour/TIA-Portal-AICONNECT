//! Policy safety classes of Openness methods (`policy/method-classes.toml`).
//!
//! Shared with the policy engine; deliberately has no dependency on other workspace crates.
//!
//! ```toml
//! [[method]]
//! id = "M:Ns.Type.Method(System.String)"
//! class = "R"
//!
//! [[pattern]]
//! prefix = "M:Ns.Type.Export("
//! class = "R"
//! ```
//! Lookup precedence: explicit `[[method]]` id > longest matching `[[pattern]]` prefix (plain
//! string prefix) > default `X` (destructive on the working copy: blocked unless `confirm`).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, parse_toml, read_file};

/// Safety class (SPEC §5.2): R read, W write, X destructive on the working copy, D online/device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Class {
    R,
    W,
    X,
    D,
}

impl Class {
    /// Class applied to methods that have no explicit or pattern entry.
    pub const DEFAULT: Class = Class::X;

    pub fn as_str(self) -> &'static str {
        match self {
            Class::R => "R",
            Class::W => "W",
            Class::X => "X",
            Class::D => "D",
        }
    }
}

/// Where a class came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassSource {
    Explicit,
    Pattern,
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MethodEntry {
    pub id: String,
    pub class: Class,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternEntry {
    pub prefix: String,
    pub class: Class,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MethodClassesFile {
    #[serde(default)]
    method: Vec<MethodEntry>,
    #[serde(default)]
    pattern: Vec<PatternEntry>,
}

/// Loaded method-class table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MethodClasses {
    explicit: BTreeMap<String, Class>,
    patterns: Vec<PatternEntry>,
}

impl MethodClasses {
    /// Loads `policy/method-classes.toml`. Duplicate ids or prefixes are errors.
    pub fn load(path: &Path) -> Result<Self> {
        Self::parse(path, &read_file(path)?)
    }

    pub fn from_toml_str(text: &str) -> Result<Self> {
        Self::parse(Path::new("<string>"), text)
    }

    fn parse(path: &Path, text: &str) -> Result<Self> {
        let f: MethodClassesFile = parse_toml(path, text)?;
        let mut explicit = BTreeMap::new();
        for m in f.method {
            if m.id.trim().is_empty() {
                return Err(Error::Invalid(format!(
                    "{}: [[method]] with empty id",
                    path.display()
                )));
            }
            if explicit.insert(m.id.clone(), m.class).is_some() {
                return Err(Error::Invalid(format!(
                    "{}: duplicate method id {}",
                    path.display(),
                    m.id
                )));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for p in &f.pattern {
            if p.prefix.is_empty() {
                return Err(Error::Invalid(format!(
                    "{}: [[pattern]] with empty prefix",
                    path.display()
                )));
            }
            if !seen.insert(p.prefix.as_str()) {
                return Err(Error::Invalid(format!(
                    "{}: duplicate pattern prefix {}",
                    path.display(),
                    p.prefix
                )));
            }
        }
        Ok(MethodClasses {
            explicit,
            patterns: f.pattern,
        })
    }

    /// Class of a method id and where it came from.
    pub fn class_of(&self, id: &str) -> (Class, ClassSource) {
        if let Some(c) = self.explicit.get(id) {
            return (*c, ClassSource::Explicit);
        }
        self.patterns
            .iter()
            .filter(|p| id.starts_with(&p.prefix))
            .max_by_key(|p| p.prefix.len())
            .map_or((Class::DEFAULT, ClassSource::Default), |p| {
                (p.class, ClassSource::Pattern)
            })
    }

    /// True if the method has an explicit or pattern entry (not just the default).
    pub fn is_classified(&self, id: &str) -> bool {
        self.class_of(id).1 != ClassSource::Default
    }
}
