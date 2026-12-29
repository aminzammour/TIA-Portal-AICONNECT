//! Logic lint rules (profile `bugs`, ADR-0014 amendment 2026-12-15 b): likely bugs that the model of
//! an export set shows without execution order inside a network, so each rule is conservative (few
//! false positives) rather than complete:
//!
//! * `constant-condition`: a LAD/FBD comparison box (`Eq`, `Ne`, `Gt`, `Ge`, `Lt`, `Le`) with the same
//!   operand on both inputs, or with two constants.
//! * `instance-reuse`: one timer / counter / FB instance called at more than one call site (graphic
//!   networks: per call; SCL / STL networks: once per network, since branches may exclude each other).
//!   Instances with a variable array index are not compared.
//! * `set-without-reset`: an operand only ever written by S coils: no R coil, no other write (assignment,
//!   MOVE, call output, coil) to it or to a structure holding it anywhere in the export set. Interface
//!   parameters (Input, Output, InOut) are left out: their actual operand is outside the block.
//! * `write-to-input`: a write to a process image input (`%I...` or a tag on an `%I` address).
//! * `temp-read-before-write`: a Temp member read in a network before any network of the block writes it
//!   (a write in the same network counts as a write: order inside a network is not modelled).
//! * `duplicate-network`: a network with the same instructions and operands as an earlier network of the
//!   same block (exact fingerprint; wiring is not compared).
//! * `foreign-line`: with declared machine lines ([`crate::lines`]), a block of one line that references
//!   a tag, DB, DB member, block or address of another line.
//!
//! Networks read from an unverified format (`Network::unverified`) are skipped by every rule, and a
//! block with one is skipped by `temp-read-before-write`; their unknown accesses count as writes for
//! `set-without-reset`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::analysis::fingerprints;
use crate::index::{Index, Symbol, Use};
use crate::lines::{Address, Area, Lines};
use crate::lint::{Finding, LintConfig, Severity};
use crate::model::{AccessKind, Block, CallTarget, Location, Network, Scope};

fn finding(
    rule: &str,
    severity: Severity,
    location: Location,
    symbol: Option<String>,
    message: String,
) -> Finding {
    Finding {
        rule: rule.into(),
        severity,
        location,
        symbol,
        message,
    }
}

fn net_loc(b: &Block, n: &Network) -> Location {
    Location {
        file: b.file.clone(),
        unit: b.name.clone(),
        network: Some(n.index),
        line: n.line,
        part: None,
    }
}

/// `(block lower case, network)` of every unverified network.
fn unverified(ix: &Index<'_>) -> HashSet<(String, u32)> {
    ix.project
        .blocks
        .iter()
        .flat_map(|b| {
            b.networks
                .iter()
                .filter(|n| n.unverified)
                .map(move |n| (b.name.to_lowercase(), n.index))
        })
        .collect()
}

fn in_unverified(skip: &HashSet<(String, u32)>, l: &Location) -> bool {
    l.network
        .is_some_and(|n| skip.contains(&(l.unit.to_lowercase(), n)))
}

/// Operand text of a literal (not a local, global or absolute operand).
fn is_literal(v: &str) -> bool {
    let v = v.trim();
    !v.is_empty() && !v.starts_with('#') && !v.starts_with('"') && !v.starts_with('%')
}

/// Runs the enabled logic rules.
pub(crate) fn run(ix: &Index<'_>, cfg: &LintConfig) -> Vec<Finding> {
    let skip = unverified(ix);
    let mut out = Vec::new();
    if cfg.constant_condition.enabled {
        constant_condition(ix, cfg.constant_condition.severity, &mut out);
    }
    if cfg.instance_reuse.enabled {
        instance_reuse(ix, &skip, cfg.instance_reuse.severity, &mut out);
    }
    if cfg.set_without_reset.enabled {
        set_without_reset(ix, &skip, cfg.set_without_reset.severity, &mut out);
    }
    if cfg.write_to_input.enabled {
        write_to_input(ix, &skip, cfg.write_to_input.severity, &mut out);
    }
    if cfg.temp_read_before_write.enabled {
        temp_read_before_write(ix, cfg.temp_read_before_write.severity, &mut out);
    }
    if cfg.duplicate_network.enabled {
        duplicate_network(
            ix,
            cfg.duplicate_network.min_instructions,
            cfg.duplicate_network.severity,
            &mut out,
        );
    }
    if cfg.foreign_line.enabled
        && let Ok(lines) = Lines::new(&cfg.foreign_line.lines)
        && !lines.is_empty()
    {
        foreign_line(ix, &lines, cfg.foreign_line.severity, &mut out);
    }
    out
}

const COMPARES: &[&str] = &["Eq", "Ne", "Gt", "Ge", "Lt", "Le"];

fn constant_condition(ix: &Index<'_>, sev: Severity, out: &mut Vec<Finding>) {
    for b in ix.project.blocks.iter().filter(|b| b.kind.is_code()) {
        for n in b.networks.iter().filter(|n| !n.unverified) {
            for i in &n.instrs {
                if !COMPARES.contains(&i.name.as_str()) {
                    continue;
                }
                let pin = |p: &str| {
                    i.operands
                        .iter()
                        .find(|(k, _)| k == p)
                        .map(|(_, v)| v.as_str())
                        .filter(|v| !v.trim().is_empty())
                };
                let (Some(a), Some(c)) = (pin("in1"), pin("in2")) else {
                    continue;
                };
                let always = match i.name.as_str() {
                    "Eq" | "Ge" | "Le" => "true",
                    _ => "false",
                };
                let msg = if a.eq_ignore_ascii_case(c) && !is_literal(a) {
                    format!(
                        "{} compares {a} with itself: the result is always {always}",
                        i.name.to_uppercase()
                    )
                } else if is_literal(a) && is_literal(c) {
                    format!(
                        "{} compares two constants ({a}, {c}): the result never changes",
                        i.name.to_uppercase()
                    )
                } else {
                    continue;
                };
                out.push(finding(
                    "constant-condition",
                    sev,
                    net_loc(b, n),
                    Some(a.to_string()),
                    msg,
                ));
            }
        }
    }
}

/// True when an instance text has an array index that is not a constant (`#T[#i]`).
fn variable_index(inst: &str) -> bool {
    let mut depth = 0;
    for c in inst.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            c if depth > 0 && !(c.is_ascii_digit() || c == ',' || c == ' ' || c == '-') => return true,
            _ => {}
        }
    }
    false
}

fn instance_reuse(ix: &Index<'_>, skip: &HashSet<(String, u32)>, sev: Severity, out: &mut Vec<Finding>) {
    // Networks whose calls may sit in exclusive branches (SCL, STL): one site per network.
    let textual: HashSet<(String, u32)> = ix
        .project
        .blocks
        .iter()
        .flat_map(|b| {
            b.networks
                .iter()
                .filter(|n| {
                    n.control.is_some()
                        || n.language.eq_ignore_ascii_case("SCL")
                        || n.language.eq_ignore_ascii_case("STL")
                })
                .map(move |n| (b.name.to_lowercase(), n.index))
        })
        .collect();
    // (caller or "", instance) -> (instance text, callee / instruction, sites)
    type Sites = BTreeMap<String, Location>;
    let mut groups: BTreeMap<(String, String), (String, String, Sites)> = BTreeMap::new();
    for c in &ix.calls {
        let Some(inst) = &c.instance else { continue };
        if in_unverified(skip, &c.location) || variable_index(inst) {
            continue;
        }
        let key = if inst.starts_with('#') {
            (c.caller.to_lowercase(), inst.to_lowercase())
        } else {
            (String::new(), inst.to_lowercase())
        };
        let what = c
            .instruction
            .clone()
            .or_else(|| c.callee.clone())
            .unwrap_or_default();
        let l = &c.location;
        let net = l.network.unwrap_or(0);
        let site = if textual.contains(&(l.unit.to_lowercase(), net)) {
            format!("{}|{net}", l.unit.to_lowercase())
        } else {
            format!(
                "{}|{net}|{}|{}",
                l.unit.to_lowercase(),
                l.part.as_deref().unwrap_or(""),
                l.line.unwrap_or(0)
            )
        };
        let g = groups
            .entry(key)
            .or_insert_with(|| (inst.clone(), what, BTreeMap::new()));
        g.2.entry(site).or_insert_with(|| l.clone());
    }
    for (_, (inst, what, sites)) in groups {
        if sites.len() < 2 {
            continue;
        }
        let mut locs: Vec<Location> = sites.into_values().collect();
        locs.sort();
        let others: Vec<String> = locs
            .iter()
            .skip(1)
            .take(5)
            .map(|l| format!("{} network {}", l.unit, l.network.unwrap_or(0)))
            .collect();
        let more = if locs.len() > 6 {
            format!(" and {} more", locs.len() - 6)
        } else {
            String::new()
        };
        let what = if what.is_empty() {
            String::new()
        } else {
            format!(" ({what})")
        };
        out.push(finding(
            "instance-reuse",
            sev,
            locs[0].clone(),
            Some(inst.clone()),
            format!(
                "instance {inst}{what} is called at {} call sites (also {}{more}): its state is shared between them",
                locs.len(),
                others.join(", ")
            ),
        ));
    }
}

/// Root member name of a local operand text (`#a.b[1]` → `a`, `#"a b".c` → `a b`).
fn local_root(op: &str) -> String {
    let t = op.trim().trim_start_matches('#');
    if let Some(rest) = t.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    t.split(['.', '[']).next().unwrap_or("").to_string()
}

fn use_key(u: &Use) -> String {
    match &u.symbol {
        Some(s) => s.id().to_lowercase(),
        None if u.scope == Scope::Local => format!("{}|{}", u.block.to_lowercase(), u.operand.to_lowercase()),
        None => u.operand.to_lowercase(),
    }
}

/// `w` names `c` or a structure holding it.
fn covers(w: &str, c: &str) -> bool {
    c == w || (c.starts_with(w) && matches!(c.as_bytes().get(w.len()), Some(b'.') | Some(b'[')))
}

fn set_without_reset(ix: &Index<'_>, skip: &HashSet<(String, u32)>, sev: Severity, out: &mut Vec<Finding>) {
    let mut sets: BTreeMap<String, (String, Vec<Location>)> = BTreeMap::new();
    let mut written: BTreeSet<String> = BTreeSet::new();
    for u in &ix.uses {
        let is_set = u.instr.as_deref() == Some("SCoil") && u.kind == AccessKind::Write;
        if is_set && !in_unverified(skip, &u.location) {
            if u.scope == Scope::Local
                && let Some(b) = ix.project.block(&u.block)
                && let Some(m) = b.member(&local_root(&u.operand))
                && matches!(m.section.as_str(), "Input" | "Output" | "InOut" | "Return")
            {
                continue;
            }
            sets.entry(use_key(u))
                .or_insert_with(|| (u.operand.clone(), Vec::new()))
                .1
                .push(u.location.clone());
        } else if u.kind != AccessKind::Instance && (u.kind.writes() || u.kind == AccessKind::Unknown) {
            written.insert(use_key(u));
        }
    }
    for (key, (op, mut locs)) in sets {
        if written.iter().any(|w| covers(w, &key)) {
            continue;
        }
        locs.sort();
        out.push(finding(
            "set-without-reset",
            sev,
            locs[0].clone(),
            Some(op.clone()),
            format!(
                "{op} is set (S coil, {} place(s)) but never reset or written otherwise in the export set (no R coil, \
                 assignment, MOVE or call output); a reset by an HMI or another device is not visible here",
                locs.len()
            ),
        ));
    }
}

fn write_to_input(ix: &Index<'_>, skip: &HashSet<(String, u32)>, sev: Severity, out: &mut Vec<Finding>) {
    for u in &ix.uses {
        if !matches!(u.kind, AccessKind::Write | AccessKind::ReadWrite) || in_unverified(skip, &u.location) {
            continue;
        }
        let addr = match (u.scope, &u.symbol) {
            (Scope::Absolute, _) => Address::parse(&u.operand),
            (Scope::Global, Some(Symbol::Tag { name })) => {
                ix.project.tag(name).and_then(|(_, t)| Address::parse(&t.address))
            }
            _ => None,
        };
        let Some(a) = addr.filter(|a| a.area == Area::I) else {
            continue;
        };
        let by = u.instr.as_deref().map(|i| format!(" ({i})")).unwrap_or_default();
        out.push(finding(
            "write-to-input",
            sev,
            u.location.clone(),
            Some(u.operand.clone()),
            format!(
                "writes {} on input address {}{by}: the process image input is overwritten at the start of every cycle",
                u.operand,
                a.text()
            ),
        ));
    }
}

fn temp_read_before_write(ix: &Index<'_>, sev: Severity, out: &mut Vec<Finding>) {
    // Local uses per block and network, with access kinds refined by the index (call parameters against the
    // callee's interface when it is in the set).
    type NetUses = BTreeMap<u32, Vec<(String, AccessKind, Location)>>;
    let mut by_block: HashMap<String, NetUses> = HashMap::new();
    for u in ix.uses.iter().filter(|u| u.scope == Scope::Local) {
        let Some(n) = u.location.network else { continue };
        by_block
            .entry(u.block.to_lowercase())
            .or_default()
            .entry(n)
            .or_default()
            .push((local_root(&u.operand).to_lowercase(), u.kind, u.location.clone()));
    }
    for b in ix.project.blocks.iter().filter(|b| b.kind.is_code()) {
        if b.networks.iter().any(|n| n.unverified) {
            continue;
        }
        let temps: BTreeMap<String, String> = b
            .section("Temp")
            .map(|m| (m.name.to_lowercase(), m.name.clone()))
            .collect();
        let Some(nets) = by_block.get(&b.name.to_lowercase()) else {
            continue;
        };
        if temps.is_empty() {
            continue;
        }
        let writes_in = |n: u32| -> BTreeSet<&str> {
            nets.get(&n)
                .into_iter()
                .flatten()
                .filter(|(r, k, _)| *k != AccessKind::Read && temps.contains_key(r))
                .map(|(r, _, _)| r.as_str())
                .collect()
        };
        let mut written: BTreeSet<String> = BTreeSet::new();
        let mut reported: BTreeSet<String> = BTreeSet::new();
        for (&n, uses) in nets {
            let writes = writes_in(n);
            let mut reads: BTreeMap<&str, &Location> = BTreeMap::new();
            for (r, k, l) in uses {
                if *k == AccessKind::Read && temps.contains_key(r) {
                    reads.entry(r.as_str()).or_insert(l);
                }
            }
            for (root, loc) in reads {
                if written.contains(root) || writes.contains(root) || reported.contains(root) {
                    continue;
                }
                let later = nets
                    .keys()
                    .filter(|&&m| m > n)
                    .find(|&&m| writes_in(m).contains(root))
                    .map(|m| format!("first written in network {m}"))
                    .unwrap_or_else(|| "never written in the block".into());
                let name = &temps[root];
                out.push(finding(
                    "temp-read-before-write",
                    sev,
                    loc.clone(),
                    Some(format!("member:block:{}/{}", b.name, name)),
                    format!(
                        "Temp #{name} is read in network {n} before any write ({later}): Temp values are not kept \
                         between calls"
                    ),
                ));
                reported.insert(root.to_string());
            }
            written.extend(writes.into_iter().map(str::to_string));
        }
    }
}

fn duplicate_network(ix: &Index<'_>, min: usize, sev: Severity, out: &mut Vec<Finding>) {
    for b in ix.project.blocks.iter().filter(|b| b.kind.is_code()) {
        let mut seen: BTreeMap<String, u32> = BTreeMap::new();
        for n in &b.networks {
            if n.unverified || n.instrs.len() < min.max(1) {
                continue;
            }
            let (exact, _) = fingerprints(n);
            match seen.get(&exact) {
                Some(first) => out.push(finding(
                    "duplicate-network",
                    sev,
                    net_loc(b, n),
                    Some(format!("block:{}", b.name)),
                    format!(
                        "network {} has the same {} instructions and operands as network {first} (copy?; wiring \
                         not compared)",
                        n.index,
                        n.instrs.len()
                    ),
                )),
                None => {
                    seen.insert(exact, n.index);
                }
            }
        }
    }
}

fn verb(k: AccessKind) -> &'static str {
    match k {
        AccessKind::Read => "reads",
        AccessKind::Write => "writes",
        AccessKind::ReadWrite => "reads and writes",
        AccessKind::Instance => "uses the instance",
        AccessKind::Init => "initializes",
        AccessKind::Unknown => "references",
    }
}

fn foreign_line(ix: &Index<'_>, lines: &Lines, sev: Severity, out: &mut Vec<Finding>) {
    let p = ix.project;
    // Line of a global operand: the outermost component naming a line, else the tag's address.
    let global_owner = |names: &[&str]| -> Option<usize> {
        if let Some(l) = names.iter().find_map(|n| lines.name_line(n)) {
            return Some(l);
        }
        let root = names.first()?;
        let (_, t) = p.tag(root)?;
        Address::parse(&t.address).and_then(|a| lines.address_line(&a))
    };
    for b in &p.blocks {
        let Some(own) = lines.block_line(&b.name) else {
            continue;
        };
        let mut seen: BTreeSet<(u32, String)> = BTreeSet::new();
        let mut push =
            |loc: Location, owner: usize, text: String, what: String, seen: &mut BTreeSet<(u32, String)>| {
                if owner == own || !seen.insert((loc.network.unwrap_or(0), text.to_lowercase())) {
                    return;
                }
                out.push(finding(
                    "foreign-line",
                    sev,
                    loc,
                    Some(text),
                    format!(
                        "{} (line {}) {what} of line {}",
                        b.name,
                        lines.name(own),
                        lines.name(owner)
                    ),
                ));
            };
        for n in b.networks.iter().filter(|n| !n.unverified) {
            for a in &n.accesses {
                let owner = match a.operand.scope {
                    Scope::Local => None,
                    Scope::Absolute => Address::parse(a.operand.root()).and_then(|x| lines.address_line(&x)),
                    Scope::Global => {
                        let names: Vec<&str> = a.operand.components.iter().map(|c| c.name.as_str()).collect();
                        global_owner(&names)
                    }
                };
                if let Some(o) = owner {
                    let text = a.operand.text();
                    let what = format!("{} {text}", verb(a.kind));
                    push(a.location.clone(), o, text, what, &mut seen);
                }
            }
            for c in &n.calls {
                let callee = match &c.target {
                    CallTarget::Block { name } | CallTarget::Global { name } => Some(name.as_str()),
                    _ => None,
                };
                if let Some(name) = callee {
                    let owner = match p.block(name) {
                        Some(x) if x.kind.is_code() => lines.block_line(&x.name),
                        _ => lines.name_line(name).or_else(|| lines.block_line(name)),
                    };
                    if let Some(o) = owner {
                        push(
                            c.location.clone(),
                            o,
                            format!("\"{name}\""),
                            format!("calls \"{name}\""),
                            &mut seen,
                        );
                    }
                }
                if let Some(i) = c.instance.as_ref().filter(|i| i.scope == Scope::Global) {
                    let names: Vec<&str> = i.components.iter().map(|c| c.name.as_str()).collect();
                    if let Some(o) = global_owner(&names) {
                        let text = i.text();
                        let what = format!("uses the instance {text}");
                        push(c.location.clone(), o, text, what, &mut seen);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert!(variable_index("#T[#i]"));
        assert!(!variable_index("#T[3]"));
        assert!(!variable_index("\"IDB\""));
        assert_eq!(local_root("#a.b[1]"), "a");
        assert_eq!(local_root("#\"a b\".c"), "a b");
        assert!(covers("member:block:fb/a", "member:block:fb/a.b"));
        assert!(covers("\"db\".a", "\"db\".a[2]"));
        assert!(!covers("\"db\".a", "\"db\".ab"));
        assert!(is_literal("5") && is_literal("T#5S") && !is_literal("#x") && !is_literal("\"G\""));
    }
}
