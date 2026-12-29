//! Semantic diff between two export sets (two exports, two projects, or project vs snapshot):
//! blocks, interfaces, networks (aligned by content, compared at instruction/operand level), UDTs
//! and tags. Formatting and the export format (SimaticML vs SD) do not count as changes.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::analysis::fingerprints;
use crate::model::{Block, Instr, Member, Network, Project, Udt};

/// Change kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// Only in the new set.
    Added,
    /// Only in the old set.
    Removed,
    /// In both, different.
    Changed,
}

/// A changed scalar field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FieldChange {
    /// Field.
    pub field: String,
    /// Old value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// New value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// Member signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemberSig {
    /// Section.
    pub section: String,
    /// Data type.
    pub datatype: String,
    /// Start value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub init: Option<String>,
    /// Comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// Interface / UDT member change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemberChange {
    /// Member path (`a.b`).
    pub path: String,
    /// Change.
    pub change: Change,
    /// Old signature.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<MemberSig>,
    /// New signature.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<MemberSig>,
}

/// Operand change on an instruction present in both versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OperandChange {
    /// Instruction (rendered key).
    pub instruction: String,
    /// Pin.
    pub pin: String,
    /// Old value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// New value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// Network change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkChange {
    /// Change.
    pub change: Change,
    /// Old network number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_index: Option<u32>,
    /// New network number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_index: Option<u32>,
    /// Title / comment / language changes.
    pub fields: Vec<FieldChange>,
    /// Instructions only in the new network.
    pub instructions_added: Vec<String>,
    /// Instructions only in the old network.
    pub instructions_removed: Vec<String>,
    /// Operand changes on instructions present in both.
    pub operands_changed: Vec<OperandChange>,
}

/// Block change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlockChange {
    /// Block.
    pub name: String,
    /// Change.
    pub change: Change,
    /// Header fields (kind, language, number, instance_of, return_type, title, comment).
    pub fields: Vec<FieldChange>,
    /// Interface changes.
    pub interface: Vec<MemberChange>,
    /// Network changes.
    pub networks: Vec<NetworkChange>,
}

/// UDT change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UdtChange {
    /// UDT.
    pub name: String,
    /// Change.
    pub change: Change,
    /// Member changes.
    pub members: Vec<MemberChange>,
}

/// Tag change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagChange {
    /// Tag.
    pub name: String,
    /// Change.
    pub change: Change,
    /// Field changes (table, datatype, address, comment).
    pub fields: Vec<FieldChange>,
}

/// Counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffSummary {
    /// Objects added.
    pub added: usize,
    /// Objects removed.
    pub removed: usize,
    /// Objects changed.
    pub changed: usize,
    /// Objects unchanged.
    pub unchanged: usize,
}

/// Semantic diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectDiff {
    /// Hash of the old export set.
    pub old_hash: String,
    /// Hash of the new export set.
    pub new_hash: String,
    /// Block changes (sorted by name).
    pub blocks: Vec<BlockChange>,
    /// UDT changes.
    pub udts: Vec<UdtChange>,
    /// Tag changes.
    pub tags: Vec<TagChange>,
    /// Counts over blocks, UDTs and tags.
    pub summary: DiffSummary,
}

fn field(out: &mut Vec<FieldChange>, name: &str, a: Option<String>, b: Option<String>) {
    if a != b {
        out.push(FieldChange {
            field: name.into(),
            before: a,
            after: b,
        });
    }
}

fn flatten(ms: &[Member], base: &str, out: &mut BTreeMap<String, MemberSig>) {
    for m in ms {
        let path = if base.is_empty() {
            m.name.clone()
        } else {
            format!("{base}.{}", m.name)
        };
        out.insert(
            path.clone(),
            MemberSig {
                section: m.section.clone(),
                datatype: m.datatype.clone(),
                init: m.init.clone(),
                comment: m.comment.clone(),
            },
        );
        // Only STRUCT members are declared here; expanded instance / UDT / system-type members
        // (SimaticML) are copies of another declaration and are not diffed.
        let lower = m.datatype.trim().to_ascii_lowercase();
        if lower == "struct" || (lower.starts_with("array") && lower.ends_with(" struct")) {
            flatten(&m.children, &path, out);
        }
    }
}

/// Normalizes a data type for comparison (`_.X` and `"X"` are the same type).
fn norm_type(t: &str) -> String {
    match crate::model::type_ref(t) {
        Some(r) if !t.to_ascii_lowercase().starts_with("array") => format!("\"{r}\""),
        _ => t
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase(),
    }
}

/// Member diff.
pub fn diff_members(old: &[Member], new: &[Member]) -> Vec<MemberChange> {
    let mut a = BTreeMap::new();
    let mut b = BTreeMap::new();
    flatten(old, "", &mut a);
    flatten(new, "", &mut b);
    let mut out = Vec::new();
    for (k, va) in &a {
        match b.get(k) {
            None => out.push(MemberChange {
                path: k.clone(),
                change: Change::Removed,
                before: Some(va.clone()),
                after: None,
            }),
            Some(vb) => {
                let same = va.section == vb.section
                    && norm_type(&va.datatype) == norm_type(&vb.datatype)
                    && va.init == vb.init
                    && va.comment == vb.comment;
                if !same {
                    out.push(MemberChange {
                        path: k.clone(),
                        change: Change::Changed,
                        before: Some(va.clone()),
                        after: Some(vb.clone()),
                    });
                }
            }
        }
    }
    for (k, vb) in &b {
        if !a.contains_key(k) {
            out.push(MemberChange {
                path: k.clone(),
                change: Change::Added,
                before: None,
                after: Some(vb.clone()),
            });
        }
    }
    out
}

fn instr_key(i: &Instr) -> String {
    let mut k = i.name.clone();
    for (p, v) in &i.operands {
        if p == "instance" || (i.name == ":=" && p == "lhs") {
            k.push_str(&format!(" {p}={v}"));
        }
    }
    k
}

/// Instruction-level comparison of two versions of a network.
fn diff_instrs(old: &Network, new: &Network, nc: &mut NetworkChange) {
    let mut a: Vec<&Instr> = old.instrs.iter().collect();
    let mut b: Vec<&Instr> = new.instrs.iter().collect();
    // Remove identical instructions (multiset).
    a.retain(|x| {
        if let Some(p) = b.iter().position(|y| y == x) {
            b.remove(p);
            false
        } else {
            true
        }
    });
    // Same key (name + instance / assignment target): operand changes.
    let mut rest_a = Vec::new();
    for x in a {
        let k = instr_key(x);
        if let Some(p) = b.iter().position(|y| instr_key(y) == k && y.negated == x.negated) {
            let y = b.remove(p);
            let mut pins: Vec<&String> = x
                .operands
                .iter()
                .chain(y.operands.iter())
                .map(|(p, _)| p)
                .collect();
            pins.sort();
            pins.dedup();
            for pin in pins {
                let va = x.operands.iter().find(|(p, _)| p == pin).map(|(_, v)| v.clone());
                let vb = y.operands.iter().find(|(p, _)| p == pin).map(|(_, v)| v.clone());
                if va != vb {
                    nc.operands_changed.push(OperandChange {
                        instruction: k.clone(),
                        pin: pin.clone(),
                        before: va,
                        after: vb,
                    });
                }
            }
        } else {
            rest_a.push(x);
        }
    }
    nc.instructions_removed = rest_a.iter().map(|x| x.render()).collect();
    nc.instructions_added = b.iter().map(|x| x.render()).collect();
}

fn lcs(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    let (n, m) = (a.len(), b.len());
    let mut t = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i][j] = if a[i] == b[j] {
                t[i + 1][j + 1] + 1
            } else {
                t[i + 1][j].max(t[i][j + 1])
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
        } else if t[i + 1][j] >= t[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

fn net_fields(a: &Network, b: &Network) -> Vec<FieldChange> {
    let mut f = Vec::new();
    field(&mut f, "title", a.title.clone(), b.title.clone());
    field(&mut f, "comment", a.comment.clone(), b.comment.clone());
    if !a.language.eq_ignore_ascii_case(&b.language) {
        field(
            &mut f,
            "language",
            Some(a.language.clone()),
            Some(b.language.clone()),
        );
    }
    f
}

fn empty_nc(change: Change, o: Option<u32>, n: Option<u32>) -> NetworkChange {
    NetworkChange {
        change,
        old_index: o,
        new_index: n,
        fields: Vec::new(),
        instructions_added: Vec::new(),
        instructions_removed: Vec::new(),
        operands_changed: Vec::new(),
    }
}

/// Comparison of two versions of one network (`Change::Changed`; fields and instruction lists empty
/// when they are equal).
pub fn diff_network_pair(a: &Network, b: &Network) -> NetworkChange {
    let mut nc = empty_nc(Change::Changed, Some(a.index), Some(b.index));
    nc.fields = net_fields(a, b);
    diff_instrs(a, b, &mut nc);
    nc
}

/// Longest common subsequence of two key lists: matched `(i, j)` index pairs in order.
pub fn lcs_keys(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    lcs(a, b)
}

/// Network diff: LCS alignment on content fingerprints, unmatched networks between anchors are
/// paired in order as "changed", the rest added/removed.
pub fn diff_networks(old: &[Network], new: &[Network]) -> Vec<NetworkChange> {
    let fa: Vec<String> = old.iter().map(|n| fingerprints(n).0).collect();
    let fb: Vec<String> = new.iter().map(|n| fingerprints(n).0).collect();
    let anchors = lcs(&fa, &fb);
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    let flush = |i0: usize, i1: usize, j0: usize, j1: usize, out: &mut Vec<NetworkChange>| {
        let pairs = (i1 - i0).min(j1 - j0);
        for k in 0..pairs {
            let (a, b) = (&old[i0 + k], &new[j0 + k]);
            let mut nc = empty_nc(Change::Changed, Some(a.index), Some(b.index));
            nc.fields = net_fields(a, b);
            diff_instrs(a, b, &mut nc);
            out.push(nc);
        }
        for a in &old[i0 + pairs..i1] {
            let mut nc = empty_nc(Change::Removed, Some(a.index), None);
            nc.instructions_removed = a.instrs.iter().map(|x| x.render()).collect();
            out.push(nc);
        }
        for b in &new[j0 + pairs..j1] {
            let mut nc = empty_nc(Change::Added, None, Some(b.index));
            nc.instructions_added = b.instrs.iter().map(|x| x.render()).collect();
            out.push(nc);
        }
    };
    for (ai, bj) in anchors {
        flush(i, ai, j, bj, &mut out);
        let f = net_fields(&old[ai], &new[bj]);
        if !f.is_empty() {
            let mut nc = empty_nc(Change::Changed, Some(old[ai].index), Some(new[bj].index));
            nc.fields = f;
            out.push(nc);
        }
        i = ai + 1;
        j = bj + 1;
    }
    flush(i, old.len(), j, new.len(), &mut out);
    out
}

/// Diff of two versions of a block (`None` when semantically equal).
pub fn diff_block(a: &Block, b: &Block) -> Option<BlockChange> {
    let mut fields = Vec::new();
    field(
        &mut fields,
        "kind",
        Some(a.kind.as_str().into()),
        Some(b.kind.as_str().into()),
    );
    field(
        &mut fields,
        "language",
        Some(a.language.to_ascii_uppercase()),
        Some(b.language.to_ascii_uppercase()),
    );
    if a.number.is_some() && b.number.is_some() {
        field(
            &mut fields,
            "number",
            a.number.map(|x| x.to_string()),
            b.number.map(|x| x.to_string()),
        );
    }
    field(&mut fields, "instance_of", a.db_type.clone(), b.db_type.clone());
    field(
        &mut fields,
        "return_type",
        a.return_type.as_deref().map(norm_type),
        b.return_type.as_deref().map(norm_type),
    );
    field(&mut fields, "title", a.title.clone(), b.title.clone());
    field(&mut fields, "comment", a.comment.clone(), b.comment.clone());
    let interface = diff_members(&a.members, &b.members);
    let networks = diff_networks(&a.networks, &b.networks);
    (!fields.is_empty() || !interface.is_empty() || !networks.is_empty()).then(|| BlockChange {
        name: b.name.clone(),
        change: Change::Changed,
        fields,
        interface,
        networks,
    })
}

fn udt_change(a: &Udt, b: &Udt) -> Option<UdtChange> {
    let members = diff_members(&a.members, &b.members);
    (!members.is_empty()).then(|| UdtChange {
        name: b.name.clone(),
        change: Change::Changed,
        members,
    })
}

/// Semantic diff of two export sets.
pub fn diff_projects(old: &Project, new: &Project) -> ProjectDiff {
    let mut s = DiffSummary::default();
    let mut blocks = Vec::new();
    for a in &old.blocks {
        match new.blocks.iter().find(|b| b.name == a.name) {
            None => {
                s.removed += 1;
                blocks.push(BlockChange {
                    name: a.name.clone(),
                    change: Change::Removed,
                    fields: Vec::new(),
                    interface: Vec::new(),
                    networks: Vec::new(),
                });
            }
            Some(b) => match diff_block(a, b) {
                Some(c) => {
                    s.changed += 1;
                    blocks.push(c);
                }
                None => s.unchanged += 1,
            },
        }
    }
    for b in &new.blocks {
        if !old.blocks.iter().any(|a| a.name == b.name) {
            s.added += 1;
            blocks.push(BlockChange {
                name: b.name.clone(),
                change: Change::Added,
                fields: Vec::new(),
                interface: diff_members(&[], &b.members),
                networks: diff_networks(&[], &b.networks),
            });
        }
    }
    blocks.sort_by(|x, y| x.name.cmp(&y.name));
    let mut udts = Vec::new();
    for a in &old.udts {
        match new.udts.iter().find(|b| b.name == a.name) {
            None => {
                s.removed += 1;
                udts.push(UdtChange {
                    name: a.name.clone(),
                    change: Change::Removed,
                    members: Vec::new(),
                });
            }
            Some(b) => match udt_change(a, b) {
                Some(c) => {
                    s.changed += 1;
                    udts.push(c);
                }
                None => s.unchanged += 1,
            },
        }
    }
    for b in &new.udts {
        if !old.udts.iter().any(|a| a.name == b.name) {
            s.added += 1;
            udts.push(UdtChange {
                name: b.name.clone(),
                change: Change::Added,
                members: diff_members(&[], &b.members),
            });
        }
    }
    udts.sort_by(|x, y| x.name.cmp(&y.name));
    let tag_map = |p: &Project| {
        let mut m = BTreeMap::new();
        for t in &p.tag_tables {
            for g in &t.tags {
                m.insert(g.name.clone(), (t.name.clone(), g.clone()));
            }
        }
        m
    };
    let (ta, tb) = (tag_map(old), tag_map(new));
    let mut tags = Vec::new();
    for (k, (ta_name, a)) in &ta {
        match tb.get(k) {
            None => {
                s.removed += 1;
                tags.push(TagChange {
                    name: k.clone(),
                    change: Change::Removed,
                    fields: Vec::new(),
                });
            }
            Some((tb_name, b)) => {
                let mut f = Vec::new();
                field(&mut f, "table", Some(ta_name.clone()), Some(tb_name.clone()));
                field(
                    &mut f,
                    "datatype",
                    Some(a.datatype.clone()),
                    Some(b.datatype.clone()),
                );
                field(
                    &mut f,
                    "address",
                    Some(a.address.clone()),
                    Some(b.address.clone()),
                );
                field(&mut f, "comment", a.comment.clone(), b.comment.clone());
                if f.is_empty() {
                    s.unchanged += 1;
                } else {
                    s.changed += 1;
                    tags.push(TagChange {
                        name: k.clone(),
                        change: Change::Changed,
                        fields: f,
                    });
                }
            }
        }
    }
    for (k, (tname, b)) in &tb {
        if !ta.contains_key(k) {
            s.added += 1;
            let mut f = Vec::new();
            field(&mut f, "table", None, Some(tname.clone()));
            field(&mut f, "datatype", None, Some(b.datatype.clone()));
            field(&mut f, "address", None, Some(b.address.clone()));
            tags.push(TagChange {
                name: k.clone(),
                change: Change::Added,
                fields: f,
            });
        }
    }
    ProjectDiff {
        old_hash: old.hash.clone(),
        new_hash: new.hash.clone(),
        blocks,
        udts,
        tags,
        summary: s,
    }
}
