//! `check`: the build gate of SPEC §5.4 / AC-080.
//!
//! A ledger fails when it cannot be parsed (invalid shape), has a wrong `schema_version`, or any
//! entry violates a rule:
//! * class `todo`;
//! * key is not an XML-doc member id (`T:`, `P:`, `M:`, `E:`, `F:`);
//! * `typed` without `tool` (`tia_<x>.<action>`) or without `tests`, or marked `auto`;
//! * `tool` on a non-`typed` entry;
//! * `excluded` without a non-empty `reason`;
//! * a listed test id missing from the tests index (only when an index is given);
//! * a `generic` method/constructor without an explicit or pattern entry in
//!   `policy/method-classes.toml` (only when that file is given) — it would be blocked by the
//!   default class X, so it is not really reachable;
//! * a `generic` method whose policy class is D (ADR-0026: tia_object refuses class-D members).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result, parse_json, read_file};
use crate::inventory::is_valid_member_id;
use crate::ledger::{CoverageClass, Ledger, SCHEMA_VERSION};
use crate::method_classes::MethodClasses;
use crate::report::LedgerStats;

#[derive(Debug, Clone, Default)]
pub struct CheckOptions {
    /// Known test ids; `None` skips the existence check (with a warning).
    pub tests_index: Option<BTreeSet<String>>,
    /// Method classes; `None` skips the generic-method consistency check.
    pub method_classes: Option<MethodClasses>,
}

/// A rule violation; `id` is the member id when the issue concerns one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub id: Option<String>,
    pub message: String,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.id {
            Some(id) => write!(f, "{id}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

fn issue(id: &str, message: impl Into<String>) -> Issue {
    Issue {
        id: Some(id.to_string()),
        message: message.into(),
    }
}

/// True for `tia_<name>.<action>` with lowercase/digit/underscore parts.
pub fn is_valid_tool(tool: &str) -> bool {
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    match tool.split_once('.') {
        Some((t, a)) => t.starts_with("tia_") && t.len() > 4 && ok(t) && ok(a),
        None => false,
    }
}

/// All rule violations of one ledger, in key order.
pub fn check_ledger(ledger: &Ledger, opts: &CheckOptions) -> Vec<Issue> {
    let mut issues = Vec::new();
    if ledger.schema_version != SCHEMA_VERSION {
        issues.push(Issue {
            id: None,
            message: format!("schema_version {} is not {SCHEMA_VERSION}", ledger.schema_version),
        });
    }
    if ledger.tia_version.trim().is_empty() {
        issues.push(Issue {
            id: None,
            message: "tia_version is empty".into(),
        });
    }
    for (id, e) in &ledger.entries {
        if !is_valid_member_id(id) {
            issues.push(issue(id, "key is not a member id (T:/P:/M:/E:/F:)"));
        }
        match e.class {
            CoverageClass::Todo => issues.push(issue(id, "unclassified (todo)")),
            CoverageClass::Typed => {
                match e.tool.as_deref() {
                    None => issues.push(issue(id, "typed entry has no tool")),
                    Some(t) if !is_valid_tool(t) => {
                        issues.push(issue(id, format!("typed tool {t:?} is not tia_<x>.<action>")))
                    }
                    Some(_) => {}
                }
                if e.tests.is_empty() {
                    issues.push(issue(id, "typed entry has no tests"));
                }
                if e.auto {
                    issues.push(issue(id, "typed entry is marked auto (typed is always manual)"));
                }
            }
            CoverageClass::Excluded => {
                if e.reason.as_deref().is_none_or(|r| r.trim().is_empty()) {
                    issues.push(issue(id, "excluded entry has no reason"));
                }
            }
            CoverageClass::Generic => {
                if let Some(mc) = &opts.method_classes
                    && e.kind.is_some_and(|k| k.is_invocable())
                    && !mc.is_classified(id)
                {
                    issues.push(issue(
                        id,
                        "generic method has no entry in policy/method-classes.toml",
                    ));
                }
                if let Some(mc) = &opts.method_classes
                    && e.kind.is_some_and(|k| k.is_invocable())
                    && mc.is_classified(id)
                    && mc.class_of(id).0 == crate::method_classes::Class::D
                {
                    issues.push(issue(
                        id,
                        "class-D method cannot be generic: tia_object never invokes class-D members (ADR-0026); classify it typed or excluded",
                    ));
                }
            }
        }
        if e.class != CoverageClass::Typed && e.tool.is_some() {
            issues.push(issue(
                id,
                format!(
                    "tool is only allowed on typed entries (class {})",
                    e.class.as_str()
                ),
            ));
        }
        if let Some(index) = &opts.tests_index {
            for t in &e.tests {
                if !index.contains(t) {
                    issues.push(issue(id, format!("test {t:?} not found in tests index")));
                }
            }
        }
    }
    issues
}

/// Result of checking one ledger file.
#[derive(Debug, Clone)]
pub struct FileCheck {
    pub path: PathBuf,
    /// `None` when the file could not be parsed (shape error is in `issues`).
    pub stats: Option<LedgerStats>,
    pub issues: Vec<Issue>,
}

impl FileCheck {
    pub fn passed(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Checks one ledger file; parse/shape errors become issues rather than hard errors.
pub fn check_file(path: &Path, opts: &CheckOptions) -> FileCheck {
    match Ledger::load(path) {
        Ok(l) => FileCheck {
            path: path.to_path_buf(),
            stats: Some(LedgerStats::compute(&l)),
            issues: check_ledger(&l, opts),
        },
        Err(e) => FileCheck {
            path: path.to_path_buf(),
            stats: None,
            issues: vec![Issue {
                id: None,
                message: format!("invalid shape: {e}"),
            }],
        },
    }
}

/// Loads a tests index: a JSON array of test id strings.
pub fn load_tests_index(path: &Path) -> Result<BTreeSet<String>> {
    let ids: Vec<String> = parse_json(path, &read_file(path)?)?;
    if ids.iter().any(|s| s.trim().is_empty()) {
        return Err(Error::Invalid(format!("{}: empty test id", path.display())));
    }
    Ok(ids.into_iter().collect())
}

/// AC-082: every non-excluded entry of an in-scope domain has a test — its own `tests`, or for a
/// generic entry a generic-layer test for its domain and kind (`coverage/generic-tests.toml`).
/// Untested entries are reported per (domain, class, kind) group, with one example id each.
/// With a tests index, the generic-layer test ids must exist in it too.
pub fn check_tested(
    ledger: &Ledger,
    generic: &crate::generic_tests::GenericTests,
    tests_index: Option<&BTreeSet<String>>,
) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut untested: std::collections::BTreeMap<(String, &str, String), (usize, &str)> = Default::default();
    for (id, e) in &ledger.entries {
        if !generic.is_in_scope(e.domain) || e.class == CoverageClass::Excluded || generic.is_tested(e) {
            continue;
        }
        let kind = e.kind.map_or("?", |k| k.as_str()).to_string();
        let g = untested
            .entry((e.domain.as_str().to_string(), e.class.as_str(), kind))
            .or_insert((0, id.as_str()));
        g.0 += 1;
    }
    for ((domain, class, kind), (n, example)) in untested {
        issues.push(Issue {
            id: None,
            message: format!(
                "{n} in-scope {class} {kind} entr{} of domain {domain} without a test (e.g. {example}); add a [[test]] to coverage/generic-tests.toml or tests to the entry",
                if n == 1 { "y" } else { "ies" }
            ),
        });
    }
    if let Some(index) = tests_index {
        for t in generic.tests.iter().flat_map(|t| &t.tests) {
            if !index.contains(t) {
                issues.push(Issue {
                    id: None,
                    message: format!("generic-layer test {t:?} not found in tests index"),
                });
            }
        }
    }
    issues
}
