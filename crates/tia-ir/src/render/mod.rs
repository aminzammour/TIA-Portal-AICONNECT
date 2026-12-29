//! Readable text of a SimaticML block document, rendered by tia-mcp (ADR-0025).
//!
//! * LAD networks → SIMATIC SD rungs (the same [`crate::sd`] model TIA's own SD export parses into,
//!   printed by the same printer), so a block TIA refuses to export as SD reads like one it exports.
//!   Equivalence with TIA's SD export is tested on real golden pairs (`tests/render_equivalence.rs`).
//! * STL networks → STL text with international mnemonics (TIA has no SD for STL).
//! * SCL networks → the SCL text of the token stream.
//! * FBD networks → tia-mcp's explicit box list (one line per box, every pin written out): FBD SD is
//!   not rendered because no real FBD SD export is in the corpus to check it against.
//! * Anything not understood is written as `/* unsupported: <what> */` and counted, never dropped.
//!
//! Block and network titles / comments are resolved from the `MultilingualText` items (all cultures).

mod access;
mod compare;
mod flg;
mod rung_order;
mod scl;
mod stl;

use std::collections::BTreeMap;

use roxmltree::{Document, Node};

pub use compare::{
    CompareDiff, CompareOptions, CompareResult, LiteralFn, MAX_SOURCE_LINES, NameFn, NameMap, compare_blocks,
    compare_blocks_with, compare_texts,
};
pub use flg::CallRef;

use crate::sd::{BlockKind, Member, Network, NetworkBody, Pragma, SdBlock, SdDocument, VarSection};
use access::{Unsupported, child, child_text, children, elements, quote_if_needed};

/// Texts by culture (`en-US` → text); empty texts are left out.
pub type Texts = BTreeMap<String, String>;

/// Provenance written in every rendered result.
pub const RENDERED_BY: &str = "tia-mcp from SimaticML";

/// Format of a rendered network body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetFormat {
    /// SIMATIC SD rungs (LAD).
    SimaticSd,
    /// SCL text.
    Scl,
    /// STL text (international mnemonics).
    Stl,
    /// tia-mcp's explicit box list (FBD).
    Boxes,
    /// Network source not rendered (e.g. GRAPH): reported as unsupported.
    Unsupported,
}

impl NetFormat {
    /// Stable string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SimaticSd => "simatic_sd",
            Self::Scl => "scl",
            Self::Stl => "stl",
            Self::Boxes => "fbd_boxes",
            Self::Unsupported => "unsupported",
        }
    }
}

/// One network.
#[derive(Debug, Clone)]
pub struct RenderedNetwork {
    /// 1-based, in block order (as TIA numbers networks).
    pub number: usize,
    /// `ProgrammingLanguage` of the compile unit (`LAD`, `STL`, `SCL`, `FBD`, ...).
    pub language: String,
    pub title: Texts,
    pub comment: Texts,
    pub format: NetFormat,
    /// Network text: `{ S7_Language := ... }` + `NETWORK` ... `END_NETWORK`.
    pub text: String,
    /// The network has no logic in the source (an empty network in TIA).
    pub empty: bool,
    /// Constructs written as `/* unsupported: ... */`.
    pub unsupported: Vec<String>,
    /// Instructions written with their SimaticML name (SD spelling not verified on a real export).
    pub unverified_instructions: Vec<String>,
    /// Block calls and instructions with an instance.
    pub calls: Vec<CallRef>,
}

/// A rendered block.
#[derive(Debug, Clone)]
pub struct RenderedBlock {
    pub name: String,
    /// SimaticML kind: `OB`, `FB`, `FC`, `GlobalDB`, `InstanceDB`, `ArrayDB`.
    pub kind: String,
    pub number: Option<u32>,
    pub language: String,
    pub title: Texts,
    pub comment: Texts,
    /// FB an instance DB belongs to (`InstanceOfName`).
    pub instance_of: Option<String>,
    /// Header text: block pragma, block line, interface.
    pub header: String,
    pub networks: Vec<RenderedNetwork>,
    /// The SD document (LAD networks as rungs, SCL networks raw; STL / FBD networks as raw text in
    /// their own format): what the equivalence tests compare with TIA's export.
    pub sd: SdDocument,
}

impl RenderedBlock {
    /// Whole text: header, every network (preceded by `// Network n [LANG]: title`), block end.
    pub fn text(&self) -> String {
        let mut out = self.header.clone();
        for n in &self.networks {
            out.push('\n');
            out.push_str(&n.text);
        }
        out.push_str(&format!("END_{}\n", self.sd.block.kind.keyword()));
        out
    }

    /// Total of `/* unsupported */` markers.
    pub fn unsupported_total(&self) -> usize {
        self.networks.iter().map(|n| n.unsupported.len()).sum()
    }
}

fn texts(list: Option<Node<'_, '_>>, comp: &str) -> Texts {
    let mut out = Texts::new();
    let Some(list) = list else { return out };
    for mt in children(list, "MultilingualText").filter(|m| m.attribute("CompositionName") == Some(comp)) {
        for item in mt
            .descendants()
            .filter(|d| d.is_element() && d.tag_name().name() == "AttributeList")
        {
            let culture = child_text(item, "Culture");
            let text = child_text(item, "Text");
            if let (Some(c), Some(t)) = (culture, text)
                && !t.is_empty()
            {
                out.insert(c, t);
            }
        }
    }
    out
}

/// Preferred text: `en-US`, else the first culture.
pub fn pick(t: &Texts) -> Option<&str> {
    t.get("en-US").or_else(|| t.values().next()).map(String::as_str)
}

const SECTIONS: &[(&str, &str)] = &[
    ("Input", "VAR_INPUT"),
    ("Output", "VAR_OUTPUT"),
    ("InOut", "VAR_IN_OUT"),
    ("Static", "VAR"),
    ("Temp", "VAR_TEMP"),
    ("Constant", "VAR CONSTANT"),
];

/// SD spelling of a SimaticML data type: a user type `"Name"` is written `_.Name` (real V21 export
/// of golden 53: `"T_LADSUB_53"` → `_.T_LADSUB_53`); names that need quotes keep them (`_."A b"`).
fn sd_type(t: &str) -> String {
    let mut out = String::with_capacity(t.len() + 4);
    let mut rest = t;
    while let Some(start) = rest.find('"') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('"') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        out.push_str("_.");
        out.push_str(&quote_if_needed(name));
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn members(parent: Node<'_, '_>) -> Vec<Member> {
    let mut out = Vec::new();
    for m in children(parent, "Member") {
        if m.attribute("Informative") == Some("true") {
            continue;
        }
        let name = quote_if_needed(m.attribute("Name").unwrap_or_default());
        let ty = sd_type(m.attribute("Datatype").unwrap_or_default());
        let mut mem = Member::new(&name, &ty);
        mem.init = child_text(m, "StartValue");
        let nested: Vec<Member> = members(m);
        if !nested.is_empty() && ty.eq_ignore_ascii_case("Struct") {
            mem.children = Some(nested);
        }
        out.push(mem);
    }
    out
}

/// Interface sections and the names declared per section (for instance kinds).
fn interface(attrs: Node<'_, '_>) -> (Vec<VarSection>, Option<String>, BTreeMap<String, String>) {
    let mut sections = Vec::new();
    let mut ret = None;
    let mut where_declared = BTreeMap::new();
    let Some(secs) = child(attrs, "Interface").and_then(|i| child(i, "Sections")) else {
        return (sections, ret, where_declared);
    };
    for s in children(secs, "Section") {
        let sname = s.attribute("Name").unwrap_or_default();
        for m in children(s, "Member") {
            where_declared.insert(
                m.attribute("Name").unwrap_or_default().to_string(),
                sname.to_string(),
            );
        }
        if sname == "Return" {
            ret = children(s, "Member")
                .next()
                .and_then(|m| m.attribute("Datatype"))
                .map(str::to_string);
            continue;
        }
        let Some((_, kw)) = SECTIONS.iter().find(|(n, _)| *n == sname) else {
            continue;
        };
        let ms = members(s);
        if ms.is_empty() {
            continue;
        }
        sections.push(VarSection::Vars {
            keyword: (*kw).to_string(),
            members: ms,
            blank_before: 0,
            verbatim: None,
        });
    }
    (sections, ret, where_declared)
}

fn indent(text: &str, n: usize) -> String {
    let pad = " ".repeat(n);
    text.lines()
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                format!("{pad}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + if text.is_empty() { "" } else { "\n" }
}

fn network_text(number: usize, lang: &str, title: &Texts, comment: &Texts, n: &Network) -> String {
    let mut out = format!("    // Network {number} [{lang}]");
    if let Some(t) = pick(title) {
        out.push_str(&format!(": {}", t.replace('\n', " ")));
    }
    out.push('\n');
    if let Some(c) = pick(comment) {
        for l in c.lines() {
            out.push_str(&format!("    // {l}\n"));
        }
    }
    let mut body = String::new();
    crate::sd::print_network(&mut body, n);
    out.push_str(&body);
    out
}

fn kind_of(tag: &str) -> Option<(String, BlockKind)> {
    let k = tag.strip_prefix("SW.Blocks.")?;
    let bk = match k {
        "OB" => BlockKind::OrganizationBlock,
        "FB" => BlockKind::FunctionBlock,
        "FC" => BlockKind::Function,
        "GlobalDB" | "InstanceDB" | "ArrayDB" => BlockKind::DataBlock,
        _ => return None,
    };
    Some((k.to_string(), bk))
}

/// Renders a SimaticML block document (`Document/SW.Blocks.*`).
pub fn render_block(xml: &str) -> Result<RenderedBlock, String> {
    let doc = Document::parse(xml).map_err(|e| format!("XML: {e}"))?;
    let root = doc.root_element();
    let (top, (kind, bk)) = elements(root)
        .find_map(|c| kind_of(c.tag_name().name()).map(|k| (c, k)))
        .ok_or("no SW.Blocks.* element under Document (not a block export)")?;
    let attrs = child(top, "AttributeList").ok_or("block without AttributeList")?;
    let name = child_text(attrs, "Name").ok_or("block without AttributeList/Name")?;
    let language = child_text(attrs, "ProgrammingLanguage").unwrap_or_else(|| "DB".into());
    let objects = child(top, "ObjectList");
    let (sections, ret, declared) = interface(attrs);
    let mut block = SdBlock::new(bk.clone(), &name);
    if bk == BlockKind::Function {
        block.return_type = Some(ret.unwrap_or_else(|| "Void".into()));
    }
    block.sections = sections;
    let mut hp = Pragma::new();
    if let Some(ml) = child_text(attrs, "MemoryLayout") {
        hp.set("S7_Optimized", if ml == "Optimized" { "TRUE" } else { "FALSE" });
    }
    if bk != BlockKind::DataBlock {
        hp.set("S7_PreferredLanguage", &language);
    }
    if let Some(v) = child_text(attrs, "HeaderVersion") {
        hp.set("S7_Version", &v);
    }
    hp.multiline = true;
    let mut sd = SdDocument::new(block);
    sd.header_pragmas = (!hp.entries.is_empty()).then_some(hp);
    let instance_of = child_text(attrs, "InstanceOfName").filter(|s| !s.is_empty());

    let mut networks = Vec::new();
    for (i, cu) in objects
        .into_iter()
        .flat_map(|o| children(o, "SW.Blocks.CompileUnit"))
        .enumerate()
    {
        let number = i + 1;
        let cu_attrs = child(cu, "AttributeList");
        let lang = cu_attrs
            .and_then(|a| child_text(a, "ProgrammingLanguage"))
            .unwrap_or_else(|| language.clone());
        let src = cu_attrs.and_then(|a| child(a, "NetworkSource"));
        let body_node = src.and_then(|s| elements(s).next());
        let cu_objects = child(cu, "ObjectList");
        let title = texts(cu_objects, "Title");
        let comment = texts(cu_objects, "Comment");
        let mut u = Unsupported::default();
        let mut unverified = Vec::new();
        let mut calls = Vec::new();
        let (format, body, empty) = match body_node.map(|b| (b, b.tag_name().name())) {
            None => (
                if lang == "LAD" {
                    NetFormat::SimaticSd
                } else {
                    NetFormat::Scl
                },
                if lang == "LAD" {
                    NetworkBody::Lad(vec![crate::sd::Rung {
                        start: crate::sd::WireRef::Powerrail,
                        elements: Vec::new(),
                        end: None,
                    }])
                } else {
                    NetworkBody::Raw(String::new())
                },
                true,
            ),
            Some((b, "FlgNet")) if lang.ends_with("LAD") => {
                let r = flg::render_lad(b, &mut u);
                let empty = r.rungs.iter().all(|x| x.elements.is_empty()) && r.rungs.len() <= 1;
                unverified = r.unverified;
                calls = r.calls;
                (NetFormat::SimaticSd, NetworkBody::Lad(r.rungs), empty)
            }
            Some((b, "FlgNet")) => {
                let (t, c) = flg::render_boxes(b, &mut u);
                calls = c;
                let empty = t.trim().is_empty();
                (NetFormat::Boxes, NetworkBody::Raw(indent(&t, 8)), empty)
            }
            Some((b, "StatementList")) => {
                let r = stl::render(b, &mut u);
                calls = r
                    .calls
                    .into_iter()
                    .map(|(callee, block_type, instance, instance_kind)| CallRef {
                        callee,
                        block_type,
                        instance,
                        instance_kind,
                    })
                    .collect();
                let empty = r.text.trim().is_empty();
                (NetFormat::Stl, NetworkBody::Raw(indent(&r.text, 8)), empty)
            }
            Some((b, "StructuredText")) => {
                let (t, c) = scl::render(b, &mut u);
                calls = c
                    .into_iter()
                    .map(|(callee, block_type, instance)| CallRef {
                        callee,
                        block_type,
                        instance_kind: instance.as_ref().map(|i| {
                            if i.starts_with('#') {
                                "multi_or_parameter"
                            } else {
                                "single"
                            }
                            .to_string()
                        }),
                        instance,
                    })
                    .collect();
                let empty = t.trim().is_empty();
                (NetFormat::Scl, NetworkBody::Raw(indent(&t, 8)), empty)
            }
            Some((_, other)) => {
                let m = u.mark(format!("network source {other}"));
                (NetFormat::Unsupported, NetworkBody::Raw(indent(&m, 8)), false)
            }
        };
        // Multi-instance (static of this FB) vs parameter instance (InOut / Input of this block).
        for c in &mut calls {
            if let Some(i) = &c.instance
                && let Some(rest) = i.strip_prefix('#')
            {
                let first = rest.split(['.', '[']).next().unwrap_or("").trim_matches('"');
                c.instance_kind = Some(
                    match declared.get(first).map(String::as_str) {
                        Some("Static") => "multi",
                        Some("InOut") | Some("Input") | Some("Output") => "parameter",
                        Some("Temp") => "temp",
                        _ => "local",
                    }
                    .to_string(),
                );
            }
        }
        let net = Network {
            pragmas: Some(Pragma::new().with("S7_Language", &lang)),
            body,
            blank_before: usize::from(number == 1 && !sd.block.sections.is_empty()),
            verbatim: None,
        };
        let text = network_text(number, &lang, &title, &comment, &net);
        sd.block.networks.push(net);
        networks.push(RenderedNetwork {
            number,
            language: lang,
            title,
            comment,
            format,
            text,
            empty,
            unsupported: u.items,
            unverified_instructions: unverified,
            calls,
        });
    }
    let mut header = String::new();
    {
        let mut h = sd.clone();
        h.block.networks.clear();
        h.newline = crate::sd::Newline::Lf;
        h.bom = false;
        let full = h.print_canonical();
        // Everything before the block end keyword.
        let end = format!("END_{}", h.block.kind.keyword());
        if let Some(pos) = full.rfind(&end) {
            header.push_str(&full[..pos]);
        }
    }
    if let Some(fb) = &instance_of {
        header.push_str(&format!("    // instance of \"{fb}\"\n"));
    }
    Ok(RenderedBlock {
        name,
        kind,
        number: child_text(attrs, "Number").and_then(|n| n.parse().ok()),
        language,
        title: texts(objects, "Title"),
        comment: texts(objects, "Comment"),
        instance_of,
        header,
        networks,
        sd,
    })
}
