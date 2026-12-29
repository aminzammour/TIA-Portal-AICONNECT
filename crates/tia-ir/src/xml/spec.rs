//! Typed edit operations on a SimaticML block document (input side, JSON-friendly).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Identifies a network: by position (0-based) or by the `ID` of its `SW.Blocks.CompileUnit`.
/// Ops addressed by `id` are idempotent; `delete_network` by `index` is not (a second call
/// deletes the next network), so prefer `id` for deletes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetworkRef {
    Index(usize),
    Id(String),
}

/// A member of the block interface: section name plus the member path
/// (top-level name, then nested struct member names).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemberPath {
    pub section: String,
    pub path: Vec<String>,
}

impl MemberPath {
    pub fn new(section: &str, path: &[&str]) -> Self {
        MemberPath {
            section: section.into(),
            path: path.iter().map(|s| s.to_string()).collect(),
        }
    }
}

/// A component of a symbolic operand; `index` holds array indices (each an operand).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ComponentSpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub index: Vec<OperandSpec>,
}

/// An operand (`Access`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OperandSpec {
    /// `Scope="LocalVariable"`: block interface member (`#a.b`).
    Local { path: Vec<ComponentSpec> },
    /// `Scope="GlobalVariable"`: PLC tag or DB member (`"DB".x`).
    Global { path: Vec<ComponentSpec> },
    /// `Scope="LiteralConstant"` with `ConstantType` (e.g. `Int`, `DInt`, `Real`).
    Literal { value: String, data_type: String },
    /// `Scope="TypedConstant"` (e.g. `T#5s`).
    Typed { value: String },
    /// A complete `<Access .../>` element; its `UId` is replaced.
    Xml(String),
}

impl OperandSpec {
    pub fn local(name: &str) -> Self {
        OperandSpec::Local {
            path: vec![ComponentSpec {
                name: name.into(),
                index: vec![],
            }],
        }
    }
    pub fn global(path: &[&str]) -> Self {
        OperandSpec::Global {
            path: path
                .iter()
                .map(|n| ComponentSpec {
                    name: (*n).into(),
                    index: vec![],
                })
                .collect(),
        }
    }
}

/// Instance of a timer/counter/FB call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InstanceSpec {
    /// `LocalVariable` (multi-instance) or `GlobalVariable` (instance DB).
    pub scope: String,
    pub path: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TemplateValueSpec {
    pub name: String,
    /// `Cardinality`, `Type` or `Operation`.
    pub kind: String,
    pub value: String,
}

/// An instruction box (`Part`). Names, pins and template names must come from real exports
/// (`tests/golden/lad`), never be guessed.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct PartSpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_eno: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equation: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub template_values: Vec<TemplateValueSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automatic_typed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invisible: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub negated: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ParameterSpec {
    pub name: String,
    pub section: String,
    pub data_type: String,
}

/// A call of a user block (`Call`/`CallInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CallSpec {
    pub name: String,
    /// `FC` or `FB`.
    pub block_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceSpec>,
    #[serde(default)]
    pub parameters: Vec<ParameterSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BoxSpec {
    Part(PartSpec),
    Call(CallSpec),
}

/// The other end of a wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Endpoint {
    /// Left power rail (LAD only; source only).
    Powerrail,
    /// Unconnected (`OpenCon`).
    Open,
    /// A pin of an existing part/call in the same network.
    Pin { uid: String, pin: String },
    /// A new operand (`Access` + `IdentCon`).
    Operand(OperandSpec),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PinConnection {
    pub pin: String,
    pub endpoint: Endpoint,
}

/// A box plus its wiring. `inputs`: the endpoint drives the box pin. `outputs`: the box pin
/// drives the endpoint (several outputs on one pin share one wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InstructionSpec {
    pub instruction: BoxSpec,
    #[serde(default)]
    pub inputs: Vec<PinConnection>,
    #[serde(default)]
    pub outputs: Vec<PinConnection>,
}

/// A new network. Body: `instructions` (built in order) or `source_xml` (one complete
/// `FlgNet`/`StructuredText` element), not both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkSpec {
    /// `LAD`, `FBD`, `SCL`, ... (value of `ProgrammingLanguage`).
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Culture of title/comment; default: the first culture found in the document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub culture: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<InstructionSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_xml: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BoolAttrSpec {
    pub name: String,
    pub value: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemberSpec {
    pub name: String,
    pub datatype: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remanence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessibility: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub culture: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<BoolAttrSpec>,
    /// Struct members (for `Struct`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<MemberSpec>,
}

/// Changes to an existing member; absent fields are left alone. An empty `start_value`
/// removes the start value; an empty `comment` removes the comment in that culture.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemberChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datatype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remanence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessibility: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub culture: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<BoolAttrSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommentTarget {
    Block,
    BlockTitle,
    Member(MemberPath),
    Network(NetworkRef),
    NetworkTitle(NetworkRef),
    Part { network: NetworkRef, uid: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttributeTarget {
    /// An entry of the block `AttributeList` (e.g. `HeaderAuthor`, `MemoryLayout`).
    Block,
    /// `Version`, `Remanence`, `Accessibility`, `Informative` (XML attributes) or a
    /// boolean member attribute such as `ExternalAccessible`, `SetPoint`.
    Member(MemberPath),
    /// An entry of the compile unit `AttributeList`.
    Network(NetworkRef),
    /// An XML attribute of a `Part`/`Call` (e.g. `DisabledENO`, `Version`).
    Part { network: NetworkRef, uid: String },
}

/// One typed, validated, idempotent edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    /// Inserts a network at `index` (default: after the last network).
    AddNetwork {
        #[serde(default)]
        index: Option<usize>,
        network: NetworkSpec,
    },
    /// Replaces language, body and (if given) title/comment; keeps the compile unit's IDs.
    ReplaceNetwork {
        network: NetworkRef,
        with: NetworkSpec,
    },
    DeleteNetwork {
        network: NetworkRef,
    },
    MoveNetwork {
        network: NetworkRef,
        to: usize,
    },
    SetNetworkTitle {
        network: NetworkRef,
        #[serde(default)]
        culture: Option<String>,
        text: String,
    },
    SetNetworkComment {
        network: NetworkRef,
        #[serde(default)]
        culture: Option<String>,
        text: String,
    },
    /// Appends a box with its operands and wires to a LAD/FBD network.
    AddInstruction {
        network: NetworkRef,
        instruction: InstructionSpec,
    },
    /// Replaces a box (same UId, wires kept).
    ReplaceInstruction {
        network: NetworkRef,
        uid: String,
        with: BoxSpec,
    },
    /// Replaces the operand of an `Access` (same UId).
    SetOperand {
        network: NetworkRef,
        uid: String,
        operand: OperandSpec,
    },
    AddMember {
        section: String,
        /// Path of a parent struct member (empty: top level of the section).
        #[serde(default)]
        parent: Vec<String>,
        member: MemberSpec,
        #[serde(default)]
        index: Option<usize>,
    },
    ModifyMember {
        member: MemberPath,
        changes: MemberChanges,
    },
    DeleteMember {
        member: MemberPath,
    },
    /// Block-local rename: interface member plus every `LocalVariable` reference.
    RenameSymbol {
        from: String,
        to: String,
    },
    ChangeType {
        member: MemberPath,
        datatype: String,
        #[serde(default)]
        version: Option<String>,
    },
    SetComment {
        target: CommentTarget,
        #[serde(default)]
        culture: Option<String>,
        text: String,
    },
    /// `value: null` removes the attribute.
    SetAttribute {
        target: AttributeTarget,
        name: String,
        #[serde(default)]
        value: Option<String>,
    },
}
