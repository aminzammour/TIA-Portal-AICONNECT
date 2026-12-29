//! Cross-reference analyses over an [`Index`]: call graph, read/write map, unused objects,
//! duplicate networks and metrics.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::index::{Index, RefKind, Symbol};
use crate::model::{AccessKind, Block, BlockKind, Location, Network, Scope};

// ---------------------------------------------------------------------------------------------
// Call graph
// ---------------------------------------------------------------------------------------------

/// A call graph edge (all calls from `caller` to `callee`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CallEdge {
    /// Caller.
    pub caller: String,
    /// Callee.
    pub callee: String,
    /// Number of call sites.
    pub count: usize,
    /// Instances used (`"IDB"`, `#inst`).
    pub instances: Vec<String>,
    /// Call sites.
    pub locations: Vec<Location>,
}

/// A call graph node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CallNode {
    /// Block name.
    pub name: String,
    /// Block kind (absent for blocks outside the export set).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<BlockKind>,
    /// Not in the export set.
    pub external: bool,
    /// Longest call chain below this block (0 = calls no user block); cycles are cut.
    pub depth: u32,
    /// Callers.
    pub callers: Vec<String>,
    /// Callees.
    pub callees: Vec<String>,
}

/// Call graph of user blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CallGraph {
    /// Nodes (sorted).
    pub nodes: Vec<CallNode>,
    /// Edges (sorted).
    pub edges: Vec<CallEdge>,
    /// Roots: OBs, or (without OBs) code blocks nobody calls.
    pub roots: Vec<String>,
    /// Maximum call depth from a root (OB → FC → FB = 2).
    pub max_depth: u32,
    /// Recursion cycles (strongly connected components with a cycle), each sorted.
    pub cycles: Vec<Vec<String>>,
}

/// Builds the call graph.
pub fn call_graph(ix: &Index<'_>) -> CallGraph {
    let p = ix.project;
    let mut edges: BTreeMap<(String, String), CallEdge> = BTreeMap::new();
    for c in &ix.calls {
        let Some(callee) = &c.callee else { continue };
        let e = edges
            .entry((c.caller.clone(), callee.clone()))
            .or_insert_with(|| CallEdge {
                caller: c.caller.clone(),
                callee: callee.clone(),
                count: 0,
                instances: Vec::new(),
                locations: Vec::new(),
            });
        e.count += 1;
        if let Some(i) = &c.instance
            && !e.instances.contains(i)
        {
            e.instances.push(i.clone());
        }
        e.locations.push(c.location.clone());
    }
    let mut names: BTreeSet<String> = p
        .blocks
        .iter()
        .filter(|b| b.kind.is_code())
        .map(|b| b.name.clone())
        .collect();
    for (a, b) in edges.keys() {
        names.insert(a.clone());
        names.insert(b.clone());
    }
    let names: Vec<String> = names.into_iter().collect();
    let pos: HashMap<&str, usize> = names.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); names.len()];
    let mut radj: Vec<Vec<usize>> = vec![Vec::new(); names.len()];
    for (a, b) in edges.keys() {
        let (ia, ib) = (pos[a.as_str()], pos[b.as_str()]);
        adj[ia].push(ib);
        radj[ib].push(ia);
    }
    let sccs = tarjan(&adj);
    let mut comp = vec![0usize; names.len()];
    for (ci, s) in sccs.iter().enumerate() {
        for &v in s {
            comp[v] = ci;
        }
    }
    let mut cycles: Vec<Vec<String>> = sccs
        .iter()
        .filter(|s| s.len() > 1 || adj[s[0]].contains(&s[0]))
        .map(|s| {
            let mut v: Vec<String> = s.iter().map(|&i| names[i].clone()).collect();
            v.sort();
            v
        })
        .collect();
    cycles.sort();
    // Tarjan emits SCCs in reverse topological order: callees before callers.
    let mut cdepth = vec![0u32; sccs.len()];
    for (ci, s) in sccs.iter().enumerate() {
        let mut d = 0;
        for &v in s {
            for &w in &adj[v] {
                if comp[w] != ci {
                    d = d.max(cdepth[comp[w]] + 1);
                }
            }
        }
        cdepth[ci] = d;
    }
    let mut roots: Vec<String> = p
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Ob)
        .map(|b| b.name.clone())
        .collect();
    if roots.is_empty() {
        roots = names
            .iter()
            .enumerate()
            .filter(|(i, n)| radj[*i].is_empty() && p.block(n).is_some_and(|b| b.kind.is_code()))
            .map(|(_, n)| n.clone())
            .collect();
    }
    let max_depth = roots
        .iter()
        .filter_map(|r| pos.get(r.as_str()))
        .map(|&i| cdepth[comp[i]])
        .max()
        .unwrap_or(0);
    let nodes = names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let b = p.block(n);
            let mut callers: Vec<String> = radj[i].iter().map(|&j| names[j].clone()).collect();
            let mut callees: Vec<String> = adj[i].iter().map(|&j| names[j].clone()).collect();
            callers.sort();
            callers.dedup();
            callees.sort();
            callees.dedup();
            CallNode {
                name: n.clone(),
                kind: b.map(|b| b.kind),
                external: b.is_none(),
                depth: cdepth[comp[i]],
                callers,
                callees,
            }
        })
        .collect();
    CallGraph {
        nodes,
        edges: edges.into_values().collect(),
        roots,
        max_depth,
        cycles,
    }
}

/// Tarjan's strongly connected components (reverse topological order).
fn tarjan(adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    struct S<'a> {
        adj: &'a [Vec<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        out: Vec<Vec<usize>>,
    }
    fn visit(s: &mut S<'_>, v: usize) {
        s.index[v] = Some(s.next);
        s.low[v] = s.next;
        s.next += 1;
        s.stack.push(v);
        s.on[v] = true;
        for k in 0..s.adj[v].len() {
            let w = s.adj[v][k];
            match s.index[w] {
                None => {
                    visit(s, w);
                    s.low[v] = s.low[v].min(s.low[w]);
                }
                Some(iw) if s.on[w] => s.low[v] = s.low[v].min(iw),
                _ => {}
            }
        }
        if Some(s.low[v]) == s.index[v] {
            let mut c = Vec::new();
            while let Some(w) = s.stack.pop() {
                s.on[w] = false;
                c.push(w);
                if w == v {
                    break;
                }
            }
            s.out.push(c);
        }
    }
    let n = adj.len();
    let mut s = S {
        adj,
        index: vec![None; n],
        low: vec![0; n],
        on: vec![false; n],
        stack: Vec::new(),
        next: 0,
        out: Vec::new(),
    };
    for v in 0..n {
        if s.index[v].is_none() {
            visit(&mut s, v);
        }
    }
    s.out
}

// ---------------------------------------------------------------------------------------------
// Read/write map
// ---------------------------------------------------------------------------------------------

/// A read or write site.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct RwSite {
    /// Block.
    pub block: String,
    /// Where.
    pub location: Location,
}

/// Readers and writers of one global operand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OperandRw {
    /// Deepest resolved symbol.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<Symbol>,
    /// Read sites.
    pub readers: Vec<RwSite>,
    /// Write sites.
    pub writers: Vec<RwSite>,
}

/// What one block reads and writes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlockRw {
    /// Operands read (locals and globals).
    pub reads: BTreeSet<String>,
    /// Operands written.
    pub writes: BTreeSet<String>,
}

/// Read/write map.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RwMap {
    /// Global operands (tags, DB members, absolute addresses) by canonical text.
    pub globals: BTreeMap<String, OperandRw>,
    /// Per block.
    pub blocks: BTreeMap<String, BlockRw>,
}

/// Builds the read/write map. Instance uses count as read and write; unknown uses as reads.
pub fn rw_map(ix: &Index<'_>) -> RwMap {
    let mut m = RwMap::default();
    for b in &ix.project.blocks {
        if b.kind.is_code() {
            m.blocks.entry(b.name.clone()).or_default();
        }
    }
    for u in &ix.uses {
        let br = m.blocks.entry(u.block.clone()).or_default();
        if u.kind.reads() {
            br.reads.insert(u.operand.clone());
        }
        if u.kind.writes() {
            br.writes.insert(u.operand.clone());
        }
        if u.scope != Scope::Local {
            let g = m.globals.entry(u.operand.clone()).or_insert_with(|| OperandRw {
                symbol: u.symbol.clone(),
                readers: Vec::new(),
                writers: Vec::new(),
            });
            let site = RwSite {
                block: u.block.clone(),
                location: u.location.clone(),
            };
            if u.kind.reads() {
                g.readers.push(site.clone());
            }
            if u.kind.writes() {
                g.writers.push(site);
            }
        }
    }
    for g in m.globals.values_mut() {
        g.readers.sort();
        g.readers.dedup();
        g.writers.sort();
        g.writers.dedup();
    }
    m
}

// ---------------------------------------------------------------------------------------------
// Unused
// ---------------------------------------------------------------------------------------------

/// An unused object.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct UnusedItem {
    /// Name.
    pub name: String,
    /// Kind (`FB`, `FC`, `GlobalDB`, `InstanceDB`, `tag`, `UDT`).
    pub kind: String,
    /// Why.
    pub reason: String,
}

/// Unused objects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Unused {
    /// FB/FC/global DBs never referenced (OBs excluded).
    pub blocks: Vec<UnusedItem>,
    /// Blocks not reachable from any OB (only when the set contains an OB).
    pub unreachable_blocks: Vec<UnusedItem>,
    /// Instance DBs never used, or whose FB is missing.
    pub instance_dbs: Vec<UnusedItem>,
    /// Tags never referenced.
    pub tags: Vec<UnusedItem>,
    /// UDTs never used as a type.
    pub udts: Vec<UnusedItem>,
}

fn external_use_count(ix: &Index<'_>, sym: &Symbol, own_unit: &str) -> usize {
    ix.refs
        .iter()
        .filter(|r| {
            &r.symbol == sym
                && !matches!(r.kind, RefKind::Declaration | RefKind::DeclarationCopy)
                && r.location.unit != own_unit
        })
        .count()
}

/// Finds unused blocks, tags, instance DBs and UDTs.
pub fn unused(ix: &Index<'_>, cg: &CallGraph) -> Unused {
    let p = ix.project;
    let mut u = Unused::default();
    for b in &p.blocks {
        let sym = Symbol::Block { name: b.name.clone() };
        let n = external_use_count(ix, &sym, &b.name);
        match b.kind {
            BlockKind::Ob => {}
            BlockKind::InstanceDb => {
                let fb_missing = b.db_type.as_ref().is_none_or(|f| p.block(f).is_none());
                if n == 0 {
                    u.instance_dbs.push(UnusedItem {
                        name: b.name.clone(),
                        kind: b.kind.as_str().into(),
                        reason: "never called or accessed".into(),
                    });
                } else if fb_missing {
                    u.instance_dbs.push(UnusedItem {
                        name: b.name.clone(),
                        kind: b.kind.as_str().into(),
                        reason: format!(
                            "FB {} not in the export set",
                            b.db_type
                                .as_deref()
                                .map(|f| format!("{f:?}"))
                                .unwrap_or_else(|| "(unknown)".into())
                        ),
                    });
                }
            }
            _ if n == 0 => u.blocks.push(UnusedItem {
                name: b.name.clone(),
                kind: b.kind.as_str().into(),
                reason: "never called, accessed or used as a type".into(),
            }),
            _ => {}
        }
    }
    for tt in &p.tag_tables {
        for t in &tt.tags {
            let sym = Symbol::Tag { name: t.name.clone() };
            if external_use_count(ix, &sym, "") == 0 {
                u.tags.push(UnusedItem {
                    name: t.name.clone(),
                    kind: "tag".into(),
                    reason: format!("not referenced ({})", tt.name),
                });
            }
        }
    }
    for t in &p.udts {
        let sym = Symbol::Udt { name: t.name.clone() };
        if external_use_count(ix, &sym, &t.name) == 0 {
            u.udts.push(UnusedItem {
                name: t.name.clone(),
                kind: "UDT".into(),
                reason: "not used as a data type".into(),
            });
        }
    }
    // Reachability from OBs.
    if p.blocks.iter().any(|b| b.kind == BlockKind::Ob) {
        let mut reach: BTreeSet<String> = BTreeSet::new();
        let mut stack: Vec<String> = cg.roots.clone();
        while let Some(n) = stack.pop() {
            if !reach.insert(n.clone()) {
                continue;
            }
            if let Some(node) = cg.nodes.iter().find(|x| x.name == n) {
                stack.extend(node.callees.iter().cloned());
            }
            // Multi-instance FB types used by a reachable block are reachable too.
            for r in ix
                .refs
                .iter()
                .filter(|r| r.location.unit == n && r.kind == RefKind::TypeUse)
            {
                if let Symbol::Block { name } = &r.symbol {
                    stack.push(name.clone());
                }
            }
        }
        let mut reach_db: BTreeSet<String> = BTreeSet::new();
        for r in &ix.refs {
            if reach.contains(&r.location.unit)
                && !matches!(r.kind, RefKind::Declaration | RefKind::DeclarationCopy)
                && let Symbol::Block { name } = &r.symbol
            {
                reach_db.insert(name.clone());
            }
        }
        for b in &p.blocks {
            let ok = if b.kind.is_code() {
                reach.contains(&b.name)
            } else {
                reach_db.contains(&b.name)
            };
            if !ok && b.kind != BlockKind::Ob {
                u.unreachable_blocks.push(UnusedItem {
                    name: b.name.clone(),
                    kind: b.kind.as_str().into(),
                    reason: "not reachable from any OB".into(),
                });
            }
        }
    }
    u.blocks.sort();
    u.unreachable_blocks.sort();
    u.instance_dbs.sort();
    u.tags.sort();
    u.udts.sort();
    u
}

/// Interface members of `b` never used inside `b` (and, for FB statics/outputs, nowhere else).
pub fn unused_members(ix: &Index<'_>, b: &Block) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for m in &b.members {
        if matches!(m.section.as_str(), "Return") {
            continue;
        }
        let sym = Symbol::Member {
            owner_kind: crate::index::OwnerKind::Block,
            owner: b.name.clone(),
            path: m.name.clone(),
        };
        let used = ix.refs.iter().any(|r| {
            r.symbol == sym
                && !matches!(
                    r.kind,
                    RefKind::Declaration | RefKind::DeclarationCopy | RefKind::Parameter
                )
        });
        if !used {
            out.push((m.name.clone(), m.section.clone()));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Fingerprints and duplicates
// ---------------------------------------------------------------------------------------------

fn is_graphic(n: &Network) -> bool {
    n.control.is_none()
}

fn locals_erased(v: &str) -> String {
    // `#name` / `#"name"` → `#_`.
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars().peekable();
    while let Some(c) = it.next() {
        if c == '#'
            && it
                .peek()
                .is_some_and(|n| n.is_alphabetic() || *n == '_' || *n == '"')
        {
            out.push_str("#_");
            if it.peek() == Some(&'"') {
                it.next();
                for x in it.by_ref() {
                    if x == '"' {
                        break;
                    }
                }
            } else {
                while it.peek().is_some_and(|n| n.is_alphanumeric() || *n == '_') {
                    it.next();
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Exact and structural (locals erased) fingerprints of a network. Graphic networks are compared
/// as instruction multisets (format independent: a SimaticML and an SD export of the same network
/// give the same fingerprint); SCL bodies as ordered statement lists.
pub fn fingerprints(n: &Network) -> (String, String) {
    let mut exact: Vec<String> = n.instrs.iter().map(|i| i.render()).collect();
    if is_graphic(n) {
        exact.sort();
    }
    let structural: Vec<String> = {
        let mut v: Vec<String> = exact.iter().map(|s| locals_erased(s)).collect();
        if is_graphic(n) {
            v.sort();
        }
        v
    };
    let h = |v: &[String]| {
        let mut s = Sha256::new();
        for x in v {
            s.update(x.as_bytes());
            s.update([0x1f]);
        }
        hex::encode(&s.finalize()[..12])
    };
    (h(&exact), h(&structural))
}

/// A group of duplicate networks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DuplicateGroup {
    /// `exact` (same operands) or `structural` (same up to local variable names).
    pub kind: String,
    /// Fingerprint.
    pub fingerprint: String,
    /// Instructions per network.
    pub instructions: usize,
    /// Networks.
    pub networks: Vec<Location>,
}

/// Duplicate networks with at least `min_instructions` instructions. A structural group is only
/// reported when it is not already an exact group.
pub fn duplicates(ix: &Index<'_>, min_instructions: usize) -> Vec<DuplicateGroup> {
    let mut exact: BTreeMap<String, (usize, Vec<Location>)> = BTreeMap::new();
    let mut structural: BTreeMap<String, (usize, Vec<Location>, BTreeSet<String>)> = BTreeMap::new();
    for b in &ix.project.blocks {
        for n in &b.networks {
            if n.instrs.len() < min_instructions.max(1) {
                continue;
            }
            let (e, s) = fingerprints(n);
            let loc = Location {
                file: b.file.clone(),
                unit: b.name.clone(),
                network: Some(n.index),
                line: n.line,
                part: None,
            };
            let x = exact.entry(e.clone()).or_insert((n.instrs.len(), Vec::new()));
            x.1.push(loc.clone());
            let y = structural
                .entry(s)
                .or_insert((n.instrs.len(), Vec::new(), BTreeSet::new()));
            y.1.push(loc);
            y.2.insert(e);
        }
    }
    let mut out = Vec::new();
    for (fp, (n, locs)) in exact {
        if locs.len() > 1 {
            out.push(DuplicateGroup {
                kind: "exact".into(),
                fingerprint: fp,
                instructions: n,
                networks: locs,
            });
        }
    }
    for (fp, (n, locs, exacts)) in structural {
        if locs.len() > 1 && exacts.len() > 1 {
            out.push(DuplicateGroup {
                kind: "structural".into(),
                fingerprint: fp,
                instructions: n,
                networks: locs,
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------------------------

/// Size and complexity of a block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlockMetrics {
    /// Block.
    pub name: String,
    /// Kind.
    pub kind: BlockKind,
    /// Language.
    pub language: String,
    /// Networks.
    pub networks: usize,
    /// Instructions (graphic) / statements and calls (SCL).
    pub instructions: usize,
    /// Largest network (instructions).
    pub max_network_instructions: usize,
    /// Call sites (blocks and instructions with an instance).
    pub calls: usize,
    /// Distinct operands read or written.
    pub operands: usize,
    /// Interface members.
    pub members: usize,
    /// SCL: 1 + decisions, summed over SCL networks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cyclomatic: Option<u32>,
    /// SCL: deepest control nesting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_nesting: Option<u32>,
    /// SCL: statements.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statements: Option<u32>,
}

fn count_members(ms: &[crate::model::Member]) -> usize {
    ms.len()
}

/// Metrics of one block.
pub fn block_metrics(b: &Block) -> BlockMetrics {
    let scl: Vec<_> = b.networks.iter().filter_map(|n| n.control).collect();
    let mut ops = BTreeSet::new();
    for n in &b.networks {
        for a in &n.accesses {
            if a.kind != AccessKind::Init {
                ops.insert(a.operand.text());
            }
        }
    }
    BlockMetrics {
        name: b.name.clone(),
        kind: b.kind,
        language: b.language.clone(),
        networks: b.networks.len(),
        instructions: b.networks.iter().map(|n| n.instrs.len()).sum(),
        max_network_instructions: b.networks.iter().map(|n| n.instrs.len()).max().unwrap_or(0),
        calls: b
            .networks
            .iter()
            .map(|n| {
                n.calls
                    .iter()
                    .filter(|c| {
                        c.instance.is_some()
                            || !matches!(c.target, crate::model::CallTarget::Instruction { .. })
                    })
                    .count()
            })
            .sum(),
        operands: ops.len(),
        members: count_members(&b.members),
        cyclomatic: (!scl.is_empty())
            .then(|| scl.iter().map(|c| c.cyclomatic).sum::<u32>() - (scl.len() as u32 - 1)),
        max_nesting: (!scl.is_empty()).then(|| scl.iter().map(|c| c.max_nesting).max().unwrap_or(0)),
        statements: (!scl.is_empty()).then(|| scl.iter().map(|c| c.statements).sum()),
    }
}

/// Metrics of every code block.
pub fn metrics(ix: &Index<'_>) -> Vec<BlockMetrics> {
    ix.project
        .blocks
        .iter()
        .filter(|b| b.kind.is_code())
        .map(block_metrics)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locals_are_erased() {
        assert_eq!(locals_erased("Contact(operand=#a)"), "Contact(operand=#_)");
        assert_eq!(
            locals_erased("Coil(operand=#\"a b\".x, y=\"G\")"),
            "Coil(operand=#_.x, y=\"G\")"
        );
    }

    #[test]
    fn tarjan_finds_cycles() {
        let adj = vec![vec![1], vec![2], vec![0], vec![3]];
        let s = tarjan(&adj);
        assert!(s.iter().any(|c| c.len() == 3));
        assert!(s.iter().any(|c| c == &vec![3]));
    }
}
