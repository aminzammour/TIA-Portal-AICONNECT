//! `explain(block)`: a structured digest of one block for LLM consumption (JSON, with a JSON Schema).

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::analysis::{BlockMetrics, block_metrics};
use crate::index::{Index, Symbol};
use crate::model::{AccessKind, Block, BlockKind, Member, Scope, SourceFormat};

/// Schema id of [`BlockDigest`].
pub const EXPLAIN_SCHEMA_ID: &str = "tia-analysis/explain/v1";

/// One interface member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemberDigest {
    /// Name.
    pub name: String,
    /// Data type.
    pub datatype: String,
    /// Start value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub init: Option<String>,
    /// Comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// Interface by section.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InterfaceDigest {
    /// Inputs.
    pub inputs: Vec<MemberDigest>,
    /// Outputs.
    pub outputs: Vec<MemberDigest>,
    /// In/outs.
    pub in_outs: Vec<MemberDigest>,
    /// Statics (FB, DB).
    pub statics: Vec<MemberDigest>,
    /// Temps.
    pub temps: Vec<MemberDigest>,
    /// Constants.
    pub constants: Vec<MemberDigest>,
    /// FC return type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_type: Option<String>,
}

/// A called block or instruction with an instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalledDigest {
    /// Callee.
    pub name: String,
    /// Kind (`FB`, `FC`, ...; `instruction` for system FBs such as TON).
    pub kind: String,
    /// Not in the export set.
    pub external: bool,
    /// Instances used.
    pub instances: Vec<String>,
    /// Call sites.
    pub count: usize,
}

/// A PLC tag the block touches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagDigest {
    /// Tag.
    pub name: String,
    /// Address.
    pub address: String,
    /// Data type.
    pub datatype: String,
    /// `read`, `write` or `read_write`.
    pub access: String,
}

/// One network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkDigest {
    /// 1-based number.
    pub index: u32,
    /// Language.
    pub language: String,
    /// Title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Instructions (rendered `Name(pin=value, ...)`).
    pub instructions: Vec<String>,
    /// Operands read.
    pub reads: Vec<String>,
    /// Operands written.
    pub writes: Vec<String>,
    /// Blocks / instructions with instance called.
    pub calls: Vec<String>,
    /// One-line summary.
    pub summary: String,
}

/// Structured digest of a block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlockDigest {
    /// Always [`EXPLAIN_SCHEMA_ID`].
    pub schema: String,
    /// Name.
    pub name: String,
    /// Kind.
    pub kind: BlockKind,
    /// Language.
    pub language: String,
    /// Number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    /// Source file.
    pub file: String,
    /// Source format.
    pub format: SourceFormat,
    /// Title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// DB: FB or UDT it is derived from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_of: Option<String>,
    /// Interface.
    pub interface: InterfaceDigest,
    /// Blocks calling this one.
    pub called_by: Vec<String>,
    /// Instance DBs of this FB.
    pub instance_dbs: Vec<String>,
    /// Blocks / instructions with instance called.
    pub calls: Vec<CalledDigest>,
    /// Instruction usage counts.
    pub instructions: BTreeMap<String, usize>,
    /// PLC tags touched.
    pub tags_touched: Vec<TagDigest>,
    /// Global operands read (tags, DB members, addresses).
    pub globals_read: Vec<String>,
    /// Global operands written.
    pub globals_written: Vec<String>,
    /// Networks.
    pub networks: Vec<NetworkDigest>,
    /// Metrics.
    pub metrics: BlockMetrics,
    /// Heuristic hints about the block's purpose.
    pub purpose_hints: Vec<String>,
}

fn mdig(m: &Member) -> MemberDigest {
    MemberDigest {
        name: m.name.clone(),
        datatype: m.datatype.clone(),
        init: m.init.clone(),
        comment: m.comment.clone(),
    }
}

/// JSON Schema of [`BlockDigest`].
pub fn explain_schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(BlockDigest)).unwrap_or_default()
}

fn name_words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if c == '_' || c == ' ' || c.is_ascii_digit() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_lowercase();
        cur.push(c);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    let prefixes = [
        "FB", "FC", "OB", "DB", "UDT", "T", "LAD", "LADFB", "LADOB", "LADDB",
    ];
    words
        .into_iter()
        .filter(|w| !prefixes.contains(&w.as_str()))
        .collect()
}

/// Digest of `block` (`None` when it is not in the project).
pub fn explain(ix: &Index<'_>, block: &str) -> Option<BlockDigest> {
    let p = ix.project;
    let b: &Block = p.block(block)?;
    let mut iface = InterfaceDigest {
        return_type: b.return_type.clone(),
        ..Default::default()
    };
    for m in &b.members {
        let d = mdig(m);
        match m.section.as_str() {
            "Input" => iface.inputs.push(d),
            "Output" => iface.outputs.push(d),
            "InOut" => iface.in_outs.push(d),
            "Temp" => iface.temps.push(d),
            "Constant" => iface.constants.push(d),
            _ => iface.statics.push(d),
        }
    }
    let mut called_by: BTreeSet<String> = BTreeSet::new();
    let mut calls: BTreeMap<String, CalledDigest> = BTreeMap::new();
    for c in &ix.calls {
        if c.callee.as_deref() == Some(b.name.as_str()) && c.caller != b.name {
            called_by.insert(c.caller.clone());
        }
        if c.caller != b.name {
            continue;
        }
        let (name, kind, external) = match (&c.callee, &c.instruction) {
            (Some(x), _) => (
                x.clone(),
                p.block(x)
                    .map(|y| y.kind.as_str().to_string())
                    .unwrap_or_else(|| "unknown".into()),
                c.external,
            ),
            (None, Some(i)) if c.instance.is_some() => (i.clone(), "instruction".into(), false),
            _ => continue,
        };
        let e = calls.entry(name.clone()).or_insert(CalledDigest {
            name,
            kind,
            external,
            instances: Vec::new(),
            count: 0,
        });
        e.count += 1;
        if let Some(i) = &c.instance
            && !e.instances.contains(i)
        {
            e.instances.push(i.clone());
        }
    }
    let instance_dbs: Vec<String> = p
        .blocks
        .iter()
        .filter(|d| d.kind == BlockKind::InstanceDb && d.db_type.as_deref() == Some(b.name.as_str()))
        .map(|d| d.name.clone())
        .collect();
    let mut instructions: BTreeMap<String, usize> = BTreeMap::new();
    for n in &b.networks {
        for i in &n.instrs {
            if i.name != ":=" && !i.name.starts_with("call:") {
                *instructions.entry(i.name.clone()).or_insert(0) += 1;
            }
        }
    }
    let mut greads = BTreeSet::new();
    let mut gwrites = BTreeSet::new();
    let mut tags: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for u in ix.uses.iter().filter(|u| u.block == b.name) {
        if u.scope != Scope::Local {
            if u.kind.reads() {
                greads.insert(u.operand.clone());
            }
            if u.kind.writes() {
                gwrites.insert(u.operand.clone());
            }
        }
        if let Some(Symbol::Tag { name }) = &u.symbol {
            let e = tags.entry(name.clone()).or_insert((false, false));
            e.0 |= u.kind.reads();
            e.1 |= u.kind.writes();
        }
    }
    // Tags that are the root of a deeper operand (`"Tag".x`) are touched too.
    for u in ix
        .uses
        .iter()
        .filter(|u| u.block == b.name && u.scope == Scope::Global)
    {
        let root = u
            .operand
            .trim_start_matches('"')
            .split('"')
            .next()
            .unwrap_or_default()
            .to_string();
        if p.tag(&root).is_some() && !tags.contains_key(&root) {
            tags.insert(root, (u.kind.reads(), u.kind.writes()));
        }
    }
    let tags_touched: Vec<TagDigest> = tags
        .into_iter()
        .filter_map(|(n, (r, w))| {
            let (_, t) = p.tag(&n)?;
            Some(TagDigest {
                name: t.name.clone(),
                address: t.address.clone(),
                datatype: t.datatype.clone(),
                access: match (r, w) {
                    (true, true) => "read_write",
                    (false, true) => "write",
                    _ => "read",
                }
                .into(),
            })
        })
        .collect();
    let networks: Vec<NetworkDigest> = b
        .networks
        .iter()
        .map(|n| {
            let mut reads = BTreeSet::new();
            let mut writes = BTreeSet::new();
            for a in &n.accesses {
                if a.kind.reads() && a.kind != AccessKind::Instance {
                    reads.insert(a.operand.text());
                }
                if a.kind.writes() && a.kind != AccessKind::Instance {
                    writes.insert(a.operand.text());
                }
            }
            let mut ncalls: Vec<String> = n
                .calls
                .iter()
                .filter_map(|c| {
                    let rc = ix.resolve_call(b, c);
                    rc.callee.or(if c.instance.is_some() {
                        rc.instruction
                    } else {
                        None
                    })
                })
                .collect();
            ncalls.dedup();
            let mut summary = Vec::new();
            if !reads.is_empty() {
                summary.push(format!(
                    "reads {}",
                    reads.iter().cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            if !writes.is_empty() {
                summary.push(format!(
                    "writes {}",
                    writes.iter().cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            if !ncalls.is_empty() {
                summary.push(format!("calls {}", ncalls.join(", ")));
            }
            NetworkDigest {
                index: n.index,
                language: n.language.clone(),
                title: n.title.clone(),
                comment: n.comment.clone(),
                instructions: n.instrs.iter().map(|i| i.render()).collect(),
                reads: reads.into_iter().collect(),
                writes: writes.into_iter().collect(),
                calls: ncalls,
                summary: if summary.is_empty() {
                    "no operands".into()
                } else {
                    summary.join("; ")
                },
            }
        })
        .collect();
    let metrics = block_metrics(b);
    let mut hints = Vec::new();
    if let Some(t) = &b.title {
        hints.push(format!("title: {t}"));
    }
    if let Some(c) = &b.comment {
        hints.push(format!("comment: {c}"));
    }
    let words = name_words(&b.name);
    if !words.is_empty() {
        hints.push(format!("name words: {}", words.join(" ")));
    }
    let has = |names: &[&str]| {
        instructions
            .keys()
            .any(|k| names.iter().any(|n| k.eq_ignore_ascii_case(n)))
    };
    let groups: [(&[&str], &str); 8] = [
        (&["TON", "TOF", "TP", "TONR"], "timing (IEC timers)"),
        (&["CTU", "CTD", "CTUD"], "counting (IEC counters)"),
        (
            &[
                "PBox", "NBox", "PContact", "NContact", "PCoil", "NCoil", "R_TRIG", "F_TRIG",
            ],
            "edge detection",
        ),
        (&["SCoil", "RCoil", "Rs", "Sr"], "latching (set/reset)"),
        (
            &[
                "Add", "Sub", "Mul", "Div", "Calc", "Inc", "Dec", "MAX", "MIN", "LIMIT",
            ],
            "arithmetic",
        ),
        (
            &["Convert", "SCALE_X", "NORM_X", "ROUND", "TRUNC"],
            "conversion / scaling",
        ),
        (&["Eq", "Ne", "Gt", "Ge", "Lt", "Le"], "comparisons"),
        (
            &["Move", "S_Move", "MOVE_BLK", "FillBlockI", "GATHER_BLK"],
            "data moves",
        ),
    ];
    for (names, what) in groups {
        if has(names) {
            hints.push(what.to_string());
        }
    }
    let outs: Vec<String> = tags_touched
        .iter()
        .filter(|t| t.access != "read" && t.address.starts_with("%Q"))
        .map(|t| format!("{} ({})", t.name, t.address))
        .collect();
    if !outs.is_empty() {
        hints.push(format!("drives outputs: {}", outs.join(", ")));
    }
    let ins: Vec<String> = tags_touched
        .iter()
        .filter(|t| t.address.starts_with("%I"))
        .map(|t| format!("{} ({})", t.name, t.address))
        .collect();
    if !ins.is_empty() {
        hints.push(format!("reads inputs: {}", ins.join(", ")));
    }
    let user_calls: Vec<String> = calls
        .values()
        .filter(|c| c.kind != "instruction")
        .map(|c| c.name.clone())
        .collect();
    if !user_calls.is_empty() {
        hints.push(format!("delegates to {}", user_calls.join(", ")));
    }
    if let Some(c) = metrics.cyclomatic
        && c > 1
    {
        hints.push(format!("branching logic (cyclomatic {c})"));
    }
    if b.kind.is_db() {
        hints.push(match &b.db_type {
            Some(t) => format!("data block derived from {t}"),
            None => format!("data block with {} members", b.members.len()),
        });
    }
    if called_by.is_empty() && b.kind != BlockKind::Ob && b.kind.is_code() {
        hints.push("not called by any block in the export set".into());
    }
    Some(BlockDigest {
        schema: EXPLAIN_SCHEMA_ID.into(),
        name: b.name.clone(),
        kind: b.kind,
        language: b.language.clone(),
        number: b.number,
        file: b.file.clone(),
        format: b.format,
        title: b.title.clone(),
        comment: b.comment.clone(),
        instance_of: b.db_type.clone(),
        interface: iface,
        called_by: called_by.into_iter().collect(),
        instance_dbs,
        calls: calls.into_values().collect(),
        instructions,
        tags_touched,
        globals_read: greads.into_iter().collect(),
        globals_written: gwrites.into_iter().collect(),
        networks,
        metrics,
        purpose_hints: hints,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(name_words("FB_MotorControl"), vec!["Motor", "Control"]);
        assert_eq!(name_words("T_LAD_44_call_fc"), vec!["call", "fc"]);
    }
}
