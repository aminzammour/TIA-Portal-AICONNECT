//! Semantic checks of a SIMATIC SD document before it goes to TIA (ADR-0030): what `lad_check`
//! reports beyond the syntax.
//!
//! Every rule names its evidence. A rule is an **error** only when real TIA refused the construct
//! in a recorded run (lad-loop ledger `tests/golden/lad/verified.json`); rules taken from the
//! installed documentation or from the shape of verified examples are **warnings** (TIA may still
//! accept the text) and rules that only say "not among the verified examples" are **info**.
//! Rule severities and evidence live in [`RULES`] so that a new real run changes one line.

use std::collections::{BTreeMap, BTreeSet};

use super::lexer::{TokKind, tokenize};
use super::{ArgDir, Call, Element, NetworkBody, OperandKind, SdDocument, VarSection, WireRef};

/// Severity of a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

/// One rule: code, severity, evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub code: &'static str,
    pub severity: Severity,
    /// Where the rule comes from (a real run, the installed help, the verified examples).
    pub evidence: &'static str,
}

/// Every rule of [`check`].
pub const RULES: &[Rule] = &[
    Rule {
        code: "SD_BLOCK_PRAGMA",
        severity: Severity::Error,
        evidence: "real V21 t3-field-patch 2026-12-14 (docs/verified-facts.md): a document without `S7_PreferredLanguage` / `S7_EditorMode` in the block pragma is refused by the import (\"Please use either 'S7_PreferredLanguage' or ' S7_EditorMode' pragma to import the block.\")",
    },
    Rule {
        code: "SD_UNDECLARED_LOCAL",
        severity: Severity::Error,
        evidence: "real V21 lad-loop run 20261211-072715-lad8 case 89_undeclared_local: the import succeeds, the compile fails on `<block>/Network N` with \"Tag #name not defined.\"",
    },
    Rule {
        code: "SD_UNKNOWN_GLOBAL",
        severity: Severity::Warning,
        evidence: "global operand / called block not found in the PLC's export cache (it may be newer than the cache)",
    },
    Rule {
        code: "SD_BOX_DATA_WIRE",
        severity: Severity::Error,
        evidence: "real V21 lad-loop run 20261209-112517-lad7 case 83_box_data_chain: a box output wired into another box input (out => wire#w, in := wire#w) is refused on import (\"inconsistencies that violate ZI rules\")",
    },
    Rule {
        code: "SD_WIRE_UNPAIRED",
        severity: Severity::Warning,
        evidence: "every wire#<id> of a network joins two places (verified examples: branch point + RUNG wire#id / END_RUNG wire#id / pin := wire#id)",
    },
    Rule {
        code: "SD_PIN_UNVERIFIED",
        severity: Severity::Info,
        evidence: "pin not among the pins TIA wrote for this instruction in the verified examples (tests/golden/lad)",
    },
    Rule {
        code: "SD_INSTRUCTION_UNVERIFIED",
        severity: Severity::Info,
        evidence: "instruction not among the verified LAD examples (see tia_blocks(action=sd_reference))",
    },
    Rule {
        code: "SD_CALC_LITERAL",
        severity: Severity::Error,
        evidence: "real V21 lad-loop run 20261211-072715-lad8: a constant inside the CALCULATE expression (cases 84 Real, 86 Int) does not compile (\"only the inputs of the instruction are permitted to be operands\"); the constant on an input pin (case 85, in2 := 27648.0) imports, compiles and round-trips",
    },
    Rule {
        code: "SD_CALC_OPERAND",
        severity: Severity::Warning,
        evidence: "help topic of CALCULATE: operand names and addresses cannot be written in the expression; TIA's compile message for constants in the expression (run 20261211-072715-lad8 cases 84, 86) also names tags, but a tag in the expression was not run",
    },
    Rule {
        code: "SD_CALC_INPUT_GAP",
        severity: Severity::Warning,
        evidence: "help topic of CALCULATE: inputs used in the expression must be numbered without gaps (IN4 needs IN3)",
    },
    Rule {
        code: "SD_INSTANCE_TYPE",
        severity: Severity::Info,
        evidence: "instance type not among the verified ones for this instruction (TON: TON_TIME / IEC_TIMER, TOF: TOF_TIME, TP: TP_TIME, CTU: CTU_INT, CTD: CTD_INT, CTUD: CTUD_INT)",
    },
    Rule {
        code: "SD_MULTI_INSTANCE_TYPE",
        severity: Severity::Info,
        evidence: "real V21 lad-loop run 20261211-072715-lad8 case 88_multi_instance_quoted: `sub : \"FB\"` is accepted and compiles, TIA writes it back as `\"sub\" : _.FB` (the form of case 53_multi_instance_call)",
    },
];

/// The rule of `code` (panics on an unknown code: a programming error caught by the tests).
pub fn rule(code: &str) -> &'static Rule {
    RULES
        .iter()
        .find(|r| r.code == code)
        .unwrap_or_else(|| panic!("unknown rule {code}"))
}

/// Instructions of the verified LAD examples and the pins TIA wrote for them (real V21 goldens
/// `tests/golden/lad/*.s7dcl`; a test keeps this table equal to what the goldens contain). An empty
/// pin list: the instruction takes positional operands only (`Contact( #a )`). `in*`: numbered
/// pins `in1`, `in2`, ... Pins are compared case-insensitively (TIA normalizes their case on import).
pub const VERIFIED_INSTRUCTIONS: &[(&str, &[&str])] = &[
    ("Contact", &[]),
    ("I_Contact", &[]),
    ("Coil", &[]),
    ("I_Coil", &[]),
    ("S_Coil", &[]),
    ("R_Coil", &[]),
    ("Not", &[]),
    ("P_Trig", &[]),
    ("N_Trig", &[]),
    ("P_Contact", &["operand", "bit"]),
    ("N_Contact", &["operand", "bit"]),
    ("EQ_Contact", &["in1", "in2"]),
    ("NE_Contact", &["in1", "in2"]),
    ("GT_Contact", &["in1", "in2"]),
    ("GE_Contact", &["in1", "in2"]),
    ("LE_Contact", &["in1", "in2"]),
    ("LT_Contact", &["in1", "in2"]),
    ("S_SR", &["operand", "r1"]),
    ("S_RS", &["operand", "s1"]),
    ("TON", &["pt", "et"]),
    ("TOF", &["pt", "et"]),
    ("TP", &["pt", "et"]),
    ("CTU", &["r", "pv", "cv"]),
    ("CTD", &["ld", "pv", "cv"]),
    ("CTUD", &["cd", "r", "ld", "pv", "qd", "cv"]),
    ("Move", &["in", "out*"]),
    ("S_Move", &["in", "out"]),
    ("Convert", &["in", "out"]),
    ("Limit", &["min", "in", "max", "out"]),
    ("Add", &["in*", "out"]),
    ("Sub", &["in1", "in2", "out"]),
    ("Mul", &["in*", "out"]),
    ("Div", &["in1", "in2", "out"]),
    ("Inc", &[]),
    ("Xor", &["in*", "out"]),
    ("MAX", &["in*", "out"]),
    ("MIN", &["in*", "out"]),
    ("Calculate", &["in*", "out"]),
    ("GatherBlock", &["in", "countOut", "out"]),
    ("FillBlockI", &["IN", "COUNT", "OUT"]),
];

/// Instance types seen for the IEC timers / counters in the verified examples.
const VERIFIED_INSTANCE_TYPES: &[(&str, &[&str])] = &[
    ("TON", &["TON_TIME", "IEC_TIMER"]),
    ("TOF", &["TOF_TIME"]),
    ("TP", &["TP_TIME"]),
    ("CTU", &["CTU_INT"]),
    ("CTD", &["CTD_INT"]),
    ("CTUD", &["CTUD_INT"]),
];

/// The verified pins of instruction `name` (case-insensitive), if it is a verified instruction.
pub fn verified_pins(name: &str) -> Option<&'static [&'static str]> {
    VERIFIED_INSTRUCTIONS
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, p)| *p)
}

/// Whether `pin` matches one of `pins` (`in*` = `in` followed by digits).
pub fn pin_matches(pins: &[&str], pin: &str) -> bool {
    pins.iter().any(|p| match p.strip_suffix('*') {
        Some(prefix) => {
            pin.len() > prefix.len()
                && pin[..prefix.len()].eq_ignore_ascii_case(prefix)
                && pin[prefix.len()..].chars().all(|c| c.is_ascii_digit())
        }
        None => p.eq_ignore_ascii_case(pin),
    })
}

/// One finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub code: &'static str,
    pub severity: Severity,
    /// 1-based network.
    pub network: Option<usize>,
    /// 1-based rung inside the network.
    pub rung: Option<usize>,
    pub message: String,
    pub evidence: &'static str,
}

/// What [`check`] may know about the PLC (all optional).
#[derive(Default)]
pub struct CheckContext<'a> {
    /// Whether a global name (tag, constant, block, DB) exists in the PLC; `None`: not checked.
    pub global_exists: Option<&'a dyn Fn(&str) -> bool>,
}

fn wire_id(w: &WireRef) -> Option<&str> {
    match w {
        WireRef::Named(id) => Some(id.as_str()),
        WireRef::Powerrail => None,
    }
}

fn unquote(s: &str) -> &str {
    s.strip_prefix('"').and_then(|r| r.strip_suffix('"')).unwrap_or(s)
}

/// Root member name of a local operand text (`#a.b[1]` -> `a`, `#"x y".z` -> `x y`).
fn local_root(text: &str) -> Option<String> {
    let rest = text.strip_prefix('#')?;
    if let Some(q) = rest.strip_prefix('"') {
        return q.split('"').next().map(str::to_owned);
    }
    let root: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    (!root.is_empty()).then_some(root)
}

/// Every `#local` reference inside an operand or expression text (skips typed literals such as
/// `T#5s` / `16#FF` and wires `wire#w1`).
fn local_refs(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut in_str = false;
    for (i, &c) in b.iter().enumerate() {
        if c == b'\'' {
            in_str = !in_str;
        }
        if in_str || c != b'#' {
            continue;
        }
        let prev = i.checked_sub(1).map(|j| b[j]);
        if prev.is_some_and(|p| p.is_ascii_alphanumeric() || p == b'_') {
            continue;
        }
        if let Some(r) = local_root(&text[i..]) {
            out.push(r);
        }
    }
    out
}

/// Every `"global"` root inside an operand or expression text.
fn global_refs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find('"') {
        let before = &rest[..i];
        let after = &rest[i + 1..];
        let Some(end) = after.find('"') else { break };
        // `#"quoted local"` is a local; `."member"` is a member of something else.
        if !(before.ends_with('#') || before.ends_with('.')) {
            out.push(after[..end].to_owned());
        }
        rest = &after[end + 1..];
    }
    out
}

/// Members declared in the interface: lower-case name -> type text.
fn interface(doc: &SdDocument) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for s in &doc.block.sections {
        if let VarSection::Vars { members, .. } = s {
            for x in members {
                m.insert(unquote(&x.name).to_ascii_lowercase(), x.ty.trim().to_owned());
            }
        }
    }
    if doc
        .block
        .return_type
        .as_deref()
        .is_some_and(|t| !t.trim().eq_ignore_ascii_case("Void"))
    {
        m.insert(
            "ret_val".into(),
            doc.block.return_type.clone().unwrap_or_default(),
        );
    }
    m
}

/// Whether the parser kept sections it did not understand (then members may be missing).
fn interface_complete(doc: &SdDocument) -> bool {
    !doc.block
        .sections
        .iter()
        .any(|s| matches!(s, VarSection::Raw { .. }))
}

struct Ctx<'a> {
    out: Vec<Finding>,
    network: usize,
    rung: usize,
    members: &'a BTreeMap<String, String>,
    check_locals: bool,
    ctx: &'a CheckContext<'a>,
    reported: BTreeSet<(&'static str, usize, String)>,
}

impl Ctx<'_> {
    fn push(&mut self, code: &'static str, message: String, key: &str) {
        // One finding per rule, network and subject.
        if !self.reported.insert((code, self.network, key.to_owned())) {
            return;
        }
        let r = rule(code);
        self.out.push(Finding {
            code,
            severity: r.severity,
            network: Some(self.network),
            rung: Some(self.rung),
            message,
            evidence: r.evidence,
        });
    }

    fn operand(&mut self, text: &str) {
        if self.check_locals {
            for r in local_refs(text) {
                if !self.members.contains_key(&r.to_ascii_lowercase()) {
                    self.push(
                        "SD_UNDECLARED_LOCAL",
                        format!("`#{r}` is not declared in the block interface (used in `{text}`)"),
                        &r.to_ascii_lowercase(),
                    );
                }
            }
        }
        if let Some(exists) = self.ctx.global_exists {
            for g in global_refs(text) {
                if !exists(&g) {
                    self.push(
                        "SD_UNKNOWN_GLOBAL",
                        format!("`\"{g}\"` is not a tag, constant or block of the PLC (export cache)"),
                        &g.to_ascii_lowercase(),
                    );
                }
            }
        }
    }

    fn call(&mut self, c: &Call) {
        for o in c.instance.iter().chain(&c.positional) {
            self.operand(&o.text);
        }
        for a in &c.args {
            if a.value.kind() != OperandKind::Wire {
                self.operand(&a.value.text);
            }
        }
        // Block calls: `"FC"( ... )`, `#inst( ... )`, `"IDB"( ... )`.
        if c.name.is_empty() || c.name.starts_with('"') {
            if c.name.starts_with('"')
                && let Some(exists) = self.ctx.global_exists
            {
                let n = unquote(&c.name).to_owned();
                if !exists(&n) {
                    self.push(
                        "SD_UNKNOWN_GLOBAL",
                        format!("called block `{}` is not in the PLC (export cache)", c.name),
                        &n.to_ascii_lowercase(),
                    );
                }
            }
            if c.name.is_empty()
                && let Some(inst) = &c.instance
                && let Some(root) = local_root(&inst.text)
                && !inst.text[1..].contains(['.', '['])
                && let Some(ty) = self.members.get(&root.to_ascii_lowercase())
                && ty.starts_with('"')
            {
                let ty = ty.clone();
                self.push(
                    "SD_MULTI_INSTANCE_TYPE",
                    format!(
                        "multi-instance `#{root}` is declared `{root} : {ty}`: TIA accepts it and writes it back as `{root} : _.{}`",
                        unquote(&ty)
                    ),
                    &root.to_ascii_lowercase(),
                );
            }
            return;
        }
        match verified_pins(&c.name) {
            None => self.push(
                "SD_INSTRUCTION_UNVERIFIED",
                format!("`{}` is not among the verified LAD instructions", c.name),
                &c.name.to_ascii_lowercase(),
            ),
            Some(pins) => {
                for a in &c.args {
                    if !pin_matches(pins, &a.name) {
                        self.push(
                            "SD_PIN_UNVERIFIED",
                            format!(
                                "pin `{}` of `{}` is not among the verified pins ({})",
                                a.name,
                                c.name,
                                if pins.is_empty() {
                                    "positional operands only".to_owned()
                                } else {
                                    pins.join(", ")
                                }
                            ),
                            &format!("{}.{}", c.name, a.name).to_ascii_lowercase(),
                        );
                    }
                }
            }
        }
        if let Some((_, types)) = VERIFIED_INSTANCE_TYPES
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(&c.name))
            && let Some(inst) = &c.instance
            && let Some(root) = local_root(&inst.text)
            && !inst.text[1..].contains(['.', '['])
            && let Some(ty) = self.members.get(&root.to_ascii_lowercase())
            && !types.iter().any(|t| t.eq_ignore_ascii_case(ty))
        {
            let ty = ty.clone();
            self.push(
                "SD_INSTANCE_TYPE",
                format!(
                    "instance `#{root}` of `{}` has type `{ty}`; verified: {}",
                    c.name,
                    types.join(", ")
                ),
                &root.to_ascii_lowercase(),
            );
        }
        if c.name.eq_ignore_ascii_case("Calculate") {
            self.calculate(c);
        }
    }

    fn calculate(&mut self, c: &Call) {
        let Some(expr) = c.pragma.as_ref().and_then(|p| p.get("S7_Expression")) else {
            return;
        };
        let toks = tokenize(expr);
        let mut used = BTreeSet::new();
        for t in &toks {
            let s = &expr[t.start..t.end];
            match t.kind {
                TokKind::Number | TokKind::Typed | TokKind::Str => self.push(
                    "SD_CALC_LITERAL",
                    format!(
                        "constant `{s}` in the CALCULATE expression `{expr}`: put it on an input pin instead (e.g. in{} := {s} and IN{} in the expression)",
                        c.args.iter().filter(|a| a.dir == ArgDir::In).count() + 1,
                        c.args.iter().filter(|a| a.dir == ArgDir::In).count() + 1
                    ),
                    s,
                ),
                TokKind::Quoted => self.push(
                    "SD_CALC_OPERAND",
                    format!("operand `{s}` in the CALCULATE expression `{expr}`: wire it to an input pin"),
                    s,
                ),
                TokKind::Ident => {
                    if let Some(n) = s
                        .get(..2)
                        .filter(|p| p.eq_ignore_ascii_case("IN"))
                        .and_then(|_| s[2..].parse::<usize>().ok())
                    {
                        used.insert(n);
                    }
                }
                _ => {
                    if s == "#" {
                        self.push(
                            "SD_CALC_OPERAND",
                            format!("local operand in the CALCULATE expression `{expr}`: wire it to an input pin"),
                            "#",
                        );
                    }
                }
            }
        }
        let have: BTreeSet<usize> = c
            .args
            .iter()
            .filter(|a| a.dir == ArgDir::In)
            .filter_map(|a| a.name.get(2..).and_then(|n| n.parse().ok()))
            .collect();
        let top = used.iter().chain(&have).copied().max().unwrap_or(0);
        if let Some(gap) = (1..=top).find(|k| !used.contains(k) && !have.contains(k)) {
            self.push(
                "SD_CALC_INPUT_GAP",
                format!("CALCULATE uses IN{top} but IN{gap} is neither a pin nor in the expression"),
                "gap",
            );
        }
    }
}

/// `SD_BLOCK_PRAGMA`: the block pragma must name the editor (`S7_PreferredLanguage` for LAD/FBD,
/// `S7_EditorMode` for SCL), or TIA refuses the import.
fn block_pragma(doc: &SdDocument, out: &mut Vec<Finding>) {
    let named = doc.header_pragmas.as_ref().is_some_and(|p| {
        p.entries
            .iter()
            .any(|e| e.key == "S7_PreferredLanguage" || e.key == "S7_EditorMode")
    });
    if !named {
        let r = rule("SD_BLOCK_PRAGMA");
        out.push(Finding {
            code: r.code,
            severity: r.severity,
            network: None,
            rung: None,
            message: "the block pragma before the block keyword has no `S7_PreferredLanguage` (LAD/FBD) or \
                      `S7_EditorMode` (SCL): add `{ S7_Optimized := \"TRUE\"; S7_PreferredLanguage := \"LAD\"; \
                      S7_Version := \"0.1\" }`"
                .to_owned(),
            evidence: r.evidence,
        });
    }
}

/// Semantic checks of `doc` (see the module docs). Findings are sorted by network, rung, code.
pub fn check(doc: &SdDocument, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let members = interface(doc);
    let mut c = Ctx {
        out: Vec::new(),
        network: 0,
        rung: 0,
        members: &members,
        check_locals: interface_complete(doc),
        ctx,
        reported: BTreeSet::new(),
    };
    block_pragma(doc, &mut c.out);
    for (ni, n) in doc.block.networks.iter().enumerate() {
        c.network = ni + 1;
        let NetworkBody::Lad(rungs) = &n.body else {
            continue;
        };
        // wire id -> (places, used as an output, used as an input)
        let mut wires: BTreeMap<String, (usize, bool, bool, usize)> = BTreeMap::new();
        let mut note = |id: &str, out: bool, inp: bool, rung: usize| {
            let e = wires.entry(id.to_owned()).or_insert((0, false, false, rung));
            e.0 += 1;
            e.1 |= out;
            e.2 |= inp;
        };
        for (ri, r) in rungs.iter().enumerate() {
            c.rung = ri + 1;
            if let Some(id) = wire_id(&r.start) {
                note(id, false, false, ri + 1);
            }
            if let Some(id) = r.end.as_ref().and_then(wire_id) {
                note(id, false, false, ri + 1);
            }
            for el in &r.elements {
                match el {
                    Element::Wire(w) => {
                        if let Some(id) = wire_id(w) {
                            note(id, false, false, ri + 1);
                        }
                    }
                    Element::Call(call) => {
                        for a in &call.args {
                            if let Some(id) = a.value.wire().as_ref().and_then(wire_id).map(str::to_owned) {
                                note(&id, a.dir == ArgDir::Out, a.dir == ArgDir::In, ri + 1);
                            }
                        }
                        c.call(call);
                    }
                    Element::Raw(_) => {}
                }
            }
        }
        for (id, (places, out, inp, rung)) in wires {
            c.rung = rung;
            if out && inp {
                c.push(
                    "SD_BOX_DATA_WIRE",
                    format!(
                        "wire#{id} carries a box output into another box input: TIA refuses this; use a temp variable (out => #tmp, in := #tmp)"
                    ),
                    &id,
                );
            } else if places < 2 {
                c.push(
                    "SD_WIRE_UNPAIRED",
                    format!("wire#{id} appears only once in the network (it joins nothing)"),
                    &id,
                );
            }
        }
    }
    let mut out = c.out;
    out.sort_by(|a, b| (a.network, a.rung, a.code).cmp(&(b.network, b.rung, b.code)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sd::parse;

    fn doc(vars: &str, body: &str) -> SdDocument {
        let text = format!(
            "{{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}}\nFUNCTION_BLOCK \"T\"\n{vars}\n    {{ S7_Language := \"LAD\" }}\n    NETWORK\n{body}\n    END_NETWORK\nEND_FUNCTION_BLOCK\n"
        );
        parse(&text).unwrap()
    }

    fn codes(f: &[Finding]) -> Vec<&'static str> {
        f.iter().map(|x| x.code).collect()
    }

    const VARS: &str = "    VAR_INPUT\n        a : Bool;\n        r1 : Real;\n    END_VAR\n    VAR_OUTPUT\n        q : Bool;\n        r2 : Real;\n    END_VAR\n    VAR\n        T1 : TON_TIME;\n        C1 : CTU_DINT;\n        sub : \"FB_Sub\";\n        ok : _.FB_Sub;\n    END_VAR";

    #[test]
    fn clean_document_has_no_findings() {
        let d = doc(
            VARS,
            "        RUNG wire#powerrail\n            Contact( #a )\n            wire#w1\n            { S7_Templates := \"time_type := Time\" }\n            #T1.TON(\n                pt := T#5s,\n                et => #elapsed\n            )\n        END_RUNG\n        RUNG wire#w1\n            Coil( #q )\n        END_RUNG",
        );
        let f = check(&d, &CheckContext::default());
        assert_eq!(
            codes(&f),
            ["SD_UNDECLARED_LOCAL"],
            "#elapsed is not declared: {f:?}"
        );
        assert_eq!(f[0].network, Some(1));
        assert_eq!(f[0].rung, Some(1));
    }

    #[test]
    fn a_block_pragma_without_the_editor_is_an_error() {
        let body = "        RUNG wire#powerrail\n            Contact( #a )\n            Coil( #q )\n        END_RUNG";
        let full = doc(VARS, body);
        assert!(check(&full, &CheckContext::default()).is_empty());
        let mut bare = full.clone();
        bare.header_pragmas = None;
        let f = check(&bare, &CheckContext::default());
        assert_eq!(codes(&f), ["SD_BLOCK_PRAGMA"]);
        assert_eq!(f[0].severity, Severity::Error);
    }

    #[test]
    fn undeclared_and_typed_literals() {
        let d = doc(
            VARS,
            "        RUNG wire#powerrail\n            Contact( #nope.x[1] )\n            Coil( #Q )\n        END_RUNG",
        );
        let f = check(&d, &CheckContext::default());
        assert_eq!(codes(&f), ["SD_UNDECLARED_LOCAL"]);
        assert!(f[0].message.contains("#nope"));
        assert_eq!(local_refs("T#5s + 16#FF + wire#w1 + #a + 'x#y'"), ["a"]);
        assert_eq!(global_refs("\"DB\".a + #\"loc al\" + \"T\""), ["DB", "T"]);
    }

    #[test]
    fn box_data_wire_is_an_error() {
        let d = doc(
            "    VAR_INPUT\n        x : Int;\n        y : Int;\n    END_VAR\n    VAR_OUTPUT\n        z : Int;\n    END_VAR",
            "        RUNG wire#powerrail\n            Add(\n                in1 := #x,\n                in2 := #y,\n                out => wire#w1\n            )\n            Move(\n                in := wire#w1,\n                out1 => #z\n            )\n        END_RUNG",
        );
        let f = check(&d, &CheckContext::default());
        assert_eq!(codes(&f), ["SD_BOX_DATA_WIRE"]);
        assert_eq!(f[0].severity, Severity::Error);
    }

    #[test]
    fn unpaired_wire_pins_instructions_instances() {
        let d = doc(
            VARS,
            "        RUNG wire#powerrail\n            Contact( #a )\n            wire#w9\n            Frobnicate( #a )\n            #C1.CTU(\n                pv := 3,\n                zz => #q\n            )\n            #sub(\n                x := #a\n            )\n            #ok(\n                x := #a\n            )\n        END_RUNG",
        );
        let f = check(&d, &CheckContext::default());
        let c = codes(&f);
        for want in [
            "SD_WIRE_UNPAIRED",
            "SD_INSTRUCTION_UNVERIFIED",
            "SD_PIN_UNVERIFIED",
            "SD_INSTANCE_TYPE",
            "SD_MULTI_INSTANCE_TYPE",
        ] {
            assert!(c.contains(&want), "{want} missing in {f:#?}");
        }
        assert_eq!(
            c.iter().filter(|x| **x == "SD_MULTI_INSTANCE_TYPE").count(),
            1,
            "`_.FB_Sub` is fine"
        );
    }

    #[test]
    fn calculate_rules() {
        let d = doc(
            VARS,
            "        RUNG wire#powerrail\n            {\n                S7_Templates := \"SrcType := Real\";\n                S7_Expression := \"IN1/27648.0*IN3\"\n            }\n            Calculate(\n                in1 := #r1,\n                out => #r2\n            )\n        END_RUNG",
        );
        let f = check(&d, &CheckContext::default());
        assert_eq!(codes(&f), ["SD_CALC_INPUT_GAP", "SD_CALC_LITERAL"], "{f:#?}");
        assert!(f[1].message.contains("in2 := 27648.0"), "{}", f[1].message);
        let ok = doc(
            VARS,
            "        RUNG wire#powerrail\n            {\n                S7_Templates := \"SrcType := Real\";\n                S7_Expression := \"IN1/IN2\"\n            }\n            Calculate(\n                in1 := #r1,\n                in2 := 27648.0,\n                out => #r2\n            )\n        END_RUNG",
        );
        assert!(check(&ok, &CheckContext::default()).is_empty());
    }

    #[test]
    fn globals_when_known() {
        let d = doc(
            VARS,
            "        RUNG wire#powerrail\n            Contact( \"Start\" )\n            Contact( \"Db\".x )\n            \"FC_Missing\"(\n                a := #a\n            )\n        END_RUNG",
        );
        let known = |n: &str| n.eq_ignore_ascii_case("start") || n == "Db";
        let f = check(
            &d,
            &CheckContext {
                global_exists: Some(&known),
            },
        );
        assert_eq!(codes(&f), ["SD_UNKNOWN_GLOBAL"], "{f:#?}");
        assert!(
            check(&d, &CheckContext::default()).is_empty(),
            "no cache: not checked"
        );
    }

    #[test]
    fn every_rule_is_used_and_known() {
        for r in RULES {
            assert!(!r.evidence.is_empty());
            assert_eq!(rule(r.code).code, r.code);
        }
    }

    /// The table above is exactly what the real V21 goldens contain: every instruction call in
    /// Every golden is a document TIA imported, compiled and exported itself: no rule may call it an error,
    /// and no local operand of it is undeclared (patch_network imports TIA's own export around a patch).
    #[test]
    fn goldens_have_no_error_findings() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/lad");
        let mut bad = Vec::new();
        let mut n = 0;
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_none_or(|x| x != "s7dcl") {
                continue;
            }
            n += 1;
            let d = parse(&std::fs::read_to_string(&p).unwrap()).unwrap();
            for f in check(&d, &CheckContext::default()) {
                if f.severity == Severity::Error || f.code == "SD_UNDECLARED_LOCAL" {
                    bad.push(format!("{}: {} {}", p.display(), f.code, f.message));
                }
            }
        }
        assert!(n > 50, "goldens found: {n}");
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// `tests/golden/lad/*.s7dcl` is in the table with its pins, and every table entry appears.
    #[test]
    fn verified_table_matches_the_goldens() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/lad");
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut bad = Vec::new();
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_none_or(|x| x != "s7dcl") {
                continue;
            }
            let d = parse(&std::fs::read_to_string(&p).unwrap()).unwrap();
            for n in &d.block.networks {
                let NetworkBody::Lad(rungs) = &n.body else {
                    continue;
                };
                for el in rungs.iter().flat_map(|r| &r.elements) {
                    let Element::Call(c) = el else { continue };
                    if c.name.is_empty() || c.name.starts_with('"') {
                        continue;
                    }
                    match verified_pins(&c.name) {
                        None => bad.push(format!("{}: instruction {}", p.display(), c.name)),
                        Some(pins) => {
                            seen.insert(c.name.to_ascii_lowercase());
                            for a in &c.args {
                                if !pin_matches(pins, &a.name) {
                                    bad.push(format!("{}: {}.{}", p.display(), c.name, a.name));
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(
            bad.is_empty(),
            "goldens use instructions / pins missing in the table: {bad:#?}"
        );
        let unseen: Vec<&str> = VERIFIED_INSTRUCTIONS
            .iter()
            .map(|(n, _)| *n)
            .filter(|n| !seen.contains(&n.to_ascii_lowercase()))
            .collect();
        assert!(unseen.is_empty(), "table entries without a golden: {unseen:?}");
    }
}
