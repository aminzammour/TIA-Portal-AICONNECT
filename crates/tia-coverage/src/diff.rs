//! `diff`: members added / removed / changed between two ledgers (e.g. V21 → V19 porting list).

use serde::Serialize;

use crate::ledger::{Domain, Ledger};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffMember {
    pub id: String,
    pub domain: Domain,
    pub class: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffChange {
    pub id: String,
    pub field: &'static str,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LedgerDiff {
    pub from: String,
    pub to: String,
    /// In `to` but not in `from`.
    pub added: Vec<DiffMember>,
    /// In `from` but not in `to`.
    pub removed: Vec<DiffMember>,
    /// Same id, different signature / kind / obsolete flag.
    pub changed: Vec<DiffChange>,
}

impl LedgerDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

fn member(id: &str, e: &crate::ledger::Entry) -> DiffMember {
    DiffMember {
        id: id.to_string(),
        domain: e.domain,
        class: e.class.as_str().to_string(),
    }
}

pub fn diff(a: &Ledger, b: &Ledger) -> LedgerDiff {
    let mut d = LedgerDiff {
        from: a.tia_version.clone(),
        to: b.tia_version.clone(),
        added: Vec::new(),
        removed: Vec::new(),
        changed: Vec::new(),
    };
    for (id, ea) in &a.entries {
        match b.entries.get(id) {
            None => d.removed.push(member(id, ea)),
            Some(eb) => {
                let show = |s: &Option<String>| s.clone().unwrap_or_default();
                if ea.signature != eb.signature {
                    d.changed.push(DiffChange {
                        id: id.clone(),
                        field: "signature",
                        from: show(&ea.signature),
                        to: show(&eb.signature),
                    });
                }
                if ea.kind != eb.kind {
                    let k =
                        |k: Option<crate::inventory::MemberKind>| k.map_or("", |k| k.as_str()).to_string();
                    d.changed.push(DiffChange {
                        id: id.clone(),
                        field: "kind",
                        from: k(ea.kind),
                        to: k(eb.kind),
                    });
                }
                if ea.obsolete != eb.obsolete {
                    d.changed.push(DiffChange {
                        id: id.clone(),
                        field: "obsolete",
                        from: ea.obsolete.to_string(),
                        to: eb.obsolete.to_string(),
                    });
                }
            }
        }
    }
    for (id, eb) in &b.entries {
        if !a.entries.contains_key(id) {
            d.added.push(member(id, eb));
        }
    }
    d
}

pub fn render_text(d: &LedgerDiff) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(
        s,
        "diff {} -> {}: {} added, {} removed, {} changed",
        d.from,
        d.to,
        d.added.len(),
        d.removed.len(),
        d.changed.len()
    );
    for m in &d.added {
        let _ = writeln!(s, "+ {} [{}] ({})", m.id, m.domain.as_str(), m.class);
    }
    for m in &d.removed {
        let _ = writeln!(s, "- {} [{}] ({})", m.id, m.domain.as_str(), m.class);
    }
    for c in &d.changed {
        let _ = writeln!(s, "~ {} {}: {:?} -> {:?}", c.id, c.field, c.from, c.to);
    }
    s
}
