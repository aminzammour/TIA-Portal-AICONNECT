//! "Where it changed" (ADR-0018): a compact, bounded summary of what one write changed in one
//! block, PLC data type or data block, computed from the block before and after the write.
//!
//! Openness cannot position the TIA editor on a network (docs/verified-facts.md), so the write
//! result says where to look instead: network numbers as TIA shows them (1-based, compile units in
//! document order), titles, a short readable description per network, interface / member changes
//! and, for SCL blocks, changed line ranges of the code section.
//!
//! Built on [`crate::diff`] (semantic: formatting, ids and the export format do not count as
//! changes). Pure Rust, no Siemens types.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::analysis::fingerprints;
use crate::diff::{Change, FieldChange, MemberChange, NetworkChange, diff_block, diff_members};
use crate::load::parse_document;
use crate::model::{Block, Instr, SourceFormat, Unit};

/// Output bounds of one summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SummaryLimits {
    /// Networks listed per block.
    pub networks: usize,
    /// Detail lines per network.
    pub items: usize,
    /// Interface / members listed per block.
    pub members: usize,
    /// SCL line ranges listed per block.
    pub lines: usize,
    /// Characters of one text excerpt (title, SCL line, operand list).
    pub text: usize,
}

impl Default for SummaryLimits {
    fn default() -> Self {
        Self {
            networks: 20,
            items: 5,
            members: 20,
            lines: 20,
            text: 80,
        }
    }
}

/// What happened to the object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObjectChange {
    /// The write created it.
    Created,
    /// It existed and its content changed.
    Modified,
    /// It existed and the write left its content as it was.
    Unchanged,
}

/// What happened to a network, member or line range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ItemChange {
    /// New.
    Added,
    /// Gone.
    Removed,
    /// Content (or title / comment) changed.
    Modified,
    /// Same content at another position.
    Moved,
}

/// One changed network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkSummary {
    /// Network number after the write, as TIA shows it (1-based; absent for a removed network).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    /// Network number before the write, when it differs from `number` (moved / removed / shifted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_number: Option<u32>,
    /// Network title (after the write; before it for a removed network).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What happened.
    pub kind: ItemChange,
    /// Network language (`LAD`, `FBD`, `SCL`, `STL`), when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Short readable description.
    pub summary: String,
    /// The changes, one per line (at most `SummaryLimits::items`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    /// Details left out by the bound.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub details_omitted: usize,
}

/// One changed interface / DB / UDT member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemberSummary {
    /// Section (`Input`, `Output`, `InOut`, `Static`, `Temp`, `Constant`, `None` for UDTs).
    pub section: String,
    /// Member path (`a.b` for struct members).
    pub name: String,
    /// What happened.
    pub kind: ItemChange,
    /// Data type (after the write; before it for a removed member).
    pub datatype: String,
    /// Changed fields, `field: before -> after` (modified members only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// Short readable description.
    pub summary: String,
}

/// A changed range of lines in the code section of an SCL block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LineSummary {
    /// What happened.
    pub kind: ItemChange,
    /// First line after the write (1-based, line 1 = first line after `BEGIN`); for removed lines
    /// the line now at their place.
    pub line: u32,
    /// Lines after the write (0 for removed lines).
    pub lines: u32,
    /// First line before the write.
    pub old_line: u32,
    /// Lines before the write (0 for added lines).
    pub old_lines: u32,
    /// First changed line (after; before for removed lines), trimmed and shortened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Short readable description.
    pub summary: String,
}

/// What one write changed in one block / PLC data type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlockSummary {
    /// Object path (or name).
    pub block: String,
    /// Created / modified / unchanged.
    pub change: ObjectChange,
    /// `OB`, `FB`, `FC`, `GlobalDB`, `InstanceDB`, `ArrayDB` or `UDT`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_type: Option<String>,
    /// Programming language of the block, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Changed block header fields (title, comment, number, language, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldChange>,
    /// Changed networks, in order of the new numbering (removed ones at their old place).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<NetworkSummary>,
    /// Changed networks left out by the bound.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub networks_omitted: usize,
    /// Interface changes (code blocks).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interface: Vec<MemberSummary>,
    /// Member changes (data blocks and PLC data types), start values included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<MemberSummary>,
    /// Interface / member changes left out by the bound.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub members_omitted: usize,
    /// Changed line ranges of the SCL code section (SCL blocks, when the source was compared).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<LineSummary>,
    /// Line ranges left out by the bound.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lines_omitted: usize,
    /// Total networks after the write (code blocks).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_count: Option<u32>,
    /// The export changed in ways the summary does not model (block or member attributes such as
    /// `ExternalVisible`, `HeaderAuthor`): compare the exports for the details.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub other_changes: bool,
    /// Something was left out (see the `*_omitted` counts).
    pub truncated: bool,
    /// One readable line: where it changed.
    pub summary: String,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// One version of an object: its primary export (SimaticML or SCL source) and, for SCL blocks,
/// optionally the SCL source for line ranges.
#[derive(Debug, Clone, Copy)]
pub struct Version<'a> {
    /// Format of `text`.
    pub format: SourceFormat,
    /// The export.
    pub text: &'a str,
    /// SCL source of an SCL block (line ranges); `text` itself when `format` is SCL.
    pub scl_source: Option<&'a str>,
}

impl<'a> Version<'a> {
    /// A SimaticML export.
    pub fn xml(text: &'a str) -> Self {
        Self {
            format: SourceFormat::Xml,
            text,
            scl_source: None,
        }
    }

    /// An SCL / DB / UDT source.
    pub fn scl(text: &'a str) -> Self {
        Self {
            format: SourceFormat::Scl,
            text,
            scl_source: Some(text),
        }
    }
}

/// The block or PLC data type of one export (the first unit of the document).
pub fn parse_object(format: SourceFormat, text: &str) -> Result<Unit, String> {
    parse_document(format, text, "object")?
        .into_iter()
        .find(|u| matches!(u, Unit::Block(_) | Unit::Udt(_)))
        .ok_or_else(|| "the export holds no block or PLC data type".to_owned())
}

/// Programming language and kind of an export, cheap check whether a block is an SCL block.
pub fn object_language(format: SourceFormat, text: &str) -> Option<String> {
    match parse_object(format, text).ok()? {
        Unit::Block(b) => Some(b.language.to_ascii_uppercase()),
        _ => None,
    }
}

/// Summary of one write on one object. `before` is `None` when the write created it.
pub fn summarize(
    path: &str,
    before: Option<Version<'_>>,
    after: Version<'_>,
    limits: &SummaryLimits,
) -> Result<BlockSummary, String> {
    let new = parse_object(after.format, after.text)?;
    let old = before
        .map(|b| parse_object(b.format, b.text))
        .transpose()
        .map_err(|e| format!("before the write: {e}"))?;
    let name = path.rsplit('/').next().unwrap_or(path).to_owned();
    let mut s = BlockSummary {
        block: path.to_owned(),
        change: if old.is_some() {
            ObjectChange::Unchanged
        } else {
            ObjectChange::Created
        },
        block_type: None,
        language: None,
        fields: Vec::new(),
        networks: Vec::new(),
        networks_omitted: 0,
        interface: Vec::new(),
        members: Vec::new(),
        members_omitted: 0,
        lines: Vec::new(),
        lines_omitted: 0,
        network_count: None,
        other_changes: false,
        truncated: false,
        summary: String::new(),
    };
    match (&old, &new) {
        (_, Unit::Udt(nu)) => {
            s.block_type = Some("UDT".into());
            let empty = Vec::new();
            let om = match &old {
                Some(Unit::Udt(ou)) => &ou.members,
                _ => &empty,
            };
            let changes = diff_members(om, &nu.members);
            if old.is_some() && !changes.is_empty() {
                s.change = ObjectChange::Modified;
            }
            let (list, omitted) = members(&changes, &[om, &nu.members], limits);
            s.members = list;
            s.members_omitted = omitted;
        }
        (_, Unit::Block(nb)) => {
            let ob = match &old {
                Some(Unit::Block(b)) => Some(b),
                _ => None,
            };
            block_summary(&mut s, ob, nb, before, after, limits);
        }
        (_, Unit::TagTable(_)) => return Err("a tag table is not a block".into()),
    }
    // Same model, other text in the same format: something the summary does not model changed
    // (block / member attributes such as ExternalVisible, HeaderAuthor).
    if s.change == ObjectChange::Unchanged
        && let Some(b) = before
        && b.format == after.format
        && normalized(b.text) != normalized(after.text)
    {
        s.change = ObjectChange::Modified;
        s.other_changes = true;
    }
    s.truncated = s.networks_omitted + s.members_omitted + s.lines_omitted > 0
        || s.networks.iter().any(|n| n.details_omitted > 0);
    s.summary = summary_line(&name, &s, limits);
    Ok(s)
}

fn block_summary(
    s: &mut BlockSummary,
    ob: Option<&Block>,
    nb: &Block,
    before: Option<Version<'_>>,
    after: Version<'_>,
    limits: &SummaryLimits,
) {
    s.block_type = Some(nb.kind.as_str().to_owned());
    if !nb.language.is_empty() {
        s.language = Some(nb.language.to_ascii_uppercase());
    }
    let scl = nb.language.eq_ignore_ascii_case("SCL");
    let (fields, iface) = match ob {
        Some(ob) => match diff_block(ob, nb) {
            Some(c) => {
                s.change = ObjectChange::Modified;
                (c.fields, c.interface)
            }
            None => (Vec::new(), Vec::new()),
        },
        None => (Vec::new(), diff_members(&[], &nb.members)),
    };
    s.fields = fields
        .into_iter()
        .map(|mut f| {
            f.before = f.before.map(|t| clip(&t, limits.text));
            f.after = f.after.map(|t| clip(&t, limits.text));
            f
        })
        .collect();
    let (list, omitted) = members(
        &iface,
        &[ob.map(|b| b.members.as_slice()).unwrap_or_default(), &nb.members],
        limits,
    );
    if nb.kind.is_db() {
        s.members = list;
    } else {
        s.interface = list;
    }
    s.members_omitted = omitted;
    if nb.kind.is_code() {
        s.network_count = Some(u32::try_from(nb.networks.len()).unwrap_or(u32::MAX));
    }
    // SCL blocks: line ranges of the code section instead of the single "network" of a source.
    let mut networks_from_source = false;
    if scl
        && nb.kind.is_code()
        && let Some(new_src) = after.scl_source
    {
        let old_src = before.and_then(|v| v.scl_source);
        if ob.is_none() || old_src.is_some() {
            let (hunks, omitted) = line_hunks(
                old_src.map(scl_body).unwrap_or_default(),
                scl_body(new_src),
                limits,
            );
            if !hunks.is_empty() && ob.is_some() {
                s.change = ObjectChange::Modified;
            }
            s.lines = hunks;
            s.lines_omitted = omitted;
            networks_from_source = after.format == SourceFormat::Scl;
        }
    }
    if !networks_from_source {
        let old_nets = ob.map(|b| b.networks.as_slice()).unwrap_or_default();
        let mut out = network_summaries(old_nets, &nb.networks, limits);
        if !out.is_empty() && ob.is_some() {
            s.change = ObjectChange::Modified;
        }
        if out.len() > limits.networks {
            s.networks_omitted = out.len() - limits.networks;
            out.truncate(limits.networks);
        }
        s.networks = out;
    }
}

// ------------------------------------------------------------------------------------------------
// networks

type Net = crate::model::Network;

/// Alignment of one network pair (indices into the old / new lists).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pair {
    /// Same content at the matching place (title / comment may differ).
    Same(usize, usize),
    /// Same content at another place.
    Moved(usize, usize),
    /// Other content at the same place between two unchanged networks.
    Modified(usize, usize),
    Added(usize),
    Removed(usize),
}

/// Content key of a network: instructions plus operand uses and literals (so that networks the
/// reader does not model instruction by instruction, e.g. STL, still differ when their operands do).
fn content_key(n: &Net) -> String {
    let mut k = fingerprints(n).0;
    for a in &n.accesses {
        k.push('|');
        k.push_str(&a.operand.text());
    }
    for l in &n.literals {
        k.push('|');
        k.push_str(&l.text);
    }
    k
}

/// LCS on content keys; then unmatched networks with equal content are moves; the rest is paired
/// in order between two anchors (modified), the leftovers are added / removed.
fn align(old: &[Net], new: &[Net]) -> Vec<Pair> {
    let ka: Vec<String> = old.iter().map(content_key).collect();
    let kb: Vec<String> = new.iter().map(content_key).collect();
    let anchors = crate::diff::lcs_keys(&ka, &kb);
    let mut out: Vec<Pair> = anchors.iter().map(|&(i, j)| Pair::Same(i, j)).collect();
    let mut old_used = vec![false; old.len()];
    let mut new_used = vec![false; new.len()];
    for &(i, j) in &anchors {
        old_used[i] = true;
        new_used[j] = true;
    }
    for j in 0..new.len() {
        if new_used[j] {
            continue;
        }
        if let Some(i) = (0..old.len()).find(|&i| !old_used[i] && ka[i] == kb[j]) {
            old_used[i] = true;
            new_used[j] = true;
            out.push(Pair::Moved(i, j));
        }
    }
    // Gaps between anchors: [prev anchor + 1, next anchor).
    let mut bounds: Vec<(usize, usize)> = vec![(0, 0)];
    bounds.extend(anchors.iter().map(|&(i, j)| (i + 1, j + 1)));
    for (k, &(i0, j0)) in bounds.iter().enumerate() {
        let (i1, j1) = anchors.get(k).copied().unwrap_or((old.len(), new.len()));
        let ro: Vec<usize> = (i0..i1).filter(|&i| !old_used[i]).collect();
        let rn: Vec<usize> = (j0..j1).filter(|&j| !new_used[j]).collect();
        let n = ro.len().min(rn.len());
        for p in 0..n {
            out.push(Pair::Modified(ro[p], rn[p]));
        }
        out.extend(ro[n..].iter().map(|&i| Pair::Removed(i)));
        out.extend(rn[n..].iter().map(|&j| Pair::Added(j)));
    }
    out
}

fn network_summaries(old: &[Net], new: &[Net], limits: &SummaryLimits) -> Vec<NetworkSummary> {
    let title = |n: &Net| {
        n.title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(|t| clip(t, limits.text))
    };
    let lang = |n: &Net| Some(n.language.to_ascii_uppercase()).filter(|l| !l.is_empty());
    let mut out: Vec<NetworkSummary> = Vec::new();
    for p in align(old, new) {
        let mut details: Vec<String> = Vec::new();
        let (kind, number, old_number, t, language, summary);
        match p {
            Pair::Same(i, j) => {
                let c = crate::diff::diff_network_pair(&old[i], &new[j]);
                if c.fields.is_empty() {
                    continue;
                }
                details = c.fields.iter().map(|f| field_text(f, limits)).collect();
                kind = ItemChange::Modified;
                number = Some(new[j].index);
                old_number = Some(old[i].index).filter(|o| *o != new[j].index);
                t = title(&new[j]).or_else(|| title(&old[i]));
                language = lang(&new[j]);
                summary = join_clip(&details, 2, limits.text * 2);
            }
            Pair::Moved(i, j) => {
                let c = crate::diff::diff_network_pair(&old[i], &new[j]);
                details = c.fields.iter().map(|f| field_text(f, limits)).collect();
                kind = ItemChange::Moved;
                number = Some(new[j].index);
                old_number = Some(old[i].index);
                t = title(&new[j]).or_else(|| title(&old[i]));
                language = lang(&new[j]);
                summary = if details.is_empty() {
                    format!("moved from network {}", old[i].index)
                } else {
                    format!(
                        "moved from network {}; {}",
                        old[i].index,
                        join_clip(&details, 2, limits.text * 2)
                    )
                };
            }
            Pair::Modified(i, j) => {
                let c = crate::diff::diff_network_pair(&old[i], &new[j]);
                details = modified_details(&c, old, new, limits);
                kind = ItemChange::Modified;
                number = Some(new[j].index);
                old_number = Some(old[i].index).filter(|o| *o != new[j].index);
                t = title(&new[j]).or_else(|| title(&old[i]));
                language = lang(&new[j]);
                summary = if details.is_empty() {
                    "content changed (not modelled instruction by instruction)".into()
                } else {
                    join_clip(&details, 2, limits.text * 2)
                };
            }
            Pair::Added(j) => {
                let n = &new[j];
                details = n.instrs.iter().map(|x| instr_label(x, limits)).collect();
                kind = ItemChange::Added;
                number = Some(n.index);
                old_number = None;
                t = title(n);
                language = lang(n);
                summary = if details.is_empty() {
                    "new network (no modelled instructions)".into()
                } else {
                    format!("new network: {}", join_clip(&details, 3, limits.text * 2))
                };
            }
            Pair::Removed(i) => {
                let n = &old[i];
                kind = ItemChange::Removed;
                number = None;
                old_number = Some(n.index);
                t = title(n);
                language = lang(n);
                let k = n.instrs.len();
                summary = format!("network removed ({k} instruction{})", plural(k));
            }
        }
        let details_omitted = details.len().saturating_sub(limits.items);
        details.truncate(limits.items);
        out.push(NetworkSummary {
            number,
            old_number,
            title: t,
            kind,
            language,
            summary,
            details,
            details_omitted,
        });
    }
    // Order: by the new number; a removed network at its old place (after the new one there).
    out.sort_by_key(|n| (n.number.or(n.old_number).unwrap_or(0), n.number.is_none()));
    out
}

fn modified_details(
    c: &NetworkChange,
    old: &[crate::model::Network],
    new: &[crate::model::Network],
    limits: &SummaryLimits,
) -> Vec<String> {
    let mut d = Vec::new();
    for f in &c.fields {
        d.push(field_text(f, limits));
    }
    let find = |nets: &[crate::model::Network], i: Option<u32>, r: &str| -> Option<Instr> {
        let n = nets.iter().find(|n| Some(n.index) == i)?;
        n.instrs.iter().find(|x| x.render() == r).cloned()
    };
    let label = |x: &Option<Instr>, rendered: &str| {
        x.as_ref()
            .map_or_else(|| clip(rendered, limits.text), |x| instr_label(x, limits))
    };
    // (rendered, parsed, consumed by a replacement)
    let mut removed: Vec<(&String, Option<Instr>, bool)> = c
        .instructions_removed
        .iter()
        .map(|r| (r, find(old, c.old_index, r), false))
        .collect();
    for r in &c.instructions_added {
        let a = find(new, c.new_index, r);
        // Same operands, other instruction: a replacement (coil -> set coil, contact NO -> NC).
        let pair = a.as_ref().filter(|a| !a.operands.is_empty()).and_then(|a| {
            removed
                .iter()
                .position(|(_, x, used)| !used && x.as_ref().is_some_and(|x| x.operands == a.operands))
        });
        match pair {
            Some(p) => {
                removed[p].2 = true;
                d.push(format!(
                    "replaced {} with {}",
                    label(&removed[p].1, removed[p].0),
                    label(&a, r)
                ));
            }
            None => d.push(format!("added {}", label(&a, r))),
        }
    }
    for (r, x, used) in &removed {
        if !used {
            d.push(format!("removed {}", label(x, r)));
        }
    }
    for o in &c.operands_changed {
        let name = o.instruction.split(' ').next().unwrap_or(&o.instruction);
        d.push(format!(
            "{} {}: {} -> {}",
            friendly_name(name, false),
            o.pin,
            o.before
                .as_deref()
                .map_or("(none)".into(), |v| clip(v, limits.text)),
            o.after
                .as_deref()
                .map_or("(none)".into(), |v| clip(v, limits.text)),
        ));
    }
    d
}

fn field_text(f: &FieldChange, limits: &SummaryLimits) -> String {
    match (&f.before, &f.after) {
        (Some(a), Some(b)) => format!(
            "{} \"{}\" -> \"{}\"",
            f.field,
            clip(a, limits.text),
            clip(b, limits.text)
        ),
        (None, Some(b)) => format!("{} set to \"{}\"", f.field, clip(b, limits.text)),
        (Some(_), None) => format!("{} removed", f.field),
        (None, None) => format!("{} changed", f.field),
    }
}

/// Readable name of an instruction (`Contact` -> `NO contact`, `SCoil` -> `set coil`).
fn friendly_name(name: &str, negated: bool) -> String {
    match (name, negated) {
        ("Contact", false) => "NO contact".into(),
        ("Contact", true) => "NC contact".into(),
        ("Coil", false) => "coil".into(),
        ("Coil", true) => "negated coil".into(),
        ("SCoil", _) => "set coil".into(),
        ("RCoil", _) => "reset coil".into(),
        (":=", _) => "assignment".into(),
        (n, _) if n.starts_with("call:") => format!("call {}", &n[5..]),
        (n, true) => format!("negated {n}"),
        (n, false) => n.to_owned(),
    }
}

/// `NO contact "Start"`, `Move (in=#a, out1=#b)`.
fn instr_label(i: &Instr, limits: &SummaryLimits) -> String {
    let name = friendly_name(&i.name, i.negated);
    if let [(p, v)] = i.operands.as_slice()
        && p == "operand"
    {
        return format!("{name} {}", clip(v, limits.text));
    }
    if i.operands.is_empty() {
        return name;
    }
    let ops: Vec<String> = i.operands.iter().map(|(p, v)| format!("{p}={v}")).collect();
    format!("{name} ({})", clip(&ops.join(", "), limits.text))
}

// ------------------------------------------------------------------------------------------------
// members

fn sig_text(datatype: &str, init: Option<&String>) -> String {
    match init {
        Some(v) => format!("{datatype} := {v}"),
        None => datatype.to_owned(),
    }
}

/// Section of a member path: struct members carry `None` in SimaticML; their top-level member's
/// section is meant.
fn section_of(path: &str, own: &str, roots: &[&[crate::model::Member]]) -> String {
    if own != "None" && !own.is_empty() {
        return own.to_owned();
    }
    let root = path.split('.').next().unwrap_or(path);
    roots
        .iter()
        .find_map(|ms| ms.iter().find(|m| m.name == root))
        .map(|m| m.section.clone())
        .unwrap_or_else(|| own.to_owned())
}

/// `Input a` (`a` for UDT members, which have no section).
fn who(section: &str, path: &str) -> String {
    if section.is_empty() || section == "None" {
        path.to_owned()
    } else {
        format!("{section} {path}")
    }
}

fn members(
    changes: &[MemberChange],
    roots: &[&[crate::model::Member]],
    limits: &SummaryLimits,
) -> (Vec<MemberSummary>, usize) {
    // A member removed and one added in the same section with the same type and start value,
    // when that is the only such pair: a rename.
    let key = |s: &crate::diff::MemberSig, p: &str| {
        (
            section_of(p, &s.section, roots),
            s.datatype.trim().to_ascii_lowercase(),
            s.init.clone(),
            p.rsplit_once('.').map(|(parent, _)| parent.to_owned()),
        )
    };
    let mut renamed: Vec<(usize, usize)> = Vec::new();
    for (ri, r) in changes.iter().enumerate() {
        let (Change::Removed, Some(b)) = (r.change, &r.before) else {
            continue;
        };
        let kb = key(b, &r.path);
        let same = |c: &MemberChange, want: Change| {
            c.change == want
                && match if want == Change::Added {
                    &c.after
                } else {
                    &c.before
                } {
                    Some(s) => key(s, &c.path) == kb,
                    None => false,
                }
        };
        let adds: Vec<usize> = (0..changes.len())
            .filter(|&k| same(&changes[k], Change::Added))
            .collect();
        let rems = changes.iter().filter(|c| same(c, Change::Removed)).count();
        if adds.len() == 1 && rems == 1 {
            renamed.push((ri, adds[0]));
        }
    }
    let mut out = Vec::new();
    for (k, c) in changes.iter().enumerate() {
        if renamed.iter().any(|&(_, a)| a == k) {
            continue;
        }
        if let Some(&(_, a)) = renamed.iter().find(|&&(r, _)| r == k) {
            let n = &changes[a];
            let Some(s) = &n.after else { continue };
            let sec = section_of(&n.path, &s.section, roots);
            out.push(MemberSummary {
                section: sec.clone(),
                name: n.path.clone(),
                kind: ItemChange::Modified,
                datatype: s.datatype.clone(),
                fields: vec![format!("name: {} -> {}", c.path, n.path)],
                summary: format!("renamed {} -> {}", who(&sec, &c.path), n.path),
            });
            continue;
        }
        let (kind, sig, fields, summary) = match (c.change, &c.before, &c.after) {
            (Change::Added, _, Some(a)) => (
                ItemChange::Added,
                a,
                Vec::new(),
                format!(
                    "added {} : {}",
                    who(&section_of(&c.path, &a.section, roots), &c.path),
                    sig_text(&a.datatype, a.init.as_ref())
                ),
            ),
            (Change::Removed, Some(b), _) => (
                ItemChange::Removed,
                b,
                Vec::new(),
                format!(
                    "removed {} : {}",
                    who(&section_of(&c.path, &b.section, roots), &c.path),
                    b.datatype
                ),
            ),
            (_, Some(b), Some(a)) => {
                let mut f = Vec::new();
                let mut push = |name: &str, x: Option<&str>, y: Option<&str>| {
                    if x != y {
                        f.push(format!(
                            "{name}: {} -> {}",
                            x.map_or("(none)".into(), |v| clip(v, limits.text)),
                            y.map_or("(none)".into(), |v| clip(v, limits.text))
                        ));
                    }
                };
                if b.section != a.section {
                    push("section", Some(&b.section), Some(&a.section));
                }
                if b.datatype.trim() != a.datatype.trim() {
                    push("type", Some(&b.datatype), Some(&a.datatype));
                }
                push("start value", b.init.as_deref(), a.init.as_deref());
                push("comment", b.comment.as_deref(), a.comment.as_deref());
                let w = who(&section_of(&c.path, &a.section, roots), &c.path);
                let summary = if f.is_empty() {
                    format!("changed {w}")
                } else {
                    format!("{w}: {}", f.join(", "))
                };
                (ItemChange::Modified, a, f, summary)
            }
            _ => continue,
        };
        out.push(MemberSummary {
            section: section_of(&c.path, &sig.section, roots),
            name: c.path.clone(),
            kind,
            datatype: sig.datatype.clone(),
            fields,
            summary,
        });
    }
    let omitted = out.len().saturating_sub(limits.members);
    out.truncate(limits.members);
    (out, omitted)
}

// ------------------------------------------------------------------------------------------------
// SCL lines

/// The code section of an SCL block source: the lines after the first `BEGIN` line up to the
/// block end keyword (the TIA SCL editor shows them from line 1).
pub fn scl_body(src: &str) -> Vec<&str> {
    let lines: Vec<&str> = src.lines().map(|l| l.trim_end_matches('\r')).collect();
    let Some(begin) = lines.iter().position(|l| l.trim().eq_ignore_ascii_case("BEGIN")) else {
        return Vec::new();
    };
    let end = lines
        .iter()
        .rposition(|l| {
            let t = l.trim_start().to_ascii_uppercase();
            t.starts_with("END_FUNCTION") || t.starts_with("END_ORGANIZATION_BLOCK")
        })
        .filter(|e| *e > begin)
        .unwrap_or(lines.len());
    lines[begin + 1..end].to_vec()
}

const MAX_LCS_CELLS: usize = 4_000_000;

/// Changed line ranges between two versions of an SCL code section.
pub fn line_hunks(old: Vec<&str>, new: Vec<&str>, limits: &SummaryLimits) -> (Vec<LineSummary>, usize) {
    let norm = |l: &str| l.trim_end().to_owned();
    let a: Vec<String> = old.iter().map(|l| norm(l)).collect();
    let b: Vec<String> = new.iter().map(|l| norm(l)).collect();
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    let (ma, mb) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    // Matched pairs (indices into ma / mb), LCS when affordable.
    let pairs: Vec<(usize, usize)> = if ma.is_empty() || mb.is_empty() {
        Vec::new()
    } else if ma.len().saturating_mul(mb.len()) <= MAX_LCS_CELLS {
        lcs_pairs(ma, mb)
    } else {
        Vec::new()
    };
    let mut hunks = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    let emit = |i0: usize, i1: usize, j0: usize, j1: usize, hunks: &mut Vec<LineSummary>| {
        if i0 == i1 && j0 == j1 {
            return;
        }
        let (dl, il) = (i1 - i0, j1 - j0);
        let kind = match (dl, il) {
            (0, _) => ItemChange::Added,
            (_, 0) => ItemChange::Removed,
            _ => ItemChange::Modified,
        };
        let line = u32::try_from(pre + j0 + 1).unwrap_or(u32::MAX);
        let old_line = u32::try_from(pre + i0 + 1).unwrap_or(u32::MAX);
        let text = if il > 0 { &mb[j0] } else { &ma[i0] };
        let text = Some(clip(text.trim(), limits.text)).filter(|t| !t.is_empty());
        let range = |start: u32, n: usize| {
            if n <= 1 {
                format!("line {start}")
            } else {
                format!("lines {start}-{}", start as usize + n - 1)
            }
        };
        let summary = match kind {
            ItemChange::Added => format!("{}: {il} line{} added", range(line, il), plural(il)),
            ItemChange::Removed => format!(
                "{dl} line{} removed before line {line} (were {})",
                plural(dl),
                range(old_line, dl)
            ),
            _ => format!(
                "{}: {il} line{} replace {dl} (were {})",
                range(line, il),
                plural(il),
                range(old_line, dl)
            ),
        };
        hunks.push(LineSummary {
            kind,
            line,
            lines: u32::try_from(il).unwrap_or(u32::MAX),
            old_line,
            old_lines: u32::try_from(dl).unwrap_or(u32::MAX),
            text,
            summary,
        });
    };
    for (pi, pj) in pairs {
        emit(i, pi, j, pj, &mut hunks);
        i = pi + 1;
        j = pj + 1;
    }
    emit(i, ma.len(), j, mb.len(), &mut hunks);
    let omitted = hunks.len().saturating_sub(limits.lines);
    hunks.truncate(limits.lines);
    (hunks, omitted)
}

/// Text with line endings and trailing blanks normalized (exports compared as text).
fn normalized(s: &str) -> String {
    s.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn lcs_pairs(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    let (n, m) = (a.len(), b.len());
    let w = m + 1;
    let mut t = vec![0u32; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i * w + j] = if a[i] == b[j] {
                t[(i + 1) * w + j + 1] + 1
            } else {
                t[(i + 1) * w + j].max(t[i * w + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((i, j));
            i += 1;
            j += 1;
        } else if t[(i + 1) * w + j] >= t[i * w + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

// ------------------------------------------------------------------------------------------------
// text

/// Shortens `s` to at most `max` characters (an ellipsis marks the cut).
pub fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
    t.push('…');
    t
}

fn join_clip(items: &[String], n: usize, max: usize) -> String {
    let mut s = items.iter().take(n).cloned().collect::<Vec<_>>().join("; ");
    if items.len() > n {
        s.push_str(&format!("; +{} more", items.len() - n));
    }
    clip(&s, max)
}

fn network_label(n: &NetworkSummary) -> String {
    let num = match (n.number, n.old_number, n.kind) {
        (None, Some(o), _) => format!("network {o} (old numbering)"),
        (Some(x), _, _) => format!("network {x}"),
        _ => "network ?".into(),
    };
    match &n.title {
        Some(t) => format!("{num} \"{t}\""),
        None => num,
    }
}

fn summary_line(name: &str, s: &BlockSummary, limits: &SummaryLimits) -> String {
    let mut parts: Vec<String> = Vec::new();
    match s.change {
        ObjectChange::Unchanged => return format!("{name}: no change in the block content"),
        ObjectChange::Created => {
            let what = match s.network_count {
                Some(n) => format!("{n} network{}", plural(n as usize)),
                None => {
                    let n = s.members.len() + s.interface.len() + s.members_omitted;
                    format!("{n} member{}", plural(n))
                }
            };
            return format!("{name}: created ({what})");
        }
        ObjectChange::Modified => {}
    }
    for f in &s.fields {
        parts.push(format!("block {}", field_text(f, limits)));
    }
    for n in s.networks.iter().take(4) {
        let what = match n.kind {
            ItemChange::Added => "added".to_owned(),
            ItemChange::Removed => "removed".to_owned(),
            ItemChange::Moved => format!("moved from network {}", n.old_number.unwrap_or(0)),
            ItemChange::Modified => format!("modified ({})", clip(&n.summary, limits.text)),
        };
        parts.push(format!("{} {what}", network_label(n)));
    }
    let more_nets = s.networks.len().saturating_sub(4) + s.networks_omitted;
    if more_nets > 0 {
        parts.push(format!("{more_nets} more network{}", plural(more_nets)));
    }
    for l in s.lines.iter().take(3) {
        parts.push(l.summary.clone());
    }
    let more_lines = s.lines.len().saturating_sub(3) + s.lines_omitted;
    if more_lines > 0 {
        parts.push(format!("{more_lines} more line range{}", plural(more_lines)));
    }
    let ms: Vec<&MemberSummary> = s.interface.iter().chain(s.members.iter()).collect();
    if !ms.is_empty() {
        let label = if s.interface.is_empty() {
            "members"
        } else {
            "interface"
        };
        let mut t = ms
            .iter()
            .take(3)
            .map(|m| m.summary.clone())
            .collect::<Vec<_>>()
            .join(", ");
        let more = ms.len().saturating_sub(3) + s.members_omitted;
        if more > 0 {
            t.push_str(&format!(", +{more} more"));
        }
        parts.push(format!("{label}: {t}"));
    }
    if s.other_changes || parts.is_empty() {
        parts.push(
            "block or member attributes changed (not itemized: no network, interface or member change)"
                .into(),
        );
    }
    format!("{name}: {}", parts.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_hunks_kinds_and_numbers() {
        let l = SummaryLimits::default();
        let old = vec!["a", "b", "c", "d"];
        let new = vec!["a", "B", "c", "x", "y", "d"];
        let (h, o) = line_hunks(old.clone(), new, &l);
        assert_eq!(o, 0);
        assert_eq!(h.len(), 2);
        assert_eq!(
            (h[0].kind, h[0].line, h[0].lines, h[0].old_line),
            (ItemChange::Modified, 2, 1, 2)
        );
        assert_eq!((h[1].kind, h[1].line, h[1].lines), (ItemChange::Added, 4, 2));
        let (h, _) = line_hunks(old, vec!["a", "d"], &l);
        assert_eq!(h.len(), 1);
        assert_eq!(
            (h[0].kind, h[0].line, h[0].old_line, h[0].old_lines),
            (ItemChange::Removed, 2, 2, 2)
        );
        let (h, _) = line_hunks(vec!["x"], vec!["x"], &l);
        assert!(h.is_empty());
    }

    #[test]
    fn scl_body_is_the_code_section() {
        let src =
            "FUNCTION \"F\" : Void\nVAR_INPUT\n a : Bool;\nEND_VAR\n\nBEGIN\n\t#q := #a;\n\nEND_FUNCTION\n";
        assert_eq!(scl_body(src), vec!["\t#q := #a;", ""]);
    }

    #[test]
    fn clip_marks_the_cut() {
        assert_eq!(clip("abcdef", 4), "abc…");
        assert_eq!(clip(" ab ", 4), "ab");
    }
}
