//! Symbol resolution: the symbol table, every reference (declarations, uses, calls, type uses,
//! parameters) and resolved calls. Built once per [`Project`] (blocks in parallel) and shared by
//! all analyses.

use std::collections::BTreeMap;
use std::fmt;

use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::body::norm_pin;
use crate::model::{
    AccessKind, Block, BlockKind, CallTarget, Location, Member, Operand, Project, Scope, SourceFormat, Span,
    find_member, type_ref,
};

/// Owner of a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OwnerKind {
    /// Block interface (FB/FC/OB) or DB.
    Block,
    /// PLC data type.
    Udt,
}

/// A project-level symbol. String form (`id`): `tag:<name>`, `block:<name>`, `udt:<name>`,
/// `member:block:<owner>/<a.b>`, `member:udt:<owner>/<a.b>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Symbol {
    /// PLC tag.
    Tag {
        /// Name.
        name: String,
    },
    /// Block (OB/FB/FC/DB).
    Block {
        /// Name.
        name: String,
    },
    /// PLC data type.
    Udt {
        /// Name.
        name: String,
    },
    /// Interface / DB / UDT member.
    Member {
        /// Owner kind.
        owner_kind: OwnerKind,
        /// Owner name.
        owner: String,
        /// Member path inside the owner (`a.b`).
        path: String,
    },
}

impl Symbol {
    /// Parses the string form.
    pub fn parse(s: &str) -> Option<Self> {
        let (k, rest) = s.split_once(':')?;
        match k {
            "tag" => Some(Self::Tag { name: rest.into() }),
            "block" => Some(Self::Block { name: rest.into() }),
            "udt" => Some(Self::Udt { name: rest.into() }),
            "member" => {
                let (ok, rest) = rest.split_once(':')?;
                let (owner, path) = rest.split_once('/')?;
                let owner_kind = match ok {
                    "block" => OwnerKind::Block,
                    "udt" => OwnerKind::Udt,
                    _ => return None,
                };
                Some(Self::Member {
                    owner_kind,
                    owner: owner.into(),
                    path: path.into(),
                })
            }
            _ => None,
        }
    }

    /// String form.
    pub fn id(&self) -> String {
        self.to_string()
    }

    /// Simple name (last path segment for members).
    pub fn name(&self) -> &str {
        match self {
            Self::Tag { name } | Self::Block { name } | Self::Udt { name } => name,
            Self::Member { path, .. } => path.rsplit('.').next().unwrap_or(path),
        }
    }

    fn member(owner_kind: OwnerKind, owner: &str, path: &str) -> Self {
        Self::Member {
            owner_kind,
            owner: owner.into(),
            path: path.into(),
        }
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tag { name } => write!(f, "tag:{name}"),
            Self::Block { name } => write!(f, "block:{name}"),
            Self::Udt { name } => write!(f, "udt:{name}"),
            Self::Member {
                owner_kind: OwnerKind::Block,
                owner,
                path,
            } => write!(f, "member:block:{owner}/{path}"),
            Self::Member {
                owner_kind: OwnerKind::Udt,
                owner,
                path,
            } => write!(f, "member:udt:{owner}/{path}"),
        }
    }
}

/// Kind of a reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    /// The declaration.
    Declaration,
    /// A copy of the declaration (SimaticML expanded instance / IDB interface).
    DeclarationCopy,
    /// Read.
    Read,
    /// Write.
    Write,
    /// Read and write.
    ReadWrite,
    /// Used as call instance.
    Instance,
    /// Called.
    Call,
    /// Used as a data type (member type, tag type).
    TypeUse,
    /// Named as the FB / UDT of a DB.
    InstanceOf,
    /// DB start value.
    Init,
    /// Parameter name at a call site.
    Parameter,
    /// Use with unknown direction (unverified format).
    Unknown,
}

impl From<AccessKind> for RefKind {
    fn from(k: AccessKind) -> Self {
        match k {
            AccessKind::Read => Self::Read,
            AccessKind::Write => Self::Write,
            AccessKind::ReadWrite => Self::ReadWrite,
            AccessKind::Instance => Self::Instance,
            AccessKind::Init => Self::Init,
            AccessKind::Unknown => Self::Unknown,
        }
    }
}

/// A reference to a symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reference {
    /// Symbol.
    pub symbol: Symbol,
    /// Kind.
    pub kind: RefKind,
    /// Where.
    pub location: Location,
    /// Source format of the file.
    pub format: SourceFormat,
    /// Context (operand text, call, declaration).
    pub text: String,
    /// Span of the name to edit on rename (absent when there is no textual occurrence).
    #[serde(skip)]
    pub span: Option<Span>,
    /// Network content comes from an unverified format.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub unverified: bool,
}

/// A resolved operand use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Use {
    /// Block containing the use.
    pub block: String,
    /// Operand text.
    pub operand: String,
    /// Scope of the operand.
    pub scope: Scope,
    /// Access kind (call parameters refined with the callee interface).
    pub kind: AccessKind,
    /// Where.
    pub location: Location,
    /// Deepest resolved symbol.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<Symbol>,
    /// Instruction / call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instr: Option<String>,
}

/// A resolved call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolvedCall {
    /// Calling block.
    pub caller: String,
    /// Called user block, when it is in the export set (or named by SimaticML `CallInfo`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callee: Option<String>,
    /// Instruction / system block name, for non-user calls.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    /// Instance text (`"IDB"`, `#inst`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// Instance DB name for single-instance calls.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_db: Option<String>,
    /// True when the callee is not in the export set.
    pub external: bool,
    /// Where.
    pub location: Location,
}

/// Symbol table entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SymbolInfo {
    /// Symbol.
    pub symbol: Symbol,
    /// Data type / block kind.
    pub datatype: String,
    /// Section (members) / address (tags).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Declaration.
    pub declared_at: Location,
}

/// The resolved project.
pub struct Index<'p> {
    /// Project.
    pub project: &'p Project,
    /// Symbol table (sorted by id).
    pub symbols: Vec<SymbolInfo>,
    /// All references.
    pub refs: Vec<Reference>,
    /// All operand uses.
    pub uses: Vec<Use>,
    /// All calls.
    pub calls: Vec<ResolvedCall>,
}

enum Cur<'p> {
    Members {
        owner_kind: OwnerKind,
        owner: String,
        base: String,
        members: &'p [Member],
    },
    None,
}

/// XML attribute escaping as TIA writes it (`"` → `&quot;`).
pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Span of `name` inside the type text at `type_span` (for type renames).
fn type_name_span(src_type: &str, type_span: Option<Span>, name: &str) -> Option<Span> {
    let ts = type_span?;
    let cands = [
        format!("\"{name}\""),
        format!("&quot;{name}&quot;"),
        format!("_.{name}"),
    ];
    for c in &cands {
        if let Some(off) = src_type.find(c.as_str()) {
            let (s, e) = if c.starts_with("_.") {
                (off + 2, off + c.len())
            } else {
                (off, off + c.len())
            };
            return Some(Span {
                start: ts.start + s,
                end: ts.start + e,
                line: ts.line,
                col: ts.col + s as u32,
            });
        }
    }
    None
}

impl<'p> Index<'p> {
    /// Resolves everything.
    pub fn build(project: &'p Project) -> Self {
        let mut ix = Index {
            project,
            symbols: Vec::new(),
            refs: Vec::new(),
            uses: Vec::new(),
            calls: Vec::new(),
        };
        ix.symbols = ix.symbol_table();
        let per_block: Vec<(Vec<Reference>, Vec<Use>, Vec<ResolvedCall>)> =
            project.blocks.par_iter().map(|b| ix.block_refs(b)).collect();
        for (r, u, c) in per_block {
            ix.refs.extend(r);
            ix.uses.extend(u);
            ix.calls.extend(c);
        }
        for t in &project.udts {
            ix.refs.push(Reference {
                symbol: Symbol::Udt { name: t.name.clone() },
                kind: RefKind::Declaration,
                location: Location {
                    file: t.file.clone(),
                    unit: t.name.clone(),
                    network: None,
                    line: t.line,
                    part: None,
                },
                format: t.format,
                text: format!("TYPE {}", t.name),
                span: t.name_span,
                unverified: false,
            });
            let mut out = Vec::new();
            ix.member_decls(
                &t.members,
                OwnerKind::Udt,
                &t.name,
                "",
                &t.file,
                &t.name,
                t.format,
                false,
                &mut out,
            );
            ix.refs.extend(out);
        }
        for tt in &project.tag_tables {
            for tag in &tt.tags {
                let location = Location {
                    file: tt.file.clone(),
                    unit: tt.name.clone(),
                    network: None,
                    line: None,
                    part: None,
                };
                ix.refs.push(Reference {
                    symbol: Symbol::Tag {
                        name: tag.name.clone(),
                    },
                    kind: RefKind::Declaration,
                    location: location.clone(),
                    format: SourceFormat::TagsJson,
                    text: format!("{} : {} {}", tag.name, tag.datatype, tag.address),
                    span: None,
                    unverified: false,
                });
                if let Some(t) =
                    type_ref(&tag.datatype).or_else(|| project.udt(&tag.datatype).map(|u| u.name.clone()))
                    && project.udt(&t).is_some()
                {
                    ix.refs.push(Reference {
                        symbol: Symbol::Udt { name: t },
                        kind: RefKind::TypeUse,
                        location,
                        format: SourceFormat::TagsJson,
                        text: format!("tag {}", tag.name),
                        span: None,
                        unverified: false,
                    });
                }
            }
        }
        ix
    }

    fn symbol_table(&self) -> Vec<SymbolInfo> {
        let p = self.project;
        let mut out = Vec::new();
        for tt in &p.tag_tables {
            for t in &tt.tags {
                out.push(SymbolInfo {
                    symbol: Symbol::Tag { name: t.name.clone() },
                    datatype: t.datatype.clone(),
                    detail: Some(t.address.clone()).filter(|a| !a.is_empty()),
                    declared_at: Location {
                        file: tt.file.clone(),
                        unit: tt.name.clone(),
                        network: None,
                        line: None,
                        part: None,
                    },
                });
            }
        }
        fn members(
            out: &mut Vec<SymbolInfo>,
            ms: &[Member],
            ok: OwnerKind,
            owner: &str,
            base: &str,
            file: &str,
        ) {
            for m in ms {
                let path = if base.is_empty() {
                    m.name.clone()
                } else {
                    format!("{base}.{}", m.name)
                };
                out.push(SymbolInfo {
                    symbol: Symbol::member(ok, owner, &path),
                    datatype: m.datatype.clone(),
                    detail: Some(m.section.clone()),
                    declared_at: Location {
                        file: file.into(),
                        unit: owner.into(),
                        network: None,
                        line: m.line,
                        part: None,
                    },
                });
                if m.type_ref().is_none() {
                    members(out, &m.children, ok, owner, &path, file);
                }
            }
        }
        for b in &p.blocks {
            out.push(SymbolInfo {
                symbol: Symbol::Block { name: b.name.clone() },
                datatype: b.kind.as_str().into(),
                detail: b.db_type.clone(),
                declared_at: b.location(),
            });
            members(&mut out, &b.members, OwnerKind::Block, &b.name, "", &b.file);
        }
        for t in &p.udts {
            out.push(SymbolInfo {
                symbol: Symbol::Udt { name: t.name.clone() },
                datatype: "UDT".into(),
                detail: None,
                declared_at: Location {
                    file: t.file.clone(),
                    unit: t.name.clone(),
                    network: None,
                    line: t.line,
                    part: None,
                },
            });
            members(&mut out, &t.members, OwnerKind::Udt, &t.name, "", &t.file);
        }
        out.sort_by_key(|a| a.symbol.id());
        out
    }

    /// Members reachable from a member's type.
    fn after_member(&self, m: &'p Member, ok: OwnerKind, owner: &str, path: &str) -> Cur<'p> {
        if let Some(t) = m.type_ref() {
            if let Some(b) = self.project.block(&t) {
                return Cur::Members {
                    owner_kind: OwnerKind::Block,
                    owner: b.name.clone(),
                    base: String::new(),
                    members: &b.members,
                };
            }
            if let Some(u) = self.project.udt(&t) {
                return Cur::Members {
                    owner_kind: OwnerKind::Udt,
                    owner: u.name.clone(),
                    base: String::new(),
                    members: &u.members,
                };
            }
            return Cur::None;
        }
        if !m.children.is_empty() {
            return Cur::Members {
                owner_kind: ok,
                owner: owner.into(),
                base: path.into(),
                members: &m.children,
            };
        }
        Cur::None
    }

    /// Members of a DB: its FB's / UDT's interface when known, else its own.
    fn db_members(&self, d: &'p Block) -> Cur<'p> {
        if let Some(t) = &d.db_type {
            if let Some(f) = self.project.block(t) {
                return Cur::Members {
                    owner_kind: OwnerKind::Block,
                    owner: f.name.clone(),
                    base: String::new(),
                    members: &f.members,
                };
            }
            if let Some(u) = self.project.udt(t) {
                return Cur::Members {
                    owner_kind: OwnerKind::Udt,
                    owner: u.name.clone(),
                    base: String::new(),
                    members: &u.members,
                };
            }
        }
        Cur::Members {
            owner_kind: OwnerKind::Block,
            owner: d.name.clone(),
            base: String::new(),
            members: &d.members,
        }
    }

    /// Resolves each component of `op` used inside `block` (`None` where resolution stops).
    pub fn resolve(&self, block: &'p Block, op: &Operand) -> Vec<Option<Symbol>> {
        let mut out = Vec::with_capacity(op.components.len());
        let mut cur = Cur::None;
        for (i, c) in op.components.iter().enumerate() {
            if i == 0 {
                match op.scope {
                    Scope::Local => {
                        let m = find_member(&block.members, &c.name);
                        match m {
                            Some(m) => {
                                out.push(Some(Symbol::member(OwnerKind::Block, &block.name, &m.name)));
                                cur = self.after_member(m, OwnerKind::Block, &block.name, &m.name);
                            }
                            None => out.push(None),
                        }
                    }
                    Scope::Global => {
                        if let Some((_, tag)) = self.project.tag(&c.name) {
                            out.push(Some(Symbol::Tag {
                                name: tag.name.clone(),
                            }));
                            cur = type_ref(&tag.datatype)
                                .or_else(|| Some(tag.datatype.clone()))
                                .and_then(|t| self.project.udt(&t))
                                .map(|u| Cur::Members {
                                    owner_kind: OwnerKind::Udt,
                                    owner: u.name.clone(),
                                    base: String::new(),
                                    members: &u.members,
                                })
                                .unwrap_or(Cur::None);
                        } else if let Some(d) = self.project.block(&c.name) {
                            out.push(Some(Symbol::Block { name: d.name.clone() }));
                            cur = self.db_members(d);
                        } else {
                            out.push(None);
                        }
                    }
                    Scope::Absolute => out.push(None),
                }
                continue;
            }
            let next = match &cur {
                Cur::Members {
                    owner_kind,
                    owner,
                    base,
                    members,
                } => find_member(members, &c.name).map(|m| {
                    let path = if base.is_empty() {
                        m.name.clone()
                    } else {
                        format!("{base}.{}", m.name)
                    };
                    (
                        Symbol::member(*owner_kind, owner, &path),
                        self.after_member(m, *owner_kind, owner, &path),
                    )
                }),
                Cur::None => None,
            };
            match next {
                Some((s, n)) => {
                    out.push(Some(s));
                    cur = n;
                }
                None => {
                    out.push(None);
                    cur = Cur::None;
                }
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn member_decls(
        &self,
        ms: &'p [Member],
        ok: OwnerKind,
        owner: &str,
        base: &str,
        file: &str,
        unit: &str,
        format: SourceFormat,
        copy: bool,
        out: &mut Vec<Reference>,
    ) {
        for m in ms {
            let path = if base.is_empty() {
                m.name.clone()
            } else {
                format!("{base}.{}", m.name)
            };
            let location = Location {
                file: file.into(),
                unit: unit.into(),
                network: None,
                line: m.line,
                part: None,
            };
            out.push(Reference {
                symbol: Symbol::member(ok, owner, &path),
                kind: if copy {
                    RefKind::DeclarationCopy
                } else {
                    RefKind::Declaration
                },
                location: location.clone(),
                format,
                text: format!("{} : {}", m.name, m.datatype),
                span: m.name_span,
                unverified: false,
            });
            match m.type_ref() {
                Some(t) => {
                    let sym = if let Some(b) = self.project.block(&t) {
                        Some((
                            Symbol::Block { name: b.name.clone() },
                            OwnerKind::Block,
                            b.name.clone(),
                        ))
                    } else {
                        self.project.udt(&t).map(|u| {
                            (
                                Symbol::Udt { name: u.name.clone() },
                                OwnerKind::Udt,
                                u.name.clone(),
                            )
                        })
                    };
                    if let Some((sym, tok, tname)) = sym {
                        let ts = m.type_span.and_then(|s| {
                            let raw = if format == SourceFormat::Xml {
                                xml_escape(&m.datatype)
                            } else {
                                m.datatype.clone()
                            };
                            type_name_span(&raw, Some(s), &t)
                        });
                        out.push(Reference {
                            symbol: sym,
                            kind: RefKind::TypeUse,
                            location: location.clone(),
                            format,
                            text: format!("{} : {}", m.name, m.datatype),
                            span: ts,
                            unverified: false,
                        });
                        // Expanded copies of the type's members (SimaticML instance / UDT expansion).
                        self.member_decls(&m.children, tok, &tname, "", file, unit, format, true, out);
                    }
                }
                None => self.member_decls(&m.children, ok, owner, &path, file, unit, format, copy, out),
            }
        }
    }

    fn block_refs(&self, b: &'p Block) -> (Vec<Reference>, Vec<Use>, Vec<ResolvedCall>) {
        let mut refs = Vec::new();
        let mut uses = Vec::new();
        let mut calls = Vec::new();
        refs.push(Reference {
            symbol: Symbol::Block { name: b.name.clone() },
            kind: RefKind::Declaration,
            location: b.location(),
            format: b.format,
            text: format!("{} {}", b.kind.as_str(), b.name),
            span: b.name_span,
            unverified: false,
        });
        // An instance DB's interface (SimaticML) is a copy of its FB's interface.
        let (dok, downer, copy) = match (&b.db_type, b.kind) {
            (Some(t), BlockKind::InstanceDb) if self.project.block(t).is_some() => {
                (OwnerKind::Block, t.clone(), true)
            }
            (Some(t), _) if self.project.udt(t).is_some() => (OwnerKind::Udt, t.clone(), true),
            _ => (OwnerKind::Block, b.name.clone(), false),
        };
        self.member_decls(
            &b.members, dok, &downer, "", &b.file, &b.name, b.format, copy, &mut refs,
        );
        if let Some(t) = &b.db_type {
            let sym = if let Some(f) = self.project.block(t) {
                Some(Symbol::Block { name: f.name.clone() })
            } else {
                self.project.udt(t).map(|u| Symbol::Udt { name: u.name.clone() })
            };
            if let Some(sym) = sym {
                refs.push(Reference {
                    symbol: sym,
                    kind: RefKind::InstanceOf,
                    location: b.location(),
                    format: b.format,
                    text: format!("{} of {}", b.name, t),
                    span: b.db_type_span,
                    unverified: false,
                });
            }
        }
        for init in &b.inits {
            let mut cur = self.db_members(b);
            for c in &init.operand.components {
                let next = match &cur {
                    Cur::Members {
                        owner_kind,
                        owner,
                        base,
                        members,
                    } => find_member(members, &c.name).map(|m| {
                        let path = if base.is_empty() {
                            m.name.clone()
                        } else {
                            format!("{base}.{}", m.name)
                        };
                        (
                            Symbol::member(*owner_kind, owner, &path),
                            self.after_member(m, *owner_kind, owner, &path),
                        )
                    }),
                    Cur::None => None,
                };
                let Some((s, n)) = next else { break };
                refs.push(Reference {
                    symbol: s,
                    kind: RefKind::Init,
                    location: init.location.clone(),
                    format: b.format,
                    text: init.operand.text(),
                    span: c.span,
                    unverified: false,
                });
                cur = n;
            }
        }
        for n in &b.networks {
            // Calls first: they refine the access kinds of their parameters.
            let mut inout_pins: Vec<(Option<u32>, String)> = Vec::new();
            for c in &n.calls {
                let rc = self.resolve_call(b, c);
                if let Some(callee) = rc.callee.as_ref().and_then(|x| self.project.block(x)) {
                    let callee_name = callee.name.clone();
                    // Call reference (the callee name at the call site, when it names the callee).
                    let span_names_callee = match &c.target {
                        CallTarget::Block { name } | CallTarget::Global { name } => {
                            name.eq_ignore_ascii_case(&callee_name)
                        }
                        _ => false,
                    };
                    refs.push(Reference {
                        symbol: Symbol::Block {
                            name: callee_name.clone(),
                        },
                        kind: RefKind::Call,
                        location: c.location.clone(),
                        format: b.format,
                        text: format!("call {callee_name}"),
                        span: if span_names_callee { c.callee_span } else { None },
                        unverified: n.unverified,
                    });
                    for a in &c.args {
                        let Some(pn) = &a.name else { continue };
                        let Some(m) = find_member(&callee.members, pn) else {
                            continue;
                        };
                        if !matches!(m.section.as_str(), "Input" | "Output" | "InOut") {
                            continue;
                        }
                        if m.section == "InOut" {
                            inout_pins.push((c.location.line, norm_pin(pn)));
                        }
                        let sym = Symbol::member(OwnerKind::Block, &callee_name, &m.name);
                        let mut spans: Vec<Option<Span>> = vec![a.name_span];
                        spans.extend(c.pin_spans.iter().filter(|(p, _)| p == pn).map(|(_, s)| Some(*s)));
                        for sp in spans {
                            refs.push(Reference {
                                symbol: sym.clone(),
                                kind: RefKind::Parameter,
                                location: c.location.clone(),
                                format: b.format,
                                text: format!("{callee_name}.{pn}"),
                                span: sp,
                                unverified: n.unverified,
                            });
                        }
                    }
                }
                if let Some(idb) = &rc.instance_db {
                    // `"IDB"(...)` in SCL/SD, `CallInfo/Instance` (global) in SimaticML: a use of the
                    // instance DB.
                    let span = match &c.target {
                        CallTarget::Global { name } if name.eq_ignore_ascii_case(idb) => Some(c.callee_span),
                        CallTarget::Block { .. } => {
                            Some(c.instance.as_ref().and_then(|i| i.components[0].span))
                        }
                        _ => None,
                    };
                    if let Some(span) = span {
                        refs.push(Reference {
                            symbol: Symbol::Block { name: idb.clone() },
                            kind: RefKind::Instance,
                            location: c.location.clone(),
                            format: b.format,
                            text: format!("\"{idb}\"(...)"),
                            span,
                            unverified: n.unverified,
                        });
                        uses.push(Use {
                            block: b.name.clone(),
                            operand: format!("\"{idb}\""),
                            scope: Scope::Global,
                            kind: AccessKind::Instance,
                            location: c.location.clone(),
                            symbol: Some(Symbol::Block { name: idb.clone() }),
                            instr: rc.callee.clone().map(|x| format!("call:{x}")),
                        });
                    }
                }
                calls.push(rc);
            }
            for a in &n.accesses {
                let chain = self.resolve(b, &a.operand);
                let mut kind = a.kind;
                if b.format != SourceFormat::Xml
                    && kind == AccessKind::Read
                    && a.instr.as_deref().is_some_and(|i| i.starts_with("call:"))
                    && let Some(pin) = &a.pin
                    && inout_pins.iter().any(|(l, p)| *l == a.location.line && p == pin)
                {
                    kind = AccessKind::ReadWrite;
                }
                for (i, s) in chain.iter().enumerate() {
                    let Some(s) = s else { continue };
                    refs.push(Reference {
                        symbol: s.clone(),
                        kind: kind.into(),
                        location: a.location.clone(),
                        format: b.format,
                        text: a.operand.text(),
                        span: a.operand.components[i].span,
                        unverified: n.unverified,
                    });
                }
                uses.push(Use {
                    block: b.name.clone(),
                    operand: a.operand.text(),
                    scope: a.operand.scope,
                    kind,
                    location: a.location.clone(),
                    symbol: chain.iter().rev().find_map(|s| s.clone()),
                    instr: a.instr.clone(),
                });
            }
        }
        (refs, uses, calls)
    }

    /// Resolves the callee of a call site in `b`.
    pub fn resolve_call(&self, b: &'p Block, c: &crate::model::CallSite) -> ResolvedCall {
        let mut rc = ResolvedCall {
            caller: b.name.clone(),
            callee: None,
            instruction: None,
            instance: c.instance.as_ref().map(|i| i.text()),
            instance_db: None,
            external: false,
            location: c.location.clone(),
        };
        match &c.target {
            CallTarget::Block { name } => {
                rc.callee = Some(
                    self.project
                        .block(name)
                        .map(|x| x.name.clone())
                        .unwrap_or_else(|| name.clone()),
                );
                rc.external = self.project.block(name).is_none();
                if let Some(i) = &c.instance
                    && i.scope == Scope::Global
                    && i.components.len() == 1
                {
                    rc.instance_db = Some(i.root().to_string());
                }
            }
            CallTarget::Global { name } => match self.project.block(name) {
                Some(x) if x.kind.is_code() => rc.callee = Some(x.name.clone()),
                Some(x) => {
                    rc.instance_db = Some(x.name.clone());
                    rc.instance = Some(format!("\"{}\"", x.name));
                    match &x.db_type {
                        Some(f) => {
                            rc.external = self.project.block(f).is_none();
                            rc.callee = Some(
                                self.project
                                    .block(f)
                                    .map(|y| y.name.clone())
                                    .unwrap_or_else(|| f.clone()),
                            );
                        }
                        None => {
                            rc.external = true;
                        }
                    }
                }
                None => {
                    rc.callee = Some(name.clone());
                    rc.external = true;
                }
            },
            CallTarget::Instance => {
                let t = c.instance.as_ref().and_then(|i| self.instance_type(b, i));
                match t {
                    Some(t) if self.project.block(&t).is_some() => {
                        rc.callee = self.project.block(&t).map(|x| x.name.clone())
                    }
                    Some(t) => rc.instruction = Some(t),
                    None => rc.external = true,
                }
            }
            CallTarget::Instruction { name } => rc.instruction = Some(name.clone()),
        }
        rc
    }

    /// Data type name of an instance operand (`#inst` → its FB / system FB type).
    fn instance_type(&self, b: &'p Block, op: &Operand) -> Option<String> {
        let mut members: &'p [Member] = match op.scope {
            Scope::Local => &b.members,
            Scope::Global => match self.db_members(self.project.block(op.root())?) {
                Cur::Members { members, .. } => members,
                Cur::None => return None,
            },
            Scope::Absolute => return None,
        };
        let comps = if op.scope == Scope::Global {
            &op.components[1..]
        } else {
            &op.components[..]
        };
        let mut dt = None;
        for (i, c) in comps.iter().enumerate() {
            let m = find_member(members, &c.name)?;
            if i + 1 == comps.len() {
                dt = Some(m.type_ref().unwrap_or_else(|| m.datatype.clone()));
                break;
            }
            members = match m.type_ref().and_then(|t| {
                self.project
                    .block(&t)
                    .map(|x| &x.members[..])
                    .or(self.project.udt(&t).map(|u| &u.members[..]))
            }) {
                Some(ms) => ms,
                None => &m.children,
            };
        }
        dt
    }

    /// References to `symbol`.
    pub fn references(&self, symbol: &Symbol) -> Vec<&Reference> {
        let mut v: Vec<&Reference> = self.refs.iter().filter(|r| &r.symbol == symbol).collect();
        v.sort_by(|a, b| a.location.cmp(&b.location).then(a.kind.cmp(&b.kind)));
        v
    }

    /// Reference counts by symbol (declarations excluded).
    pub fn use_counts(&self) -> BTreeMap<Symbol, usize> {
        let mut m = BTreeMap::new();
        for r in &self.refs {
            if !matches!(r.kind, RefKind::Declaration | RefKind::DeclarationCopy) {
                *m.entry(r.symbol.clone()).or_insert(0) += 1;
            }
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_ids_round_trip() {
        for s in [
            "tag:Start",
            "block:FB_Motor",
            "udt:UDT_Motor",
            "member:block:FB_Motor/Running",
            "member:udt:U/a.b",
        ] {
            assert_eq!(Symbol::parse(s).unwrap().id(), s);
        }
        assert!(Symbol::parse("member:x:y/z").is_none());
        assert!(Symbol::parse("nope").is_none());
    }

    #[test]
    fn type_name_spans() {
        let s = Span {
            start: 100,
            end: 120,
            line: 3,
            col: 5,
        };
        let x = type_name_span("Array[0..1] of \"U\"", Some(s), "U").unwrap();
        assert_eq!((x.start, x.end), (115, 118));
        let x = type_name_span("_.FB", Some(s), "FB").unwrap();
        assert_eq!((x.start, x.end), (102, 104));
        let x = type_name_span("&quot;FB&quot;", Some(s), "FB").unwrap();
        assert_eq!((x.start, x.end), (100, 114));
    }
}
