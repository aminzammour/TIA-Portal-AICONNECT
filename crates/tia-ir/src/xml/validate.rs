//! Validation before import: well-formedness (independent parser), structure rules for
//! LAD/FBD networks, name collisions and operand types where they are known.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use super::model::{self, Access, FlgItem, NetworkBody, Operand, WireEnd};
use super::ops::SimaticDocument;
use super::tree::Element;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

/// One finding. `path` is logical (`networks[0].wires[uid=28]`, `interface.Input.a`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Issue {
    pub severity: Severity,
    pub code: &'static str,
    pub path: String,
    pub message: String,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:?} {} at {}: {}",
            self.severity, self.code, self.path, self.message
        )
    }
}

struct Out(Vec<Issue>);

impl Out {
    fn error(&mut self, code: &'static str, path: impl Into<String>, message: impl Into<String>) {
        self.0.push(Issue {
            severity: Severity::Error,
            code,
            path: path.into(),
            message: message.into(),
        });
    }
    fn warn(&mut self, code: &'static str, path: impl Into<String>, message: impl Into<String>) {
        self.0.push(Issue {
            severity: Severity::Warning,
            code,
            path: path.into(),
            message: message.into(),
        });
    }
}

/// Instructions whose bit pins are known from real exports (`tests/golden/lad`):
/// (part name, pin) -> required operand type.
const BOOL_PINS: &[(&str, &str)] = &[
    ("Contact", "operand"),
    ("Coil", "operand"),
    ("SCoil", "operand"),
    ("RCoil", "operand"),
    ("PContact", "operand"),
    ("PContact", "bit"),
    ("NContact", "operand"),
    ("NContact", "bit"),
    ("PBox", "bit"),
    ("NBox", "bit"),
];

/// Elements whose `UId` attribute is a reference, not a definition.
const UID_REFS: &[&str] = &["NameCon", "IdentCon"];

/// Runs every check. Errors block an import; warnings are informative.
pub fn validate(doc: &SimaticDocument) -> Vec<Issue> {
    let mut out = Out(Vec::new());
    let text = doc.write();
    if let Err(e) = roxmltree::Document::parse(&text) {
        out.error("XML_MALFORMED", "/", e.to_string());
    }
    let m = doc.model();
    if m.engineering_version.is_none() {
        out.warn(
            "NO_ENGINEERING_VERSION",
            "/Document",
            "Engineering/@version is missing",
        );
    }

    // Object IDs unique in the document.
    let mut ids = HashSet::new();
    doc.xml().root.walk(&mut |e| {
        if let Some(id) = e.attr("ID")
            && !ids.insert(id.clone())
        {
            out.error(
                "ID_DUPLICATE",
                format!("{}[ID={id}]", e.name),
                format!("object ID '{id}' is used twice"),
            );
        }
    });

    // Interface: name collisions (case-insensitive, all sections share one namespace).
    let mut types: HashMap<String, String> = HashMap::new();
    let mut seen: HashMap<String, String> = HashMap::new();
    for s in &m.interface {
        for mem in &s.members {
            let key = mem.name.to_lowercase();
            if let Some(prev) = seen.insert(key.clone(), s.name.clone()) {
                out.error(
                    "NAME_COLLISION",
                    format!("interface.{}.{}", s.name, mem.name),
                    format!("'{}' is also declared in section {prev}", mem.name),
                );
            }
            types.insert(mem.name.clone(), mem.datatype.clone());
            check_members(
                &mem.members,
                &format!("interface.{}.{}", s.name, mem.name),
                &mut out,
            );
            if mem.datatype.is_empty() {
                out.error(
                    "TYPE_MISSING",
                    format!("interface.{}.{}", s.name, mem.name),
                    "member without Datatype",
                );
            }
        }
    }
    let has_interface = !m.interface.is_empty();

    for (ni, n) in m.networks.iter().enumerate() {
        let np = format!("networks[{ni}]");
        let NetworkBody::FlgNet(f) = &n.body else { continue };
        let lad = n.language.as_deref().is_some_and(|l| l.contains("LAD"));

        // Unique UIds per network (definitions only).
        if let Some(fe) = flgnet_element(doc, ni) {
            let mut uids: HashMap<String, String> = HashMap::new();
            fe.walk(&mut |e| {
                if UID_REFS.contains(&e.name.as_str()) {
                    return;
                }
                if let Some(u) = e.attr("UId") {
                    if u.parse::<i64>().is_err() {
                        out.error(
                            "UID_INVALID",
                            format!("{np}.{}[uid={u}]", e.name),
                            "UId is not an integer",
                        );
                    }
                    if let Some(prev) = uids.insert(u.clone(), e.name.clone()) {
                        out.error(
                            "UID_DUPLICATE",
                            format!("{np}[uid={u}]"),
                            format!("UId {u} used by {prev} and {}", e.name),
                        );
                    }
                }
            });
        }

        let mut boxes: HashMap<&str, &FlgItem> = HashMap::new();
        let mut accesses: HashMap<&str, &Access> = HashMap::new();
        for p in &f.parts {
            match p {
                FlgItem::Access(a) => {
                    if let Some(u) = &a.uid {
                        accesses.insert(u, a);
                    } else {
                        out.warn(
                            "ACCESS_WITHOUT_UID",
                            np.clone(),
                            "top-level Access without UId cannot be wired",
                        );
                    }
                }
                FlgItem::Part(x) => {
                    boxes.insert(&x.uid, p);
                }
                FlgItem::Call(x) => {
                    boxes.insert(&x.uid, p);
                }
                FlgItem::Other { .. } => {}
            }
        }

        let mut sink_pins: HashMap<(String, String), String> = HashMap::new();
        let mut used_boxes: HashSet<&str> = HashSet::new();
        let mut used_access: HashSet<&str> = HashSet::new();
        let mut powerrails = 0usize;
        for w in &f.wires {
            let wp = format!("{np}.wires[uid={}]", w.uid);
            if w.ends.len() < 2 {
                out.error(
                    "WIRE_ARITY",
                    wp.clone(),
                    "a wire needs a source and at least one sink",
                );
            }
            for (k, e) in w.ends.iter().enumerate() {
                match e {
                    WireEnd::Powerrail => {
                        powerrails += 1;
                        if !lad {
                            out.error("POWERRAIL_NOT_LAD", wp.clone(), "Powerrail outside a LAD network");
                        }
                        if k != 0 {
                            out.error(
                                "POWERRAIL_NOT_SOURCE",
                                wp.clone(),
                                "Powerrail must be the first end (source) of a wire",
                            );
                        }
                    }
                    WireEnd::NameCon { uid, name } => {
                        if boxes.contains_key(uid.as_str()) {
                            used_boxes.insert(uid);
                        } else {
                            out.error(
                                "WIRE_DANGLING",
                                wp.clone(),
                                format!("NameCon refers to UId {uid}, which is not a Part/Call"),
                            );
                        }
                        if k > 0
                            && let Some(prev) = sink_pins.insert((uid.clone(), name.clone()), w.uid.clone())
                        {
                            out.error(
                                "PIN_MULTIPLY_DRIVEN",
                                wp.clone(),
                                format!("pin {uid}.{name} is also driven by wire {prev}"),
                            );
                        }
                    }
                    WireEnd::IdentCon { uid } => {
                        if accesses.contains_key(uid.as_str()) {
                            used_access.insert(uid);
                        } else {
                            out.error(
                                "WIRE_DANGLING",
                                wp.clone(),
                                format!("IdentCon refers to UId {uid}, which is not an Access"),
                            );
                        }
                    }
                    WireEnd::Openbranch | WireEnd::OpenCon { .. } | WireEnd::Other { .. } => {}
                }
            }
            // Operand types where the pin type is known.
            check_wire_types(w, &boxes, &accesses, &types, &wp, &mut out);
        }
        if powerrails > 1 {
            out.warn(
                "POWERRAIL_MULTIPLE",
                np.clone(),
                "more than one wire starts at the power rail",
            );
        }
        for (u, b) in &boxes {
            if !used_boxes.contains(u) {
                let name = match b {
                    FlgItem::Part(p) => p.name.clone(),
                    _ => "call".into(),
                };
                out.warn(
                    "PART_UNCONNECTED",
                    format!("{np}.parts[uid={u}]"),
                    format!("{name} has no wires"),
                );
            }
        }
        for u in accesses.keys() {
            if !used_access.contains(u) {
                out.warn(
                    "ACCESS_UNUSED",
                    format!("{np}.parts[uid={u}]"),
                    "operand is not wired",
                );
            }
        }
        // Local symbols must be declared.
        if has_interface {
            for p in &f.parts {
                match p {
                    FlgItem::Access(a) => {
                        if a.scope == "LocalVariable"
                            && let Some(r) = a.root_symbol()
                            && !types.contains_key(r)
                        {
                            let path = format!("{np}.parts[uid={}]", a.uid.clone().unwrap_or_default());
                            out.error(
                                "SYMBOL_UNKNOWN",
                                path,
                                format!("#{r} is not declared in the block interface"),
                            );
                        }
                    }
                    FlgItem::Part(x) => {
                        if let Some(i) = &x.instance
                            && i.scope == "LocalVariable"
                            && let Some(c) = i.components.first()
                            && !types.contains_key(&c.name)
                        {
                            out.error(
                                "SYMBOL_UNKNOWN",
                                format!("{np}.parts[uid={}]", x.uid),
                                format!("instance #{} is not declared", c.name),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    out.0
}

fn check_members(ms: &[model::Member], path: &str, out: &mut Out) {
    let mut seen = HashSet::new();
    for m in ms {
        if !seen.insert(m.name.to_lowercase()) {
            out.error(
                "NAME_COLLISION",
                format!("{path}.{}", m.name),
                format!("duplicate member '{}'", m.name),
            );
        }
        check_members(&m.members, &format!("{path}.{}", m.name), out);
    }
}

fn flgnet_element(doc: &SimaticDocument, ni: usize) -> Option<&Element> {
    let x = doc.xml();
    let b = x.root.elements().nth(model::block_index(x)?)?;
    let cu = b
        .child("ObjectList")?
        .elements()
        .filter(|e| e.name == "SW.Blocks.CompileUnit")
        .nth(ni)?;
    cu.child("AttributeList")?.child("NetworkSource")?.child("FlgNet")
}

fn norm_type(t: &str) -> String {
    t.trim().trim_matches('"').to_lowercase()
}

/// Elementary types we can compare (anything else, e.g. UDTs, arrays, templates, is skipped).
fn elementary(t: &str) -> bool {
    const T: &[&str] = &[
        "bool",
        "byte",
        "word",
        "dword",
        "lword",
        "sint",
        "int",
        "dint",
        "lint",
        "usint",
        "uint",
        "udint",
        "ulint",
        "real",
        "lreal",
        "time",
        "ltime",
        "char",
        "wchar",
        "date",
        "tod",
        "time_of_day",
        "s5time",
    ];
    T.contains(&norm_type(t).as_str())
}

fn operand_type(a: &Access, types: &HashMap<String, String>) -> Option<String> {
    match &a.operand {
        // Slice access (`#w.%X3`, `SliceAccessModifier="x3"`): the type comes from the slice
        // letter, not from the member (real V21 exports: bit of a DInt on a contact).
        Operand::Symbol { components } if components.last().is_some_and(|c| c.slice.is_some()) => {
            let s = components.last()?.slice.as_deref()?;
            match s.chars().next()?.to_ascii_lowercase() {
                'x' => Some("Bool".into()),
                'b' => Some("Byte".into()),
                'w' => Some("Word".into()),
                'd' => Some("DWord".into()),
                _ => None,
            }
        }
        Operand::Symbol { components }
            if a.scope == "LocalVariable" && components.len() == 1 && components[0].indices.is_empty() =>
        {
            types.get(&components[0].name).cloned()
        }
        Operand::Constant {
            const_type: Some(t), ..
        } if a.scope == "LiteralConstant" => Some(t.clone()),
        _ => None,
    }
}

fn check_wire_types(
    w: &model::Wire,
    boxes: &HashMap<&str, &FlgItem>,
    accesses: &HashMap<&str, &Access>,
    types: &HashMap<String, String>,
    wp: &str,
    out: &mut Out,
) {
    let idents: Vec<&Access> = w
        .ends
        .iter()
        .filter_map(|e| match e {
            WireEnd::IdentCon { uid } => accesses.get(uid.as_str()).copied(),
            _ => None,
        })
        .collect();
    if idents.is_empty() {
        return;
    }
    for e in &w.ends {
        let WireEnd::NameCon { uid, name } = e else {
            continue;
        };
        let Some(b) = boxes.get(uid.as_str()) else {
            continue;
        };
        let want: Option<String> = match b {
            FlgItem::Part(p) => BOOL_PINS
                .iter()
                .any(|(n, pin)| *n == p.name && *pin == name)
                .then(|| "Bool".to_string()),
            FlgItem::Call(c) => c
                .parameters
                .iter()
                .find(|p| p.name == *name)
                .and_then(|p| p.data_type.clone()),
            _ => None,
        };
        let Some(want) = want else { continue };
        for a in &idents {
            let Some(have) = operand_type(a, types) else {
                continue;
            };
            if elementary(&want) && elementary(&have) && norm_type(&want) != norm_type(&have) {
                out.error(
                    "TYPE_MISMATCH",
                    wp.to_string(),
                    format!(
                        "pin {uid}.{name} expects {want}, operand {} is {have}",
                        a.display()
                    ),
                );
            }
        }
    }
}
