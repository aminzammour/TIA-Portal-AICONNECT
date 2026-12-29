//! `refactor_rename_symbol` planner (SPEC §6.4): every reachable occurrence of a symbol in the
//! export set becomes an exact text edit (SCL source, SD document, SimaticML attribute/element),
//! declarations of tags and blocks also become worker operations, and what cannot be reached from
//! PLC exports is listed. Applying the plan (snapshot, import, compile, rollback) is the MCP
//! layer's job.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::index::{Index, OwnerKind, RefKind, Reference, Symbol, xml_escape};
use crate::lex::{is_plain_ident, quote_global, tokenize};
use crate::model::{Location, SourceFormat};

/// One text replacement.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct TextEdit {
    /// File (relative to the export directory).
    pub file: String,
    /// Format.
    pub format: SourceFormat,
    /// Block / UDT / tag table the file holds.
    pub unit: String,
    /// Byte offset in the file (UTF-8 BOM included when present).
    pub start: usize,
    /// End byte offset.
    pub end: usize,
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub column: u32,
    /// Text replaced (must match the file).
    pub old: String,
    /// Replacement.
    pub new: String,
    /// What the occurrence is.
    pub kind: RefKind,
}

/// An operation for the worker (declarations that live in the TIA project rather than in a file).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkerOp {
    /// Worker method.
    pub method: String,
    /// Parameters.
    pub params: serde_json::Value,
}

/// An occurrence the plan cannot rewrite.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct Unreachable {
    /// `hmi`, `other_plcs`, `libraries`, `watch_force_tables`, `unverified_format`, `comment_mention`,
    /// `unresolved_path`, `no_text_occurrence`.
    pub category: String,
    /// Detail.
    pub detail: String,
    /// Where (concrete findings only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
}

/// A unit whose source must be re-imported after the edits.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct AffectedUnit {
    /// Unit.
    pub unit: String,
    /// File.
    pub file: String,
    /// Format.
    pub format: SourceFormat,
}

/// The rename plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RenamePlan {
    /// Symbol id.
    pub symbol: String,
    /// Old simple name.
    pub old_name: String,
    /// New simple name.
    pub new_name: String,
    /// Text edits (sorted by file, offset; non-overlapping).
    pub edits: Vec<TextEdit>,
    /// Worker operations (tag / block declarations).
    pub worker_ops: Vec<WorkerOp>,
    /// Files to re-import.
    pub affected: Vec<AffectedUnit>,
    /// Occurrences outside reach (static categories always listed, then concrete findings).
    pub unreachable: Vec<Unreachable>,
    /// Problems that block the rename (empty = ok).
    pub conflicts: Vec<String>,
    /// No conflicts and no concrete unreachable occurrence inside the export set.
    pub complete: bool,
}

fn static_unreachable(sym: &Symbol) -> Vec<Unreachable> {
    let mut v = vec![
        Unreachable {
            category: "hmi".into(),
            detail: "HMI tags, screens and scripts referencing PLC symbols are not part of PLC exports"
                .into(),
            location: None,
        },
        Unreachable {
            category: "other_plcs".into(),
            detail:
                "other PLCs, OPC UA / web server configuration and communication partners are not analysed"
                    .into(),
            location: None,
        },
        Unreachable {
            category: "libraries".into(),
            detail: "library types and master copies are not updated".into(),
            location: None,
        },
        Unreachable {
            category: "watch_force_tables".into(),
            detail:
                "watch tables, force tables and traces are not exported; cross-check with xref.tag_usages"
                    .into(),
            location: None,
        },
    ];
    if matches!(sym, Symbol::Member { .. }) {
        v.retain(|u| u.category != "libraries");
    }
    v
}

fn conflicts(ix: &Index<'_>, sym: &Symbol, new: &str) -> Vec<String> {
    let p = ix.project;
    let mut c = Vec::new();
    if new.trim().is_empty() || new != new.trim() {
        c.push("new name is empty or has leading/trailing spaces".into());
    }
    if new.contains('"') || new.chars().any(|ch| ch.is_control()) {
        c.push("new name contains a double quote or a control character".into());
    }
    if new.chars().count() > 128 {
        c.push("new name is longer than 128 characters".into());
    }
    if sym.name() == new {
        c.push("new name equals the old name".into());
    }
    match sym {
        Symbol::Tag { name } | Symbol::Block { name } => {
            let exists = |n: &str| p.tag(n).is_some() || p.block(n).is_some();
            if !exists(name) {
                c.push(format!("{sym} is not in the export set"));
            }
            if exists(new) && !new.eq_ignore_ascii_case(name) {
                c.push(format!("a tag or block named {new:?} already exists"));
            }
        }
        Symbol::Udt { name } => {
            if p.udt(name).is_none() {
                c.push(format!("{sym} is not in the export set"));
            }
            if p.udt(new).is_some() && !new.eq_ignore_ascii_case(name) {
                c.push(format!("a PLC data type named {new:?} already exists"));
            }
        }
        Symbol::Member { .. } => {
            if !ix.symbols.iter().any(|s| &s.symbol == sym) {
                c.push(format!("{sym} is not declared in the export set"));
            }
            let parent = sym_parent(sym);
            let sibling = ix.symbols.iter().any(|s| {
                matches!((&s.symbol, &parent), (Symbol::Member { owner_kind, owner, path }, Some((ok, o, base)))
                    if owner_kind == ok && owner == o && path.eq_ignore_ascii_case(&join(base, new)))
            });
            if sibling {
                c.push(format!(
                    "a member named {new:?} already exists next to {}",
                    sym.name()
                ));
            }
        }
    }
    c
}

fn join(base: &str, n: &str) -> String {
    if base.is_empty() {
        n.to_string()
    } else {
        format!("{base}.{n}")
    }
}

fn sym_parent(sym: &Symbol) -> Option<(OwnerKind, String, String)> {
    match sym {
        Symbol::Member {
            owner_kind,
            owner,
            path,
        } => {
            let base = path
                .rsplit_once('.')
                .map(|(b, _)| b.to_string())
                .unwrap_or_default();
            Some((*owner_kind, owner.clone(), base))
        }
        _ => None,
    }
}

/// Replacement for one occurrence, or an error message when the text does not match.
fn replacement(r: &Reference, old_text: &str, old: &str, new: &str) -> Result<String, String> {
    match r.format {
        SourceFormat::Xml => {
            if old_text.contains("&quot;") {
                let from = format!("&quot;{}&quot;", xml_escape_inner(old));
                if old_text.eq_ignore_ascii_case(&from) {
                    return Ok(format!("&quot;{}&quot;", xml_escape_inner(new)));
                }
                return Err(format!("expected {from:?}, found {old_text:?}"));
            }
            if old_text.eq_ignore_ascii_case(&xml_escape_inner(old)) {
                Ok(xml_escape_inner(new))
            } else {
                Err(format!("expected {old:?}, found {old_text:?}"))
            }
        }
        _ => {
            let quoted = old_text.starts_with('"');
            let bare = old_text.trim_matches('"');
            if !bare.eq_ignore_ascii_case(old) {
                return Err(format!("expected {old:?}, found {old_text:?}"));
            }
            if quoted {
                Ok(quote_global(new))
            } else if is_plain_ident(new) {
                Ok(new.to_string())
            } else if r.kind == RefKind::Parameter {
                Err(format!("parameter name {new:?} must be a plain identifier"))
            } else {
                Ok(quote_global(new))
            }
        }
    }
}

fn xml_escape_inner(s: &str) -> String {
    xml_escape(s)
}

/// Plans renaming `sym` to `new_name`.
pub fn plan_rename(ix: &Index<'_>, sym: &Symbol, new_name: &str) -> RenamePlan {
    let p = ix.project;
    let old = sym.name().to_string();
    let mut plan = RenamePlan {
        symbol: sym.id(),
        old_name: old.clone(),
        new_name: new_name.to_string(),
        edits: Vec::new(),
        worker_ops: Vec::new(),
        affected: Vec::new(),
        unreachable: static_unreachable(sym),
        conflicts: conflicts(ix, sym, new_name),
        complete: false,
    };
    let mut concrete: Vec<Unreachable> = Vec::new();
    let mut seen: BTreeSet<(String, usize)> = BTreeSet::new();
    for r in ix.references(sym) {
        if r.unverified {
            concrete.push(Unreachable {
                category: "unverified_format".into(),
                detail: format!(
                    "{:?} reference in a network format not verified against real exports",
                    r.kind
                ),
                location: Some(r.location.clone()),
            });
            continue;
        }
        let Some(span) = r.span else {
            let covered = matches!(
                (sym, r.kind, r.format),
                (Symbol::Tag { .. }, RefKind::Declaration, SourceFormat::TagsJson)
                    | (_, RefKind::Call | RefKind::TypeUse, SourceFormat::TagsJson)
            ) || (r.kind == RefKind::Call && r.span.is_none());
            if !covered {
                concrete.push(Unreachable {
                    category: "no_text_occurrence".into(),
                    detail: format!("{:?} reference without a textual occurrence", r.kind),
                    location: Some(r.location.clone()),
                });
            }
            continue;
        };
        let Some(text) = p.texts.get(&r.location.file) else {
            continue;
        };
        let Some(old_text) = text.get(span.start..span.end) else {
            continue;
        };
        if !seen.insert((r.location.file.clone(), span.start)) {
            continue;
        }
        match replacement(r, old_text, &old, new_name) {
            Ok(new) => {
                let bom = p
                    .files
                    .iter()
                    .find(|f| f.path == r.location.file)
                    .is_some_and(|f| f.bom);
                let off = if bom { 3 } else { 0 };
                plan.edits.push(TextEdit {
                    file: r.location.file.clone(),
                    format: r.format,
                    unit: r.location.unit.clone(),
                    start: span.start + off,
                    end: span.end + off,
                    line: span.line,
                    column: span.col,
                    old: old_text.to_string(),
                    new,
                    kind: r.kind,
                });
            }
            Err(e) => plan
                .conflicts
                .push(format!("{}:{}: {e}", r.location.file, span.line)),
        }
    }
    // Declarations held by the project, not by files.
    match sym {
        Symbol::Tag { name } => {
            if let Some((t, _)) = p.tag(name) {
                plan.worker_ops.push(WorkerOp {
                    method: "tags.rename_tag".into(),
                    params: serde_json::json!({"table": t.name, "name": name, "new_name": new_name}),
                });
            }
        }
        Symbol::Block { name } => {
            plan.worker_ops.push(WorkerOp {
                method: "blocks.rename".into(),
                params: serde_json::json!({"path": name, "new_name": new_name}),
            });
        }
        Symbol::Udt { name } => {
            // Tags typed with the UDT: their data type is a project attribute, set through the worker.
            for t in &p.tag_tables {
                for g in &t.tags {
                    if crate::model::type_ref(&g.datatype).is_some_and(|x| x.eq_ignore_ascii_case(name))
                        || g.datatype.eq_ignore_ascii_case(name)
                    {
                        plan.worker_ops.push(WorkerOp {
                            method: "tags.set_tag".into(),
                            params: serde_json::json!({"table": t.name, "name": g.name, "datatype": quote_global(new_name)}),
                        });
                    }
                }
            }
        }
        Symbol::Member { .. } => {}
    }
    // Possible references the resolver could not attribute (unresolved path prefix).
    if let Symbol::Member { .. } = sym {
        for b in &p.blocks {
            for n in &b.networks {
                for a in &n.accesses {
                    let chain = ix.resolve(b, &a.operand);
                    for (i, c) in a.operand.components.iter().enumerate().skip(1) {
                        if c.name.eq_ignore_ascii_case(&old) && chain[i].is_none() {
                            concrete.push(Unreachable {
                                category: "unresolved_path".into(),
                                detail: format!(
                                    "{} may refer to {} (type not resolvable from the export set)",
                                    a.operand.text(),
                                    sym
                                ),
                                location: Some(a.location.clone()),
                            });
                        }
                    }
                }
            }
        }
    }
    // Mentions in comments (SCL / SD).
    for f in &p.files {
        if !matches!(f.format, SourceFormat::Scl | SourceFormat::Sd) {
            continue;
        }
        let Some(text) = p.texts.get(&f.path) else {
            continue;
        };
        for c in tokenize(text).comments {
            if contains_word(&c.text, &old) {
                concrete.push(Unreachable {
                    category: "comment_mention".into(),
                    detail: format!("comment mentions {old:?} (not edited)"),
                    location: Some(Location {
                        file: f.path.clone(),
                        unit: String::new(),
                        network: None,
                        line: Some(c.line),
                        part: None,
                    }),
                });
            }
        }
    }
    concrete.sort();
    concrete.dedup();
    let blocking = concrete.iter().any(|u| u.category != "comment_mention");
    plan.unreachable.extend(concrete);
    plan.edits.sort();
    let mut aff: BTreeSet<AffectedUnit> = BTreeSet::new();
    for e in &plan.edits {
        aff.insert(AffectedUnit {
            unit: e.unit.clone(),
            file: e.file.clone(),
            format: e.format,
        });
    }
    plan.affected = aff.into_iter().collect();
    plan.complete = plan.conflicts.is_empty() && !blocking;
    plan
}

fn contains_word(hay: &str, w: &str) -> bool {
    let hl = hay.to_ascii_lowercase();
    let wl = w.to_ascii_lowercase();
    let mut from = 0;
    while let Some(pos) = hl[from..].find(&wl) {
        let s = from + pos;
        let e = s + wl.len();
        let before = hl[..s].chars().next_back();
        let after = hl[e..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if boundary(before) && boundary(after) {
            return true;
        }
        from = e;
    }
    false
}

/// Applies the text edits of `plan` to `content` of `file` (testing / previews). Offsets are file
/// offsets (BOM included).
pub fn apply_edits(plan: &RenamePlan, file: &str, content: &str) -> Result<String, String> {
    let mut edits: Vec<&TextEdit> = plan.edits.iter().filter(|e| e.file == file).collect();
    edits.sort_by_key(|e| std::cmp::Reverse(e.start));
    let mut s = content.to_string();
    let mut last = usize::MAX;
    for e in edits {
        if e.end > last {
            return Err(format!("overlapping edits at {}", e.start));
        }
        if s.get(e.start..e.end) != Some(e.old.as_str()) {
            return Err(format!("{file}:{}: text does not match {:?}", e.line, e.old));
        }
        s.replace_range(e.start..e.end, &e.new);
        last = e.start;
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_boundaries() {
        assert!(contains_word("starts the Motor here", "motor"));
        assert!(!contains_word("MotorOn", "Motor"));
    }
}
