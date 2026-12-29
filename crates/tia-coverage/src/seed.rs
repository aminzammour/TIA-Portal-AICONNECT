//! Merge a raw inventory into a ledger.
//!
//! * New members: class from `rules.toml` (first match); otherwise types, properties and fields
//!   → `generic`; methods and constructors → `generic` if `policy/method-classes.toml` has an
//!   explicit or pattern entry for them, else `todo`; events → `todo`. Such entries carry
//!   `auto: true`.
//! * Existing `auto` entries are re-evaluated with the same logic (so new rules / method classes
//!   take effect); existing manual entries (no `auto`) keep class, tool, reason and tests.
//! * Domain, kind, signature and obsolete are always refreshed from the inventory and
//!   `domains.toml`.
//! * Members no longer in the inventory are removed and reported.

use serde::Serialize;

use crate::domains::DomainRules;
use crate::error::{Error, Result};
use crate::inventory::{Member, MemberKind, RawInventory};
use crate::ledger::{CoverageClass, Entry, Ledger};
use crate::method_classes::MethodClasses;
use crate::rules::{ClassRules, RuleClass};

/// Rule sets used for seeding.
#[derive(Debug, Clone, Copy)]
pub struct SeedContext<'a> {
    pub domains: &'a DomainRules,
    pub rules: &'a ClassRules,
    pub methods: &'a MethodClasses,
}

/// What a seed run changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SeedOutcome {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Auto entries whose class changed: (id, old, new).
    pub reclassified: Vec<(String, CoverageClass, CoverageClass)>,
    /// Existing entries whose signature, kind or obsolete flag changed.
    pub updated: Vec<String>,
    pub kept_manual: usize,
}

impl SeedOutcome {
    pub fn is_noop(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.reclassified.is_empty()
            && self.updated.is_empty()
    }
}

/// Reason of a class-D method that no typed action covers (ADR-0026: the generic layer refuses class D).
pub const D_EXCLUDED_REASON: &str = "class D (online / device / credentials): tia_object never invokes class-D members (ADR-0026); no typed action yet";

/// Class (and reason) seed assigns to a member without a manual classification.
pub fn auto_class(member: &Member, ctx: &SeedContext<'_>) -> (CoverageClass, Option<String>) {
    if let Some(rule) = ctx.rules.classify(member) {
        return match rule.class {
            RuleClass::Generic => (CoverageClass::Generic, None),
            RuleClass::Excluded => (CoverageClass::Excluded, rule.reason.clone()),
        };
    }
    let class = match member.kind {
        MemberKind::Type | MemberKind::Property | MemberKind::Field => CoverageClass::Generic,
        MemberKind::Method | MemberKind::Constructor => {
            if ctx.methods.is_classified(&member.id) {
                // ADR-0026: tia_object never invokes class-D members, so they are not reachable generically.
                if ctx.methods.class_of(&member.id).0 == crate::method_classes::Class::D {
                    return (CoverageClass::Excluded, Some(D_EXCLUDED_REASON.to_owned()));
                }
                CoverageClass::Generic
            } else {
                CoverageClass::Todo
            }
        }
        MemberKind::Event => CoverageClass::Todo,
    };
    (class, None)
}

fn opt_signature(m: &Member) -> Option<String> {
    if m.signature.is_empty() {
        None
    } else {
        Some(m.signature.clone())
    }
}

/// Merges `inventory` into `ledger` (or a new ledger) and returns the result with a change log.
pub fn seed(
    ledger: Option<Ledger>,
    inventory: &RawInventory,
    ctx: &SeedContext<'_>,
) -> Result<(Ledger, SeedOutcome)> {
    inventory
        .validate()
        .map_err(|e| Error::Invalid(format!("invalid inventory: {}", e.join("; "))))?;
    let mut old = ledger.unwrap_or_else(|| Ledger::new(inventory.tia_version.clone()));
    if old.tia_version != inventory.tia_version {
        return Err(Error::Invalid(format!(
            "ledger is for {} but inventory is for {}",
            old.tia_version, inventory.tia_version
        )));
    }
    let mut out = SeedOutcome::default();
    let mut new = Ledger::new(inventory.tia_version.clone());
    for m in &inventory.members {
        let domain = ctx.domains.domain_of(&m.type_name);
        let entry = match old.entries.remove(&m.id) {
            None => {
                out.added.push(m.id.clone());
                let (class, reason) = auto_class(m, ctx);
                Entry {
                    class,
                    tool: None,
                    reason,
                    tests: Vec::new(),
                    domain,
                    kind: Some(m.kind),
                    signature: opt_signature(m),
                    obsolete: m.obsolete,
                    auto: true,
                }
            }
            Some(mut e) => {
                if e.kind != Some(m.kind) || e.signature != opt_signature(m) || e.obsolete != m.obsolete {
                    out.updated.push(m.id.clone());
                }
                e.kind = Some(m.kind);
                e.signature = opt_signature(m);
                e.obsolete = m.obsolete;
                e.domain = domain;
                if e.auto {
                    let (class, reason) = auto_class(m, ctx);
                    if class != e.class {
                        out.reclassified.push((m.id.clone(), e.class, class));
                    }
                    e.class = class;
                    e.reason = reason;
                    e.tool = None;
                } else {
                    out.kept_manual += 1;
                }
                e
            }
        };
        new.entries.insert(m.id.clone(), entry);
    }
    out.removed = old.entries.into_keys().collect();
    out.added.sort();
    out.updated.sort();
    out.reclassified.sort();
    Ok((new, out))
}
