//! M6 on the fake model: generic attribute writes, `object.invoke` on a small closed member set,
//! and a project library with master copies plus one read-only fake global library.
//!
//! Everything here is FAKE: member ids follow the C# XML-doc id form of the real worker
//! (`M:Ns.Type.Method(ArgTypes)`, `P:Ns.Type.Property`) only so that the MCP class policy can be
//! exercised; the names of the fake library and its type are invented and marked as fake.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tia_protocol::{
    ErrorCode, GlobalLibraryEntry, InvokeParams, InvokeResult, LibInstantiateResult, LibListResult,
    LibMasterCopiesResult, LibTypeInfo, LibTypeVersionInfo, LibTypesResult, LibraryInfo, LibraryKind,
    MasterCopyInfo, ObjectPath, ParameterInfo, PathChangedResult, SetAttributesResult, SetTagParams,
};

use crate::error::{FakeError, FakeResult};
use crate::model::{Block, FakeProject, Node, Udt};
use crate::model_m2::insert_sorted;

pub(crate) const PROJECT_LIBRARY: &str = "Project library";
pub(crate) const GLOBAL_LIBRARIES: &str = "Global libraries";
pub(crate) const MASTER_COPIES: &str = "Master copies";
pub(crate) const TYPES: &str = "Types";
/// The one global library the fake knows (a "system" library, read-only).
pub(crate) const FAKE_GLOBAL: &str = "FAKE system library";
const FAKE_GLOBAL_TYPE: &str = "FAKE_Type";

/// Content of a master copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MasterContent {
    Block(Box<Block>),
    Udt(Udt),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasterCopy {
    pub name: String,
    pub content: MasterContent,
}

fn p(s: &str) -> ObjectPath {
    ObjectPath::parse(s).expect("static path")
}

fn lib_path(segs: &[&str]) -> ObjectPath {
    ObjectPath::from_segments(segs.iter().copied()).expect("library path")
}

fn type_ns(kind: &str) -> &'static str {
    match kind {
        "PlcTag" | "PlcTagTable" => "Siemens.Engineering.SW.Tags",
        "PlcType" => "Siemens.Engineering.SW.Types",
        "Device" | "DeviceItem" => "Siemens.Engineering.HW",
        "Project" => "Siemens.Engineering",
        _ => "Siemens.Engineering.SW.Blocks",
    }
}

impl FakeProject {
    fn library_kind(&self, library: &ObjectPath) -> FakeResult<LibraryKind> {
        let segs = library.segments();
        match segs {
            [a] if a == PROJECT_LIBRARY => Ok(LibraryKind::Project),
            [a, b]
                if a == GLOBAL_LIBRARIES && b == FAKE_GLOBAL && self.open_globals.contains(FAKE_GLOBAL) =>
            {
                Ok(LibraryKind::Global)
            }
            _ => Err(FakeError::not_found(library).with_hint(
                "libraries: `Project library` or `Global libraries/<name>` of an open global library",
            )),
        }
    }

    pub fn lib_list(&self) -> LibListResult {
        let mut libraries = vec![LibraryInfo {
            name: PROJECT_LIBRARY.into(),
            kind: LibraryKind::Project,
            path: p(PROJECT_LIBRARY),
            file: None,
            read_only: false,
        }];
        let open = self.open_globals.contains(FAKE_GLOBAL);
        if open {
            libraries.push(self.fake_global_info());
        }
        LibListResult {
            libraries,
            available: vec![GlobalLibraryEntry {
                name: FAKE_GLOBAL.into(),
                file: None,
                system: true,
                open,
            }],
        }
    }

    fn fake_global_info(&self) -> LibraryInfo {
        LibraryInfo {
            name: FAKE_GLOBAL.into(),
            kind: LibraryKind::Global,
            path: lib_path(&[GLOBAL_LIBRARIES, FAKE_GLOBAL]),
            file: None,
            read_only: true,
        }
    }

    pub fn lib_open_global(&mut self, file: Option<&str>, name: Option<&str>) -> FakeResult<LibraryInfo> {
        match (file, name) {
            (None, Some(n)) if n == FAKE_GLOBAL => {
                self.open_globals.insert(FAKE_GLOBAL.into());
                Ok(self.fake_global_info())
            }
            (None, Some(n)) => Err(FakeError::new(
                ErrorCode::NotFound,
                format!("global library `{n}` is not available"),
            )
            .with_details(json!({ "name": n }))),
            (Some(f), None) => Err(FakeError::new(
                ErrorCode::NotFound,
                format!("the fake knows no library file `{f}`"),
            )
            .with_hint(format!("open `{FAKE_GLOBAL}` by name"))),
            _ => Err(FakeError::validation("give exactly one of `file` and `name`")),
        }
    }

    pub fn lib_list_types(&self, library: &ObjectPath) -> FakeResult<LibTypesResult> {
        Ok(match self.library_kind(library)? {
            LibraryKind::Project => LibTypesResult {
                types: Vec::new(),
                folders: Vec::new(),
            },
            LibraryKind::Global => {
                let tp = lib_path(&[GLOBAL_LIBRARIES, FAKE_GLOBAL, TYPES, FAKE_GLOBAL_TYPE]);
                LibTypesResult {
                    types: vec![LibTypeInfo {
                        versions: vec![LibTypeVersionInfo {
                            path: tp.join("1.0.0").expect("version path"),
                            version: "1.0.0".into(),
                            state: "Released".into(),
                        }],
                        path: tp,
                        name: FAKE_GLOBAL_TYPE.into(),
                        type_name: "CodeBlockLibraryType".into(),
                    }],
                    folders: Vec::new(),
                }
            }
        })
    }

    pub fn lib_list_master_copies(&self, library: &ObjectPath) -> FakeResult<LibMasterCopiesResult> {
        Ok(match self.library_kind(library)? {
            LibraryKind::Project => LibMasterCopiesResult {
                master_copies: self
                    .master_copies
                    .iter()
                    .map(|m| MasterCopyInfo {
                        path: lib_path(&[PROJECT_LIBRARY, MASTER_COPIES, &m.name]),
                        name: m.name.clone(),
                    })
                    .collect(),
                folders: Vec::new(),
            },
            LibraryKind::Global => LibMasterCopiesResult {
                master_copies: Vec::new(),
                folders: Vec::new(),
            },
        })
    }

    pub fn lib_create_master_copy(
        &mut self,
        source: &ObjectPath,
        folder: Option<&ObjectPath>,
    ) -> FakeResult<PathChangedResult> {
        let root = lib_path(&[PROJECT_LIBRARY, MASTER_COPIES]);
        if let Some(f) = folder
            && f != &root
        {
            return Err(FakeError::not_found(f).with_hint(format!("the fake has only `{root}`")));
        }
        let (name, content) = match self.resolve(source)? {
            Node::Block { plc, group, block } => {
                let b = self.block(plc, &group, block).clone();
                (b.name.clone(), MasterContent::Block(Box::new(b)))
            }
            Node::Udt { plc, udt } => {
                let u = self.plcs[plc].udts[udt].clone();
                (u.name.clone(), MasterContent::Udt(u))
            }
            other => {
                return Err(FakeError::new(
                    ErrorCode::UnsupportedByApi,
                    format!(
                        "the fake creates master copies of blocks and PLC data types only, not {}",
                        self.kind(&other)
                    ),
                ));
            }
        };
        if self
            .master_copies
            .iter()
            .any(|m| m.name.eq_ignore_ascii_case(&name))
        {
            return Err(FakeError::new(
                ErrorCode::AlreadyExists,
                format!("master copy `{name}` already exists"),
            )
            .with_details(json!({ "path": root.join(&name).map(|x| x.to_string()).unwrap_or_default() })));
        }
        insert_sorted(
            &mut self.master_copies,
            MasterCopy {
                name: name.clone(),
                content,
            },
            |m| &m.name,
        );
        Ok(PathChangedResult {
            changed: true,
            path: root
                .join(&name)
                .map_err(|e| FakeError::validation(e.to_string()))?,
        })
    }

    pub fn lib_instantiate(
        &mut self,
        source: &ObjectPath,
        target: &ObjectPath,
    ) -> FakeResult<LibInstantiateResult> {
        let segs = source.segments();
        let mc = match segs {
            [a, b, n] if a == PROJECT_LIBRARY && b == MASTER_COPIES => {
                self.master_copies.iter().find(|m| &m.name == n).cloned()
            }
            _ => None,
        }
        .ok_or_else(|| {
            if segs.first().map(String::as_str) == Some(GLOBAL_LIBRARIES) {
                FakeError::new(
                    ErrorCode::UnsupportedByApi,
                    "the fake instantiates master copies of the project library only",
                )
            } else {
                FakeError::not_found(source)
            }
        })?;
        let created = match (mc.content, self.resolve(target)?) {
            (MasterContent::Block(b), Node::BlockGroup { plc, group }) => {
                if let Some(l) = self.locate_block(plc, &b.name) {
                    return Err(FakeError::new(
                        ErrorCode::AlreadyExists,
                        format!("block `{}` already exists", b.name),
                    )
                    .with_details(json!({ "path": self.block_path_of(plc, &l).to_string() })));
                }
                let name = b.name.clone();
                insert_sorted(&mut self.group_mut(plc, &group).blocks, *b, |x| &x.name);
                let l = self.locate_block(plc, &name).expect("just inserted");
                self.block_path_of(plc, &l)
            }
            (MasterContent::Udt(u), Node::TypeFolder { plc }) => {
                if self.find_udt(plc, &u.name).is_some() {
                    return Err(FakeError::new(
                        ErrorCode::AlreadyExists,
                        format!("PLC data type `{}` already exists", u.name),
                    ));
                }
                let name = u.name.clone();
                insert_sorted(&mut self.plcs[plc].udts, u, |x| &x.name);
                self.udt_path(plc, &name)
            }
            (_, other) => {
                return Err(FakeError::wrong_kind(
                    target,
                    "a group that takes this master copy",
                    self.kind(&other),
                ));
            }
        };
        Ok(LibInstantiateResult {
            changed: true,
            created: vec![created],
        })
    }

    /// `object.set_attributes` (fake): block Name / Number, tag fields, constant Value.
    pub fn set_attributes(
        &mut self,
        path: &ObjectPath,
        service: Option<&str>,
        values: &std::collections::BTreeMap<String, Value>,
    ) -> FakeResult<SetAttributesResult> {
        if let Some(s) = service {
            return Err(FakeError::new(
                ErrorCode::NotFound,
                format!("`{path}` has no service `{s}` in the fake"),
            ));
        }
        let text = |k: &str, v: &Value| -> FakeResult<String> {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| FakeError::validation(format!("attribute `{k}` needs a string")))
        };
        // A user constant (`<table>/<constant>`): only Value is writable here.
        if self.resolve(path).is_err()
            && let Some(parent) = path.parent()
            && let Ok(Node::TagTable { plc, table }) = self.resolve(&parent)
            && let Some(ci) = self.plcs[plc].tag_tables[table]
                .constants
                .iter()
                .position(|c| c.name == path.name())
        {
            let mut out = std::collections::BTreeMap::new();
            for (k, v) in values {
                if k != "Value" {
                    return Err(FakeError::validation(format!(
                        "attribute `{k}` of a user constant is not writable in the fake"
                    )));
                }
                let s = text(k, v)?;
                self.plcs[plc].tag_tables[table].constants[ci].value = s.clone();
                out.insert(k.clone(), json!(s));
            }
            return Ok(SetAttributesResult {
                changed: true,
                values: out,
            });
        }
        let node = self.resolve(path)?;
        let mut cur = path.clone();
        for (k, v) in values {
            match (&node, k.as_str()) {
                (Node::Block { .. }, "Name") => {
                    cur = self.rename_block(&cur, &text(k, v)?)?.path;
                }
                (Node::Block { .. }, "AutoNumber") if v.is_boolean() => {}
                (Node::Block { plc, group, block }, "Number") => {
                    let n = v
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(|| FakeError::validation("Number needs a non-negative integer"))?;
                    let (plc, block) = (*plc, *block);
                    let group = group.clone();
                    self.group_mut(plc, &group).blocks[block].number = n;
                }
                (Node::Tag { .. }, "DataTypeName" | "LogicalAddress") => {
                    let parent = path.parent().expect("tag has a table");
                    let s = text(k, v)?;
                    let mut sp = SetTagParams {
                        table: parent,
                        name: path.name().to_owned(),
                        datatype: None,
                        address: None,
                        comment: None,
                        retain: None,
                        accessible: None,
                        visible: None,
                        writable: None,
                        comments: None,
                        dry_run: false,
                    };
                    if k == "DataTypeName" {
                        sp.datatype = Some(s);
                    } else {
                        sp.address = Some(s);
                    }
                    self.set_tag(&sp)?;
                }
                _ => {
                    return Err(FakeError::validation(format!(
                        "attribute `{k}` of {} is not writable (fake)",
                        self.kind(&node)
                    ))
                    .with_details(json!({ "path": path.to_string(), "attribute": k })));
                }
            }
        }
        // Read back what the fake models; AutoNumber (not modelled) is echoed.
        let names: Vec<String> = values.keys().filter(|k| *k != "AutoNumber").cloned().collect();
        let mut back = self.get_attributes(&cur, Some(&names))?.values;
        if let Some(v) = values.get("AutoNumber") {
            back.insert("AutoNumber".into(), v.clone());
        }
        Ok(SetAttributesResult {
            changed: true,
            values: back,
        })
    }

    /// Member of `object.invoke` (fake): any attribute as a zero-argument property read, plus
    /// `Delete` on blocks / tags / types, `Find(String)` on a block group's `Blocks` composition.
    pub fn invoke_resolve(&self, p: &InvokeParams) -> FakeResult<(String, Vec<ParameterInfo>, String)> {
        let node = self.resolve(&p.path)?;
        // The one service of the fake: OnlineProvider of a device item (the CPU), resolved like the real worker so
        // the server's class-D refusal of the generic layer can be tested (ADR-0026). Never invoked.
        if p.service.as_deref() == Some("OnlineProvider")
            && matches!(node, Node::Device { ref item, .. } if !item.is_empty())
            && p.args.is_empty()
            && matches!(p.method.as_str(), "GoOnline" | "GoOffline")
        {
            let rt = if p.method == "GoOnline" {
                "OnlineState"
            } else {
                "Void"
            };
            return Ok((
                format!("M:Siemens.Engineering.Online.OnlineProvider.{}", p.method),
                Vec::new(),
                rt.into(),
            ));
        }
        if p.service.is_some() {
            return Err(FakeError::new(ErrorCode::NotFound, "no services in the fake"));
        }
        let kind = self.kind(&node);
        let ns = type_ns(kind);
        if let Some(c) = &p.composition {
            return match (&node, c.as_str(), p.method.as_str()) {
                (Node::BlockGroup { .. }, "Blocks", "Find") if p.args.len() == 1 => Ok((
                    "M:Siemens.Engineering.SW.Blocks.PlcBlockComposition.Find(System.String)".into(),
                    vec![ParameterInfo {
                        name: "name".into(),
                        type_name: "String".into(),
                    }],
                    "PlcBlock".into(),
                )),
                (Node::TagTable { .. }, "Tags", "Find") if p.args.len() == 1 => Ok((
                    "M:Siemens.Engineering.SW.Tags.PlcTagComposition.Find(System.String)".into(),
                    vec![ParameterInfo {
                        name: "name".into(),
                        type_name: "String".into(),
                    }],
                    "PlcTag".into(),
                )),
                _ => Err(FakeError::new(
                    ErrorCode::NotFound,
                    format!("no member `{}` on composition `{c}` of `{}`", p.method, p.path),
                )),
            };
        }
        if p.method == "Delete"
            && p.args.is_empty()
            && matches!(node, Node::Block { .. } | Node::Tag { .. } | Node::Udt { .. })
        {
            let ty = if matches!(node, Node::Block { .. }) {
                "PlcBlock"
            } else {
                kind
            };
            return Ok((format!("M:{ns}.{ty}.Delete"), Vec::new(), "Void".into()));
        }
        if p.args.is_empty()
            && let Ok(a) = self.get_attributes(&p.path, Some(std::slice::from_ref(&p.method)))
        {
            let ty = if matches!(node, Node::Block { .. }) {
                "PlcBlock"
            } else {
                kind
            };
            let rt = match a.values.get(&p.method) {
                Some(Value::Number(_)) => "Int32",
                Some(Value::Bool(_)) => "Boolean",
                _ => "String",
            };
            return Ok((format!("P:{ns}.{ty}.{}", p.method), Vec::new(), rt.into()));
        }
        Err(FakeError::new(
            ErrorCode::NotFound,
            format!(
                "`{kind}` has no public member `{}` taking {} argument(s)",
                p.method,
                p.args.len()
            ),
        )
        .with_details(json!({ "path": p.path.to_string(), "method": p.method })))
    }

    pub fn invoke(&mut self, p: &InvokeParams) -> FakeResult<InvokeResult> {
        let (member_id, parameters, return_type) = self.invoke_resolve(p)?;
        if let Some(want) = &p.expect_member
            && want != &member_id
        {
            return Err(FakeError::validation(format!(
                "the call resolves to {member_id}, not to {want}"
            )));
        }
        let mut result = Value::Null;
        if !p.dry_run {
            if member_id.starts_with("P:") {
                result = self
                    .get_attributes(&p.path, Some(std::slice::from_ref(&p.method)))?
                    .values
                    .remove(&p.method)
                    .unwrap_or(Value::Null);
            } else if member_id.ends_with(".Delete") {
                match self.resolve(&p.path)? {
                    Node::Block { .. } => {
                        self.delete_block(&p.path)?;
                    }
                    Node::Udt { .. } => {
                        self.delete_udt(&p.path)?;
                    }
                    Node::Tag { .. } => {
                        let parent = p.path.parent().expect("tag has a table");
                        self.delete_tag(&parent, p.path.name(), false)?;
                    }
                    _ => {}
                }
            } else if member_id.contains("PlcBlockComposition.Find") {
                let name = p.args[0]
                    .as_str()
                    .ok_or_else(|| FakeError::validation("Find needs a string"))?;
                if let Ok(child) = p.path.join(name)
                    && let Ok(Node::Block { .. }) = self.resolve(&child)
                {
                    result = json!({ "type": "PlcBlock", "name": name, "path": child.to_string() });
                }
            } else if member_id.contains("PlcTagComposition.Find") {
                let name = p.args[0]
                    .as_str()
                    .ok_or_else(|| FakeError::validation("Find needs a string"))?;
                if let Ok(child) = p.path.join(name)
                    && let Ok(Node::Tag { .. }) = self.resolve(&child)
                {
                    result = json!({ "type": "PlcTag", "name": name });
                }
            }
        }
        Ok(InvokeResult {
            member_id,
            method: p.method.clone(),
            parameters,
            return_type,
            invoked: !p.dry_run,
            result,
            exports: Vec::new(),
        })
    }
}
