//! The edit engine: [`SimaticDocument::apply`] runs one [`EditOp`] on a copy of the tree,
//! validates the result (no new validation errors), then commits. A failed op leaves the
//! document untouched; an op whose effect is already present changes nothing and returns an
//! empty diff (idempotence).

use std::collections::{BTreeSet, HashSet};

use serde::Serialize;

use super::model::{self, BlockModel};
use super::spec::*;
use super::tree::{Element, XmlDocument, parse_fragment};
use super::validate::{self, Issue, Severity};

/// Default namespace of LAD/FBD networks (as written by TIA V21, see `tests/golden/lad`).
pub const FLGNET_NS_V5: &str = "http://www.siemens.com/automation/Openness/SW/NetworkSource/FlgNet/v5";

/// A parsed SimaticML block document: lossless tree plus typed operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimaticDocument {
    xml: XmlDocument,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IrError {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for IrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for IrError {}

/// Why an edit was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EditError {
    pub code: &'static str,
    pub message: String,
    /// Validation errors the edit would have introduced (code `VALIDATION`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<Issue>,
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        for i in &self.issues {
            write!(f, "; {i}")?;
        }
        Ok(())
    }
}

impl std::error::Error for EditError {}

fn err(code: &'static str, message: impl Into<String>) -> EditError {
    EditError {
        code,
        message: message.into(),
        issues: Vec::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
    Moved,
}

/// One entry of an edit diff. `path` is logical (`networks[1].parts[uid=25]`,
/// `interface.Static.T1`, `attributes.HeaderAuthor`); `before`/`after` are XML snippets or
/// values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub kind: ChangeKind,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// Result of an applied edit. Empty `changes` = nothing to do (already in the desired state).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct EditOutcome {
    pub changes: Vec<Change>,
    /// UIds (or compile-unit IDs) created or matched by the op.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub created: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl EditOutcome {
    fn one(kind: ChangeKind, path: impl Into<String>, before: Option<String>, after: Option<String>) -> Self {
        EditOutcome {
            changes: vec![Change {
                kind,
                path: path.into(),
                before,
                after,
            }],
            ..Default::default()
        }
    }
    fn push(
        &mut self,
        kind: ChangeKind,
        path: impl Into<String>,
        before: Option<String>,
        after: Option<String>,
    ) {
        self.changes.push(Change {
            kind,
            path: path.into(),
            before,
            after,
        });
    }
}

fn canon(e: &Element) -> String {
    e.to_canonical()
}

fn uid_of(e: &Element) -> u64 {
    e.attr("UId").and_then(|u| u.parse().ok()).unwrap_or(0)
}

fn max_uid(e: &Element) -> u64 {
    let mut m = 0;
    e.walk(&mut |x| m = m.max(uid_of(x)));
    m
}

fn strip_uids(e: &Element) -> Element {
    let mut c = e.clone();
    c.walk_mut(&mut |x| {
        x.remove_attr("UId");
    });
    c
}

fn strip_ids(e: &Element) -> Element {
    let mut c = e.clone();
    c.walk_mut(&mut |x| {
        x.remove_attr("ID");
    });
    c
}

const REMANENCE: [&str; 3] = ["SetInIDB", "NonRetain", "Retain"];
const ACCESSIBILITY: [&str; 4] = ["Public", "Internal", "Protected", "Private"];

impl SimaticDocument {
    /// Parses a SimaticML block document (root `Document` with one `SW.*` element).
    pub fn parse(s: &str) -> Result<Self, IrError> {
        let xml = XmlDocument::parse(s).map_err(|e| IrError {
            code: "XML_MALFORMED",
            message: e.to_string(),
        })?;
        Self::from_xml(xml)
    }

    pub fn from_xml(xml: XmlDocument) -> Result<Self, IrError> {
        if xml.root.name != "Document" {
            return Err(IrError {
                code: "NOT_SIMATICML",
                message: format!("root element '{}' is not 'Document'", xml.root.name),
            });
        }
        if model::block_index(&xml).is_none() {
            return Err(IrError {
                code: "NOT_A_BLOCK",
                message: "no SW.* element below Document".into(),
            });
        }
        Ok(SimaticDocument { xml })
    }

    /// Byte-exact writer (unchanged parts are reproduced exactly).
    pub fn write(&self) -> String {
        self.xml.write()
    }

    /// Writer in TIA's canonical export layout.
    pub fn write_canonical(&self) -> String {
        self.xml.write_canonical()
    }

    pub fn xml(&self) -> &XmlDocument {
        &self.xml
    }

    /// The typed (semantic) IR.
    pub fn model(&self) -> BlockModel {
        BlockModel::from_document(&self.xml).expect("checked at parse")
    }

    /// `Engineering/@version` (e.g. `V21`).
    pub fn tia_version(&self) -> Option<String> {
        self.xml.root.child("Engineering").and_then(|e| e.attr("version"))
    }

    pub fn validate(&self) -> Vec<Issue> {
        validate::validate(self)
    }

    /// Applies a sequence of ops atomically: all or nothing. On failure returns the index
    /// of the failing op.
    pub fn apply_all(&mut self, ops: &[EditOp]) -> Result<Vec<EditOutcome>, (usize, EditError)> {
        let mut work = self.clone();
        let mut out = Vec::new();
        for (i, op) in ops.iter().enumerate() {
            out.push(work.apply(op).map_err(|e| (i, e))?);
        }
        *self = work;
        Ok(out)
    }

    /// Applies one op (validated, idempotent; the document is unchanged on error).
    pub fn apply(&mut self, op: &EditOp) -> Result<EditOutcome, EditError> {
        let mut work = self.clone();
        let mut out = work.apply_inner(op)?;
        if work.xml == self.xml {
            out.changes.clear();
            return Ok(out);
        }
        let key = |i: &Issue| format!("{}|{}|{}", i.code, i.path, i.message);
        let before: HashSet<String> = self
            .validate()
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .map(key)
            .collect();
        let new: Vec<Issue> = work
            .validate()
            .into_iter()
            .filter(|i| i.severity == Severity::Error && !before.contains(&key(i)))
            .collect();
        if !new.is_empty() {
            return Err(EditError {
                code: "VALIDATION",
                message: "the edit would make the document invalid".into(),
                issues: new,
            });
        }
        *self = work;
        Ok(out)
    }

    fn apply_inner(&mut self, op: &EditOp) -> Result<EditOutcome, EditError> {
        match op {
            EditOp::AddNetwork { index, network } => self.add_network(*index, network),
            EditOp::ReplaceNetwork { network, with } => self.replace_network(network, with),
            EditOp::DeleteNetwork { network } => self.delete_network(network),
            EditOp::MoveNetwork { network, to } => self.move_network(network, *to),
            EditOp::SetNetworkTitle {
                network,
                culture,
                text,
            } => {
                let (i, p) = self.resolve_network(network)?;
                self.set_mlt(
                    &p,
                    "Title",
                    culture.as_deref(),
                    text,
                    &format!("networks[{i}].title"),
                )
            }
            EditOp::SetNetworkComment {
                network,
                culture,
                text,
            } => {
                let (i, p) = self.resolve_network(network)?;
                self.set_mlt(
                    &p,
                    "Comment",
                    culture.as_deref(),
                    text,
                    &format!("networks[{i}].comment"),
                )
            }
            EditOp::AddInstruction { network, instruction } => self.add_instruction(network, instruction),
            EditOp::ReplaceInstruction { network, uid, with } => self.replace_instruction(network, uid, with),
            EditOp::SetOperand {
                network,
                uid,
                operand,
            } => self.set_operand(network, uid, operand),
            EditOp::AddMember {
                section,
                parent,
                member,
                index,
            } => self.add_member(section, parent, member, *index),
            EditOp::ModifyMember { member, changes } => self.modify_member(member, changes),
            EditOp::DeleteMember { member } => self.delete_member(member),
            EditOp::RenameSymbol { from, to } => self.rename_symbol(from, to),
            EditOp::ChangeType {
                member,
                datatype,
                version,
            } => self.change_type(member, datatype, version.as_deref()),
            EditOp::SetComment {
                target,
                culture,
                text,
            } => self.set_comment(target, culture.as_deref(), text),
            EditOp::SetAttribute { target, name, value } => {
                self.set_attribute(target, name, value.as_deref())
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Navigation
    // -----------------------------------------------------------------------------------------

    fn block_path(&self) -> Vec<usize> {
        vec![model::block_index(&self.xml).expect("checked at parse")]
    }

    /// Descends from `base` through the first children with the given names.
    fn path_of(&self, base: &[usize], names: &[&str]) -> Option<Vec<usize>> {
        let mut p = base.to_vec();
        let mut e = self.xml.get(base)?;
        for n in names {
            let k = e.child_index(n)?;
            p.push(k);
            e = e.elements().nth(k)?;
        }
        Some(p)
    }

    fn el(&self, p: &[usize]) -> &Element {
        self.xml.get(p).expect("valid path")
    }

    fn el_mut(&mut self, p: &[usize]) -> &mut Element {
        self.xml.get_mut(p).expect("valid path")
    }

    fn block_child(&mut self, name: &str) -> Vec<usize> {
        let bp = self.block_path();
        if let Some(p) = self.path_of(&bp, &[name]) {
            return p;
        }
        // AttributeList first, ObjectList after it.
        let k = if name == "AttributeList" {
            0
        } else {
            self.el(&bp).element_count()
        };
        self.xml.insert_at(&bp, k, Element::new(name));
        self.path_of(&bp, &[name]).expect("just inserted")
    }

    fn network_paths(&self) -> Vec<Vec<usize>> {
        let bp = self.block_path();
        let Some(ol) = self.path_of(&bp, &["ObjectList"]) else {
            return Vec::new();
        };
        self.el(&ol)
            .elements()
            .enumerate()
            .filter(|(_, e)| e.name == "SW.Blocks.CompileUnit")
            .map(|(k, _)| {
                let mut p = ol.clone();
                p.push(k);
                p
            })
            .collect()
    }

    fn resolve_network(&self, r: &NetworkRef) -> Result<(usize, Vec<usize>), EditError> {
        let nets = self.network_paths();
        let found = match r {
            NetworkRef::Index(i) => nets.get(*i).map(|p| (*i, p.clone())),
            NetworkRef::Id(id) => nets
                .iter()
                .enumerate()
                .find(|(_, p)| self.el(p).attr("ID").as_deref() == Some(id))
                .map(|(i, p)| (i, p.clone())),
        };
        found.ok_or_else(|| {
            err(
                "NETWORK_NOT_FOUND",
                format!("network {r:?} not found ({} networks)", nets.len()),
            )
        })
    }

    fn flgnet_path(&self, net: &[usize]) -> Result<Vec<usize>, EditError> {
        self.path_of(net, &["AttributeList", "NetworkSource", "FlgNet"])
            .ok_or_else(|| err("NOT_LAD_FBD", "the network has no FlgNet (not LAD/FBD)"))
    }

    fn network_language(&self, net: &[usize]) -> Option<String> {
        self.path_of(net, &["AttributeList", "ProgrammingLanguage"])
            .map(|p| self.el(&p).text())
    }

    fn sections_path(&self) -> Result<Vec<usize>, EditError> {
        let bp = self.block_path();
        self.path_of(&bp, &["AttributeList", "Interface", "Sections"])
            .ok_or_else(|| err("NO_INTERFACE", "the block has no interface"))
    }

    fn section_path(&self, name: &str) -> Result<Vec<usize>, EditError> {
        let sp = self.sections_path()?;
        let k = self
            .el(&sp)
            .elements()
            .position(|s| s.name == "Section" && s.attr("Name").as_deref() == Some(name))
            .ok_or_else(|| err("SECTION_NOT_FOUND", format!("section '{name}' not found")))?;
        let mut p = sp;
        p.push(k);
        Ok(p)
    }

    /// Path of the member, `Ok(None)` if a member on the path does not exist.
    fn find_member(&self, section: &str, path: &[String]) -> Result<Option<Vec<usize>>, EditError> {
        let mut p = self.section_path(section)?;
        for name in path {
            let e = self.el(&p);
            match e
                .elements()
                .position(|m| m.name == "Member" && m.attr("Name").as_deref() == Some(name.as_str()))
            {
                Some(k) => p.push(k),
                None => return Ok(None),
            }
        }
        Ok(Some(p))
    }

    fn member_path(&self, mp: &MemberPath) -> Result<Vec<usize>, EditError> {
        if mp.path.is_empty() {
            return Err(err("INVALID_ARGUMENT", "empty member path"));
        }
        self.find_member(&mp.section, &mp.path)?.ok_or_else(|| {
            err(
                "MEMBER_NOT_FOUND",
                format!("member {}.{} not found", mp.section, mp.path.join(".")),
            )
        })
    }

    /// All top-level member names of the interface (every section).
    fn top_level_names(&self) -> Vec<String> {
        let Ok(sp) = self.sections_path() else {
            return Vec::new();
        };
        self.el(&sp)
            .elements()
            .flat_map(|s| {
                s.elements()
                    .filter(|m| m.name == "Member")
                    .filter_map(|m| m.attr("Name"))
            })
            .collect()
    }

    fn next_object_id(&self) -> u64 {
        let mut m = 0u64;
        let mut any = false;
        self.xml.root.walk(&mut |e| {
            if let Some(id) = e.attr("ID")
                && let Ok(v) = u64::from_str_radix(&id, 16)
            {
                any = true;
                m = m.max(v);
            }
        });
        if any { m + 1 } else { 0 }
    }

    fn default_culture(&self) -> String {
        let mut c = None;
        self.xml.root.walk(&mut |e| {
            if c.is_none() && e.name == "Culture" {
                c = Some(e.text());
            }
        });
        c.filter(|s| !s.is_empty()).unwrap_or_else(|| "en-US".into())
    }

    // -----------------------------------------------------------------------------------------
    // Multilingual texts
    // -----------------------------------------------------------------------------------------

    fn mlt_item(id: u64, culture: &str, text: &str) -> Element {
        Element::new("MultilingualTextItem")
            .with_attr("ID", &format!("{id:X}"))
            .with_attr("CompositionName", "Items")
            .with_child(
                Element::new("AttributeList")
                    .with_child(Element::new("Culture").with_text(culture))
                    .with_child(Element::new("Text").with_text(text)),
            )
    }

    fn mlt(id: u64, composition: &str, culture: &str, text: &str) -> Element {
        Element::new("MultilingualText")
            .with_attr("ID", &format!("{id:X}"))
            .with_attr("CompositionName", composition)
            .with_child(Element::new("ObjectList").with_child(Self::mlt_item(id + 1, culture, text)))
    }

    /// Sets the text of `composition` (`Title`/`Comment`) in the `ObjectList` of the object at
    /// `owner` (block or compile unit) for one culture.
    fn set_mlt(
        &mut self,
        owner: &[usize],
        composition: &str,
        culture: Option<&str>,
        text: &str,
        label: &str,
    ) -> Result<EditOutcome, EditError> {
        let culture = culture
            .map(str::to_string)
            .unwrap_or_else(|| self.default_culture());
        if self.path_of(owner, &["ObjectList"]).is_none() {
            let k = self.el(owner).element_count();
            self.xml.insert_at(owner, k, Element::new("ObjectList"));
        }
        let ol = self.path_of(owner, &["ObjectList"]).expect("ensured");
        let mk = self.el(&ol).elements().position(|e| {
            e.name == "MultilingualText" && e.attr("CompositionName").as_deref() == Some(composition)
        });
        let Some(mk) = mk else {
            if text.is_empty() {
                return Ok(EditOutcome::default());
            }
            let id = self.next_object_id();
            let el = Self::mlt(id, composition, &culture, text);
            // Comment first, Title last (TIA export order).
            let k = if composition == "Comment" {
                0
            } else {
                self.el(&ol).element_count()
            };
            self.xml.insert_at(&ol, k, el);
            return Ok(EditOutcome::one(
                ChangeKind::Added,
                format!("{label}[{culture}]"),
                None,
                Some(text.to_string()),
            ));
        };
        let mut mp = ol.clone();
        mp.push(mk);
        let Some(items) = self.path_of(&mp, &["ObjectList"]) else {
            return Err(err(
                "UNSUPPORTED_STRUCTURE",
                format!("{label}: MultilingualText without ObjectList"),
            ));
        };
        let pos = self.el(&items).elements().position(|it| {
            it.child("AttributeList")
                .and_then(|a| a.child("Culture"))
                .map(Element::text)
                .as_deref()
                == Some(culture.as_str())
        });
        match pos {
            Some(k) => {
                let mut tp = items.clone();
                tp.push(k);
                let tp = self
                    .path_of(&tp, &["AttributeList", "Text"])
                    .ok_or_else(|| err("UNSUPPORTED_STRUCTURE", "text item without Text"))?;
                let before = self.el(&tp).text();
                if before == text {
                    return Ok(EditOutcome::default());
                }
                self.el_mut(&tp).set_text(text);
                Ok(EditOutcome::one(
                    ChangeKind::Modified,
                    format!("{label}[{culture}]"),
                    Some(before),
                    Some(text.to_string()),
                ))
            }
            None => {
                if text.is_empty() {
                    return Ok(EditOutcome::default());
                }
                let id = self.next_object_id();
                let n = self.el(&items).element_count();
                self.xml.insert_at(&items, n, Self::mlt_item(id, &culture, text));
                Ok(EditOutcome::one(
                    ChangeKind::Added,
                    format!("{label}[{culture}]"),
                    None,
                    Some(text.to_string()),
                ))
            }
        }
    }

    /// Sets the `Comment/MultiLanguageText[@Lang]` of an interface member or part.
    fn set_comment_element(
        &mut self,
        owner: &[usize],
        culture: &str,
        text: &str,
        label: &str,
        at_start: bool,
    ) -> EditOutcome {
        let ck = self.el(owner).child_index("Comment");
        let Some(ck) = ck else {
            if text.is_empty() {
                return EditOutcome::default();
            }
            let c = Element::new("Comment").with_child(
                Element::new("MultiLanguageText")
                    .with_attr("Lang", culture)
                    .with_text(text),
            );
            let o = self.el(owner);
            let k = if at_start {
                usize::from(o.child_index("AttributeList").is_some())
            } else {
                o.element_count()
            };
            self.xml.insert_at(owner, k, c);
            return EditOutcome::one(
                ChangeKind::Added,
                format!("{label}.comment[{culture}]"),
                None,
                Some(text.to_string()),
            );
        };
        let mut cp = owner.to_vec();
        cp.push(ck);
        let pos = self
            .el(&cp)
            .elements()
            .position(|e| e.name == "MultiLanguageText" && e.attr("Lang").as_deref() == Some(culture));
        match pos {
            Some(k) => {
                let mut tp = cp.clone();
                tp.push(k);
                let before = self.el(&tp).text();
                if before == text {
                    return EditOutcome::default();
                }
                if text.is_empty() {
                    self.xml.remove_at(&tp);
                    if self.el(&cp).element_count() == 0 {
                        self.xml.remove_at(&cp);
                    }
                    return EditOutcome::one(
                        ChangeKind::Removed,
                        format!("{label}.comment[{culture}]"),
                        Some(before),
                        None,
                    );
                }
                self.el_mut(&tp).set_text(text);
                EditOutcome::one(
                    ChangeKind::Modified,
                    format!("{label}.comment[{culture}]"),
                    Some(before),
                    Some(text.to_string()),
                )
            }
            None => {
                if text.is_empty() {
                    return EditOutcome::default();
                }
                let n = self.el(&cp).element_count();
                self.xml.insert_at(
                    &cp,
                    n,
                    Element::new("MultiLanguageText")
                        .with_attr("Lang", culture)
                        .with_text(text),
                );
                EditOutcome::one(
                    ChangeKind::Added,
                    format!("{label}.comment[{culture}]"),
                    None,
                    Some(text.to_string()),
                )
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Networks
    // -----------------------------------------------------------------------------------------

    fn flgnet_namespace(&self) -> String {
        let mut ns = None;
        self.xml.root.walk(&mut |e| {
            if ns.is_none() && e.name == "FlgNet" {
                ns = e.attr("xmlns");
            }
        });
        ns.unwrap_or_else(|| FLGNET_NS_V5.to_string())
    }

    /// The `NetworkSource` for a spec: the given `source_xml`, or empty (`<NetworkSource />`,
    /// the shape real V21 exports use for an empty LAD network); `instructions` then create
    /// the `FlgNet` on demand.
    fn build_source(&self, spec: &NetworkSpec) -> Result<Element, EditError> {
        if spec.source_xml.is_some() && !spec.instructions.is_empty() {
            return Err(err(
                "INVALID_ARGUMENT",
                "give either instructions or source_xml, not both",
            ));
        }
        let ns = Element::new("NetworkSource");
        if let Some(x) = &spec.source_xml {
            let e = parse_fragment(x).map_err(|e| err("XML_MALFORMED", format!("source_xml: {e}")))?;
            return Ok(ns.with_child(e));
        }
        if !matches!(spec.language.as_str(), "LAD" | "FBD" | "F_LAD" | "F_FBD") {
            return Err(err(
                "INVALID_ARGUMENT",
                format!("language '{}' needs source_xml", spec.language),
            ));
        }
        Ok(ns)
    }

    /// Path of the network's `FlgNet`, created in an empty `NetworkSource` of a LAD/FBD network.
    fn ensure_flgnet(&mut self, net: &[usize]) -> Result<Vec<usize>, EditError> {
        if let Ok(p) = self.flgnet_path(net) {
            return Ok(p);
        }
        let lang = self.network_language(net).unwrap_or_default();
        let nsp = self.path_of(net, &["AttributeList", "NetworkSource"]);
        match nsp {
            Some(nsp)
                if self.el(&nsp).element_count() == 0 && (lang.contains("LAD") || lang.contains("FBD")) =>
            {
                let f = Element::new("FlgNet")
                    .with_attr("xmlns", &self.flgnet_namespace())
                    .with_child(Element::new("Parts"));
                let mut ns = self.el(&nsp).clone();
                ns.children.clear();
                ns.push_child(f);
                self.xml.replace_at(&nsp, ns);
                self.flgnet_path(net)
            }
            _ => self.flgnet_path(net),
        }
    }

    fn build_network(&self, spec: &NetworkSpec, first_id: u64) -> Result<Element, EditError> {
        let culture = spec.culture.clone().unwrap_or_else(|| self.default_culture());
        let src = self.build_source(spec)?;
        Ok(Element::new("SW.Blocks.CompileUnit")
            .with_attr("ID", &format!("{first_id:X}"))
            .with_attr("CompositionName", "CompileUnits")
            .with_child(
                Element::new("AttributeList")
                    .with_child(src)
                    .with_child(Element::new("ProgrammingLanguage").with_text(&spec.language)),
            )
            .with_child(
                Element::new("ObjectList")
                    .with_child(Self::mlt(
                        first_id + 1,
                        "Comment",
                        &culture,
                        spec.comment.as_deref().unwrap_or(""),
                    ))
                    .with_child(Self::mlt(
                        first_id + 3,
                        "Title",
                        &culture,
                        spec.title.as_deref().unwrap_or(""),
                    )),
            ))
    }

    fn fill_network(&mut self, idx: usize, spec: &NetworkSpec) -> Result<(), EditError> {
        for ins in &spec.instructions {
            self.add_instruction_raw(&NetworkRef::Index(idx), ins)?;
        }
        Ok(())
    }

    fn add_network(&mut self, index: Option<usize>, spec: &NetworkSpec) -> Result<EditOutcome, EditError> {
        let nets = self.network_paths();
        let n = nets.len();
        let idx = index.unwrap_or(n);
        if idx > n {
            return Err(err(
                "INVALID_ARGUMENT",
                format!("index {idx} > number of networks {n}"),
            ));
        }
        let ol = self.block_child("ObjectList");
        let k = if let Some(p) = nets.get(idx) {
            *p.last().expect("non-empty")
        } else if let Some(p) = nets.last() {
            p.last().expect("non-empty") + 1
        } else {
            // After the block comment, before the block title.
            let o = self.el(&ol);
            match o
                .elements()
                .position(|e| e.attr("CompositionName").as_deref() == Some("Title"))
            {
                Some(t) => t,
                None => o.element_count(),
            }
        };
        let id = self.next_object_id();
        let el = self.build_network(spec, id)?;
        self.xml.insert_at(&ol, k, el);
        self.fill_network(idx, spec)?;
        // Idempotence: an identical network already at this position (or last, when appending).
        let nets = self.network_paths();
        let new_fp = canon(&strip_ids(self.el(&nets[idx])));
        let twin = if index.is_some() {
            nets.get(idx + 1)
        } else if idx > 0 {
            nets.get(idx - 1)
        } else {
            None
        };
        if let Some(t) = twin
            && canon(&strip_ids(self.el(t))) == new_fp
        {
            let id = self.el(t).attr("ID").unwrap_or_default();
            self.xml.remove_at(&nets[idx]);
            return Ok(EditOutcome {
                created: vec![id],
                note: Some("identical network already present".into()),
                ..Default::default()
            });
        }
        let mut out = EditOutcome::one(
            ChangeKind::Added,
            format!("networks[{idx}]"),
            None,
            Some(canon(self.el(&nets[idx]))),
        );
        out.created.push(format!("{id:X}"));
        Ok(out)
    }

    fn replace_network(&mut self, r: &NetworkRef, spec: &NetworkSpec) -> Result<EditOutcome, EditError> {
        let (i, p) = self.resolve_network(r)?;
        let before = canon(self.el(&p));
        let src = self.build_source(spec)?;
        let al = self
            .path_of(&p, &["AttributeList"])
            .ok_or_else(|| err("UNSUPPORTED_STRUCTURE", "compile unit without AttributeList"))?;
        match self.path_of(&al, &["NetworkSource"]) {
            Some(nsp) => {
                let ns = src;
                self.xml.replace_at(&nsp, ns);
            }
            None => {
                self.xml.insert_at(&al, 0, src);
            }
        }
        match self.path_of(&al, &["ProgrammingLanguage"]) {
            Some(lp) => self.el_mut(&lp).set_text(&spec.language),
            None => {
                let n = self.el(&al).element_count();
                self.xml.insert_at(
                    &al,
                    n,
                    Element::new("ProgrammingLanguage").with_text(&spec.language),
                );
            }
        }
        self.fill_network(i, spec)?;
        if let Some(t) = &spec.title {
            self.set_mlt(&p, "Title", spec.culture.as_deref(), t, "")?;
        }
        if let Some(c) = &spec.comment {
            self.set_mlt(&p, "Comment", spec.culture.as_deref(), c, "")?;
        }
        let after = canon(self.el(&p));
        if after == before {
            return Ok(EditOutcome::default());
        }
        Ok(EditOutcome::one(
            ChangeKind::Modified,
            format!("networks[{i}]"),
            Some(before),
            Some(after),
        ))
    }

    fn delete_network(&mut self, r: &NetworkRef) -> Result<EditOutcome, EditError> {
        let (i, p) = match (self.resolve_network(r), r) {
            (Ok(x), _) => x,
            (Err(_), NetworkRef::Id(_)) => {
                return Ok(EditOutcome {
                    note: Some("network not found; nothing to delete".into()),
                    ..Default::default()
                });
            }
            (Err(e), _) => return Err(e),
        };
        let old = self.xml.remove_at(&p).expect("resolved");
        Ok(EditOutcome::one(
            ChangeKind::Removed,
            format!("networks[{i}]"),
            Some(canon(&old)),
            None,
        ))
    }

    fn move_network(&mut self, r: &NetworkRef, to: usize) -> Result<EditOutcome, EditError> {
        let (i, p) = self.resolve_network(r)?;
        let n = self.network_paths().len();
        if to >= n {
            return Err(err(
                "INVALID_ARGUMENT",
                format!("target {to} out of range (0..{n})"),
            ));
        }
        if i == to {
            return Ok(EditOutcome::default());
        }
        let el = self.xml.remove_at(&p).expect("resolved");
        let nets = self.network_paths();
        let ol = p[..p.len() - 1].to_vec();
        let k = if to < nets.len() {
            *nets[to].last().expect("non-empty")
        } else {
            nets.last().map_or(0, |q| q.last().expect("non-empty") + 1)
        };
        let id = el.attr("ID").unwrap_or_default();
        self.xml.insert_at(&ol, k, el);
        Ok(EditOutcome::one(
            ChangeKind::Moved,
            format!("networks[{i}]"),
            Some(format!("{i}")),
            Some(format!("{to} (ID {id})")),
        ))
    }

    // -----------------------------------------------------------------------------------------
    // Instructions
    // -----------------------------------------------------------------------------------------

    fn build_components(path: &[ComponentSpec], next_uid: &mut u64) -> Result<Element, EditError> {
        let mut sym = Element::new("Symbol");
        if path.is_empty() {
            return Err(err("INVALID_ARGUMENT", "empty operand path"));
        }
        for c in path {
            if c.name.is_empty() {
                return Err(err("INVALID_ARGUMENT", "empty component name"));
            }
            let mut ce = Element::new("Component").with_attr("Name", &c.name);
            if !c.index.is_empty() {
                ce.set_attr("AccessModifier", "Array");
                for ix in &c.index {
                    ce.push_child(Self::build_access(ix, next_uid, false)?);
                }
            }
            sym.push_child(ce);
        }
        Ok(sym)
    }

    /// Builds an `Access`; `with_uid` allocates a UId (top-level accesses in `Parts`).
    fn build_access(op: &OperandSpec, next_uid: &mut u64, with_uid: bool) -> Result<Element, EditError> {
        let mut a = match op {
            OperandSpec::Local { path } => Element::new("Access")
                .with_attr("Scope", "LocalVariable")
                .with_child(Self::build_components(path, next_uid)?),
            OperandSpec::Global { path } => Element::new("Access")
                .with_attr("Scope", "GlobalVariable")
                .with_child(Self::build_components(path, next_uid)?),
            OperandSpec::Literal { value, data_type } => Element::new("Access")
                .with_attr("Scope", "LiteralConstant")
                .with_child(
                    Element::new("Constant")
                        .with_child(Element::new("ConstantType").with_text(data_type))
                        .with_child(Element::new("ConstantValue").with_text(value)),
                ),
            OperandSpec::Typed { value } => Element::new("Access")
                .with_attr("Scope", "TypedConstant")
                .with_child(
                    Element::new("Constant").with_child(Element::new("ConstantValue").with_text(value)),
                ),
            OperandSpec::Xml(x) => {
                let e = parse_fragment(x).map_err(|e| err("XML_MALFORMED", format!("operand xml: {e}")))?;
                if e.name != "Access" {
                    return Err(err("INVALID_ARGUMENT", "operand xml must be an <Access> element"));
                }
                strip_uids(&e)
            }
        };
        if with_uid {
            // Keep TIA's attribute order: Scope, UId.
            a.set_attr("UId", &next_uid.to_string());
            *next_uid += 1;
        }
        Ok(a)
    }

    fn build_instance(i: &InstanceSpec, next_uid: &mut u64) -> Element {
        let mut e = Element::new("Instance")
            .with_attr("Scope", &i.scope)
            .with_attr("UId", &next_uid.to_string());
        *next_uid += 1;
        for c in &i.path {
            e.push_child(Element::new("Component").with_attr("Name", c));
        }
        e
    }

    fn build_box(b: &BoxSpec, uid: u64, next_uid: &mut u64) -> Result<Element, EditError> {
        match b {
            BoxSpec::Part(p) => {
                if p.name.is_empty() {
                    return Err(err("INVALID_ARGUMENT", "empty part name"));
                }
                let mut e = Element::new("Part").with_attr("Name", &p.name);
                if let Some(v) = &p.version {
                    e.set_attr("Version", v);
                }
                e.set_attr("UId", &uid.to_string());
                if let Some(d) = p.disabled_eno {
                    e.set_attr("DisabledENO", if d { "true" } else { "false" });
                }
                if let Some(i) = &p.instance {
                    e.push_child(Self::build_instance(i, next_uid));
                }
                if let Some(eq) = &p.equation {
                    e.push_child(Element::new("Equation").with_text(eq));
                }
                for t in &p.template_values {
                    if !matches!(t.kind.as_str(), "Cardinality" | "Type" | "Operation") {
                        return Err(err(
                            "INVALID_ARGUMENT",
                            format!("template kind '{}' (Cardinality|Type|Operation)", t.kind),
                        ));
                    }
                    e.push_child(
                        Element::new("TemplateValue")
                            .with_attr("Name", &t.name)
                            .with_attr("Type", &t.kind)
                            .with_text(&t.value),
                    );
                }
                for (tag, names) in [
                    ("AutomaticTyped", &p.automatic_typed),
                    ("Invisible", &p.invisible),
                    ("Negated", &p.negated),
                ] {
                    for n in names {
                        e.push_child(Element::new(tag).with_attr("Name", n));
                    }
                }
                Ok(e)
            }
            BoxSpec::Call(c) => {
                if !matches!(c.block_type.as_str(), "FC" | "FB") {
                    return Err(err(
                        "INVALID_ARGUMENT",
                        format!("block_type '{}' (FC|FB)", c.block_type),
                    ));
                }
                let mut ci = Element::new("CallInfo")
                    .with_attr("Name", &c.name)
                    .with_attr("BlockType", &c.block_type);
                if let Some(i) = &c.instance {
                    ci.push_child(Self::build_instance(i, next_uid));
                }
                for p in &c.parameters {
                    ci.push_child(
                        Element::new("Parameter")
                            .with_attr("Name", &p.name)
                            .with_attr("Section", &p.section)
                            .with_attr("Type", &p.data_type),
                    );
                }
                Ok(Element::new("Call")
                    .with_attr("UId", &uid.to_string())
                    .with_child(ci))
            }
        }
    }

    /// Structural fingerprint of a box: its XML without UIds plus its connections.
    fn box_signature(fl: &Element, bx: &Element) -> String {
        let uid = bx.attr("UId").unwrap_or_default();
        let parts = fl.child("Parts");
        let describe = |e: &Element| -> String {
            match e.name.as_str() {
                "IdentCon" => {
                    let u = e.attr("UId").unwrap_or_default();
                    let a = parts.and_then(|p| {
                        p.elements()
                            .find(|x| x.attr("UId").as_deref() == Some(u.as_str()))
                    });
                    format!("access:{}", a.map(|a| canon(&strip_uids(a))).unwrap_or_default())
                }
                "NameCon" => format!(
                    "pin:{}:{}",
                    e.attr("UId").unwrap_or_default(),
                    e.attr("Name").unwrap_or_default()
                ),
                "OpenCon" => "open".into(),
                other => other.to_string(),
            }
        };
        let mut conns = BTreeSet::new();
        if let Some(ws) = fl.child("Wires") {
            for w in ws.elements() {
                let ends: Vec<&Element> = w.elements().collect();
                for (i, e) in ends.iter().enumerate() {
                    if e.name == "NameCon" && e.attr("UId").as_deref() == Some(uid.as_str()) {
                        let pin = e.attr("Name").unwrap_or_default();
                        if i == 0 {
                            for o in &ends[1..] {
                                conns.insert(format!("out {pin} -> {}", describe(o)));
                            }
                        } else {
                            conns.insert(format!("in {pin} <- {}", describe(ends[0])));
                        }
                    }
                }
            }
        }
        format!(
            "{}|{}",
            canon(&strip_uids(bx)),
            conns.into_iter().collect::<Vec<_>>().join(";")
        )
    }

    fn add_instruction(&mut self, r: &NetworkRef, ins: &InstructionSpec) -> Result<EditOutcome, EditError> {
        let (i, np) = self.resolve_network(r)?;
        let fp = self.ensure_flgnet(&np)?;
        let before = self.el(&fp).clone();
        let (uid, mut out) = self.add_instruction_raw(r, ins)?;
        let after = self.el(&fp).clone();
        let new_box = after
            .child("Parts")
            .and_then(|p| {
                p.elements()
                    .find(|e| e.attr("UId").as_deref() == Some(uid.as_str()))
            })
            .expect("added");
        let sig = Self::box_signature(&after, new_box);
        let twin = before.child("Parts").and_then(|parts| {
            parts
                .elements()
                .filter(|e| matches!(e.name.as_str(), "Part" | "Call"))
                .find(|b| Self::box_signature(&before, b) == sig)
                .map(|b| b.attr("UId").unwrap_or_default())
        });
        if let Some(id) = twin {
            self.xml.replace_at(&fp, before);
            return Ok(EditOutcome {
                created: vec![id],
                note: Some("identical instruction already present".into()),
                ..Default::default()
            });
        }
        for c in &mut out.changes {
            c.path = format!("networks[{i}].{}", c.path);
        }
        Ok(out)
    }

    /// Adds the box and wiring without the idempotence check; returns the box UId.
    fn add_instruction_raw(
        &mut self,
        r: &NetworkRef,
        ins: &InstructionSpec,
    ) -> Result<(String, EditOutcome), EditError> {
        let (_, np) = self.resolve_network(r)?;
        let lang = self.network_language(&np).unwrap_or_default();
        let fp = self.ensure_flgnet(&np)?;
        if self.path_of(&fp, &["Parts"]).is_none() {
            let k = usize::from(self.el(&fp).child_index("Labels").is_some());
            self.xml.insert_at(&fp, k, Element::new("Parts"));
        }
        let pp = self.path_of(&fp, &["Parts"]).expect("ensured");
        let fl = self.el(&fp).clone();
        let mut next = max_uid(&fl) + 1;
        let box_uid = next;
        next += 1;
        let bx = Self::build_box(&ins.instruction, box_uid, &mut next)?;

        // Pins of the box used in this op must be unique.
        let mut seen = HashSet::new();
        for c in &ins.inputs {
            if !seen.insert(c.pin.clone()) {
                return Err(err(
                    "INVALID_ARGUMENT",
                    format!("input pin '{}' given twice", c.pin),
                ));
            }
        }
        let out_pins: HashSet<&str> = ins.outputs.iter().map(|c| c.pin.as_str()).collect();
        if let Some(p) = out_pins.iter().find(|p| seen.contains(**p)) {
            return Err(err(
                "INVALID_ARGUMENT",
                format!("pin '{p}' used as input and output"),
            ));
        }

        let existing_box = |uid: &str| {
            fl.child("Parts").is_some_and(|p| {
                p.elements().any(|e| {
                    matches!(e.name.as_str(), "Part" | "Call") && e.attr("UId").as_deref() == Some(uid)
                })
            })
        };
        let pin_used = |uid: &str, pin: &str| {
            fl.child("Wires").is_some_and(|w| {
                w.elements().any(|wi| {
                    wi.elements().any(|e| {
                        e.name == "NameCon"
                            && e.attr("UId").as_deref() == Some(uid)
                            && e.attr("Name").as_deref() == Some(pin)
                    })
                })
            })
        };
        let lad = lang.contains("LAD");

        let mut accesses: Vec<Element> = Vec::new();
        let mut new_wires: Vec<Element> = Vec::new();
        // (wire uid of an existing wire, NameCon to append)
        let mut appends: Vec<(String, Element)> = Vec::new();
        let namecon = |uid: u64, pin: &str| {
            Element::new("NameCon")
                .with_attr("UId", &uid.to_string())
                .with_attr("Name", pin)
        };

        for c in &ins.inputs {
            let sink = namecon(box_uid, &c.pin);
            match &c.endpoint {
                Endpoint::Powerrail => {
                    if !lad {
                        return Err(err(
                            "INVALID_ARGUMENT",
                            "Powerrail is only available in LAD networks",
                        ));
                    }
                    let w = fl.child("Wires").and_then(|w| {
                        w.elements()
                            .find(|wi| wi.elements().next().is_some_and(|e| e.name == "Powerrail"))
                    });
                    match w {
                        Some(w) => appends.push((w.attr("UId").unwrap_or_default(), sink)),
                        None => {
                            new_wires.push(
                                Element::new("Wire")
                                    .with_attr("UId", "?")
                                    .with_child(Element::new("Powerrail"))
                                    .with_child(sink),
                            );
                        }
                    }
                }
                Endpoint::Open => {
                    let oc = Element::new("OpenCon").with_attr("UId", "?");
                    new_wires.push(
                        Element::new("Wire")
                            .with_attr("UId", "?")
                            .with_child(oc)
                            .with_child(sink),
                    );
                }
                Endpoint::Pin { uid, pin } => {
                    if !existing_box(uid) {
                        return Err(err("UID_NOT_FOUND", format!("no part/call with UId {uid}")));
                    }
                    let w = fl.child("Wires").and_then(|w| {
                        w.elements().find(|wi| {
                            wi.elements().next().is_some_and(|e| {
                                e.name == "NameCon"
                                    && e.attr("UId").as_deref() == Some(uid.as_str())
                                    && e.attr("Name").as_deref() == Some(pin.as_str())
                            })
                        })
                    });
                    match w {
                        Some(w) => appends.push((w.attr("UId").unwrap_or_default(), sink)),
                        None => {
                            if pin_used(uid, pin) {
                                return Err(err(
                                    "PIN_ALREADY_CONNECTED",
                                    format!("pin {uid}.{pin} is already a sink of another wire"),
                                ));
                            }
                            let src = Element::new("NameCon")
                                .with_attr("UId", uid)
                                .with_attr("Name", pin);
                            new_wires.push(
                                Element::new("Wire")
                                    .with_attr("UId", "?")
                                    .with_child(src)
                                    .with_child(sink),
                            );
                        }
                    }
                }
                Endpoint::Operand(o) => {
                    let a = Self::build_access(o, &mut next, true)?;
                    let au = a.attr("UId").unwrap_or_default();
                    accesses.push(a);
                    new_wires.push(
                        Element::new("Wire")
                            .with_attr("UId", "?")
                            .with_child(Element::new("IdentCon").with_attr("UId", &au))
                            .with_child(sink),
                    );
                }
            }
        }
        // Outputs grouped by pin: one wire per pin.
        let mut pins: Vec<&str> = Vec::new();
        for c in &ins.outputs {
            if !pins.contains(&c.pin.as_str()) {
                pins.push(&c.pin);
            }
        }
        for pin in pins {
            let mut w = Element::new("Wire")
                .with_attr("UId", "?")
                .with_child(namecon(box_uid, pin));
            for c in ins.outputs.iter().filter(|c| c.pin == pin) {
                match &c.endpoint {
                    Endpoint::Powerrail => {
                        return Err(err("INVALID_ARGUMENT", "the power rail cannot be driven"));
                    }
                    Endpoint::Open => w.push_child(Element::new("OpenCon").with_attr("UId", "?")),
                    Endpoint::Pin { uid, pin: p } => {
                        if !existing_box(uid) {
                            return Err(err("UID_NOT_FOUND", format!("no part/call with UId {uid}")));
                        }
                        if pin_used(uid, p) {
                            return Err(err(
                                "PIN_ALREADY_CONNECTED",
                                format!("pin {uid}.{p} is already connected"),
                            ));
                        }
                        w.push_child(Element::new("NameCon").with_attr("UId", uid).with_attr("Name", p));
                    }
                    Endpoint::Operand(o) => {
                        let a = Self::build_access(o, &mut next, true)?;
                        let au = a.attr("UId").unwrap_or_default();
                        accesses.push(a);
                        w.push_child(Element::new("IdentCon").with_attr("UId", &au));
                    }
                }
            }
            new_wires.push(w);
        }
        // Allocate UIds for OpenCons and wires (in this order, after accesses and the box).
        for w in &mut new_wires {
            for e in w.elements_mut() {
                if e.name == "OpenCon" {
                    e.set_attr("UId", &next.to_string());
                    next += 1;
                }
            }
        }
        for w in &mut new_wires {
            w.set_attr("UId", &next.to_string());
            next += 1;
        }

        let mut out = EditOutcome::default();
        // Accesses after the last existing Access, the box at the end of Parts.
        let last_access = self
            .el(&pp)
            .elements()
            .enumerate()
            .filter(|(_, e)| e.name == "Access")
            .map(|(k, _)| k + 1)
            .last()
            .unwrap_or(0);
        for (j, a) in accesses.into_iter().enumerate() {
            out.push(
                ChangeKind::Added,
                format!("parts[uid={}]", a.attr("UId").unwrap_or_default()),
                None,
                Some(canon(&a)),
            );
            self.xml.insert_at(&pp, last_access + j, a);
        }
        out.push(
            ChangeKind::Added,
            format!("parts[uid={box_uid}]"),
            None,
            Some(canon(&bx)),
        );
        let n = self.el(&pp).element_count();
        self.xml.insert_at(&pp, n, bx);

        if !new_wires.is_empty() || !appends.is_empty() {
            if self.path_of(&fp, &["Wires"]).is_none() {
                let k = self.el(&fp).child_index("Parts").map_or(0, |k| k + 1);
                self.xml.insert_at(&fp, k, Element::new("Wires"));
            }
            let wp = self.path_of(&fp, &["Wires"]).expect("ensured");
            for (wuid, nc) in appends {
                let k = self
                    .el(&wp)
                    .elements()
                    .position(|w| w.attr("UId").as_deref() == Some(wuid.as_str()))
                    .expect("found above");
                let mut p = wp.clone();
                p.push(k);
                let before = canon(self.el(&p));
                let m = self.el(&p).element_count();
                self.xml.insert_at(&p, m, nc);
                out.push(
                    ChangeKind::Modified,
                    format!("wires[uid={wuid}]"),
                    Some(before),
                    Some(canon(self.el(&p))),
                );
            }
            for w in new_wires {
                out.push(
                    ChangeKind::Added,
                    format!("wires[uid={}]", w.attr("UId").unwrap_or_default()),
                    None,
                    Some(canon(&w)),
                );
                let n = self.el(&wp).element_count();
                self.xml.insert_at(&wp, n, w);
            }
        }
        out.created.push(box_uid.to_string());
        Ok((box_uid.to_string(), out))
    }

    fn part_index(&self, pp: &[usize], uid: &str, names: &[&str]) -> Result<usize, EditError> {
        self.el(pp)
            .elements()
            .position(|e| names.contains(&e.name.as_str()) && e.attr("UId").as_deref() == Some(uid))
            .ok_or_else(|| err("UID_NOT_FOUND", format!("no {} with UId {uid}", names.join("/"))))
    }

    fn replace_instruction(
        &mut self,
        r: &NetworkRef,
        uid: &str,
        with: &BoxSpec,
    ) -> Result<EditOutcome, EditError> {
        let (i, np) = self.resolve_network(r)?;
        let fp = self.flgnet_path(&np)?;
        let pp = self
            .path_of(&fp, &["Parts"])
            .ok_or_else(|| err("UID_NOT_FOUND", "network has no parts"))?;
        let k = self.part_index(&pp, uid, &["Part", "Call"])?;
        let mut p = pp.clone();
        p.push(k);
        let old = self.el(&p).clone();
        let mut next = max_uid(self.el(&fp)) + 1;
        let uid_n: u64 = uid
            .parse()
            .map_err(|_| err("INVALID_ARGUMENT", "UId is not an integer"))?;
        let mut nb = Self::build_box(with, uid_n, &mut next)?;
        // Keep nested UIds (instance) when the structure is otherwise unchanged.
        if canon(&strip_uids(&nb)) == canon(&strip_uids(&old)) {
            return Ok(EditOutcome::default());
        }
        if let (Some(u), Some(ni)) = (
            old.child("Instance").and_then(|i| i.attr("UId")),
            nb.child_mut("Instance"),
        ) {
            ni.set_attr("UId", &u);
        }
        let after = canon(&nb);
        self.xml.replace_at(&p, nb);
        Ok(EditOutcome::one(
            ChangeKind::Modified,
            format!("networks[{i}].parts[uid={uid}]"),
            Some(canon(&old)),
            Some(after),
        ))
    }

    fn set_operand(&mut self, r: &NetworkRef, uid: &str, op: &OperandSpec) -> Result<EditOutcome, EditError> {
        let (i, np) = self.resolve_network(r)?;
        let fp = self.flgnet_path(&np)?;
        let pp = self
            .path_of(&fp, &["Parts"])
            .ok_or_else(|| err("UID_NOT_FOUND", "network has no parts"))?;
        let k = self.part_index(&pp, uid, &["Access"])?;
        let mut p = pp.clone();
        p.push(k);
        let old = self.el(&p).clone();
        let mut next = max_uid(self.el(&fp)) + 1;
        let mut a = Self::build_access(op, &mut next, false)?;
        a.set_attr("UId", uid);
        if canon(&strip_uids(&a)) == canon(&strip_uids(&old)) {
            return Ok(EditOutcome::default());
        }
        let after = canon(&a);
        self.xml.replace_at(&p, a);
        Ok(EditOutcome::one(
            ChangeKind::Modified,
            format!("networks[{i}].parts[uid={uid}]"),
            Some(canon(&old)),
            Some(after),
        ))
    }

    // -----------------------------------------------------------------------------------------
    // Interface
    // -----------------------------------------------------------------------------------------

    fn check_member_spec(m: &MemberSpec) -> Result<(), EditError> {
        if m.name.trim().is_empty() || m.name.contains('"') {
            return Err(err(
                "INVALID_ARGUMENT",
                format!("invalid member name '{}'", m.name),
            ));
        }
        if m.datatype.trim().is_empty() {
            return Err(err(
                "INVALID_ARGUMENT",
                format!("member '{}': empty datatype", m.name),
            ));
        }
        if let Some(r) = &m.remanence
            && !REMANENCE.contains(&r.as_str())
        {
            return Err(err(
                "INVALID_ARGUMENT",
                format!("remanence '{r}' ({})", REMANENCE.join("|")),
            ));
        }
        if let Some(a) = &m.accessibility
            && !ACCESSIBILITY.contains(&a.as_str())
        {
            return Err(err(
                "INVALID_ARGUMENT",
                format!("accessibility '{a}' ({})", ACCESSIBILITY.join("|")),
            ));
        }
        let mut names = HashSet::new();
        for c in &m.members {
            if !names.insert(c.name.to_lowercase()) {
                return Err(err(
                    "NAME_COLLISION",
                    format!("duplicate struct member '{}'", c.name),
                ));
            }
            Self::check_member_spec(c)?;
        }
        Ok(())
    }

    fn build_member(&self, m: &MemberSpec) -> Element {
        let mut e = Element::new("Member")
            .with_attr("Name", &m.name)
            .with_attr("Datatype", &m.datatype);
        if let Some(v) = &m.version {
            e.set_attr("Version", v);
        }
        if let Some(r) = &m.remanence {
            e.set_attr("Remanence", r);
        }
        if let Some(a) = &m.accessibility {
            e.set_attr("Accessibility", a);
        }
        if !m.attributes.is_empty() {
            let mut al = Element::new("AttributeList");
            for a in &m.attributes {
                al.push_child(Self::bool_attr(&a.name, a.value));
            }
            e.push_child(al);
        }
        if let Some(c) = m.comment.as_deref().filter(|c| !c.is_empty()) {
            let culture = m.culture.clone().unwrap_or_else(|| self.default_culture());
            e.push_child(
                Element::new("Comment").with_child(
                    Element::new("MultiLanguageText")
                        .with_attr("Lang", &culture)
                        .with_text(c),
                ),
            );
        }
        if let Some(s) = &m.start_value {
            e.push_child(Element::new("StartValue").with_text(s));
        }
        for c in &m.members {
            e.push_child(self.build_member(c));
        }
        e
    }

    fn bool_attr(name: &str, value: bool) -> Element {
        Element::new("BooleanAttribute")
            .with_attr("Name", name)
            .with_attr("SystemDefined", "true")
            .with_text(if value { "true" } else { "false" })
    }

    fn add_member(
        &mut self,
        section: &str,
        parent: &[String],
        m: &MemberSpec,
        index: Option<usize>,
    ) -> Result<EditOutcome, EditError> {
        Self::check_member_spec(m)?;
        let pp = if parent.is_empty() {
            self.section_path(section)?
        } else {
            self.find_member(section, parent)?.ok_or_else(|| {
                err(
                    "MEMBER_NOT_FOUND",
                    format!("parent {}.{} not found", section, parent.join(".")),
                )
            })?
        };
        let new = self.build_member(m);
        // Collision: siblings (nested) or any top-level member (top level, all sections).
        let lname = m.name.to_lowercase();
        let pe = self.el(&pp);
        if let Some(k) = pe.elements().position(|e| {
            e.name == "Member" && e.attr("Name").map(|n| n.to_lowercase()) == Some(lname.clone())
        }) {
            let existing = pe.elements().nth(k).expect("found");
            if canon(existing) == canon(&new) {
                return Ok(EditOutcome::default());
            }
            return Err(err(
                "NAME_COLLISION",
                format!("member '{}' already exists with a different definition", m.name),
            ));
        }
        if parent.is_empty() && self.top_level_names().iter().any(|n| n.to_lowercase() == lname) {
            return Err(err(
                "NAME_COLLISION",
                format!("'{}' is already declared in another section", m.name),
            ));
        }
        let members: Vec<usize> = pe
            .elements()
            .enumerate()
            .filter(|(_, e)| e.name == "Member")
            .map(|(k, _)| k)
            .collect();
        let k = match index {
            Some(i) if i < members.len() => members[i],
            Some(i) if i > members.len() => {
                return Err(err(
                    "INVALID_ARGUMENT",
                    format!("index {i} > {} members", members.len()),
                ));
            }
            _ => members.last().map_or(pe.element_count(), |k| k + 1),
        };
        let after = canon(&new);
        self.xml.insert_at(&pp, k, new);
        let mut path = vec![section.to_string()];
        path.extend(parent.iter().cloned());
        path.push(m.name.clone());
        Ok(EditOutcome::one(
            ChangeKind::Added,
            format!("interface.{}", path.join(".")),
            None,
            Some(after),
        ))
    }

    fn label(mp: &MemberPath) -> String {
        format!("interface.{}.{}", mp.section, mp.path.join("."))
    }

    fn set_member_bool_attr(&mut self, p: &[usize], name: &str, value: Option<bool>) {
        let ak = self.el(p).child_index("AttributeList");
        let ak = match (ak, value) {
            (Some(k), _) => k,
            (None, None) => return,
            (None, Some(_)) => {
                self.xml.insert_at(p, 0, Element::new("AttributeList"));
                0
            }
        };
        let mut ap = p.to_vec();
        ap.push(ak);
        let pos = self
            .el(&ap)
            .elements()
            .position(|e| e.attr("Name").as_deref() == Some(name));
        match (pos, value) {
            (Some(k), Some(v)) => {
                let mut q = ap.clone();
                q.push(k);
                self.el_mut(&q).set_text(if v { "true" } else { "false" });
            }
            (Some(k), None) => {
                let mut q = ap.clone();
                q.push(k);
                self.xml.remove_at(&q);
                if self.el(&ap).element_count() == 0 {
                    self.xml.remove_at(&ap);
                }
            }
            (None, Some(v)) => {
                let n = self.el(&ap).element_count();
                self.xml.insert_at(&ap, n, Self::bool_attr(name, v));
            }
            (None, None) => {}
        }
    }

    fn modify_member(&mut self, mp: &MemberPath, ch: &MemberChanges) -> Result<EditOutcome, EditError> {
        let p = self.member_path(mp)?;
        let before = canon(self.el(&p));
        if let Some(d) = &ch.datatype {
            self.change_type_at(&p, d, None)?;
        }
        if let Some(r) = &ch.remanence {
            if !REMANENCE.contains(&r.as_str()) {
                return Err(err("INVALID_ARGUMENT", format!("remanence '{r}'")));
            }
            self.el_mut(&p).set_attr("Remanence", r);
        }
        if let Some(a) = &ch.accessibility {
            if !ACCESSIBILITY.contains(&a.as_str()) {
                return Err(err("INVALID_ARGUMENT", format!("accessibility '{a}'")));
            }
            self.el_mut(&p).set_attr("Accessibility", a);
        }
        if let Some(c) = &ch.comment {
            let culture = ch.culture.clone().unwrap_or_else(|| self.default_culture());
            self.set_comment_element(&p, &culture, c, "", true);
        }
        if let Some(s) = &ch.start_value {
            self.set_start_value(&p, s);
        }
        for a in &ch.attributes {
            self.set_member_bool_attr(&p, &a.name, Some(a.value));
        }
        let after = canon(self.el(&p));
        if before == after {
            return Ok(EditOutcome::default());
        }
        Ok(EditOutcome::one(
            ChangeKind::Modified,
            Self::label(mp),
            Some(before),
            Some(after),
        ))
    }

    fn set_start_value(&mut self, p: &[usize], s: &str) {
        match (self.el(p).child_index("StartValue"), s.is_empty()) {
            (Some(k), true) => {
                let mut q = p.to_vec();
                q.push(k);
                self.xml.remove_at(&q);
            }
            (Some(k), false) => {
                let mut q = p.to_vec();
                q.push(k);
                self.el_mut(&q).set_text(s);
            }
            (None, true) => {}
            (None, false) => {
                // After AttributeList and Comment, before nested members.
                let e = self.el(p);
                let k = e
                    .elements()
                    .take_while(|c| matches!(c.name.as_str(), "AttributeList" | "Comment"))
                    .count();
                self.xml.insert_at(p, k, Element::new("StartValue").with_text(s));
            }
        }
    }

    fn delete_member(&mut self, mp: &MemberPath) -> Result<EditOutcome, EditError> {
        let Some(p) = self.find_member(&mp.section, &mp.path)? else {
            return Ok(EditOutcome {
                note: Some("member not found; nothing to delete".into()),
                ..Default::default()
            });
        };
        if mp.path.is_empty() {
            return Err(err("INVALID_ARGUMENT", "empty member path"));
        }
        let old = self.xml.remove_at(&p).expect("found");
        Ok(EditOutcome::one(
            ChangeKind::Removed,
            Self::label(mp),
            Some(canon(&old)),
            None,
        ))
    }

    fn change_type_at(
        &mut self,
        p: &[usize],
        datatype: &str,
        version: Option<&str>,
    ) -> Result<(), EditError> {
        if datatype.trim().is_empty() {
            return Err(err("INVALID_ARGUMENT", "empty datatype"));
        }
        let old = self.el(p).attr("Datatype").unwrap_or_default();
        if old == datatype && version.is_none_or(|v| self.el(p).attr("Version").as_deref() == Some(v)) {
            return Ok(());
        }
        let e = self.el_mut(p);
        e.set_attr("Datatype", datatype);
        match version {
            Some(v) => {
                if !e.has_attr("Version") {
                    // Keep TIA's order: Name, Datatype, Version, ...
                    let pos = e
                        .attrs
                        .iter()
                        .position(|a| a.name == "Datatype")
                        .map_or(e.attrs.len(), |i| i + 1);
                    e.set_attr("Version", v);
                    let a = e.attrs.pop().expect("pushed");
                    e.attrs.insert(pos, a);
                } else {
                    e.set_attr("Version", v);
                }
            }
            None if old != datatype => {
                e.remove_attr("Version");
            }
            None => {}
        }
        if old != datatype {
            // Informative instance interface and struct members belong to the old type.
            let drop_members = !datatype.eq_ignore_ascii_case("Struct");
            loop {
                let e = self.el(p);
                let k = e
                    .elements()
                    .position(|c| c.name == "Sections" || (drop_members && c.name == "Member"));
                match k {
                    Some(k) => {
                        let mut q = p.to_vec();
                        q.push(k);
                        self.xml.remove_at(&q);
                    }
                    None => break,
                }
            }
        }
        Ok(())
    }

    fn change_type(
        &mut self,
        mp: &MemberPath,
        datatype: &str,
        version: Option<&str>,
    ) -> Result<EditOutcome, EditError> {
        let p = self.member_path(mp)?;
        let before = canon(self.el(&p));
        self.change_type_at(&p, datatype, version)?;
        let after = canon(self.el(&p));
        if before == after {
            return Ok(EditOutcome::default());
        }
        Ok(EditOutcome::one(
            ChangeKind::Modified,
            Self::label(mp),
            Some(before),
            Some(after),
        ))
    }

    fn rename_symbol(&mut self, from: &str, to: &str) -> Result<EditOutcome, EditError> {
        if to.trim().is_empty() || to.contains('"') || to.contains('.') {
            return Err(err("INVALID_ARGUMENT", format!("invalid name '{to}'")));
        }
        let sp = self.sections_path()?;
        let find = |s: &Self, name: &str| -> Option<Vec<usize>> {
            for (si, sec) in s.el(&sp).elements().enumerate() {
                if let Some(mi) = sec
                    .elements()
                    .position(|m| m.name == "Member" && m.attr("Name").as_deref() == Some(name))
                {
                    let mut p = sp.clone();
                    p.push(si);
                    p.push(mi);
                    return Some(p);
                }
            }
            None
        };
        let fp = find(self, from);
        let collides = self
            .top_level_names()
            .iter()
            .any(|n| n.eq_ignore_ascii_case(to) && n != from);
        let Some(fp) = fp else {
            if find(self, to).is_some() {
                return Ok(EditOutcome {
                    note: Some(format!(
                        "'{from}' not declared and '{to}' exists: already renamed"
                    )),
                    ..Default::default()
                });
            }
            return Err(err(
                "SYMBOL_NOT_FOUND",
                format!("'{from}' is not declared in the block interface"),
            ));
        };
        if from == to {
            return Ok(EditOutcome::default());
        }
        if collides {
            return Err(err("NAME_COLLISION", format!("'{to}' is already declared")));
        }
        let mut out = EditOutcome::default();
        self.el_mut(&fp).set_attr("Name", to);
        out.push(
            ChangeKind::Modified,
            format!("interface.{from}"),
            Some(from.into()),
            Some(to.into()),
        );
        let nets = self.network_paths();
        for (i, np) in nets.iter().enumerate() {
            let mut n = 0usize;
            self.el_mut(np).walk_mut(&mut |e| {
                if matches!(e.name.as_str(), "Access" | "Instance")
                    && e.attr("Scope").as_deref() == Some("LocalVariable")
                {
                    let target = if e.name == "Access" {
                        e.child_mut("Symbol")
                    } else {
                        Some(e)
                    };
                    if let Some(t) = target
                        && let Some(c) = t.elements_mut().find(|c| c.name == "Component")
                        && c.attr("Name").as_deref() == Some(from)
                    {
                        c.set_attr("Name", to);
                        n += 1;
                    }
                }
            });
            if n > 0 {
                out.push(
                    ChangeKind::Modified,
                    format!("networks[{i}]"),
                    Some(format!("{n} reference(s) to '{from}'")),
                    Some(format!("'{to}'")),
                );
            }
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------------------------
    // Comments and attributes
    // -----------------------------------------------------------------------------------------

    fn set_comment(
        &mut self,
        t: &CommentTarget,
        culture: Option<&str>,
        text: &str,
    ) -> Result<EditOutcome, EditError> {
        let c = culture
            .map(str::to_string)
            .unwrap_or_else(|| self.default_culture());
        match t {
            CommentTarget::Block => {
                let bp = self.block_path();
                self.set_mlt(&bp, "Comment", Some(&c), text, "comment")
            }
            CommentTarget::BlockTitle => {
                let bp = self.block_path();
                self.set_mlt(&bp, "Title", Some(&c), text, "title")
            }
            CommentTarget::Network(r) => {
                let (i, p) = self.resolve_network(r)?;
                self.set_mlt(&p, "Comment", Some(&c), text, &format!("networks[{i}].comment"))
            }
            CommentTarget::NetworkTitle(r) => {
                let (i, p) = self.resolve_network(r)?;
                self.set_mlt(&p, "Title", Some(&c), text, &format!("networks[{i}].title"))
            }
            CommentTarget::Member(mp) => {
                let p = self.member_path(mp)?;
                Ok(self.set_comment_element(&p, &c, text, &Self::label(mp), true))
            }
            CommentTarget::Part { network, uid } => {
                let (i, np) = self.resolve_network(network)?;
                let fp = self.flgnet_path(&np)?;
                let pp = self
                    .path_of(&fp, &["Parts"])
                    .ok_or_else(|| err("UID_NOT_FOUND", "network has no parts"))?;
                let k = self.part_index(&pp, uid, &["Part", "Call"])?;
                let mut p = pp;
                p.push(k);
                Ok(self.set_comment_element(&p, &c, text, &format!("networks[{i}].parts[uid={uid}]"), false))
            }
        }
    }

    /// Sets/removes `<name>value</name>` in the `AttributeList` at `al` (alphabetical insert).
    fn set_list_attribute(
        &mut self,
        al: &[usize],
        name: &str,
        value: Option<&str>,
        label: &str,
    ) -> Result<EditOutcome, EditError> {
        if name.is_empty() || name.contains(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')) {
            return Err(err(
                "INVALID_ARGUMENT",
                format!("invalid attribute name '{name}'"),
            ));
        }
        let pos = self.el(al).child_index(name);
        match (pos, value) {
            (Some(k), v) => {
                let mut p = al.to_vec();
                p.push(k);
                let e = self.el(&p);
                if e.element_count() > 0 {
                    return Err(err(
                        "NOT_SUPPORTED",
                        format!("attribute '{name}' is structured; edit it with a dedicated op"),
                    ));
                }
                let before = e.text();
                match v {
                    Some(v) => {
                        if before == v {
                            return Ok(EditOutcome::default());
                        }
                        self.el_mut(&p).set_text(v);
                        Ok(EditOutcome::one(
                            ChangeKind::Modified,
                            format!("{label}.{name}"),
                            Some(before),
                            Some(v.into()),
                        ))
                    }
                    None => {
                        self.xml.remove_at(&p);
                        Ok(EditOutcome::one(
                            ChangeKind::Removed,
                            format!("{label}.{name}"),
                            Some(before),
                            None,
                        ))
                    }
                }
            }
            (None, None) => Ok(EditOutcome::default()),
            (None, Some(v)) => {
                let k = self
                    .el(al)
                    .elements()
                    .position(|e| e.name.as_str() > name)
                    .unwrap_or(self.el(al).element_count());
                self.xml.insert_at(al, k, Element::new(name).with_text(v));
                Ok(EditOutcome::one(
                    ChangeKind::Added,
                    format!("{label}.{name}"),
                    None,
                    Some(v.into()),
                ))
            }
        }
    }

    fn set_attribute(
        &mut self,
        t: &AttributeTarget,
        name: &str,
        value: Option<&str>,
    ) -> Result<EditOutcome, EditError> {
        match t {
            AttributeTarget::Block => {
                if matches!(name, "Interface" | "Name") && value.is_none() {
                    return Err(err("INVALID_ARGUMENT", format!("'{name}' cannot be removed")));
                }
                if name == "Interface" {
                    return Err(err("NOT_SUPPORTED", "use the member ops for the interface"));
                }
                let al = self.block_child("AttributeList");
                self.set_list_attribute(&al, name, value, "attributes")
            }
            AttributeTarget::Network(r) => {
                let (i, p) = self.resolve_network(r)?;
                if name == "NetworkSource" {
                    return Err(err("NOT_SUPPORTED", "use replace_network for the network source"));
                }
                let al = self
                    .path_of(&p, &["AttributeList"])
                    .ok_or_else(|| err("UNSUPPORTED_STRUCTURE", "compile unit without AttributeList"))?;
                self.set_list_attribute(&al, name, value, &format!("networks[{i}]"))
            }
            AttributeTarget::Part { network, uid } => {
                if matches!(name, "UId" | "Name") {
                    return Err(err(
                        "INVALID_ARGUMENT",
                        format!("'{name}' cannot be set (use replace_instruction)"),
                    ));
                }
                let (i, np) = self.resolve_network(network)?;
                let fp = self.flgnet_path(&np)?;
                let pp = self
                    .path_of(&fp, &["Parts"])
                    .ok_or_else(|| err("UID_NOT_FOUND", "network has no parts"))?;
                let k = self.part_index(&pp, uid, &["Part", "Call"])?;
                let mut p = pp;
                p.push(k);
                let before = self.el(&p).attr(name);
                if before.as_deref() == value {
                    return Ok(EditOutcome::default());
                }
                match value {
                    Some(v) => self.el_mut(&p).set_attr(name, v),
                    None => {
                        self.el_mut(&p).remove_attr(name);
                    }
                }
                Ok(EditOutcome::one(
                    ChangeKind::Modified,
                    format!("networks[{i}].parts[uid={uid}].@{name}"),
                    before,
                    value.map(str::to_string),
                ))
            }
            AttributeTarget::Member(mp) => {
                let p = self.member_path(mp)?;
                let label = format!("{}.@{name}", Self::label(mp));
                match name {
                    "Name" | "Datatype" => Err(err(
                        "INVALID_ARGUMENT",
                        format!("use rename_symbol/change_type for '{name}'"),
                    )),
                    "Version" | "Remanence" | "Accessibility" | "Informative" => {
                        if let Some(v) = value {
                            let ok = match name {
                                "Remanence" => REMANENCE.contains(&v),
                                "Accessibility" => ACCESSIBILITY.contains(&v),
                                "Informative" => matches!(v, "true" | "false"),
                                _ => !v.is_empty(),
                            };
                            if !ok {
                                return Err(err(
                                    "INVALID_ARGUMENT",
                                    format!("invalid value '{v}' for {name}"),
                                ));
                            }
                        }
                        let before = self.el(&p).attr(name);
                        if before.as_deref() == value {
                            return Ok(EditOutcome::default());
                        }
                        match value {
                            Some(v) => self.el_mut(&p).set_attr(name, v),
                            None => {
                                self.el_mut(&p).remove_attr(name);
                            }
                        }
                        Ok(EditOutcome::one(
                            ChangeKind::Modified,
                            label,
                            before,
                            value.map(str::to_string),
                        ))
                    }
                    _ => {
                        let v = match value {
                            Some("true") => Some(true),
                            Some("false") => Some(false),
                            None => None,
                            Some(o) => {
                                return Err(err(
                                    "INVALID_ARGUMENT",
                                    format!("member attribute '{name}' is boolean, got '{o}'"),
                                ));
                            }
                        };
                        let before = canon(self.el(&p));
                        self.set_member_bool_attr(&p, name, v);
                        let after = canon(self.el(&p));
                        if before == after {
                            return Ok(EditOutcome::default());
                        }
                        Ok(EditOutcome::one(
                            ChangeKind::Modified,
                            label,
                            Some(before),
                            Some(after),
                        ))
                    }
                }
            }
        }
    }
}
