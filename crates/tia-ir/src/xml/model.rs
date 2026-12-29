//! Typed, read-only view of a SimaticML block document (the semantic IR).
//!
//! The view is computed from the lossless tree ([`super::tree`]); nothing is lost by building
//! it, and elements it does not understand are listed in [`BlockModel::unknown`] with their
//! path (they stay in the tree and are written back unchanged).

use serde::Serialize;

use super::tree::{Element, XmlDocument};

/// Kind of the block element (`SW.Blocks.FC`, `SW.Types.PlcStruct`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    Fc,
    Fb,
    Ob,
    GlobalDb,
    InstanceDb,
    ArrayDb,
    Udt,
    Other(String),
}

impl BlockKind {
    pub fn from_element(name: &str) -> Self {
        match name {
            "SW.Blocks.FC" => BlockKind::Fc,
            "SW.Blocks.FB" => BlockKind::Fb,
            "SW.Blocks.OB" => BlockKind::Ob,
            "SW.Blocks.GlobalDB" => BlockKind::GlobalDb,
            "SW.Blocks.InstanceDB" => BlockKind::InstanceDb,
            "SW.Blocks.ArrayDB" => BlockKind::ArrayDb,
            "SW.Types.PlcStruct" => BlockKind::Udt,
            other => BlockKind::Other(other.to_string()),
        }
    }

    pub fn is_code_block(&self) -> bool {
        matches!(self, BlockKind::Fc | BlockKind::Fb | BlockKind::Ob)
    }
}

/// A text in one culture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LangText {
    pub culture: String,
    pub text: String,
}

/// A simple named value (`<Name>value</Name>` in an `AttributeList`, or an XML attribute).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NamedValue {
    pub name: String,
    pub value: String,
    /// True if the element had element children (the value is then the raw XML).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub complex: bool,
}

/// Schema namespace found in the document, e.g. kind `FlgNet`, version `v5`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SchemaRef {
    pub kind: String,
    pub version: String,
    pub namespace: String,
}

/// An element the typed view does not model (it is preserved verbatim in the tree).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnknownNode {
    /// `/`-separated element names with element-child index, e.g. `/Document[0]/X[2]`.
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlockModel {
    /// `Engineering/@version` (TIA version that wrote the file, e.g. `V21`).
    pub engineering_version: Option<String>,
    /// Schema namespaces (interface, network sources) with their version.
    pub schemas: Vec<SchemaRef>,
    pub kind: BlockKind,
    pub element: String,
    pub id: Option<String>,
    pub name: Option<String>,
    pub number: Option<String>,
    pub programming_language: Option<String>,
    /// Every `AttributeList` entry of the block except `Interface`, in document order.
    pub attributes: Vec<NamedValue>,
    pub interface: Vec<Section>,
    pub title: Vec<LangText>,
    pub comment: Vec<LangText>,
    pub networks: Vec<Network>,
    pub unknown: Vec<UnknownNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Section {
    pub name: String,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemberAttribute {
    /// Element name, e.g. `BooleanAttribute`.
    pub kind: String,
    pub name: String,
    pub value: String,
    pub system_defined: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartValue {
    pub value: String,
    pub constant_name: Option<String>,
    pub informative: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Subelement {
    pub path: Option<String>,
    pub start_value: Option<StartValue>,
    pub comment: Vec<LangText>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Member {
    pub name: String,
    pub datatype: String,
    pub version: Option<String>,
    pub remanence: Option<String>,
    pub accessibility: Option<String>,
    pub informative: bool,
    /// XML attributes other than the ones above.
    pub other_attrs: Vec<NamedValue>,
    pub attributes: Vec<MemberAttribute>,
    pub comment: Vec<LangText>,
    pub start_value: Option<StartValue>,
    /// Struct members.
    pub members: Vec<Member>,
    /// Informative interface of an FB/system type instance.
    pub sections: Vec<Section>,
    pub subelements: Vec<Subelement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Network {
    /// `ID` of the `SW.Blocks.CompileUnit` (document-local).
    pub id: Option<String>,
    pub language: Option<String>,
    pub title: Vec<LangText>,
    pub comment: Vec<LangText>,
    /// Other `AttributeList` entries of the compile unit.
    pub attributes: Vec<NamedValue>,
    pub body: NetworkBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NetworkBody {
    FlgNet(FlgNet),
    Scl(Scl),
    /// `NetworkSource` without content.
    Empty,
    /// Another source kind (STL, GRAPH, ...), kept verbatim in the tree.
    Other {
        element: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FlgNet {
    pub namespace: Option<String>,
    pub labels: usize,
    pub parts: Vec<FlgItem>,
    pub wires: Vec<Wire>,
}

impl FlgNet {
    pub fn part(&self, uid: &str) -> Option<&FlgItem> {
        self.parts.iter().find(|p| p.uid() == Some(uid))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FlgItem {
    Access(Access),
    Part(Part),
    Call(Call),
    Other { name: String, uid: Option<String> },
}

impl FlgItem {
    pub fn uid(&self) -> Option<&str> {
        match self {
            FlgItem::Access(a) => a.uid.as_deref(),
            FlgItem::Part(p) => Some(&p.uid),
            FlgItem::Call(c) => Some(&c.uid),
            FlgItem::Other { uid, .. } => uid.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Access {
    pub uid: Option<String>,
    pub scope: String,
    pub operand: Operand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Operand {
    Symbol {
        components: Vec<Component>,
    },
    Constant {
        name: Option<String>,
        const_type: Option<String>,
        value: Option<String>,
    },
    Address {
        area: String,
        data_type: Option<String>,
        block_number: Option<String>,
        bit_offset: Option<String>,
    },
    Other {
        element: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Component {
    pub name: String,
    pub access_modifier: Option<String>,
    pub slice: Option<String>,
    /// Array indices (`Access` children).
    pub indices: Vec<Access>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Instance {
    pub scope: String,
    pub uid: Option<String>,
    pub components: Vec<Component>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TemplateValue {
    pub name: String,
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    pub uid: String,
    pub name: String,
    pub version: Option<String>,
    pub disabled_eno: Option<String>,
    pub instance: Option<Instance>,
    pub equation: Option<String>,
    pub template_values: Vec<TemplateValue>,
    pub automatic_typed: Vec<String>,
    pub invisible: Vec<String>,
    pub negated: Vec<String>,
    pub comment: Vec<LangText>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CallParameter {
    pub name: String,
    pub section: Option<String>,
    pub data_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Call {
    pub uid: String,
    pub name: Option<String>,
    pub block_type: String,
    pub instance: Option<Instance>,
    pub parameters: Vec<CallParameter>,
    pub negated: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Wire {
    pub uid: String,
    pub ends: Vec<WireEnd>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireEnd {
    Powerrail,
    Openbranch,
    NameCon { uid: String, name: String },
    IdentCon { uid: String },
    OpenCon { uid: String },
    Other { name: String },
}

/// SCL network body (`StructuredText`). Items are kept as structured tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Scl {
    pub namespace: Option<String>,
    pub items: Vec<SclItem>,
    /// Best-effort source text (see [`Scl::source_text`]).
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SclItem {
    Access(Access),
    Token {
        text: String,
    },
    Blank {
        num: usize,
    },
    NewLine {
        num: usize,
    },
    /// Any other element: name and (unescaped) text content.
    Other {
        name: String,
        text: String,
    },
}

impl Scl {
    /// Best-effort SCL source text (tokens, blanks, new lines, comments, symbol accesses,
    /// calls with parameters). Token shapes are confirmed by real V21 exports; the exact
    /// spelling of rendered comments/calls is a readable approximation, not TIA's printer.
    pub fn source_text(&self) -> String {
        self.source.clone()
    }
}

impl Access {
    /// Short human form: `#a.b[3]` (local), `"Tag".x` (global), constant value, ...
    pub fn display(&self) -> String {
        match &self.operand {
            Operand::Symbol { components } => {
                let mut s = String::new();
                for (i, c) in components.iter().enumerate() {
                    if i > 0 {
                        s.push('.');
                    }
                    if self.scope == "GlobalVariable" && i == 0 {
                        s.push('"');
                        s.push_str(&c.name);
                        s.push('"');
                    } else {
                        s.push_str(&c.name);
                    }
                    if !c.indices.is_empty() {
                        s.push('[');
                        let idx: Vec<String> = c.indices.iter().map(Access::display).collect();
                        s.push_str(&idx.join(","));
                        s.push(']');
                    }
                }
                if self.scope == "LocalVariable" {
                    format!("#{s}")
                } else {
                    s
                }
            }
            Operand::Constant { name, value, .. } => {
                value.clone().or_else(|| name.clone()).unwrap_or_default()
            }
            Operand::Address { area, bit_offset, .. } => {
                format!("{area}@{}", bit_offset.clone().unwrap_or_default())
            }
            Operand::Other { element } => format!("<{element}>"),
        }
    }

    /// First component name of a symbol access.
    pub fn root_symbol(&self) -> Option<&str> {
        match &self.operand {
            Operand::Symbol { components } => components.first().map(|c| c.name.as_str()),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Projection
// ---------------------------------------------------------------------------------------------

struct Ctx {
    unknown: Vec<UnknownNode>,
}

impl Ctx {
    fn unknown(&mut self, parent: &str, idx: usize, e: &Element) {
        self.unknown.push(UnknownNode {
            path: format!("{parent}/{}[{idx}]", e.name),
            name: e.name.clone(),
        });
    }
}

fn sub(path: &str, idx: usize, e: &Element) -> String {
    format!("{path}/{}[{idx}]", e.name)
}

/// Element-child index of the block element (`SW.*`) below `Document`.
pub fn block_index(doc: &XmlDocument) -> Option<usize> {
    doc.root.elements().position(|e| e.name.starts_with("SW."))
}

fn schema_of(ns: &str) -> Option<SchemaRef> {
    let mut parts = ns.trim_end_matches('/').rsplit('/');
    let version = parts.next()?.to_string();
    let kind = parts.next()?.to_string();
    if !version.starts_with('v') {
        return None;
    }
    Some(SchemaRef {
        kind,
        version,
        namespace: ns.to_string(),
    })
}

/// Texts of a `MultilingualText` object (`ObjectList/MultilingualTextItem/AttributeList`).
pub fn multilingual_text(mt: &Element) -> Vec<LangText> {
    let mut out = Vec::new();
    if let Some(ol) = mt.child("ObjectList") {
        for item in ol.elements().filter(|e| e.name == "MultilingualTextItem") {
            if let Some(al) = item.child("AttributeList") {
                out.push(LangText {
                    culture: al.child("Culture").map(Element::text).unwrap_or_default(),
                    text: al.child("Text").map(Element::text).unwrap_or_default(),
                });
            }
        }
    }
    out
}

/// Texts of an interface/part `Comment` (`MultiLanguageText Lang=`).
pub fn comment_texts(c: &Element) -> Vec<LangText> {
    c.elements()
        .filter(|e| e.name == "MultiLanguageText")
        .map(|e| LangText {
            culture: e.attr("Lang").unwrap_or_default(),
            text: e.text(),
        })
        .collect()
}

fn named_value(e: &Element) -> NamedValue {
    let complex = e.elements().next().is_some();
    let value = if complex {
        e.children
            .iter()
            .map(node_xml)
            .collect::<String>()
            .trim()
            .to_string()
    } else {
        e.text()
    };
    NamedValue {
        name: e.name.clone(),
        value,
        complex,
    }
}

fn node_xml(n: &super::tree::Node) -> String {
    match n {
        super::tree::Node::Element(e) => e.to_xml(),
        super::tree::Node::Text(t) => t.clone(),
        _ => String::new(),
    }
}

impl BlockModel {
    /// Builds the typed view. Fails only if the document has no block element.
    pub fn from_document(doc: &XmlDocument) -> Result<BlockModel, String> {
        let mut ctx = Ctx { unknown: Vec::new() };
        let root = &doc.root;
        if root.name != "Document" {
            return Err(format!("root element is '{}', expected 'Document'", root.name));
        }
        let rp = "/Document";
        let mut engineering_version = None;
        let mut block = None;
        for (i, e) in root.elements().enumerate() {
            match e.name.as_str() {
                "Engineering" => engineering_version = e.attr("version"),
                n if n.starts_with("SW.") && block.is_none() => block = Some((i, e)),
                _ => ctx.unknown(rp, i, e),
            }
        }
        let (bi, b) = block.ok_or("no block element (SW.*) below Document")?;
        let bp = sub(rp, bi, b);
        let mut schemas: Vec<SchemaRef> = Vec::new();
        root.walk(&mut |e| {
            if let Some(ns) = e.attr("xmlns")
                && let Some(s) = schema_of(&ns)
                && !schemas.contains(&s)
            {
                schemas.push(s);
            }
        });
        let mut m = BlockModel {
            engineering_version,
            schemas,
            kind: BlockKind::from_element(&b.name),
            element: b.name.clone(),
            id: b.attr("ID"),
            name: None,
            number: None,
            programming_language: None,
            attributes: Vec::new(),
            interface: Vec::new(),
            title: Vec::new(),
            comment: Vec::new(),
            networks: Vec::new(),
            unknown: Vec::new(),
        };
        for (i, e) in b.elements().enumerate() {
            match e.name.as_str() {
                "AttributeList" => {
                    let ap = sub(&bp, i, e);
                    for (j, a) in e.elements().enumerate() {
                        if a.name == "Interface" {
                            m.interface = interface(a, &sub(&ap, j, a), &mut ctx);
                            continue;
                        }
                        let nv = named_value(a);
                        match a.name.as_str() {
                            "Name" => m.name = Some(nv.value.clone()),
                            "Number" => m.number = Some(nv.value.clone()),
                            "ProgrammingLanguage" => m.programming_language = Some(nv.value.clone()),
                            _ => {}
                        }
                        m.attributes.push(nv);
                    }
                }
                "ObjectList" => {
                    let op = sub(&bp, i, e);
                    for (j, o) in e.elements().enumerate() {
                        match (o.name.as_str(), o.attr("CompositionName").as_deref()) {
                            ("MultilingualText", Some("Title")) => m.title = multilingual_text(o),
                            ("MultilingualText", Some("Comment")) => m.comment = multilingual_text(o),
                            ("SW.Blocks.CompileUnit", _) => {
                                m.networks.push(network(o, &sub(&op, j, o), &mut ctx))
                            }
                            _ => ctx.unknown(&op, j, o),
                        }
                    }
                }
                _ => ctx.unknown(&bp, i, e),
            }
        }
        m.unknown = ctx.unknown;
        Ok(m)
    }
}

fn interface(e: &Element, path: &str, ctx: &mut Ctx) -> Vec<Section> {
    let mut out = Vec::new();
    for (i, s) in e.elements().enumerate() {
        if s.name == "Sections" {
            out.extend(sections(s, &sub(path, i, s), ctx));
        } else {
            ctx.unknown(path, i, s);
        }
    }
    out
}

fn sections(e: &Element, path: &str, ctx: &mut Ctx) -> Vec<Section> {
    let mut out = Vec::new();
    for (i, s) in e.elements().enumerate() {
        match s.name.as_str() {
            "Section" => {
                let sp = sub(path, i, s);
                let mut members = Vec::new();
                for (j, me) in s.elements().enumerate() {
                    match me.name.as_str() {
                        "Member" => members.push(member(me, &sub(&sp, j, me), ctx)),
                        _ => ctx.unknown(&sp, j, me),
                    }
                }
                out.push(Section {
                    name: s.attr("Name").unwrap_or_default(),
                    members,
                });
            }
            "AttributeList" => {}
            _ => ctx.unknown(path, i, s),
        }
    }
    out
}

fn start_value(e: &Element) -> StartValue {
    StartValue {
        value: e.text(),
        constant_name: e.attr("ConstantName"),
        informative: e.attr("Informative").as_deref() == Some("true"),
    }
}

/// Builds the typed member view of a `Member` element.
pub fn member(e: &Element, path: &str, ctx_opt: &mut impl MemberCtx) -> Member {
    let mut m = Member {
        name: e.attr("Name").unwrap_or_default(),
        datatype: e.attr("Datatype").unwrap_or_default(),
        version: e.attr("Version"),
        remanence: e.attr("Remanence"),
        accessibility: e.attr("Accessibility"),
        informative: e.attr("Informative").as_deref() == Some("true"),
        other_attrs: e
            .attrs
            .iter()
            .filter(|a| {
                !matches!(
                    a.name.as_str(),
                    "Name" | "Datatype" | "Version" | "Remanence" | "Accessibility" | "Informative"
                )
            })
            .map(|a| NamedValue {
                name: a.name.clone(),
                value: a.value(),
                complex: false,
            })
            .collect(),
        attributes: Vec::new(),
        comment: Vec::new(),
        start_value: None,
        members: Vec::new(),
        sections: Vec::new(),
        subelements: Vec::new(),
    };
    for (i, c) in e.elements().enumerate() {
        match c.name.as_str() {
            "AttributeList" => {
                for a in c.elements() {
                    m.attributes.push(MemberAttribute {
                        kind: a.name.clone(),
                        name: a.attr("Name").unwrap_or_default(),
                        value: a.text(),
                        system_defined: a.attr("SystemDefined").as_deref() == Some("true"),
                    });
                }
            }
            "Member" => m.members.push(member(c, &sub(path, i, c), ctx_opt)),
            "Sections" => m.sections = ctx_opt.sections(c, &sub(path, i, c)),
            "StartValue" => m.start_value = Some(start_value(c)),
            "Comment" => m.comment = comment_texts(c),
            "Subelement" => m.subelements.push(Subelement {
                path: c.attr("Path"),
                start_value: c.child("StartValue").map(start_value),
                comment: c.child("Comment").map(comment_texts).unwrap_or_default(),
            }),
            "AssignedProDiagFB" => {}
            _ => ctx_opt.unknown(path, i, c),
        }
    }
    m
}

/// Hook so that [`member`] can be used with and without unknown-node collection.
pub trait MemberCtx {
    fn unknown(&mut self, parent: &str, idx: usize, e: &Element);
    fn sections(&mut self, e: &Element, path: &str) -> Vec<Section>;
}

impl MemberCtx for Ctx {
    fn unknown(&mut self, parent: &str, idx: usize, e: &Element) {
        Ctx::unknown(self, parent, idx, e);
    }
    fn sections(&mut self, e: &Element, path: &str) -> Vec<Section> {
        sections(e, path, self)
    }
}

/// A [`MemberCtx`] that ignores unknown nodes.
pub struct NoCtx;

impl MemberCtx for NoCtx {
    fn unknown(&mut self, _: &str, _: usize, _: &Element) {}
    fn sections(&mut self, e: &Element, path: &str) -> Vec<Section> {
        let mut c = Ctx { unknown: Vec::new() };
        sections(e, path, &mut c)
    }
}

/// Builds the typed member view without collecting unknown nodes.
pub fn member_view(e: &Element) -> Member {
    member(e, "", &mut NoCtx)
}

fn network(cu: &Element, path: &str, ctx: &mut Ctx) -> Network {
    let mut n = Network {
        id: cu.attr("ID"),
        language: None,
        title: Vec::new(),
        comment: Vec::new(),
        attributes: Vec::new(),
        body: NetworkBody::Empty,
    };
    for (i, e) in cu.elements().enumerate() {
        let ep = sub(path, i, e);
        match e.name.as_str() {
            "AttributeList" => {
                for (j, a) in e.elements().enumerate() {
                    match a.name.as_str() {
                        "NetworkSource" => n.body = network_source(a, &sub(&ep, j, a), ctx),
                        "ProgrammingLanguage" => n.language = Some(a.text()),
                        _ => n.attributes.push(named_value(a)),
                    }
                }
            }
            "ObjectList" => {
                for (j, o) in e.elements().enumerate() {
                    match (o.name.as_str(), o.attr("CompositionName").as_deref()) {
                        ("MultilingualText", Some("Title")) => n.title = multilingual_text(o),
                        ("MultilingualText", Some("Comment")) => n.comment = multilingual_text(o),
                        _ => ctx.unknown(&ep, j, o),
                    }
                }
            }
            _ => ctx.unknown(path, i, e),
        }
    }
    n
}

fn network_source(ns: &Element, path: &str, ctx: &mut Ctx) -> NetworkBody {
    let Some(e) = ns.elements().next() else {
        return NetworkBody::Empty;
    };
    let ep = sub(path, 0, e);
    match e.name.as_str() {
        "FlgNet" => NetworkBody::FlgNet(flgnet(e, &ep, ctx)),
        "StructuredText" => NetworkBody::Scl(scl(e, &ep, ctx)),
        other => NetworkBody::Other {
            element: other.to_string(),
        },
    }
}

/// Builds the typed view of a `FlgNet` element.
pub fn flgnet_view(e: &Element) -> FlgNet {
    flgnet(e, "", &mut Ctx { unknown: Vec::new() })
}

fn flgnet(e: &Element, path: &str, ctx: &mut Ctx) -> FlgNet {
    let mut f = FlgNet {
        namespace: e.attr("xmlns"),
        labels: 0,
        parts: Vec::new(),
        wires: Vec::new(),
    };
    for (i, c) in e.elements().enumerate() {
        let cp = sub(path, i, c);
        match c.name.as_str() {
            "Labels" => f.labels = c.element_count(),
            "Parts" => {
                for (j, p) in c.elements().enumerate() {
                    f.parts.push(match p.name.as_str() {
                        "Access" => FlgItem::Access(access(p)),
                        "Part" => FlgItem::Part(part(p, &sub(&cp, j, p), ctx)),
                        "Call" => FlgItem::Call(call(p)),
                        _ => {
                            ctx.unknown(&cp, j, p);
                            FlgItem::Other {
                                name: p.name.clone(),
                                uid: p.attr("UId"),
                            }
                        }
                    });
                }
            }
            "Wires" => {
                for (j, w) in c.elements().enumerate() {
                    if w.name != "Wire" {
                        ctx.unknown(&cp, j, w);
                        continue;
                    }
                    let ends = w
                        .elements()
                        .map(|x| match x.name.as_str() {
                            "Powerrail" => WireEnd::Powerrail,
                            "Openbranch" => WireEnd::Openbranch,
                            "NameCon" => WireEnd::NameCon {
                                uid: x.attr("UId").unwrap_or_default(),
                                name: x.attr("Name").unwrap_or_default(),
                            },
                            "IdentCon" => WireEnd::IdentCon {
                                uid: x.attr("UId").unwrap_or_default(),
                            },
                            "OpenCon" => WireEnd::OpenCon {
                                uid: x.attr("UId").unwrap_or_default(),
                            },
                            other => WireEnd::Other {
                                name: other.to_string(),
                            },
                        })
                        .collect();
                    f.wires.push(Wire {
                        uid: w.attr("UId").unwrap_or_default(),
                        ends,
                    });
                }
            }
            _ => ctx.unknown(path, i, c),
        }
    }
    f
}

/// Builds the typed view of an `Access` element.
pub fn access(e: &Element) -> Access {
    let operand = match e.elements().next() {
        Some(s) if s.name == "Symbol" => Operand::Symbol {
            components: s
                .elements()
                .filter(|c| c.name == "Component")
                .map(component)
                .collect(),
        },
        Some(c) if c.name == "Constant" => Operand::Constant {
            name: c.attr("Name"),
            const_type: c.child("ConstantType").map(Element::text),
            value: c.child("ConstantValue").map(Element::text),
        },
        Some(a) if a.name == "Address" => Operand::Address {
            area: a.attr("Area").unwrap_or_default(),
            data_type: a.attr("Type"),
            block_number: a.attr("BlockNumber"),
            bit_offset: a.attr("BitOffset"),
        },
        Some(o) => Operand::Other {
            element: o.name.clone(),
        },
        None => Operand::Other {
            element: String::new(),
        },
    };
    Access {
        uid: e.attr("UId"),
        scope: e.attr("Scope").unwrap_or_default(),
        operand,
    }
}

fn component(e: &Element) -> Component {
    Component {
        name: e.attr("Name").unwrap_or_default(),
        access_modifier: e.attr("AccessModifier"),
        slice: e.attr("SliceAccessModifier"),
        indices: e.elements().filter(|c| c.name == "Access").map(access).collect(),
    }
}

fn instance(e: &Element) -> Instance {
    Instance {
        scope: e.attr("Scope").unwrap_or_default(),
        uid: e.attr("UId"),
        components: e
            .elements()
            .filter(|c| c.name == "Component")
            .map(component)
            .collect(),
    }
}

/// Builds the typed view of a `Part` element.
pub fn part_view(e: &Element) -> Part {
    part(e, "", &mut Ctx { unknown: Vec::new() })
}

fn part(e: &Element, path: &str, ctx: &mut Ctx) -> Part {
    let mut p = Part {
        uid: e.attr("UId").unwrap_or_default(),
        name: e.attr("Name").unwrap_or_default(),
        version: e.attr("Version"),
        disabled_eno: e.attr("DisabledENO"),
        instance: None,
        equation: None,
        template_values: Vec::new(),
        automatic_typed: Vec::new(),
        invisible: Vec::new(),
        negated: Vec::new(),
        comment: Vec::new(),
    };
    for (i, c) in e.elements().enumerate() {
        match c.name.as_str() {
            "Instance" => p.instance = Some(instance(c)),
            "Equation" => p.equation = Some(c.text()),
            "TemplateValue" => p.template_values.push(TemplateValue {
                name: c.attr("Name").unwrap_or_default(),
                kind: c.attr("Type").unwrap_or_default(),
                value: c.text(),
            }),
            "AutomaticTyped" => p.automatic_typed.push(c.attr("Name").unwrap_or_default()),
            "Invisible" => p.invisible.push(c.attr("Name").unwrap_or_default()),
            "Negated" => p.negated.push(c.attr("Name").unwrap_or_default()),
            "Comment" => p.comment = comment_texts(c),
            _ => ctx.unknown(path, i, c),
        }
    }
    p
}

/// Builds the typed view of a `Call` element.
pub fn call(e: &Element) -> Call {
    let ci = e.child("CallInfo");
    Call {
        uid: e.attr("UId").unwrap_or_default(),
        name: ci.and_then(|c| c.attr("Name")),
        block_type: ci.and_then(|c| c.attr("BlockType")).unwrap_or_default(),
        instance: ci.and_then(|c| c.child("Instance")).map(instance),
        parameters: ci
            .map(|c| {
                c.elements()
                    .filter(|p| p.name == "Parameter")
                    .map(|p| CallParameter {
                        name: p.attr("Name").unwrap_or_default(),
                        section: p.attr("Section"),
                        data_type: p.attr("Type"),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        negated: e
            .elements()
            .filter(|c| c.name == "Negated")
            .map(|c| c.attr("Name").unwrap_or_default())
            .collect(),
    }
}

fn scl(e: &Element, _path: &str, _ctx: &mut Ctx) -> Scl {
    let num = |c: &Element| c.attr("Num").and_then(|n| n.parse().ok()).unwrap_or(1);
    let mut source = String::new();
    render_scl(e, &mut source);
    Scl {
        namespace: e.attr("xmlns"),
        items: e
            .elements()
            .map(|c| match c.name.as_str() {
                "Access" => SclItem::Access(access(c)),
                "Token" => SclItem::Token {
                    text: c.attr("Text").unwrap_or_default(),
                },
                "Blank" => SclItem::Blank { num: num(c) },
                "NewLine" => SclItem::NewLine { num: num(c) },
                other => {
                    let mut text = String::new();
                    render_scl(c, &mut text);
                    SclItem::Other {
                        name: other.to_string(),
                        text,
                    }
                }
            })
            .collect(),
        source,
    }
}

/// Renders the children of an SCL element as source text. Shapes confirmed by real V21
/// exports: `Token/@Text`, `Blank/@Num`, `NewLine/@Num`, `LineComment` with a `Text` child,
/// `Access Scope="Call"` with `Instruction`/`CallInfo` holding nested tokens and `Parameter`s.
fn render_scl(e: &Element, out: &mut String) {
    let num = |c: &Element| c.attr("Num").and_then(|n| n.parse().ok()).unwrap_or(1usize);
    for c in e.elements() {
        match c.name.as_str() {
            "Token" => out.push_str(&c.attr("Text").unwrap_or_default()),
            "Blank" => out.push_str(&" ".repeat(num(c))),
            "NewLine" => out.push_str(&"\n".repeat(num(c))),
            "Text" => out.push_str(&c.text()),
            "LineComment" => {
                out.push_str("//");
                render_scl(c, out);
            }
            "Comment" => {
                out.push_str("(*");
                render_scl(c, out);
                out.push_str("*)");
            }
            "Parameter" => {
                out.push_str(&c.attr("Name").unwrap_or_default());
                render_scl(c, out);
            }
            "CallInfo" => {
                if let Some(n) = c.attr("Name") {
                    out.push('"');
                    out.push_str(&n);
                    out.push('"');
                }
                render_scl(c, out);
            }
            "Instruction" => {
                out.push_str(&c.attr("Name").unwrap_or_default());
                render_scl(c, out);
            }
            "Access" => match c.attr("Scope").as_deref() {
                Some("Call" | "CallWithType" | "Instruction" | "Expression") => render_scl(c, out),
                _ => out.push_str(&access(c).display()),
            },
            _ => render_scl(c, out),
        }
    }
}
