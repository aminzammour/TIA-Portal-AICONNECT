//! In-memory project model (`FakeProject`) and the pure operations on it.
//!
//! Everything here is deterministic: lists are sorted by path (ordinal, on the escaped string), the
//! content hash is sha256 over the canonical JSON serialization of the model, and only real
//! mutations (never `dry_run`) change it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tia_protocol::page::Page;
use tia_protocol::path::{ROOT_DEVICES, ROOT_PROJECT};
use tia_protocol::{
    AttributeAccess, AttributeInfo, BlockInfo, BlockInterface, BlockKind, BlocksListResult, ChildInfo,
    ChildKind, CompileMessage, CompileResult, CompileState, ConstantInfo, CreateTagResult, DeviceInfo,
    ErrorCode, ExportFormat, GetAttributesResult, InterfaceMember, InterfaceSection, ListChildrenResult,
    ListDevicesResult, ListPlcSoftwareResult, ListTablesResult, ListTagsResult, MethodInfo,
    ObjectDescription, ObjectPath, ParameterInfo, PlcSoftwareInfo, Severity, TagInfo, TagTableInfo, TreeNode,
    TreeParams, TreeResult, UdtInfo, UdtListResult,
};

use crate::error::{FakeError, FakeResult};

/// Name of the system block group of every PLC software.
pub const PROGRAM_BLOCKS: &str = "Program blocks";
/// Name of the system tag table group.
pub const PLC_TAGS: &str = "PLC tags";
/// Name of the system type group.
pub const PLC_DATA_TYPES: &str = "PLC data types";
/// Marker in an SCL body that makes the fake compiler report an error.
pub const COMPILE_ERROR_MARKER: &str = "#ERROR";
/// FAKE placeholder type identifier of the sample CPU. It is deliberately not a real article number:
/// real type identifiers are only ever taken from the hardware catalog (the T3 fixture records the one
/// it chose in `fixtures.manifest.json`). Contract cases that assert it must be `fake_only`.
pub const FAKE_CPU_TYPE_IDENTIFIER: &str = "OrderNumber:FAKE-CPU-0000/V0.0";

/// A whole TIA project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FakeProject {
    pub name: String,
    pub path: String,
    pub devices: Vec<Device>,
    pub plcs: Vec<PlcSoftware>,
    /// Subnets with their IO systems (M3 hardware; not serialized when empty: keeps M1/M2 hashes stable).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subnets: Vec<crate::model_hw::Subnet>,
    /// Blocks imported from SimaticML and not compiled since (`<plc>/<block name>`): like real TIA they
    /// are inconsistent, `blocks.export` refuses them until `plc.compile` (docs/verified-facts.md).
    /// Not part of the project hash.
    #[serde(skip)]
    pub uncompiled: std::collections::BTreeSet<String>,
    /// M6: master copies of the project library (not serialized when empty: keeps older hashes stable).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub master_copies: Vec<crate::model_m6::MasterCopy>,
    /// M6: global libraries opened in this TIA session (not part of the project).
    #[serde(skip)]
    pub open_globals: std::collections::BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    pub type_identifier: Option<String>,
    pub items: Vec<DeviceItem>,
    /// Writable hardware attributes of the device (`hw.set_attributes`, e.g. `Comment`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeviceItem {
    pub name: String,
    pub type_identifier: Option<String>,
    pub items: Vec<DeviceItem>,
    /// Hardware details of items created by the M3 `hw.*` methods (absent for the sample's items).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hw: Option<crate::model_hw::HwItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlcSoftware {
    pub name: String,
    /// Raw segments of the device item that holds the software container, below `Devices`.
    pub container: Vec<String>,
    /// The `Program blocks` system group.
    pub program: BlockGroup,
    pub tag_tables: Vec<TagTable>,
    pub udts: Vec<Udt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockGroup {
    pub name: String,
    pub groups: Vec<BlockGroup>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub name: String,
    pub kind: BlockKind,
    pub number: u32,
    /// `SCL`, `LAD`, `FBD`, `DB`, ...
    pub language: String,
    pub sections: Vec<InterfaceSection>,
    /// Source text of the block body (SCL only; empty for graphical languages and DBs).
    pub body: String,
    /// Name of the FB an instance DB belongs to.
    pub instance_of: Option<String>,
    /// Start values of an instance DB (or nested members of a global DB): member path → literal.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub start_values: BTreeMap<String, String>,
    /// SIMATIC SD document of a block imported with `blocks.import_sd` (canonical `tia_ir::sd`
    /// layout, BOM + CRLF like TIA); returned verbatim by `blocks.export format=simatic_sd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sd: Option<String>,
    /// SimaticML document of a block imported with `blocks.import_xml` from a real export (stored
    /// verbatim, returned by `blocks.export format=xml`; see `simatic_ml.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simatic_ml: Option<String>,
    /// `.s7res` text given to `blocks.import_sd` (multilingual texts of the document's `MLC_...`
    /// ids); exported with the document as a `.s7dcl.zip`, as the real worker packs TIA's output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sd_res: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagTable {
    pub name: String,
    pub is_default: bool,
    /// Kept sorted by name.
    pub tags: Vec<TagInfo>,
    /// User constants, kept sorted by name (not serialized when empty: keeps M1 hashes stable).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constants: Vec<ConstantInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Udt {
    pub name: String,
    pub members: Vec<InterfaceMember>,
}

/// A resolved object (indices into the model).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Project,
    DevicesFolder,
    /// `item` empty = the device itself, else the index chain of device items.
    Device {
        dev: usize,
        item: Vec<usize>,
    },
    Plc {
        plc: usize,
    },
    /// `group` empty = the `Program blocks` system group.
    BlockGroup {
        plc: usize,
        group: Vec<usize>,
    },
    Block {
        plc: usize,
        group: Vec<usize>,
        block: usize,
    },
    TagFolder {
        plc: usize,
    },
    TagTable {
        plc: usize,
        table: usize,
    },
    Tag {
        plc: usize,
        table: usize,
        tag: usize,
    },
    TypeFolder {
        plc: usize,
    },
    Udt {
        plc: usize,
        udt: usize,
    },
}

/// One child of a node: its raw name, the node and the composition it belongs to.
#[derive(Debug, Clone)]
pub struct Child {
    pub name: String,
    pub node: Node,
    pub composition: &'static str,
}

/// Rendered export content (before it is written to the export dir).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedExport {
    /// Filesystem-safe file name (no directory part).
    pub file_name: String,
    pub media_type: &'static str,
    pub content: String,
}

/// PLC software of a newly created CPU (as real V21 creates it): OB1 `Main` (LAD, empty) and an empty
/// `Default tag table`; `container` = raw segments of the CPU item below `Devices`.
pub(crate) fn new_plc_software(name: &str, container: Vec<String>) -> PlcSoftware {
    PlcSoftware {
        name: name.into(),
        container,
        program: BlockGroup {
            name: PROGRAM_BLOCKS.into(),
            groups: Vec::new(),
            blocks: vec![Block {
                name: "Main".into(),
                kind: BlockKind::Ob,
                number: 1,
                language: "LAD".into(),
                sections: vec![
                    section(
                        "Input",
                        vec![member("Initial_Call", "Bool"), member("Remanence", "Bool")],
                    ),
                    section("Temp", Vec::new()),
                    section("Constant", Vec::new()),
                ],
                body: String::new(),
                instance_of: None,
                start_values: BTreeMap::new(),
                sd: None,
                simatic_ml: None,
                sd_res: None,
            }],
        },
        tag_tables: vec![TagTable {
            name: "Default tag table".into(),
            is_default: true,
            tags: Vec::new(),
            constants: Vec::new(),
        }],
        udts: Vec::new(),
    }
}

fn member(name: &str, datatype: &str) -> InterfaceMember {
    InterfaceMember {
        name: name.into(),
        datatype: datatype.into(),
        start_value: None,
        comment: None,
        retain: None,
    }
}

fn section(name: &str, members: Vec<InterfaceMember>) -> InterfaceSection {
    InterfaceSection {
        name: name.into(),
        members,
    }
}

pub(crate) fn tag(name: &str, datatype: &str, address: &str) -> TagInfo {
    TagInfo::new(name, datatype, address)
}

fn sort_by_path<T>(items: &mut [T], key: impl Fn(&T) -> String) {
    items.sort_by_cached_key(key);
}

fn page<T: Clone>(
    items: &[T],
    cursor: Option<String>,
    limit: Option<u32>,
) -> FakeResult<(Vec<T>, Option<String>)> {
    let p = Page { cursor, limit };
    let (slice, next) = p.slice(items).map_err(|e| FakeError::validation(e.to_string()))?;
    Ok((slice.to_vec(), next))
}

pub(crate) fn join(base: &ObjectPath, name: &str) -> ObjectPath {
    base.join(name).expect("model names are never empty")
}

pub(crate) fn path_of(segments: &[&str]) -> ObjectPath {
    ObjectPath::from_segments(segments.iter().copied()).expect("static path")
}

pub(crate) const fn kind_str(kind: BlockKind) -> &'static str {
    match kind {
        BlockKind::Ob => "OB",
        BlockKind::Fb => "FB",
        BlockKind::Fc => "FC",
        BlockKind::GlobalDB => "GlobalDB",
        BlockKind::InstanceDB => "InstanceDB",
        BlockKind::ArrayDB => "ArrayDB",
    }
}

pub(crate) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Change token of a model object (the real worker reports `ModifiedDate`): a fingerprint of its
/// serialized content, so any change of the object changes the token (export cache, ADR-0021).
pub(crate) fn token<T: Serialize>(v: &T) -> String {
    let bytes = serde_json::to_vec(v).unwrap_or_default();
    format!("fp-{}", &hex::encode(Sha256::digest(&bytes))[..16])
}

pub(crate) fn file_safe(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub(crate) fn validate_tag_name(name: &str) -> FakeResult<()> {
    if name.is_empty()
        || name.trim() != name
        || name.chars().count() > 128
        || name.chars().any(|c| c.is_control() || c == '"')
    {
        return Err(
            FakeError::validation(format!("invalid tag name `{name}`")).with_details(json!({ "name": name }))
        );
    }
    Ok(())
}

impl FakeProject {
    /// Empty project (what `session.create_project` produces).
    pub fn empty(name: &str, path: &str) -> Self {
        FakeProject {
            name: name.into(),
            path: path.into(),
            devices: Vec::new(),
            plcs: Vec::new(),
            uncompiled: Default::default(),
            master_copies: Vec::new(),
            open_globals: Default::default(),
            subnets: Vec::new(),
        }
    }

    /// Built-in fixture loaded for `C:\fixtures\Sample.ap21` (and any real project file).
    ///
    /// Mirrors the real T3 fixture (`tests/fixtures/sample.v21.json`, SCL sources in
    /// `tests/fixtures/scl/`): same names, groups, kinds, SCL interfaces and bodies, tags and UDT.
    /// Things the real fixture does not fix are fake details that shared contract cases must not
    /// assert: block numbers (TIA assigns them), the CPU type identifier ([`FAKE_CPU_TYPE_IDENTIFIER`]),
    /// the device item tree below the device, and the language of the TIA-created OB `Main`.
    pub fn sample() -> Self {
        let fake_cpu_type = FAKE_CPU_TYPE_IDENTIFIER;
        let cpu = DeviceItem {
            name: "PLC_1".into(),
            type_identifier: Some(fake_cpu_type.into()),
            items: vec![DeviceItem {
                name: "PROFINET interface_1".into(),
                type_identifier: None,
                items: Vec::new(),
                hw: None,
            }],
            hw: None,
        };
        let device = Device {
            name: "PLC_1".into(),
            type_identifier: Some(fake_cpu_type.into()),
            items: vec![DeviceItem {
                name: "Rail_0".into(),
                type_identifier: None,
                items: vec![cpu],
                hw: None,
            }],
            attrs: BTreeMap::new(),
        };
        let fb_motor = Block {
            name: "FB_Motor".into(),
            kind: BlockKind::Fb,
            number: 1,
            language: "SCL".into(),
            sections: vec![
                section("Input", vec![member("Start", "Bool"), member("Stop", "Bool")]),
                section("Output", vec![member("Running", "Bool")]),
                section("InOut", Vec::new()),
                section("Static", vec![member("state", "Int")]),
                section("Temp", Vec::new()),
                section("Constant", Vec::new()),
            ],
            // Created from SCL source: TIA keeps the line break after BEGIN (empty line 1).
            body: "\n#Running := #Start AND NOT #Stop;\nIF #Running THEN\n    #state := 1;\nELSE\n    #state := 0;\nEND_IF;\n"
                .into(),
            instance_of: None,
            start_values: BTreeMap::new(),
            sd: None,
            simatic_ml: None,
            sd_res: None,
        };
        let db_motor1 = Block {
            name: "DB_Motor1".into(),
            kind: BlockKind::InstanceDB,
            number: 1,
            language: "DB".into(),
            sections: Vec::new(),
            body: String::new(),
            instance_of: Some("FB_Motor".into()),
            start_values: BTreeMap::new(),
            sd: None,
            simatic_ml: None,
            sd_res: None,
        };
        let main = Block {
            name: "Main".into(),
            kind: BlockKind::Ob,
            number: 1,
            language: "LAD".into(),
            sections: vec![
                section(
                    "Input",
                    vec![member("Initial_Call", "Bool"), member("Remanence", "Bool")],
                ),
                section("Temp", Vec::new()),
                section("Constant", Vec::new()),
            ],
            body: String::new(),
            instance_of: None,
            start_values: BTreeMap::new(),
            sd: None,
            simatic_ml: None,
            sd_res: None,
        };
        // FC_Scale is SCL, as in the real fixture (tests/fixtures/scl/FC_Scale.scl).
        let fc_scale = Block {
            name: "FC_Scale".into(),
            kind: BlockKind::Fc,
            number: 1,
            language: "SCL".into(),
            sections: vec![
                section("Input", vec![member("Raw", "Real"), member("Factor", "Real")]),
                section("Output", vec![member("Scaled", "Real")]),
                section("InOut", Vec::new()),
                section("Temp", Vec::new()),
                section("Constant", Vec::new()),
                section("Return", vec![member("Ret_Val", "Void")]),
            ],
            body: "\n#Scaled := #Raw * #Factor;\n".into(),
            instance_of: None,
            start_values: BTreeMap::new(),
            sd: None,
            simatic_ml: None,
            sd_res: None,
        };
        let mut counter = member("Cycles", "Int");
        counter.start_value = Some("0".into());
        let db_global = Block {
            name: "DB_Global".into(),
            kind: BlockKind::GlobalDB,
            number: 2,
            language: "DB".into(),
            sections: vec![section("Static", vec![counter])],
            body: String::new(),
            instance_of: None,
            start_values: BTreeMap::new(),
            sd: None,
            simatic_ml: None,
            sd_res: None,
        };
        let plc = PlcSoftware {
            name: "PLC_1".into(),
            container: vec!["PLC_1".into(), "Rail_0".into(), "PLC_1".into()],
            program: BlockGroup {
                name: PROGRAM_BLOCKS.into(),
                groups: vec![BlockGroup {
                    name: "Motors".into(),
                    groups: Vec::new(),
                    blocks: vec![db_motor1, fb_motor],
                }],
                blocks: vec![db_global, fc_scale, main],
            },
            tag_tables: vec![TagTable {
                name: "Default tag table".into(),
                is_default: true,
                constants: Vec::new(),
                tags: vec![
                    tag("MotorOn", "Bool", "%Q0.0"),
                    tag("Start", "Bool", "%I0.0"),
                    tag("Stop", "Bool", "%I0.1"),
                ],
            }],
            udts: vec![Udt {
                name: "UDT_Motor".into(),
                members: vec![member("Speed", "Real"), member("Running", "Bool")],
            }],
        };
        FakeProject {
            name: "Sample".into(),
            path: r"C:\fixtures\Sample.ap21".into(),
            devices: vec![device],
            plcs: vec![plc],
            subnets: Vec::new(),
            uncompiled: Default::default(),
            master_copies: Vec::new(),
            open_globals: Default::default(),
        }
    }

    /// Lowercase hex sha256 over the canonical JSON serialization of the model.
    pub fn hash(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("model serializes");
        hex::encode(Sha256::digest(&bytes))
    }

    // ----------------------------------------------------------------------------------------
    // Navigation

    pub(crate) fn find_plc(&self, name: &str) -> FakeResult<usize> {
        self.plcs
            .iter()
            .position(|p| p.name == name)
            .ok_or_else(|| FakeError::not_found(name))
    }

    fn device_item(&self, dev: usize, item: &[usize]) -> &DeviceItem {
        let mut cur = &self.devices[dev].items[item[0]];
        for &i in &item[1..] {
            cur = &cur.items[i];
        }
        cur
    }

    pub(crate) fn group(&self, plc: usize, idx: &[usize]) -> &BlockGroup {
        let mut g = &self.plcs[plc].program;
        for &i in idx {
            g = &g.groups[i];
        }
        g
    }

    pub(crate) fn block(&self, plc: usize, group: &[usize], block: usize) -> &Block {
        &self.group(plc, group).blocks[block]
    }

    /// Top-level objects addressable by a path's first segment.
    fn top_children(&self, with_project: bool) -> Vec<Child> {
        let mut v = Vec::new();
        if with_project {
            v.push(Child {
                name: ROOT_PROJECT.into(),
                node: Node::Project,
                composition: "",
            });
        }
        v.push(Child {
            name: ROOT_DEVICES.into(),
            node: Node::DevicesFolder,
            composition: "",
        });
        for (i, p) in self.plcs.iter().enumerate() {
            v.push(Child {
                name: p.name.clone(),
                node: Node::Plc { plc: i },
                composition: "",
            });
        }
        v
    }

    /// Direct children of a node.
    pub fn children(&self, node: &Node) -> Vec<Child> {
        let ch = |name: &str, node: Node, composition: &'static str| Child {
            name: name.to_owned(),
            node,
            composition,
        };
        match node {
            Node::Project => self
                .devices
                .iter()
                .enumerate()
                .map(|(i, d)| ch(&d.name, Node::Device { dev: i, item: vec![] }, "Devices"))
                .collect(),
            Node::DevicesFolder => self
                .devices
                .iter()
                .enumerate()
                .map(|(i, d)| ch(&d.name, Node::Device { dev: i, item: vec![] }, "Devices"))
                .collect(),
            Node::Device { dev, item } => {
                let items = if item.is_empty() {
                    &self.devices[*dev].items
                } else {
                    &self.device_item(*dev, item).items
                };
                items
                    .iter()
                    .enumerate()
                    .map(|(i, it)| {
                        let mut chain = item.clone();
                        chain.push(i);
                        ch(
                            &it.name,
                            Node::Device {
                                dev: *dev,
                                item: chain,
                            },
                            "DeviceItems",
                        )
                    })
                    .collect()
            }
            Node::Plc { plc } => vec![
                ch(
                    PROGRAM_BLOCKS,
                    Node::BlockGroup {
                        plc: *plc,
                        group: vec![],
                    },
                    "BlockGroup",
                ),
                ch(PLC_TAGS, Node::TagFolder { plc: *plc }, "TagTableGroup"),
                ch(PLC_DATA_TYPES, Node::TypeFolder { plc: *plc }, "TypeGroup"),
            ],
            Node::BlockGroup { plc, group } => {
                let g = self.group(*plc, group);
                let mut v: Vec<Child> = g
                    .groups
                    .iter()
                    .enumerate()
                    .map(|(i, sub)| {
                        let mut chain = group.clone();
                        chain.push(i);
                        ch(
                            &sub.name,
                            Node::BlockGroup {
                                plc: *plc,
                                group: chain,
                            },
                            "Groups",
                        )
                    })
                    .collect();
                v.extend(g.blocks.iter().enumerate().map(|(i, b)| {
                    ch(
                        &b.name,
                        Node::Block {
                            plc: *plc,
                            group: group.clone(),
                            block: i,
                        },
                        "Blocks",
                    )
                }));
                v
            }
            Node::TagFolder { plc } => self.plcs[*plc]
                .tag_tables
                .iter()
                .enumerate()
                .map(|(i, t)| ch(&t.name, Node::TagTable { plc: *plc, table: i }, "TagTables"))
                .collect(),
            Node::TagTable { plc, table } => self.plcs[*plc].tag_tables[*table]
                .tags
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    ch(
                        &t.name,
                        Node::Tag {
                            plc: *plc,
                            table: *table,
                            tag: i,
                        },
                        "Tags",
                    )
                })
                .collect(),
            Node::TypeFolder { plc } => self.plcs[*plc]
                .udts
                .iter()
                .enumerate()
                .map(|(i, u)| ch(&u.name, Node::Udt { plc: *plc, udt: i }, "Types"))
                .collect(),
            Node::Block { .. } | Node::Tag { .. } | Node::Udt { .. } => Vec::new(),
        }
    }

    /// Node kind of a node: always one of `tia_protocol::NODE_KINDS` (worker-protocol.md §4).
    pub fn kind(&self, node: &Node) -> &'static str {
        match node {
            Node::Project => "Project",
            Node::DevicesFolder => "DevicesFolder",
            Node::Device { item, .. } if item.is_empty() => "Device",
            Node::Device { .. } => "DeviceItem",
            Node::Plc { .. } => "PlcSoftware",
            Node::BlockGroup { group, .. } if group.is_empty() => "PlcBlockSystemGroup",
            Node::BlockGroup { .. } => "PlcBlockUserGroup",
            Node::Block { plc, group, block } => kind_str(self.block(*plc, group, *block).kind),
            Node::TagFolder { .. } => "PlcTagTableSystemGroup",
            Node::TagTable { .. } => "PlcTagTable",
            Node::Tag { .. } => "PlcTag",
            Node::TypeFolder { .. } => "PlcTypeSystemGroup",
            Node::Udt { .. } => "PlcType",
        }
    }

    /// Resolve a path to a node; `NOT_FOUND` (with the path in details) if any segment is missing.
    pub fn resolve(&self, path: &ObjectPath) -> FakeResult<Node> {
        let segs = path.segments();
        let mut node = self
            .top_children(true)
            .into_iter()
            .find(|c| c.name == segs[0])
            .map(|c| c.node)
            .ok_or_else(|| FakeError::not_found(path))?;
        for seg in &segs[1..] {
            node = self
                .children(&node)
                .into_iter()
                .find(|c| &c.name == seg)
                .map(|c| c.node)
                .ok_or_else(|| FakeError::not_found(path))?;
        }
        Ok(node)
    }

    pub(crate) fn resolve_block(&self, path: &ObjectPath) -> FakeResult<(usize, &Block)> {
        match self.resolve(path)? {
            Node::Block { plc, group, block } => Ok((plc, self.block(plc, &group, block))),
            other => Err(FakeError::wrong_kind(path, "a block", self.kind(&other))),
        }
    }

    /// `.s7res` stored with the SD document of a block (`blocks.import_sd` with resources).
    pub fn sd_resources(&self, path: &ObjectPath) -> Option<String> {
        let (_, b) = self.resolve_block(path).ok()?;
        b.sd.as_ref()?;
        b.sd_res.clone()
    }

    pub(crate) fn resolve_table(&self, path: &ObjectPath) -> FakeResult<(usize, usize)> {
        match self.resolve(path)? {
            Node::TagTable { plc, table } => Ok((plc, table)),
            other => Err(FakeError::wrong_kind(path, "a tag table", self.kind(&other))),
        }
    }

    /// All blocks below `group` (recursive) with their paths, sorted by path.
    pub(crate) fn blocks_below(
        &self,
        plc: usize,
        group: &[usize],
        base: &ObjectPath,
    ) -> Vec<(ObjectPath, &Block)> {
        let mut out = Vec::new();
        let g = self.group(plc, group);
        for b in &g.blocks {
            out.push((join(base, &b.name), b));
        }
        for (i, sub) in g.groups.iter().enumerate() {
            let mut chain = group.to_vec();
            chain.push(i);
            out.extend(self.blocks_below(plc, &chain, &join(base, &sub.name)));
        }
        sort_by_path(&mut out, |(p, _)| p.to_string());
        out
    }

    pub(crate) fn find_block_by_name(&self, plc: usize, name: &str) -> Option<&Block> {
        let base = path_of(&[&self.plcs[plc].name, PROGRAM_BLOCKS]);
        self.blocks_below(plc, &[], &base)
            .into_iter()
            .map(|(_, b)| b)
            .find(|b| b.name == name)
    }

    // ----------------------------------------------------------------------------------------
    // project.*

    pub fn tree(&self, params: &TreeParams) -> FakeResult<TreeResult> {
        let depth = params.effective_depth();
        let mut out = Vec::new();
        let mut stack: Vec<(ObjectPath, Child, u32)> = match &params.root {
            Some(root) => {
                let node = self.resolve(root)?;
                self.children(&node)
                    .into_iter()
                    .map(|c| (join(root, &c.name), c, 1))
                    .collect()
            }
            None => self
                .top_children(false)
                .into_iter()
                .map(|c| (path_of(&[&c.name]), c, 1))
                .collect(),
        };
        if depth == 0 {
            stack.clear();
        }
        while let Some((path, child, level)) = stack.pop() {
            let kids = self.children(&child.node);
            out.push(TreeNode {
                path: path.clone(),
                kind: self.kind(&child.node).into(),
                name: child.name.clone(),
                has_children: !kids.is_empty(),
            });
            if level < depth {
                for k in kids {
                    stack.push((join(&path, &k.name), k, level + 1));
                }
            }
        }
        sort_by_path(&mut out, |n| n.path.to_string());
        let (nodes, next_cursor) = page(&out, params.cursor.clone(), params.limit)?;
        Ok(TreeResult { nodes, next_cursor })
    }

    pub fn list_devices(&self) -> ListDevicesResult {
        let mut devices: Vec<DeviceInfo> = self
            .devices
            .iter()
            .map(|d| DeviceInfo {
                path: path_of(&[ROOT_DEVICES, &d.name]),
                name: d.name.clone(),
                type_identifier: d.type_identifier.clone(),
                order_number: d
                    .type_identifier
                    .as_deref()
                    .and_then(|t| t.strip_prefix("OrderNumber:"))
                    .map(|t| t.split('/').next().unwrap_or(t).to_owned()),
            })
            .collect();
        sort_by_path(&mut devices, |d| d.path.to_string());
        ListDevicesResult { devices }
    }

    pub fn list_plc_software(&self) -> ListPlcSoftwareResult {
        let mut plcs: Vec<PlcSoftwareInfo> = self
            .plcs
            .iter()
            .map(|p| PlcSoftwareInfo {
                name: p.name.clone(),
                device_path: path_of(&[ROOT_DEVICES, &p.container[0]]),
            })
            .collect();
        plcs.sort_by(|a, b| a.name.cmp(&b.name));
        ListPlcSoftwareResult { plcs }
    }

    // ----------------------------------------------------------------------------------------
    // blocks.*

    pub fn blocks_list(
        &self,
        plc: &str,
        group: Option<&ObjectPath>,
        cursor: Option<String>,
        limit: Option<u32>,
    ) -> FakeResult<BlocksListResult> {
        let plc_idx = self.find_plc(plc)?;
        let (chain, base) = match group {
            Some(g) => match self.resolve(g)? {
                Node::BlockGroup { plc: p, group } if p == plc_idx => (group, g.clone()),
                other => {
                    return Err(FakeError::wrong_kind(
                        g,
                        "a block group of this PLC",
                        self.kind(&other),
                    ));
                }
            },
            None => (Vec::new(), path_of(&[plc, PROGRAM_BLOCKS])),
        };
        let all: Vec<BlockInfo> = self
            .blocks_below(plc_idx, &chain, &base)
            .into_iter()
            .map(|(path, b)| BlockInfo {
                path,
                name: b.name.clone(),
                kind: b.kind,
                number: b.number,
                language: b.language.clone(),
                consistent: Some(
                    self.block_errors(plc_idx, b).is_empty() && !self.is_uncompiled(plc_idx, &b.name),
                ),
                modified: Some(self.block_token(plc_idx, b)),
                instance_of: b.instance_of.clone(),
            })
            .collect();
        let (blocks, next_cursor) = page(&all, cursor, limit)?;
        Ok(BlocksListResult { blocks, next_cursor })
    }

    /// Change token of a block: its content plus its compile state.
    pub(crate) fn block_token(&self, plc: usize, b: &Block) -> String {
        token(&(b, self.is_uncompiled(plc, &b.name)))
    }

    pub fn block_interface(&self, path: &ObjectPath) -> FakeResult<BlockInterface> {
        let (plc, b) = self.resolve_block(path)?;
        let mut sections = match (&b.instance_of, b.kind) {
            (Some(fb), BlockKind::InstanceDB) => self
                .find_block_by_name(plc, fb)
                .map(|fb| fb.sections.clone())
                .unwrap_or_else(|| b.sections.clone()),
            _ => b.sections.clone(),
        };
        // Start values set on the DB itself override the declared ones (top-level members only).
        for sec in &mut sections {
            for m in &mut sec.members {
                if let Some(v) = b.start_values.get(&m.name) {
                    m.start_value = Some(v.clone());
                }
            }
        }
        Ok(BlockInterface { sections })
    }

    /// Consistency problems of a block (what the fake compiler reports): the error marker in the
    /// body, an instance DB whose FB is missing, a member whose quoted data type is neither a UDT
    /// nor an FB of the PLC. Each entry: (description, 1-based body line).
    pub(crate) fn block_errors(&self, plc: usize, b: &Block) -> Vec<(String, Option<u32>)> {
        let mut out = Vec::new();
        if let Some(line) = b.body.lines().position(|l| l.contains(COMPILE_ERROR_MARKER)) {
            out.push((
                format!("fake compiler: `{COMPILE_ERROR_MARKER}` found in block body"),
                Some(u32::try_from(line + 1).unwrap_or(u32::MAX)),
            ));
        }
        if b.kind == BlockKind::InstanceDB
            && let Some(fb) = &b.instance_of
            && !self
                .find_block_by_name(plc, fb)
                .is_some_and(|x| x.kind == BlockKind::Fb)
        {
            out.push((format!("instance DB refers to missing FB \"{fb}\""), None));
        }
        for m in b.sections.iter().flat_map(|s| &s.members) {
            if let Some(t) = m.datatype.strip_prefix('"').and_then(|r| r.strip_suffix('"'))
                && !self.plcs[plc].udts.iter().any(|u| u.name == t)
                && !self
                    .find_block_by_name(plc, t)
                    .is_some_and(|x| x.kind == BlockKind::Fb)
            {
                out.push((
                    format!("data type \"{t}\" of member `{}` is not defined", m.name),
                    None,
                ));
            }
        }
        if let Some(doc) = &b.simatic_ml {
            let p = &self.plcs[plc];
            for name in crate::simatic_ml::global_names(doc) {
                let known = p.tag_tables.iter().any(|t| {
                    t.tags.iter().any(|x| x.name.eq_ignore_ascii_case(&name))
                        || t.constants.iter().any(|x| x.name.eq_ignore_ascii_case(&name))
                }) || self.find_block_by_name(plc, &name).is_some();
                if !known {
                    out.push((
                        format!("fake compiler: global operand or block \"{name}\" is not defined"),
                        None,
                    ));
                }
            }
        }
        if b.sd.is_some() {
            let p = &self.plcs[plc];
            let known = |name: &str| {
                p.tag_tables.iter().any(|t| {
                    t.tags.iter().any(|x| x.name.eq_ignore_ascii_case(name))
                        || t.constants.iter().any(|x| x.name.eq_ignore_ascii_case(name))
                }) || self.find_block_by_name(plc, name).is_some()
            };
            out.extend(
                crate::sd_import::operand_errors(b, &known)
                    .into_iter()
                    .map(|(d, _)| (d, None)),
            );
        }
        out
    }

    /// Path of a compile message of block `b` at `path`: `<path>/Network N` for an operand error of
    /// an SD block (as TIA names the network), else the block path.
    pub(crate) fn message_path(&self, plc: usize, b: &Block, path: &str, description: &str) -> String {
        if b.sd.is_none() {
            return path.to_owned();
        }
        let p = &self.plcs[plc];
        let known = |name: &str| {
            p.tag_tables.iter().any(|t| {
                t.tags.iter().any(|x| x.name.eq_ignore_ascii_case(name))
                    || t.constants.iter().any(|x| x.name.eq_ignore_ascii_case(name))
            }) || self.find_block_by_name(plc, name).is_some()
        };
        crate::sd_import::operand_errors(b, &known)
            .into_iter()
            .find(|(d, _)| d == description)
            .map_or_else(|| path.to_owned(), |(_, n)| format!("{path}/Network {n}"))
    }

    /// Render an export of a block; the worker writes it into the export dir.
    pub fn render_export(&self, path: &ObjectPath, format: ExportFormat) -> FakeResult<RenderedExport> {
        let (plc, b) = self.resolve_block(path)?;
        if self.is_uncompiled(plc, &b.name) {
            return Err(FakeError::new(
                ErrorCode::OpennessException,
                format!("exporting `{path}` failed: the block is inconsistent (not compiled) (fake)"),
            )
            .with_hint("compile the block (plc.compile) and retry")
            .with_details(serde_json::json!({"consistent": false})));
        }
        let interface = self.block_interface(path)?;
        let stem = file_safe(&path.segments().join("_"));
        match format {
            ExportFormat::Xml => {
                if let Some(doc) = &b.simatic_ml {
                    return Ok(RenderedExport {
                        file_name: format!("{stem}.xml"),
                        media_type: "application/xml",
                        content: doc.clone(),
                    });
                }
                let mut x = String::new();
                x.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
                x.push_str("<!-- FAKE EXPORT generated by tia-fake-worker. This is NOT SimaticML. -->\n");
                x.push_str(&format!(
                    "<FakeBlockExport generator=\"tia-fake-worker\" fake=\"true\" plc=\"{}\">\n",
                    xml_escape(&self.plcs[plc].name)
                ));
                x.push_str(&format!(
                    "  <Block kind=\"{}\" name=\"{}\" number=\"{}\" language=\"{}\"",
                    kind_str(b.kind),
                    xml_escape(&b.name),
                    b.number,
                    xml_escape(&b.language)
                ));
                if let Some(fb) = &b.instance_of {
                    x.push_str(&format!(" instanceOf=\"{}\"", xml_escape(fb)));
                }
                x.push_str(">\n    <Interface>\n");
                for s in &interface.sections {
                    x.push_str(&format!("      <Section name=\"{}\">\n", xml_escape(&s.name)));
                    for m in &s.members {
                        x.push_str(&format!(
                            "        <Member name=\"{}\" datatype=\"{}\"",
                            xml_escape(&m.name),
                            xml_escape(&m.datatype)
                        ));
                        if let Some(sv) = &m.start_value {
                            x.push_str(&format!(" startValue=\"{}\"", xml_escape(sv)));
                        }
                        x.push_str("/>\n");
                    }
                    x.push_str("      </Section>\n");
                }
                x.push_str("    </Interface>\n");
                x.push_str(&format!("    <Body>{}</Body>\n", xml_escape(&b.body)));
                x.push_str("  </Block>\n</FakeBlockExport>\n");
                Ok(RenderedExport {
                    file_name: format!("{stem}.xml"),
                    media_type: "application/xml",
                    content: x,
                })
            }
            ExportFormat::SclSource => {
                let (open, close, ext) = match b.kind {
                    BlockKind::Fb => ("FUNCTION_BLOCK", "END_FUNCTION_BLOCK", "scl"),
                    BlockKind::Fc => ("FUNCTION", "END_FUNCTION", "scl"),
                    BlockKind::Ob => ("ORGANIZATION_BLOCK", "END_ORGANIZATION_BLOCK", "scl"),
                    _ => ("DATA_BLOCK", "END_DATA_BLOCK", "db"),
                };
                let is_db = ext == "db";
                if !is_db && b.language != "SCL" {
                    return Err(FakeError::new(
                        ErrorCode::UnsupportedByApi,
                        format!(
                            "source generation is not available for {} blocks (`{path}`)",
                            b.language
                        ),
                    )
                    .with_details(json!({ "path": path.to_string(), "language": b.language })));
                }
                let mut s = String::new();
                s.push_str(&format!("{open} \"{}\"\n", b.name));
                s.push_str("// FAKE SOURCE generated by tia-fake-worker\n");
                if let (true, Some(fb)) = (is_db, &b.instance_of) {
                    s.push_str(&format!("\"{fb}\"\n"));
                } else {
                    for sec in &interface.sections {
                        let kw = match sec.name.as_str() {
                            "Input" => "VAR_INPUT",
                            "Output" => "VAR_OUTPUT",
                            "InOut" => "VAR_IN_OUT",
                            "Static" if !is_db => "VAR",
                            "Static" => "STRUCT",
                            "Temp" => "VAR_TEMP",
                            "Constant" => "VAR CONSTANT",
                            _ => continue,
                        };
                        if sec.members.is_empty() {
                            continue;
                        }
                        s.push_str(kw);
                        s.push('\n');
                        for m in &sec.members {
                            match &m.start_value {
                                Some(v) => s.push_str(&format!("   {} : {} := {};\n", m.name, m.datatype, v)),
                                None => s.push_str(&format!("   {} : {};\n", m.name, m.datatype)),
                            }
                        }
                        s.push_str(if kw == "STRUCT" {
                            "END_STRUCT;\n"
                        } else {
                            "END_VAR\n"
                        });
                    }
                }
                s.push_str("BEGIN\n");
                s.push_str(&b.body);
                if !b.body.is_empty() && !b.body.ends_with('\n') {
                    s.push('\n');
                }
                s.push_str(close);
                s.push('\n');
                Ok(RenderedExport {
                    file_name: format!("{stem}.{ext}"),
                    media_type: "text/x-scl",
                    content: s,
                })
            }
            ExportFormat::SimaticSd => {
                // As the real worker: SIMATIC SD does not cover these languages in V21.
                if matches!(b.language.as_str(), "GRAPH" | "STL" | "F_STL") {
                    return Err(FakeError::new(
                        ErrorCode::UnsupportedByApi,
                        format!(
                            "SIMATIC SD (documents) export does not cover {} blocks in V21 (`{path}`)",
                            b.language
                        ),
                    )
                    .with_details(json!({ "path": path.to_string(), "language": b.language })));
                }
                if let Some(sd) = &b.sd {
                    return Ok(RenderedExport {
                        file_name: format!("{stem}.s7dcl"),
                        media_type: "text/plain",
                        content: sd.clone(),
                    });
                }
                let mut s = String::new();
                s.push_str("// FAKE SIMATIC SD (.s7dcl) generated by tia-fake-worker; not a real document\n");
                s.push_str(&format!("{} {} {}\n", kind_str(b.kind), b.number, b.name));
                for sec in &interface.sections {
                    for m in &sec.members {
                        s.push_str(&format!("  {}.{} : {}\n", sec.name, m.name, m.datatype));
                    }
                }
                Ok(RenderedExport {
                    file_name: format!("{stem}.s7dcl"),
                    media_type: "text/plain",
                    content: s,
                })
            }
        }
    }

    // ----------------------------------------------------------------------------------------
    // tags.* / udt.*

    pub fn list_tables(&self, plc: &str) -> FakeResult<ListTablesResult> {
        let i = self.find_plc(plc)?;
        let base = path_of(&[plc, PLC_TAGS]);
        let mut tables: Vec<TagTableInfo> = self.plcs[i]
            .tag_tables
            .iter()
            .map(|t| TagTableInfo {
                path: join(&base, &t.name),
                name: t.name.clone(),
                tag_count: u32::try_from(t.tags.len()).unwrap_or(u32::MAX),
                modified: Some(token(t)),
            })
            .collect();
        sort_by_path(&mut tables, |t| t.path.to_string());
        Ok(ListTablesResult { tables })
    }

    pub fn list_tags(
        &self,
        table: &ObjectPath,
        cursor: Option<String>,
        limit: Option<u32>,
    ) -> FakeResult<ListTagsResult> {
        let (plc, t) = self.resolve_table(table)?;
        let mut all = self.plcs[plc].tag_tables[t].tags.clone();
        // Other-language comments (model_tags.rs) are reported by tags.set_tag only, as the real worker.
        for x in &mut all {
            x.comments = None;
        }
        sort_by_path(&mut all, |t| join(table, &t.name).to_string());
        let (tags, next_cursor) = page(&all, cursor, limit)?;
        Ok(ListTagsResult { tags, next_cursor })
    }

    /// Create a tag. `changed` reports whether the project changes (or, with `dry_run`, would).
    pub fn create_tag(
        &mut self,
        table: &ObjectPath,
        new_tag: TagInfo,
        dry_run: bool,
    ) -> FakeResult<CreateTagResult> {
        let (plc, t) = self.resolve_table(table)?;
        validate_tag_name(&new_tag.name)?;
        if new_tag.datatype.trim().is_empty() {
            return Err(FakeError::validation("datatype must not be empty"));
        }
        if !new_tag.address.is_empty() && !new_tag.address.starts_with('%') {
            return Err(
                FakeError::validation(format!("invalid logical address `{}`", new_tag.address))
                    .with_details(json!({ "address": new_tag.address })),
            );
        }
        // Tag names are unique per PLC software, case-insensitively, across all tables.
        let plc_name = self.plcs[plc].name.clone();
        for table_obj in &self.plcs[plc].tag_tables {
            if let Some(existing) = table_obj
                .tags
                .iter()
                .find(|x| x.name.eq_ignore_ascii_case(&new_tag.name))
            {
                let existing_path = path_of(&[&plc_name, PLC_TAGS, &table_obj.name, &existing.name]);
                return Err(FakeError::new(
                    ErrorCode::AlreadyExists,
                    format!("tag `{}` already exists", existing.name),
                )
                .with_details(json!({ "path": existing_path.to_string() })));
            }
        }
        if !dry_run {
            let tags = &mut self.plcs[plc].tag_tables[t].tags;
            let pos = tags.partition_point(|x| x.name < new_tag.name);
            tags.insert(pos, new_tag.clone());
        }
        Ok(CreateTagResult {
            changed: true,
            tag: new_tag,
        })
    }

    /// Delete a tag; `NOT_FOUND` if it does not exist.
    pub fn delete_tag(&mut self, table: &ObjectPath, name: &str, dry_run: bool) -> FakeResult<bool> {
        let (plc, t) = self.resolve_table(table)?;
        let tags = &mut self.plcs[plc].tag_tables[t].tags;
        let pos = tags.iter().position(|x| x.name == name).ok_or_else(|| {
            FakeError::not_found(
                table
                    .join(name)
                    .map_or_else(|_| table.to_string(), |p| p.to_string()),
            )
        })?;
        if !dry_run {
            tags.remove(pos);
        }
        Ok(true)
    }

    pub fn udt_list(&self, plc: &str) -> FakeResult<UdtListResult> {
        let i = self.find_plc(plc)?;
        let base = path_of(&[plc, PLC_DATA_TYPES]);
        let mut udts: Vec<UdtInfo> = self.plcs[i]
            .udts
            .iter()
            .map(|u| UdtInfo {
                path: join(&base, &u.name),
                name: u.name.clone(),
                modified: Some(token(u)),
            })
            .collect();
        sort_by_path(&mut udts, |u| u.path.to_string());
        Ok(UdtListResult { udts })
    }

    // ----------------------------------------------------------------------------------------
    // plc.compile

    /// Minimal compile checker: an SCL body containing [`COMPILE_ERROR_MARKER`] is an error;
    /// `fail_compile` injects one error on the first compiled block.
    /// Imported from SimaticML and not compiled since.
    pub(crate) fn is_uncompiled(&self, plc: usize, block: &str) -> bool {
        !self.uncompiled.is_empty()
            && self
                .uncompiled
                .contains(&format!("{}/{block}", self.plcs[plc].name))
    }

    /// [`Self::compile`]; blocks compiled without errors become consistent.
    pub fn compile_mut(&mut self, path: &ObjectPath, fail_compile: bool) -> FakeResult<CompileResult> {
        let r = self.compile(path, fail_compile)?;
        if !self.uncompiled.is_empty() {
            let (plc_idx, targets): (usize, Vec<String>) = match self.resolve(path)? {
                Node::Plc { plc } => (
                    plc,
                    self.blocks_below(plc, &[], &join(path, PROGRAM_BLOCKS))
                        .into_iter()
                        .map(|(_, b)| b.name.clone())
                        .collect(),
                ),
                Node::BlockGroup { plc, group } => (
                    plc,
                    self.blocks_below(plc, &group, path)
                        .into_iter()
                        .map(|(_, b)| b.name.clone())
                        .collect(),
                ),
                Node::Block { plc, group, block } => (plc, vec![self.block(plc, &group, block).name.clone()]),
                _ => return Ok(r),
            };
            let failed: std::collections::BTreeSet<&str> = r
                .messages
                .iter()
                .filter(|m| m.severity == Severity::Error)
                .map(|m| m.path.as_str())
                .collect();
            let plc_name = self.plcs[plc_idx].name.clone();
            for name in targets {
                let failed_here = failed.iter().any(|p| p.rsplit('/').next() == Some(name.as_str()));
                if !failed_here {
                    self.uncompiled.remove(&format!("{plc_name}/{name}"));
                }
            }
        }
        Ok(r)
    }

    pub fn compile(&self, path: &ObjectPath, fail_compile: bool) -> FakeResult<CompileResult> {
        let (plc_idx, targets): (usize, Vec<(ObjectPath, &Block)>) = match self.resolve(path)? {
            Node::Plc { plc } => (plc, self.blocks_below(plc, &[], &join(path, PROGRAM_BLOCKS))),
            Node::BlockGroup { plc, group } => (plc, self.blocks_below(plc, &group, path)),
            Node::Block { plc, group, block } => (plc, vec![(path.clone(), self.block(plc, &group, block))]),
            other => {
                return Err(FakeError::wrong_kind(
                    path,
                    "a PLC software, block group or block",
                    self.kind(&other),
                ));
            }
        };
        let mut messages = Vec::new();
        for (p, b) in &targets {
            for (description, line) in self.block_errors(plc_idx, b) {
                messages.push(CompileMessage {
                    path: self.message_path(plc_idx, b, &p.to_string(), &description),
                    severity: Severity::Error,
                    description,
                    line,
                });
            }
        }
        if fail_compile && messages.is_empty() {
            let p = targets
                .first()
                .map_or_else(|| path.to_string(), |(p, _)| p.to_string());
            messages.push(CompileMessage {
                path: p,
                severity: Severity::Error,
                description: "fake compiler: error injected by --fail-compile".into(),
                line: None,
            });
        }
        let errors = u32::try_from(messages.len()).unwrap_or(u32::MAX);
        Ok(CompileResult {
            state: if errors > 0 {
                CompileState::Error
            } else {
                CompileState::Success
            },
            errors,
            warnings: 0,
            messages,
            listing: None,
        })
    }

    // ----------------------------------------------------------------------------------------
    // object.*

    /// Attribute table of a node: info + current value.
    fn attributes(&self, node: &Node) -> Vec<(AttributeInfo, Value)> {
        use AttributeAccess::{Read, Readwrite};
        let a = |name: &str, ty: &str, access: AttributeAccess, v: Value| {
            (
                AttributeInfo {
                    name: name.into(),
                    type_name: ty.into(),
                    access,
                },
                v,
            )
        };
        match node {
            Node::Project => vec![
                a("Name", "String", Read, json!(self.name)),
                a("Path", "FileInfo", Read, json!(self.path)),
            ],
            Node::DevicesFolder => Vec::new(),
            Node::Device { dev, item } => {
                let (name, ty) = if item.is_empty() {
                    let d = &self.devices[*dev];
                    (&d.name, &d.type_identifier)
                } else {
                    let d = self.device_item(*dev, item);
                    (&d.name, &d.type_identifier)
                };
                vec![
                    a("Name", "String", Readwrite, json!(name)),
                    a("TypeIdentifier", "String", Read, json!(ty)),
                ]
            }
            Node::Plc { plc } => vec![a("Name", "String", Read, json!(self.plcs[*plc].name))],
            Node::BlockGroup { plc, group } => {
                let access = if group.is_empty() { Read } else { Readwrite };
                vec![a("Name", "String", access, json!(self.group(*plc, group).name))]
            }
            Node::Block { plc, group, block } => {
                let b = self.block(*plc, group, *block);
                let mut v = vec![
                    a("Name", "String", Readwrite, json!(b.name)),
                    a("Number", "Int32", Readwrite, json!(b.number)),
                    a(
                        "ProgrammingLanguage",
                        "ProgrammingLanguage",
                        Read,
                        json!(b.language),
                    ),
                    a(
                        "IsConsistent",
                        "Boolean",
                        Read,
                        json!(self.block_errors(*plc, b).is_empty()),
                    ),
                ];
                if let Some(fb) = &b.instance_of {
                    v.push(a("InstanceOfName", "String", Read, json!(fb)));
                }
                v
            }
            Node::TagFolder { .. } => vec![a("Name", "String", Read, json!(PLC_TAGS))],
            Node::TagTable { plc, table } => {
                let t = &self.plcs[*plc].tag_tables[*table];
                vec![
                    a("Name", "String", Readwrite, json!(t.name)),
                    a("IsDefault", "Boolean", Read, json!(t.is_default)),
                ]
            }
            Node::Tag { plc, table, tag } => {
                let t = &self.plcs[*plc].tag_tables[*table].tags[*tag];
                vec![
                    a("Name", "String", Readwrite, json!(t.name)),
                    a("DataTypeName", "String", Readwrite, json!(t.datatype)),
                    a("LogicalAddress", "String", Readwrite, json!(t.address)),
                ]
            }
            Node::TypeFolder { .. } => vec![a("Name", "String", Read, json!(PLC_DATA_TYPES))],
            Node::Udt { plc, udt } => {
                vec![a(
                    "Name",
                    "String",
                    Readwrite,
                    json!(self.plcs[*plc].udts[*udt].name),
                )]
            }
        }
    }

    /// Compositions of a node type: (composition name, element type).
    fn compositions(&self, node: &Node) -> Vec<(&'static str, &'static str)> {
        match node {
            Node::Project | Node::DevicesFolder => vec![("Devices", "Device")],
            Node::Device { .. } => vec![("DeviceItems", "DeviceItem")],
            Node::Plc { .. } => vec![
                ("BlockGroup", "PlcBlockSystemGroup"),
                ("TagTableGroup", "PlcTagTableSystemGroup"),
                ("TypeGroup", "PlcTypeSystemGroup"),
            ],
            Node::BlockGroup { .. } => vec![("Blocks", "PlcBlock"), ("Groups", "PlcBlockUserGroup")],
            Node::TagFolder { .. } => vec![("TagTables", "PlcTagTable")],
            Node::TagTable { .. } => vec![("Tags", "PlcTag")],
            Node::TypeFolder { .. } => vec![("Types", "PlcType")],
            Node::Block { .. } | Node::Tag { .. } | Node::Udt { .. } => Vec::new(),
        }
    }

    fn methods(node: &Node) -> Vec<MethodInfo> {
        let m = |name: &str, params: &[(&str, &str)]| MethodInfo {
            name: name.into(),
            parameters: params
                .iter()
                .map(|(n, t)| ParameterInfo {
                    name: (*n).into(),
                    type_name: (*t).into(),
                })
                .collect(),
            return_type: "Void".into(),
        };
        let export = || {
            m(
                "Export",
                &[("path", "FileInfo"), ("exportOptions", "ExportOptions")],
            )
        };
        match node {
            Node::Block { .. } | Node::TagTable { .. } | Node::Udt { .. } => vec![m("Delete", &[]), export()],
            Node::Tag { .. } | Node::Device { .. } => vec![m("Delete", &[])],
            Node::BlockGroup { group, .. } if !group.is_empty() => vec![m("Delete", &[])],
            Node::Project => vec![m("Close", &[]), m("Save", &[])],
            _ => Vec::new(),
        }
    }

    fn services(&self, node: &Node) -> Vec<String> {
        if let Node::Device { dev, item } = node
            && !item.is_empty()
        {
            let mut segs = vec![self.devices[*dev].name.clone()];
            let mut cur = &self.devices[*dev].items;
            for &i in item {
                segs.push(cur[i].name.clone());
                cur = &cur[i].items;
            }
            if self.plcs.iter().any(|p| p.container == segs) {
                return vec!["SoftwareContainer".into()];
            }
        }
        Vec::new()
    }

    pub fn describe(&self, path: &ObjectPath) -> FakeResult<ObjectDescription> {
        let node = self.resolve(path)?;
        Ok(ObjectDescription {
            type_name: self.kind(&node).into(),
            attributes: self.attributes(&node).into_iter().map(|(i, _)| i).collect(),
            children: self
                .compositions(&node)
                .into_iter()
                .map(|(name, kind)| ChildKind {
                    name: name.into(),
                    kind: kind.into(),
                })
                .collect(),
            services: self.services(&node),
            methods: Self::methods(&node),
        })
    }

    pub fn get_attributes(
        &self,
        path: &ObjectPath,
        names: Option<&[String]>,
    ) -> FakeResult<GetAttributesResult> {
        let node = self.resolve(path)?;
        let attrs = self.attributes(&node);
        let mut values = std::collections::BTreeMap::new();
        match names {
            None => {
                for (info, v) in attrs {
                    values.insert(info.name, v);
                }
            }
            Some(names) => {
                for n in names {
                    let (_, v) = attrs.iter().find(|(i, _)| &i.name == n).ok_or_else(|| {
                        FakeError::new(
                            ErrorCode::NotFound,
                            format!("attribute `{n}` not found on `{path}`"),
                        )
                        .with_details(json!({ "path": path.to_string(), "attribute": n }))
                    })?;
                    values.insert(n.clone(), v.clone());
                }
            }
        }
        Ok(GetAttributesResult { values })
    }

    pub fn list_children(
        &self,
        path: &ObjectPath,
        composition: Option<&str>,
    ) -> FakeResult<ListChildrenResult> {
        let node = self.resolve(path)?;
        if let Some(c) = composition
            && !self.compositions(&node).iter().any(|(n, _)| *n == c)
        {
            return Err(
                FakeError::validation(format!("`{path}` has no composition `{c}`"))
                    .with_details(json!({ "path": path.to_string(), "composition": c })),
            );
        }
        let mut children: Vec<ChildInfo> = self
            .children(&node)
            .into_iter()
            .filter(|c| composition.is_none_or(|want| want == c.composition))
            .map(|c| ChildInfo {
                path: join(path, &c.name),
                type_name: self.kind(&c.node).into(),
                name: c.name,
            })
            .collect();
        sort_by_path(&mut children, |c| c.path.to_string());
        Ok(ListChildrenResult { children })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_node_kind_is_in_the_closed_vocabulary() {
        let m = FakeProject::sample();
        let all = m
            .tree(&TreeParams {
                depth: Some(64),
                limit: Some(10_000),
                ..TreeParams::default()
            })
            .unwrap();
        assert!(all.next_cursor.is_none());
        assert!(all.nodes.len() > 10);
        for n in &all.nodes {
            assert!(tia_protocol::is_node_kind(&n.kind), "{}: {}", n.path, n.kind);
        }
        let devices = all
            .nodes
            .iter()
            .find(|n| n.path.to_string() == "Devices")
            .unwrap();
        assert_eq!(devices.kind, "DevicesFolder");
        assert!(tia_protocol::is_node_kind(
            &m.describe(&p("Project")).unwrap().type_name
        ));
        for c in m.list_children(&p("Project"), None).unwrap().children {
            assert!(tia_protocol::is_node_kind(&c.type_name), "{}", c.type_name);
        }
    }

    fn p(s: &str) -> ObjectPath {
        ObjectPath::parse(s).unwrap()
    }

    const TABLE: &str = "PLC_1/PLC tags/Default tag table";

    fn new_tag(name: &str) -> TagInfo {
        tag(name, "Int", "%MW10")
    }

    #[test]
    fn hash_is_stable_and_content_sensitive() {
        let a = FakeProject::sample();
        let b = FakeProject::sample();
        assert_eq!(a.hash(), b.hash());
        assert_eq!(a.hash().len(), 64);
        let mut c = a.clone();
        c.plcs[0].udts[0].name = "UDT_Other".into();
        assert_ne!(a.hash(), c.hash());
    }

    #[test]
    fn create_tag_mutates_and_dry_run_does_not() {
        let mut m = FakeProject::sample();
        let h0 = m.hash();
        let r = m.create_tag(&p(TABLE), new_tag("Speed"), true).unwrap();
        assert!(r.changed);
        assert_eq!(m.hash(), h0);
        m.create_tag(&p(TABLE), new_tag("Speed"), false).unwrap();
        assert_ne!(m.hash(), h0);
        let names: Vec<_> = m.plcs[0].tag_tables[0]
            .tags
            .iter()
            .map(|t| t.name.clone())
            .collect();
        assert_eq!(names, ["MotorOn", "Speed", "Start", "Stop"]);
        m.delete_tag(&p(TABLE), "Speed", false).unwrap();
        assert_eq!(m.hash(), h0, "create + delete returns to the same content");
    }

    #[test]
    fn create_tag_errors() {
        let mut m = FakeProject::sample();
        let e = m.create_tag(&p(TABLE), new_tag("start"), false).unwrap_err();
        assert_eq!(e.code, ErrorCode::AlreadyExists);
        let e = m
            .create_tag(&p("PLC_1/PLC tags/Nope"), new_tag("X"), false)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(e.details.unwrap()["path"], "PLC_1/PLC tags/Nope");
        let e = m.create_tag(&p(TABLE), new_tag(" bad"), false).unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
        let e = m
            .create_tag(&p(TABLE), tag("X", "Bool", "I0.0"), false)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
        let e = m
            .create_tag(&p("PLC_1/PLC tags"), new_tag("X"), false)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
    }

    #[test]
    fn delete_missing_tag_is_not_found_with_path() {
        let mut m = FakeProject::sample();
        let e = m.delete_tag(&p(TABLE), "Nope", false).unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(e.details.unwrap()["path"], format!("{TABLE}/Nope"));
        let h0 = m.hash();
        assert!(m.delete_tag(&p(TABLE), "Start", true).unwrap());
        assert_eq!(m.hash(), h0);
    }

    #[test]
    fn blocks_are_sorted_and_paginated() {
        let m = FakeProject::sample();
        let r = m.blocks_list("PLC_1", None, None, None).unwrap();
        let paths: Vec<String> = r.blocks.iter().map(|b| b.path.to_string()).collect();
        assert_eq!(
            paths,
            [
                "PLC_1/Program blocks/DB_Global",
                "PLC_1/Program blocks/FC_Scale",
                "PLC_1/Program blocks/Main",
                "PLC_1/Program blocks/Motors/DB_Motor1",
                "PLC_1/Program blocks/Motors/FB_Motor",
            ]
        );
        let first = m.blocks_list("PLC_1", None, None, Some(2)).unwrap();
        assert_eq!(first.blocks.len(), 2);
        let second = m.blocks_list("PLC_1", None, first.next_cursor, Some(10)).unwrap();
        assert_eq!(second.blocks.len(), 3);
        assert!(second.next_cursor.is_none());
        let motors = m
            .blocks_list("PLC_1", Some(&p("PLC_1/Program blocks/Motors")), None, None)
            .unwrap();
        assert_eq!(motors.blocks.len(), 2);
        assert_eq!(
            m.blocks_list("PLC_9", None, None, None).unwrap_err().code,
            ErrorCode::NotFound
        );
        assert_eq!(
            m.blocks_list("PLC_1", None, Some("junk".into()), None)
                .unwrap_err()
                .code,
            ErrorCode::ValidationFailed
        );
    }

    #[test]
    fn tree_depth_and_sorting() {
        let m = FakeProject::sample();
        let r = m.tree(&TreeParams::default()).unwrap();
        let paths: Vec<String> = r.nodes.iter().map(|n| n.path.to_string()).collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted);
        assert!(paths.contains(&"Devices/PLC_1".to_owned()));
        assert!(paths.contains(&"PLC_1/Program blocks".to_owned()));
        assert!(!paths.iter().any(|p| p.ends_with("FB_Motor")));
        let deep = m
            .tree(&TreeParams {
                root: Some(p("PLC_1/Program blocks")),
                depth: Some(5),
                ..TreeParams::default()
            })
            .unwrap();
        let fb = deep
            .nodes
            .iter()
            .find(|n| n.name == "FB_Motor")
            .expect("FB_Motor in deep tree");
        assert_eq!(fb.kind, "FB");
        assert!(!fb.has_children);
        let paged = m
            .tree(&TreeParams {
                limit: Some(1),
                ..TreeParams::default()
            })
            .unwrap();
        assert_eq!(paged.nodes.len(), 1);
        assert!(paged.next_cursor.is_some());
    }

    #[test]
    fn interface_of_instance_db_is_fb_interface() {
        let m = FakeProject::sample();
        let fb = m
            .block_interface(&p("PLC_1/Program blocks/Motors/FB_Motor"))
            .unwrap();
        let db = m
            .block_interface(&p("PLC_1/Program blocks/Motors/DB_Motor1"))
            .unwrap();
        assert_eq!(fb, db);
        assert_eq!(fb.sections[0].members[0].name, "Start");
        let e = m.block_interface(&p("PLC_1/Program blocks")).unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
    }

    #[test]
    fn compile_detects_marker_and_injected_failure() {
        let mut m = FakeProject::sample();
        let ok = m.compile(&p("PLC_1"), false).unwrap();
        assert_eq!(ok.state, CompileState::Success);
        let fail = m.compile(&p("PLC_1"), true).unwrap();
        assert_eq!(fail.state, CompileState::Error);
        assert_eq!(fail.messages[0].path, "PLC_1/Program blocks/DB_Global");
        m.plcs[0].program.groups[0].blocks[1]
            .body
            .push_str("x := #ERROR;\n");
        let bad = m.compile(&p("PLC_1"), false).unwrap();
        assert_eq!(bad.errors, 1);
        assert_eq!(bad.messages[0].path, "PLC_1/Program blocks/Motors/FB_Motor");
        // Line 8 of the code section: line 1 is the empty line TIA keeps after BEGIN.
        assert_eq!(bad.messages[0].line, Some(8));
    }

    #[test]
    fn describe_and_attributes() {
        let m = FakeProject::sample();
        let fb = p("PLC_1/Program blocks/Motors/FB_Motor");
        let d = m.describe(&fb).unwrap();
        assert_eq!(d.type_name, "FB");
        assert!(
            d.methods
                .iter()
                .any(|x| x.name == "Export" && x.parameters.len() == 2)
        );
        let name = d.attributes.iter().find(|a| a.name == "Name").unwrap();
        assert_eq!(name.access, AttributeAccess::Readwrite);
        let v = m
            .get_attributes(&fb, Some(&["Number".into(), "ProgrammingLanguage".into()]))
            .unwrap();
        assert_eq!(v.values["Number"], 1);
        assert_eq!(v.values["ProgrammingLanguage"], "SCL");
        assert_eq!(
            m.get_attributes(&fb, Some(&["Nope".into()])).unwrap_err().code,
            ErrorCode::NotFound
        );
        let cpu = m.describe(&p("Devices/PLC_1/Rail_0/PLC_1")).unwrap();
        assert_eq!(cpu.services, ["SoftwareContainer"]);
        let tag_attrs = m
            .get_attributes(&p("PLC_1/PLC tags/Default tag table/Start"), None)
            .unwrap();
        assert_eq!(tag_attrs.values["LogicalAddress"], "%I0.0");
    }

    #[test]
    fn list_children_and_compositions() {
        let m = FakeProject::sample();
        let r = m
            .list_children(&p("PLC_1/Program blocks"), Some("Groups"))
            .unwrap();
        assert_eq!(r.children.len(), 1);
        assert_eq!(r.children[0].path.to_string(), "PLC_1/Program blocks/Motors");
        let all = m.list_children(&p("PLC_1/Program blocks"), None).unwrap();
        assert_eq!(all.children.len(), 4);
        assert_eq!(
            m.list_children(&p("PLC_1/Program blocks"), Some("Nope"))
                .unwrap_err()
                .code,
            ErrorCode::ValidationFailed
        );
    }

    #[test]
    fn exports_render_deterministically() {
        let m = FakeProject::sample();
        let fb = p("PLC_1/Program blocks/Motors/FB_Motor");
        let x1 = m.render_export(&fb, ExportFormat::Xml).unwrap();
        let x2 = m.render_export(&fb, ExportFormat::Xml).unwrap();
        assert_eq!(x1, x2);
        assert!(x1.content.contains("NOT SimaticML"));
        assert_eq!(x1.file_name, "PLC_1_Program_blocks_Motors_FB_Motor.xml");
        let scl = m.render_export(&fb, ExportFormat::SclSource).unwrap();
        assert!(scl.content.starts_with("FUNCTION_BLOCK \"FB_Motor\""));
        assert!(scl.content.contains("   Start : Bool;"));
        let e = m
            .render_export(&p("PLC_1/Program blocks/Main"), ExportFormat::SclSource)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByApi);
        let sd = m.render_export(&fb, ExportFormat::SimaticSd).unwrap();
        assert!(sd.file_name.ends_with(".s7dcl"));
    }

    /// The fake sample must stay faithful to the real T3 fixture (`tests/fixtures/sample.v21.json`
    /// and its SCL sources): same blocks, groups, kinds, languages, interfaces, SCL bodies, UDT and
    /// tags. Block numbers and the CPU type identifier are not part of the fixture spec.
    #[test]
    fn sample_matches_t3_fixture_spec() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
        let spec: Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("sample.v21.json")).unwrap()).unwrap();
        let m = FakeProject::sample();
        let plc = spec["expect"]["plc_software_name"].as_str().unwrap();
        assert_eq!(m.plcs[0].name, plc);
        assert_eq!(m.name, spec["project_name"].as_str().unwrap());
        assert_eq!(m.devices[0].name, spec["cpu"]["device_name"].as_str().unwrap());
        assert!(FAKE_CPU_TYPE_IDENTIFIER.contains("FAKE"));

        // Blocks: exactly the generated ones plus those TIA creates with the CPU.
        let blocks = m.blocks_list(plc, None, None, Some(1000)).unwrap().blocks;
        let expected: Vec<&Value> = spec["expect"]["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .chain(spec["expect"]["created_by_tia"].as_array().unwrap())
            .collect();
        assert_eq!(
            blocks.len(),
            expected.len(),
            "fake has blocks the fixture does not"
        );
        for e in &expected {
            let path = format!("{plc}/Program blocks/{}", e["path"].as_str().unwrap());
            let b = blocks
                .iter()
                .find(|b| b.path.to_string() == path)
                .unwrap_or_else(|| panic!("fake lacks {path}"));
            assert_eq!(kind_str(b.kind), e["kind"].as_str().unwrap(), "{path}");
            if let Some(lang) = e["language"].as_str() {
                assert_eq!(b.language, lang, "{path}");
            }
        }

        // Every SCL source names one fake object whose interface/body it contains.
        let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
        for s in spec["sources"].as_array().unwrap() {
            let file = s["file"].as_str().unwrap();
            let text = read(file);
            let name = std::path::Path::new(file).file_stem().unwrap().to_str().unwrap();
            let member_lines: Vec<String> = if s["kind"] == "types" {
                let u = m.plcs[0]
                    .udts
                    .iter()
                    .find(|u| u.name == name)
                    .expect("udt in fake");
                assert!(text.contains(&format!("TYPE \"{name}\"")), "{file}");
                u.members
                    .iter()
                    .map(|x| format!("{} : {}", x.name, x.datatype))
                    .collect()
            } else {
                let prefix = s["group"].as_str().map_or_else(
                    || format!("{plc}/Program blocks"),
                    |g| format!("{plc}/Program blocks/{g}"),
                );
                let path = p(&format!("{prefix}/{name}"));
                let (_, b) = m
                    .resolve_block(&path)
                    .unwrap_or_else(|_| panic!("fake lacks {path}"));
                assert!(text.contains(&format!("\"{name}\"")), "{file}");
                for line in b.body.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    assert!(
                        text.lines().any(|t| t.trim() == line),
                        "{file} lacks body line `{line}`"
                    );
                }
                if let Some(fb) = &b.instance_of {
                    assert!(text.lines().any(|t| t.trim() == format!("\"{fb}\"")), "{file}");
                }
                b.sections
                    .iter()
                    .flat_map(|sec| &sec.members)
                    .filter(|x| x.datatype != "Void")
                    .map(|x| match &x.start_value {
                        Some(v) => format!("{} : {} := {}", x.name, x.datatype, v),
                        None => format!("{} : {}", x.name, x.datatype),
                    })
                    .collect()
            };
            for l in member_lines {
                assert!(
                    text.lines().any(|t| t.trim() == format!("{l};")),
                    "{file} lacks member `{l}`"
                );
            }
        }
        let udts = m.udt_list(plc).unwrap().udts;
        let want: Vec<&str> = spec["expect"]["udts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(udts.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(), want);

        // Tags of the default tag table.
        let table = spec["tag_table"]["expected_name"].as_str().unwrap();
        let tags = m
            .list_tags(&p(&format!("{plc}/PLC tags/{table}")), None, Some(1000))
            .unwrap()
            .tags;
        let mut got: Vec<(String, String, String)> = tags
            .into_iter()
            .map(|t| (t.name, t.datatype, t.address))
            .collect();
        let mut want: Vec<(String, String, String)> = spec["tag_table"]["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                let s = |k: &str| t[k].as_str().unwrap().to_owned();
                (s("name"), s("datatype"), s("address"))
            })
            .collect();
        got.sort();
        want.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn resolve_unknown_reports_path() {
        let m = FakeProject::sample();
        let e = m.resolve(&p("PLC_1/Program blocks/Nope/Deeper")).unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(e.details.unwrap()["path"], "PLC_1/Program blocks/Nope/Deeper");
        assert_eq!(m.resolve(&p("Project")).unwrap(), Node::Project);
    }
}
