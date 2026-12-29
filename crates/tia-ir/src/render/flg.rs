//! SimaticML `FlgNet` (LAD) → SIMATIC SD rungs, and the explicit box list used for FBD.
//!
//! Facts used (real V21 exports, `tests/golden/lad/*.xml` paired with TIA's own `.s7dcl` of the same
//! block): the first child of a `Wire` drives it (`Powerrail`, `IdentCon` of an operand, `OpenCon`
//! for an unconnected input, or the `NameCon` of a part output); the others are its loads. An OR is
//! an `O` part (`in1..inN` → `out`); SD writes it as a named branch point `wire#wN` inside the first
//! rung that reaches it, and the other rungs end with `END_RUNG wire#wN`. A boolean box input fed
//! by another rung (`S_SR( r1 := wire#w1 )`) names the wire the feeding rung ends on. Instruction
//! names and pins follow the mapping table below, taken from the golden pairs; any instruction not
//! in the table keeps its SimaticML name and is listed in `unverified` (never silently changed).

use std::collections::{HashMap, HashSet, VecDeque};

use roxmltree::Node;

use super::access::{Unsupported, access, child, children, elements, symbol};
use crate::sd::{Arg, ArgDir, Call, Element, Operand, Pragma, Rung, WireRef};

/// Mapping SimaticML part name → SD instruction name (verified on the golden pairs).
const NAME_MAP: &[(&str, &str)] = &[
    ("SCoil", "S_Coil"),
    ("RCoil", "R_Coil"),
    ("Eq", "EQ_Contact"),
    ("Ne", "NE_Contact"),
    ("Gt", "GT_Contact"),
    ("Ge", "GE_Contact"),
    ("Lt", "LT_Contact"),
    ("Le", "LE_Contact"),
    ("Sr", "S_SR"),
    ("Rs", "S_RS"),
    ("PBox", "P_Trig"),
    ("NBox", "N_Trig"),
    ("PContact", "P_Contact"),
    ("NContact", "N_Contact"),
    ("Calc", "Calculate"),
    ("LIMIT", "Limit"),
    ("GATHER_BLK", "GatherBlock"),
    // Real V21 project exports (SD vs SimaticML of the same block).
    ("BLKMOV", "S_BlockMove"),
];

/// SimaticML part names whose SD spelling is verified (unchanged or mapped above).
const VERIFIED: &[&str] = &[
    "Contact",
    "Coil",
    "SCoil",
    "RCoil",
    "Eq",
    "Ne",
    "Gt",
    "Ge",
    "Lt",
    "Le",
    "Sr",
    "Rs",
    "PBox",
    "NBox",
    "PContact",
    "NContact",
    "Calc",
    "LIMIT",
    "GATHER_BLK",
    "Not",
    "Move",
    "Add",
    "Sub",
    "Mul",
    "Div",
    "Convert",
    "Inc",
    "Xor",
    "MAX",
    "MIN",
    "S_Move",
    "FillBlockI",
    "TON",
    "TOF",
    "TP",
    "CTU",
    "CTD",
    "CTUD",
    "O",
    "BLKMOV",
    "DeviceStates",
    "CONT_C",
    "Sd",
];

/// Pin renames (part, SimaticML pin, SD pin); every other pin is written in lower case.
const PIN_MAP: &[(&str, &str, &str)] = &[
    ("LIMIT", "MN", "min"),
    ("LIMIT", "MX", "max"),
    ("GATHER_BLK", "COUNT_OUT", "countOut"),
    ("BLKMOV", "SRCBLK", "srcBlock"),
    ("BLKMOV", "DSTBLK", "dstBlock"),
    ("Sd", "timer", "Top"),
    ("Sd", "tv", "TV"),
    ("Sd", "r", "R"),
    ("Sd", "rt", "RT"),
    ("Sd", "rtbcd", "RTBCD"),
];

/// Argument order of instructions whose SD argument order is known (golden pairs; TONR from the
/// instruction reference). Wire order in migrated projects is not reliable (Openness help: "wire
/// order is not reliable"), so arguments follow this order; other instructions: inputs before
/// outputs, numbered pins (`in1`, `in2`, ...) in numeric order, otherwise wire order.
const PIN_ORDER: &[(&str, &[&str])] = &[
    ("Sr", &["operand", "s", "r1", "q"]),
    ("Rs", &["operand", "r", "s1", "q"]),
    ("PContact", &["operand", "bit"]),
    ("NContact", &["operand", "bit"]),
    ("LIMIT", &["MN", "IN", "MX", "OUT"]),
    ("CTU", &["CU", "R", "PV", "Q", "CV"]),
    ("CTD", &["CD", "LD", "PV", "Q", "CV"]),
    ("CTUD", &["CU", "CD", "R", "LD", "PV", "QU", "QD", "CV"]),
    ("TON", &["IN", "PT", "Q", "ET"]),
    ("TOF", &["IN", "PT", "Q", "ET"]),
    ("TP", &["IN", "PT", "Q", "ET"]),
    ("TONR", &["IN", "R", "PT", "Q", "ET"]),
    ("GATHER_BLK", &["IN", "COUNT_OUT", "OUT"]),
    // Real V21 project export: the instruction's interface order (Input, Return, InOut).
    ("DeviceStates", &["LADDR", "MODE", "Ret_Val", "STATE"]),
    // Real V21 project export (S5 on-delay timer box): `Sd( Top := <timer>, TV := .., R := .., RT => .., RTBCD => .. )`.
    ("Sd", &["s", "timer", "tv", "r", "q", "rt", "rtbcd"]),
    (
        "CONT_C",
        &[
            "COM_RST", "MAN_ON", "PVPER_ON", "P_SEL", "I_SEL", "INT_HOLD", "I_ITL_ON", "D_SEL", "CYCLE",
            "SP_INT", "PV_IN", "PV_PER", "MAN", "GAIN", "TI", "TD", "TM_LAG", "DEADB_W", "LMN_HLM",
            "LMN_LLM", "PV_FAC", "PV_OFF", "LMN_FAC", "LMN_OFF", "I_ITLVAL", "DISV", "LMN", "LMN_PER",
            "QLMN_HLM", "QLMN_LLM", "LMN_P", "LMN_I", "LMN_D", "PV", "ER",
        ],
    ),
    ("FillBlockI", &["in", "count", "out"]),
];

fn canonical_pin_order(part: &str, pins: Vec<(String, bool)>) -> Vec<(String, bool)> {
    let table = PIN_ORDER.iter().find(|(n, _)| *n == part).map(|(_, t)| *t);
    // A table naming every pin is the whole order (it may put an InOut after the return value).
    if let Some(t) = table
        && pins
            .iter()
            .all(|(p, _)| t.contains(&p.as_str()) || p == "en" || p == "eno")
    {
        let mut pins = pins;
        pins.sort_by_key(|(p, _)| match p.as_str() {
            "en" => (0, 0),
            "eno" => (2, 0),
            _ => (1, t.iter().position(|x| *x == p).unwrap_or(0)),
        });
        return pins;
    }
    let split = |s: &str| {
        let d = s.trim_end_matches(|c: char| c.is_ascii_digit());
        (d.to_ascii_lowercase(), s[d.len()..].parse::<u32>().ok())
    };
    // Position of the first pin of each name family in wire order.
    let mut family_pos: Vec<String> = Vec::new();
    for (p, _) in &pins {
        let f = split(p).0;
        if !family_pos.contains(&f) {
            family_pos.push(f);
        }
    }
    type Keyed = ((bool, usize, usize, u32), (String, bool));
    let mut keyed: Vec<Keyed> = pins
        .into_iter()
        .map(|(p, input)| {
            // `Ret_Val` is the first output (real V21 project exports, e.g. DeviceStates).
            let t = table.and_then(|t| t.iter().position(|x| *x == p)).unwrap_or(
                if p.eq_ignore_ascii_case("ret_val") {
                    usize::MAX - 1
                } else {
                    usize::MAX
                },
            );
            let (fam, n) = split(&p);
            let fp = family_pos.iter().position(|f| *f == fam).unwrap_or(0);
            ((!input, t, fp, n.unwrap_or(0)), (p, input))
        })
        .collect();
    keyed.sort_by_key(|(k, _)| *k);
    keyed.into_iter().map(|(_, v)| v).collect()
}

/// Template values TIA leaves out of `S7_Templates` (derived by the instruction).
const TEMPLATE_SKIP: &[(&str, &str)] = &[("GATHER_BLK", "src_type"), ("BLKMOV", "blk_type")];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Src {
    Powerrail,
    Ident(String),
    Open,
    Pin(String, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Dst {
    Pin(String, String),
    Ident(String),
    Open,
    Openbranch,
}

#[derive(Debug)]
struct Net {
    key: String,
    src: Src,
    dsts: Vec<Dst>,
}

#[derive(Debug, Default)]
struct PartInfo {
    uid: String,
    /// SimaticML part name, or the called block's name for a `Call`.
    name: String,
    is_call: bool,
    block_type: Option<String>,
    instance: Option<String>,
    instance_scope: Option<String>,
    negated: Vec<String>,
    templates: Vec<(String, String, String)>,
    automatic: bool,
    equation: Option<String>,
    disabled_eno: Option<bool>,
    params: Vec<String>,
}

/// A call or instance found in a network (for the per-network summary).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallRef {
    /// Instruction or called block (`TON`, `FB_Motor`, `FC_Scale`).
    pub callee: String,
    /// `FB`, `FC`, ... for block calls; `None` for instructions.
    pub block_type: Option<String>,
    /// Instance operand as written (`#T1`, `"IDB_Motor"`), if any.
    pub instance: Option<String>,
    /// `single` (global instance DB), `multi` (static of this FB), `parameter` (in/out parameter of
    /// this block); `None` without instance.
    pub instance_kind: Option<String>,
}

/// Rendering of one `FlgNet`.
#[derive(Debug, Default)]
pub struct FlgRender {
    /// Rungs in SD order.
    pub rungs: Vec<Rung>,
    /// Instructions rendered with their SimaticML name (SD spelling not verified).
    pub unverified: Vec<String>,
    /// Calls and instances.
    pub calls: Vec<CallRef>,
}

struct Graph {
    parts: Vec<PartInfo>,
    idx: HashMap<String, usize>,
    nets: Vec<Net>,
    /// (part, pin) → net index driving it.
    input_of: HashMap<(String, String), usize>,
    /// (part, pin) → net index it drives.
    output_of: HashMap<(String, String), usize>,
    /// Pins of a part in order of first appearance in the wire list: (pin, is_input).
    pin_order: HashMap<String, Vec<(String, bool)>>,
}

fn part_info(p: Node<'_, '_>, u: &mut Unsupported) -> PartInfo {
    let mut info = PartInfo {
        uid: p.attribute("UId").unwrap_or_default().to_string(),
        ..PartInfo::default()
    };
    if p.tag_name().name() == "Call" {
        info.is_call = true;
        if let Some(ci) = child(p, "CallInfo") {
            info.name = ci.attribute("Name").unwrap_or_default().to_string();
            info.block_type = ci.attribute("BlockType").map(str::to_string);
            if let Some(i) = child(ci, "Instance") {
                info.instance_scope = i.attribute("Scope").map(str::to_string);
                info.instance = Some(instance(i, u));
            }
            // TIA's SD lists the parameters Input, Return (`Ret_Val`), InOut, Output (SimaticML: Input, Output, InOut;
            // real V21 project exports); stable inside a section.
            let mut params: Vec<(u8, String)> = children(ci, "Parameter")
                .filter_map(|x| {
                    let rank = match x.attribute("Section") {
                        Some("Input") => 0,
                        Some("Return") => 1,
                        Some("InOut") => 2,
                        Some("Output") => 3,
                        _ => 4,
                    };
                    x.attribute("Name").map(|n| (rank, n.to_string()))
                })
                .collect();
            params.sort_by_key(|(r, _)| *r);
            info.params = params.into_iter().map(|(_, n)| n).collect();
        }
    } else {
        info.name = p.attribute("Name").unwrap_or_default().to_string();
        info.disabled_eno = p.attribute("DisabledENO").map(|v| v == "true");
        for c in elements(p) {
            match c.tag_name().name() {
                "Instance" => {
                    info.instance_scope = c.attribute("Scope").map(str::to_string);
                    info.instance = Some(instance(c, u));
                }
                "TemplateValue" => info.templates.push((
                    c.attribute("Name").unwrap_or_default().to_string(),
                    c.attribute("Type").unwrap_or_default().to_string(),
                    c.text().unwrap_or_default().trim().to_string(),
                )),
                "Negated" => info
                    .negated
                    .push(c.attribute("Name").unwrap_or_default().to_string()),
                "AutomaticTyped" => info.automatic = true,
                "Equation" => info.equation = c.text().map(|t| t.trim().to_string()),
                "Invisible" | "Comment" => {}
                other => {
                    u.mark(format!("Part/{other}"));
                }
            }
        }
    }
    info
}

/// Instance operand of a timer / counter / FB call: `#T1`, `#a.b`, `"IDB"`.
fn instance(i: Node<'_, '_>, u: &mut Unsupported) -> String {
    let global = i.attribute("Scope") == Some("GlobalVariable");
    // `Instance` holds `Component` children directly (no `Symbol`).
    let text = symbol(i, global, u);
    if global { text } else { format!("#{text}") }
}

fn build(flg: Node<'_, '_>, u: &mut Unsupported) -> Graph {
    let mut accesses: HashMap<String, String> = HashMap::new();
    let mut parts = Vec::new();
    if let Some(ps) = child(flg, "Parts") {
        for p in elements(ps) {
            match p.tag_name().name() {
                "Access" => {
                    let uid = p.attribute("UId").unwrap_or_default().to_string();
                    accesses.insert(uid, access(p, u));
                }
                "Part" | "Call" => parts.push(part_info(p, u)),
                other => {
                    u.mark(format!("Parts/{other}"));
                }
            }
        }
    }
    let idx = parts
        .iter()
        .enumerate()
        .map(|(i, p)| (p.uid.clone(), i))
        .collect();
    let mut g = Graph {
        parts,
        idx,
        nets: Vec::new(),
        input_of: HashMap::new(),
        output_of: HashMap::new(),
        pin_order: HashMap::new(),
    };
    let ident = |uid: Option<&str>, accesses: &HashMap<String, String>, u: &mut Unsupported| {
        uid.and_then(|x| accesses.get(x).cloned())
            .unwrap_or_else(|| u.mark("IdentCon to an unknown operand"))
    };
    if let Some(ws) = child(flg, "Wires") {
        for w in children(ws, "Wire") {
            let key = w.attribute("UId").unwrap_or_default().to_string();
            let mut src = None;
            let mut dsts = Vec::new();
            for c in elements(w) {
                let name = c.tag_name().name();
                if src.is_none() {
                    src = Some(match name {
                        "Powerrail" => Src::Powerrail,
                        "IdentCon" => Src::Ident(ident(c.attribute("UId"), &accesses, u)),
                        "OpenCon" => Src::Open,
                        "NameCon" => Src::Pin(
                            c.attribute("UId").unwrap_or_default().to_string(),
                            c.attribute("Name").unwrap_or_default().to_string(),
                        ),
                        other => Src::Ident(u.mark(format!("Wire source {other}"))),
                    });
                    continue;
                }
                dsts.push(match name {
                    "NameCon" => Dst::Pin(
                        c.attribute("UId").unwrap_or_default().to_string(),
                        c.attribute("Name").unwrap_or_default().to_string(),
                    ),
                    "IdentCon" => Dst::Ident(ident(c.attribute("UId"), &accesses, u)),
                    "OpenCon" => Dst::Open,
                    "Openbranch" => Dst::Openbranch,
                    "Powerrail" => Dst::Ident(u.mark("Powerrail as a wire load")),
                    other => Dst::Ident(u.mark(format!("Wire load {other}"))),
                });
            }
            let Some(src) = src else { continue };
            let ni = g.nets.len();
            if let Src::Pin(p, pin) = &src {
                g.output_of.insert((p.clone(), pin.clone()), ni);
                push_pin(&mut g.pin_order, p, pin, false);
            }
            for d in &dsts {
                if let Dst::Pin(p, pin) = d {
                    g.input_of.insert((p.clone(), pin.clone()), ni);
                    push_pin(&mut g.pin_order, p, pin, true);
                }
            }
            g.nets.push(Net { key, src, dsts });
        }
    }
    g
}

fn push_pin(order: &mut HashMap<String, Vec<(String, bool)>>, part: &str, pin: &str, input: bool) {
    let v = order.entry(part.to_string()).or_default();
    if !v.iter().any(|(p, _)| p == pin) {
        v.push((pin.to_string(), input));
    }
}

impl Graph {
    fn part(&self, uid: &str) -> Option<&PartInfo> {
        self.idx.get(uid).map(|&i| &self.parts[i])
    }

    fn is_or(&self, uid: &str) -> bool {
        self.part(uid).is_some_and(|p| !p.is_call && p.name == "O")
    }

    fn src_of(&self, part: &str, pin: &str) -> Option<&Src> {
        self.input_of
            .get(&(part.to_string(), pin.to_string()))
            .map(|&n| &self.nets[n].src)
    }

    fn inputs(&self, part: &str) -> Vec<String> {
        self.pin_order
            .get(part)
            .map(|v| v.iter().filter(|(_, i)| *i).map(|(p, _)| p.clone()).collect())
            .unwrap_or_default()
    }

    /// The pin through which the rung's power flow enters the part.
    fn flow_in(&self, uid: &str) -> Option<String> {
        let p = self.part(uid)?;
        if !p.is_call && p.name == "O" {
            return None;
        }
        let ins = self.inputs(uid);
        let flowish = |pin: &str| matches!(self.src_of(uid, pin), Some(Src::Powerrail) | Some(Src::Pin(..)));
        let preferred: &[&str] = if p.is_call {
            &["en"]
        } else {
            match p.name.as_str() {
                "TON" | "TOF" | "TP" | "TONR" => &["IN"],
                "CTU" | "CTUD" => &["CU"],
                "CTD" => &["CD"],
                "Sr" => &["s"],
                "Rs" => &["r"],
                _ => &["en", "in", "pre"],
            }
        };
        for &pf in preferred {
            if ins.iter().any(|i| i == pf) && flowish(pf) {
                return Some(pf.to_string());
            }
        }
        ins.into_iter().find(|i| flowish(i))
    }

    /// The pin through which the power flow leaves the part (wired), given its flow input.
    fn flow_out(&self, uid: &str, flow_in: &str) -> Option<String> {
        let candidates: &[&str] = match flow_in {
            "en" => &["eno"],
            "in" | "pre" => &["out"],
            "IN" => &["Q"],
            "CU" => &["QU", "Q"],
            "CD" => &["QD", "Q"],
            "s" | "r" | "S" | "R" => &["q", "Q"],
            _ => &["eno", "out", "Q", "q"],
        };
        candidates
            .iter()
            .find(|c| self.output_of.contains_key(&(uid.to_string(), (*c).to_string())))
            .map(|c| (*c).to_string())
    }

    /// `true` when following this load continues a rung (OR junction or the part's flow input).
    fn is_flow_load(&self, d: &Dst) -> bool {
        match d {
            Dst::Pin(p, pin) => self.is_or(p) || self.flow_in(p).as_deref() == Some(pin.as_str()),
            _ => false,
        }
    }
}

#[derive(Default)]
struct Names {
    names: HashMap<String, String>,
}

impl Names {
    fn get(&mut self, key: &str) -> String {
        let n = self.names.len() + 1;
        self.names
            .entry(key.to_string())
            .or_insert_with(|| format!("w{n}"))
            .clone()
    }
}

struct RungStart {
    start: WireRef,
    net: Option<usize>,
    dst: Dst,
}

struct Walker<'g> {
    g: &'g Graph,
    names: Names,
    points: HashSet<usize>,
    visited: HashSet<String>,
    pending: Vec<RungStart>,
    unverified: Vec<String>,
    calls: Vec<CallRef>,
}

impl Walker<'_> {
    fn wire(&mut self, net: usize) -> WireRef {
        WireRef::Named(self.names.get(&self.g.nets[net].key))
    }

    /// Value written for an input pin.
    fn input_value(&mut self, part: &PartInfo, pin: &str) -> String {
        let Some(&ni) = self.g.input_of.get(&(part.uid.clone(), pin.to_string())) else {
            return String::new();
        };
        let v = match &self.g.nets[ni].src {
            Src::Ident(t) => t.clone(),
            Src::Open => String::new(),
            Src::Powerrail => WireRef::Powerrail.to_string(),
            Src::Pin(..) => self.wire(ni).to_string(),
        };
        if part.negated.iter().any(|n| n == pin) && !v.is_empty() {
            format!("NOT {v}")
        } else {
            v
        }
    }

    /// Value written for an output pin; rungs fed by it are scheduled.
    fn output_value(&mut self, part: &PartInfo, pin: &str) -> String {
        let Some(&ni) = self.g.output_of.get(&(part.uid.clone(), pin.to_string())) else {
            return String::new();
        };
        let net = &self.g.nets[ni];
        if let Some(t) = net.dsts.iter().find_map(|d| match d {
            Dst::Ident(t) => Some(t.clone()),
            _ => None,
        }) {
            return t;
        }
        if net.dsts.iter().any(|d| matches!(d, Dst::Pin(..))) {
            let w = self.wire(ni);
            for d in &net.dsts {
                if self.g.is_flow_load(d) {
                    self.pending.push(RungStart {
                        start: w.clone(),
                        net: Some(ni),
                        dst: d.clone(),
                    });
                }
            }
            return w.to_string();
        }
        String::new()
    }

    fn element(&mut self, uid: &str, flow_in: Option<&str>, flow_out: Option<&str>) -> Element {
        let g = self.g;
        let Some(p) = g.part(uid) else {
            return Element::Raw(format!("/* unsupported: unknown part {uid} */"));
        };
        let is_instr = !p.is_call;
        if is_instr && !VERIFIED.contains(&p.name.as_str()) && !self.unverified.contains(&p.name) {
            self.unverified.push(p.name.clone());
        }
        let sd_name = if p.is_call {
            String::new()
        } else {
            match p.name.as_str() {
                "Contact" if p.negated.iter().any(|n| n == "operand") => "I_Contact".to_string(),
                "Coil" if p.negated.iter().any(|n| n == "operand") => "I_Coil".to_string(),
                n => NAME_MAP
                    .iter()
                    .find(|(x, _)| *x == n)
                    .map(|(_, s)| (*s).to_string())
                    .unwrap_or_else(|| n.to_string()),
            }
        };
        // Pins in order: block calls by their parameter list, instructions by wire order.
        let mut pins: Vec<(String, bool)> = g.pin_order.get(uid).cloned().unwrap_or_default();
        if p.is_call && !p.params.is_empty() {
            let mut ordered: Vec<(String, bool)> = p
                .params
                .iter()
                .filter_map(|n| pins.iter().find(|(x, _)| x == n).cloned())
                .collect();
            for x in &pins {
                if !ordered.iter().any(|(n, _)| n == &x.0) {
                    ordered.push(x.clone());
                }
            }
            pins = ordered;
        } else if !p.is_call {
            pins = canonical_pin_order(&p.name, pins);
        }
        let mut args = Vec::new();
        for (pin, input) in pins {
            if Some(pin.as_str()) == flow_in || Some(pin.as_str()) == flow_out {
                continue;
            }
            if p.negated.iter().any(|n| n == "operand")
                && pin == "operand"
                && matches!(p.name.as_str(), "Contact" | "Coil")
            {
                // Negation is in the instruction name (I_Contact / I_Coil).
                let v = self.plain_input(p, &pin);
                args.push(Arg {
                    name: pin_name(p, &pin),
                    dir: ArgDir::In,
                    value: Operand::new(&v),
                });
                continue;
            }
            let (dir, v) = if input {
                (ArgDir::In, self.input_value(p, &pin))
            } else {
                (ArgDir::Out, self.output_value(p, &pin))
            };
            args.push(Arg {
                name: pin_name(p, &pin),
                dir,
                value: Operand::new(&v),
            });
        }
        let mut call = Call {
            name: sd_name.clone(),
            ..Call::default()
        };
        if p.is_call {
            // SD: `#Inst( ... )` for a multi / parameter instance, `"IDB"( ... )` for a single
            // instance (instance DB name), `"FC"( ... )` for a function.
            match &p.instance {
                Some(i) if i.starts_with('#') => call.instance = Some(Operand::new(i)),
                Some(i) => call.name = i.clone(),
                None => call.name = format!("\"{}\"", p.name),
            }
        } else if let Some(i) = &p.instance {
            call.instance = Some(Operand::new(i));
        }
        let positional = !p.is_call
            && p.instance.is_none()
            && args.len() == 1
            && args[0].dir == ArgDir::In
            && matches!(args[0].name.as_str(), "operand" | "bit");
        if positional {
            call.positional = vec![args.remove(0).value];
        } else {
            call.args = args;
        }
        if is_instr {
            call.pragma = pragma(p);
            call.disabled_eno = p.disabled_eno == Some(true) && call.pragma.is_none();
        }
        if p.is_call || p.instance.is_some() {
            self.calls.push(CallRef {
                callee: if p.is_call { p.name.clone() } else { sd_name },
                block_type: p.block_type.clone(),
                instance: p.instance.clone(),
                instance_kind: instance_kind(p),
            });
        }
        Element::Call(call)
    }

    fn plain_input(&mut self, p: &PartInfo, pin: &str) -> String {
        let Some(&ni) = self.g.input_of.get(&(p.uid.clone(), pin.to_string())) else {
            return String::new();
        };
        match &self.g.nets[ni].src {
            Src::Ident(t) => t.clone(),
            Src::Open => String::new(),
            Src::Powerrail => WireRef::Powerrail.to_string(),
            Src::Pin(..) => self.wire(ni).to_string(),
        }
    }

    /// Walks one rung from `rs`; returns it.
    fn walk(&mut self, rs: RungStart) -> Rung {
        let g = self.g;
        let mut rung = Rung {
            start: rs.start,
            elements: Vec::new(),
            end: None,
        };
        let mut cur_net = rs.net;
        let mut cur = rs.dst;
        // Bounded: every step visits a new part or ends the rung.
        for _ in 0..=g.parts.len() + 1 {
            let Dst::Pin(uid, pin) = &cur else { break };
            let (uid, pin) = (uid.clone(), pin.clone());
            if g.is_or(&uid) {
                let Some(&out) = g.output_of.get(&(uid.clone(), "out".to_string())) else {
                    rung.end = Some(WireRef::Named(self.names.get(&format!("O:{uid}"))));
                    break;
                };
                let flow_loads: Vec<Dst> = g.nets[out]
                    .dsts
                    .iter()
                    .filter(|d| g.is_flow_load(d))
                    .cloned()
                    .collect();
                if self.points.contains(&out) || flow_loads.is_empty() {
                    rung.end = Some(self.wire(out));
                    break;
                }
                self.points.insert(out);
                let w = self.wire(out);
                rung.elements.push(Element::Wire(w.clone()));
                for d in &flow_loads[1..] {
                    self.pending.push(RungStart {
                        start: w.clone(),
                        net: Some(out),
                        dst: d.clone(),
                    });
                }
                cur_net = Some(out);
                cur = flow_loads[0].clone();
                continue;
            }
            let fin = g.flow_in(&uid);
            if fin.as_deref() != Some(pin.as_str()) {
                // A non-flow input of a box: this rung ends on the wire that feeds it.
                if let Some(n) = cur_net {
                    rung.end = Some(self.wire(n));
                } else {
                    rung.elements.push(Element::Raw(format!(
                        "/* unsupported: power rail wired to pin {pin} of part {uid} */"
                    )));
                }
                break;
            }
            if !self.visited.insert(uid.clone()) {
                rung.elements.push(Element::Raw(format!(
                    "/* unsupported: part {uid} reached twice */"
                )));
                break;
            }
            let fout = g.flow_out(&uid, &pin);
            let el = self.element(&uid, Some(&pin), fout.as_deref());
            rung.elements.push(el);
            let Some(fout) = fout else { break };
            let Some(&out) = g.output_of.get(&(uid.clone(), fout)) else {
                break;
            };
            let loads: Vec<Dst> = g.nets[out]
                .dsts
                .iter()
                .filter(|d| matches!(d, Dst::Pin(..)))
                .cloned()
                .collect();
            match loads.len() {
                0 => break,
                1 => {
                    cur_net = Some(out);
                    cur = loads[0].clone();
                }
                _ => {
                    let flow_loads: Vec<Dst> = loads.iter().filter(|d| g.is_flow_load(d)).cloned().collect();
                    let w = self.wire(out);
                    if self.points.insert(out) {
                        rung.elements.push(Element::Wire(w.clone()));
                    }
                    if flow_loads.is_empty() {
                        break;
                    }
                    for d in &flow_loads[1..] {
                        self.pending.push(RungStart {
                            start: w.clone(),
                            net: Some(out),
                            dst: d.clone(),
                        });
                    }
                    cur_net = Some(out);
                    cur = flow_loads[0].clone();
                }
            }
        }
        rung
    }
}

fn instance_kind(p: &PartInfo) -> Option<String> {
    p.instance.as_ref()?;
    Some(
        match p.instance_scope.as_deref() {
            Some("GlobalVariable") => "single",
            Some("LocalVariable") => "multi_or_parameter",
            _ => "other",
        }
        .to_string(),
    )
}

fn pin_name(p: &PartInfo, pin: &str) -> String {
    if p.is_call {
        return pin.to_string();
    }
    PIN_MAP
        .iter()
        .find(|(n, x, _)| *n == p.name && *x == pin)
        .map(|(_, _, s)| (*s).to_string())
        .unwrap_or_else(|| pin.to_lowercase())
}

/// Element pragma: `S7_Templates` (type templates), `S7_Expression` (Calculate), `S7_GenerateENO`.
fn pragma(p: &PartInfo) -> Option<Pragma> {
    let tv: Vec<String> = p
        .templates
        .iter()
        .filter(|(n, ty, _)| ty == "Type" && !TEMPLATE_SKIP.iter().any(|(pn, tn)| *pn == p.name && tn == n))
        .map(|(n, _, v)| format!("{n} := {v}"))
        .collect();
    let mut pr = Pragma::new();
    match tv.len() {
        0 => {}
        1 => pr.set("S7_Templates", &tv[0]),
        _ => pr.set("S7_Templates", &format!("[{}]", tv.join(", "))),
    }
    if let Some(e) = &p.equation {
        pr.set("S7_Expression", e);
    }
    if p.disabled_eno == Some(false) {
        pr.set("S7_GenerateENO", "TRUE");
    }
    (!pr.entries.is_empty()).then_some(pr)
}

/// LAD: rungs in SD form.
/// Circuit id of every part: parts joined by a wire other than the power rail share one.
fn circuits(g: &Graph) -> Vec<usize> {
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let mut parent: Vec<usize> = (0..g.parts.len()).collect();
    for n in &g.nets {
        if n.src == Src::Powerrail {
            continue;
        }
        let mut members: Vec<usize> = Vec::new();
        if let Src::Pin(p, _) = &n.src
            && let Some(i) = g.idx.get(p)
        {
            members.push(*i);
        }
        for d in &n.dsts {
            if let Dst::Pin(p, _) = d
                && let Some(i) = g.idx.get(p)
            {
                members.push(*i);
            }
        }
        for w in members.windows(2) {
            let (a, b) = (find(&mut parent, w[0]), find(&mut parent, w[1]));
            if a != b {
                parent[b] = a;
            }
        }
    }
    (0..g.parts.len()).map(|i| find(&mut parent, i)).collect()
}

pub(crate) fn render_lad(flg: Node<'_, '_>, u: &mut Unsupported) -> FlgRender {
    let g = build(flg, u);
    let mut w = Walker {
        g: &g,
        names: Names::default(),
        points: HashSet::new(),
        visited: HashSet::new(),
        pending: Vec::new(),
        unverified: Vec::new(),
        calls: Vec::new(),
    };
    let mut rungs = Vec::new();
    // Circuit by circuit (parts connected by wires other than the power rail), in the order of their
    // first power-rail rung; inside a circuit breadth first: its power-rail rungs, then the branch
    // rungs in the order they were opened. Real V21: lad-loop run 20261209-104312-lad6 case 78 (the
    // power-rail rung of an OR comes before a branch opened earlier in the main rung) and real
    // project exports (a second circuit follows the branches of the first).
    let mut starts: Vec<RungStart> = Vec::new();
    for (ni, n) in g.nets.iter().enumerate() {
        if n.src == Src::Powerrail {
            for d in &n.dsts {
                starts.push(RungStart {
                    start: WireRef::Powerrail,
                    net: Some(ni),
                    dst: d.clone(),
                });
            }
        }
    }
    let circuit = circuits(&g);
    let mut groups: Vec<(Option<usize>, Vec<RungStart>)> = Vec::new();
    for s in starts {
        let c = match &s.dst {
            Dst::Pin(p, _) => g.idx.get(p).map(|i| circuit[*i]),
            _ => None,
        };
        match groups.iter_mut().find(|(k, _)| k.is_some() && *k == c) {
            Some((_, v)) => v.push(s),
            None => groups.push((c, vec![s])),
        }
    }
    for (_, group) in groups {
        let mut queue: VecDeque<RungStart> = group.into();
        while let Some(rs) = queue.pop_front() {
            let r = w.walk(rs);
            rungs.push(r);
            queue.extend(w.pending.drain(..));
        }
    }
    let mut rungs = super::rung_order::reorder(rungs);
    // Parts never reached from the power rail are reported, never dropped.
    let mut orphans = Vec::new();
    for p in &g.parts {
        if !w.visited.contains(&p.uid) && !(p.name == "O" && !p.is_call) {
            orphans.push(Element::Raw(u.mark(format!(
                "part {} (UId {}) not reached from the power rail",
                if p.is_call {
                    format!("call {}", p.name)
                } else {
                    p.name.clone()
                },
                p.uid
            ))));
        }
    }
    if !orphans.is_empty() {
        rungs.push(Rung {
            start: WireRef::Powerrail,
            elements: orphans,
            end: None,
        });
    }
    if rungs.is_empty() {
        rungs.push(Rung {
            start: WireRef::Powerrail,
            elements: Vec::new(),
            end: None,
        });
    }
    FlgRender {
        rungs,
        unverified: w.unverified,
        calls: w.calls,
    }
}

/// FBD (and any network the rung walker cannot express): one line per part, every pin written
/// out, connections between parts as `wire#wN`. This is tia-mcp's own explicit form, not SD.
pub(crate) fn render_boxes(flg: Node<'_, '_>, u: &mut Unsupported) -> (String, Vec<CallRef>) {
    let g = build(flg, u);
    let mut names = Names::default();
    let mut out = String::new();
    let mut calls = Vec::new();
    for p in &g.parts {
        let mut args = Vec::new();
        for (pin, input) in g.pin_order.get(&p.uid).cloned().unwrap_or_default() {
            let key = (p.uid.clone(), pin.clone());
            let v = if input {
                let ni = g.input_of[&key];
                let v = match &g.nets[ni].src {
                    Src::Ident(t) => t.clone(),
                    Src::Open => String::new(),
                    Src::Powerrail => "wire#powerrail".to_string(),
                    Src::Pin(..) => format!("wire#{}", names.get(&g.nets[ni].key)),
                };
                if p.negated.contains(&pin) && !v.is_empty() {
                    format!("NOT {v}")
                } else {
                    v
                }
            } else {
                let ni = g.output_of[&key];
                let parts: Vec<String> = g.nets[ni]
                    .dsts
                    .iter()
                    .filter_map(|d| match d {
                        Dst::Ident(t) => Some(t.clone()),
                        Dst::Pin(..) => Some(format!("wire#{}", names.get(&g.nets[ni].key))),
                        Dst::Open | Dst::Openbranch => None,
                    })
                    .collect::<Vec<_>>();
                let mut parts = parts;
                parts.dedup();
                let v = parts.join(", ");
                if p.negated.contains(&pin) && !v.is_empty() {
                    format!("NOT {v}")
                } else {
                    v
                }
            };
            let op = if input { ":=" } else { "=>" };
            args.push(format!("{pin} {op} {v}"));
        }
        let callee = if p.is_call {
            p.instance.clone().unwrap_or_else(|| format!("\"{}\"", p.name))
        } else {
            match &p.instance {
                Some(i) => format!("{i}.{}", p.name),
                None => p.name.clone(),
            }
        };
        let tpl: Vec<String> = p
            .templates
            .iter()
            .map(|(n, _, v)| format!("{n} := {v}"))
            .collect();
        if !tpl.is_empty() {
            out.push_str(&format!("{{ S7_Templates := \"{}\" }}\n", tpl.join(", ")));
        }
        out.push_str(&format!("{callee}( {} );\n", args.join(", ")));
        if p.is_call || p.instance.is_some() {
            calls.push(CallRef {
                callee: p.name.clone(),
                block_type: p.block_type.clone(),
                instance: p.instance.clone(),
                instance_kind: instance_kind(p),
            });
        }
    }
    (out, calls)
}
