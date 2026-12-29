//! The internal analysis model: a [`Project`] of blocks, PLC data types and tag tables built from
//! a set of exported files. Readers ([`crate::xml`], [`crate::scl`], [`crate::sd`], [`crate::tags`])
//! implement [`SourceDoc`]; a future adapter over the `tia-ir` SimaticML IR can implement it too.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Format of an exported file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceFormat {
    /// SimaticML (`blocks.export` format `xml`).
    Xml,
    /// SCL external source (`blocks.export` / `udt.export` format `scl_source`).
    Scl,
    /// SIMATIC SD document (`.s7dcl`, `blocks.export` format `simatic_sd`).
    Sd,
    /// Tag list as returned by `tags.list_tags` (`{name?, tags:[{name,datatype,address,comment?}]}`).
    TagsJson,
}

/// Block kind (protocol strings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub enum BlockKind {
    /// Organization block.
    #[serde(rename = "OB")]
    Ob,
    /// Function block.
    #[serde(rename = "FB")]
    Fb,
    /// Function.
    #[serde(rename = "FC")]
    Fc,
    /// Global data block.
    #[serde(rename = "GlobalDB")]
    GlobalDb,
    /// Instance data block.
    #[serde(rename = "InstanceDB")]
    InstanceDb,
    /// Array data block.
    #[serde(rename = "ArrayDB")]
    ArrayDb,
}

impl BlockKind {
    /// Protocol string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ob => "OB",
            Self::Fb => "FB",
            Self::Fc => "FC",
            Self::GlobalDb => "GlobalDB",
            Self::InstanceDb => "InstanceDB",
            Self::ArrayDb => "ArrayDB",
        }
    }

    /// True for OB/FB/FC.
    pub fn is_code(self) -> bool {
        matches!(self, Self::Ob | Self::Fb | Self::Fc)
    }

    /// True for data blocks.
    pub fn is_db(self) -> bool {
        !self.is_code()
    }
}

/// Byte span in a source file plus its 1-based line/column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Span {
    /// Byte offset of the first byte.
    pub start: usize,
    /// Byte offset after the last byte.
    pub end: usize,
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub col: u32,
}

/// Where something is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct Location {
    /// File, relative to the export directory (`/` separators).
    pub file: String,
    /// Block / UDT / tag table name.
    pub unit: String,
    /// 1-based network (compile unit) number; SCL source bodies count as network 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<u32>,
    /// 1-based line in the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// SimaticML part / access `UId`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
}

/// How an operand is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccessKind {
    /// Value read (contact, box input, SCL right-hand side, call input).
    Read,
    /// Value written (coil, S/R, box output, SCL assignment target, call output).
    Write,
    /// Both (call InOut, `Inc`, edge memory bits).
    ReadWrite,
    /// Instance of a call (`#T1` in `#T1.TON(...)`, `"IDB"(...)`).
    Instance,
    /// Start value assignment in a DB source (`BEGIN x := 1;`).
    Init,
    /// Unknown direction (unverified formats).
    Unknown,
}

impl AccessKind {
    /// True when the access reads the value.
    pub fn reads(self) -> bool {
        matches!(
            self,
            Self::Read | Self::ReadWrite | Self::Instance | Self::Unknown
        )
    }

    /// True when the access writes the value.
    pub fn writes(self) -> bool {
        matches!(self, Self::Write | Self::ReadWrite | Self::Instance)
    }
}

/// Operand scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// `#local` (block interface).
    Local,
    /// `"Global"` (tag, DB).
    Global,
    /// Absolute address (`%I0.0`).
    Absolute,
}

/// One component of a symbolic path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Component {
    /// Name (without quotes / `#`).
    pub name: String,
    /// Array index text (`3`, `#i`), when indexed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    /// Span of the name in the source (quotes included for quoted names, `#` excluded).
    #[serde(skip)]
    pub span: Option<Span>,
}

/// A symbolic operand (`#a.b[1]`, `"DB".x`, `%I0.0`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Operand {
    /// Scope.
    pub scope: Scope,
    /// Components, outermost first.
    pub components: Vec<Component>,
}

impl Operand {
    /// Canonical text (`#a.b[3]`, `"DB".x`, `%I0.0`), independent of the source format.
    pub fn text(&self) -> String {
        let mut s = String::new();
        for (i, c) in self.components.iter().enumerate() {
            match (i, self.scope) {
                (0, Scope::Local) => s.push_str(&crate::lex::local_ref(&c.name)),
                (0, Scope::Global) => s.push_str(&crate::lex::quote_global(&c.name)),
                (0, Scope::Absolute) => s.push_str(&c.name),
                _ => {
                    s.push('.');
                    s.push_str(&crate::lex::component_text(&c.name));
                }
            }
            if let Some(ix) = &c.index {
                s.push('[');
                s.push_str(ix);
                s.push(']');
            }
        }
        s
    }

    /// First component name.
    pub fn root(&self) -> &str {
        self.components.first().map(|c| c.name.as_str()).unwrap_or("")
    }
}

/// An operand use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Access {
    /// The operand.
    pub operand: Operand,
    /// Use.
    pub kind: AccessKind,
    /// Where.
    pub location: Location,
    /// Instruction (canonical name) or called block, when the operand is wired to one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instr: Option<String>,
    /// Pin / parameter name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
}

/// What a call names before resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CallTarget {
    /// A block named directly (`"FC"(...)`, SimaticML `CallInfo/@Name`).
    Block {
        /// Block name.
        name: String,
    },
    /// A global name that may be an FC or an instance DB (`"X"(...)` in SCL/SD).
    Global {
        /// Name.
        name: String,
    },
    /// A call on an instance operand (`#inst(...)`): the callee is the instance's type.
    Instance,
    /// A built-in instruction / system function (`Contact`, `TON`, `MOVE_BLK`).
    Instruction {
        /// Canonical instruction name.
        name: String,
    },
}

/// A call argument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Arg {
    /// Parameter name (absent for positional operands).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Span of the parameter name in the source (for renames).
    #[serde(skip)]
    pub name_span: Option<Span>,
    /// True for `=>` (output) / SimaticML `Section="Output"`.
    pub output: bool,
    /// Normalized actual parameter text (empty when unconnected).
    pub value: String,
}

/// A call site (block call or instruction).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CallSite {
    /// Target before resolution.
    pub target: CallTarget,
    /// Instance operand, when any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<Operand>,
    /// SimaticML `CallInfo/@BlockType`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_type: Option<String>,
    /// Arguments in source order.
    pub args: Vec<Arg>,
    /// Where.
    pub location: Location,
    /// Span of the callee name (quotes included) for block renames.
    #[serde(skip)]
    pub callee_span: Option<Span>,
    /// SimaticML: spans of `NameCon/@Name` values wired to this call, by parameter name.
    #[serde(skip)]
    pub pin_spans: Vec<(String, Span)>,
}

/// A normalized instruction (diff, fingerprints, metrics).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct Instr {
    /// Canonical name (`Contact`, `Coil`, `SCoil`, `Move`, `TON`, `call:FC_Scale`, `:=` for SCL assignments).
    pub name: String,
    /// Negated (`I_Contact`, `<Negated Name="operand"/>`).
    pub negated: bool,
    /// `(pin, value)` pairs, pins normalized (lowercase, no `_`), sorted by pin.
    pub operands: Vec<(String, String)>,
}

impl Instr {
    /// `Contact(operand=#a)` style rendering.
    pub fn render(&self) -> String {
        let ops: Vec<String> = self.operands.iter().map(|(p, v)| format!("{p}={v}")).collect();
        format!(
            "{}{}({})",
            if self.negated { "not " } else { "" },
            self.name,
            ops.join(", ")
        )
    }
}

/// A literal constant in code (magic numbers lint).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Literal {
    /// Text as written (normalized to upper case for typed literals).
    pub text: String,
    /// Where.
    pub location: Location,
}

/// Control-flow metrics of an SCL body.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ControlMetrics {
    /// 1 + decisions (IF, ELSIF, CASE labels, FOR, WHILE, REPEAT).
    pub cyclomatic: u32,
    /// Maximum nesting of IF/CASE/FOR/WHILE/REPEAT.
    pub max_nesting: u32,
    /// Statements (`;` at top level of the body).
    pub statements: u32,
}

/// One network (SimaticML compile unit, SD `NETWORK`, or a whole SCL source body).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Network {
    /// 1-based number.
    pub index: u32,
    /// Language (`LAD`, `FBD`, `SCL`, ...).
    pub language: String,
    /// Title (SimaticML text, or SD `S7_NetworkTitle` text id).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// 1-based first line in the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// Instructions.
    pub instrs: Vec<Instr>,
    /// Operand uses.
    pub accesses: Vec<Access>,
    /// Calls (blocks and instructions).
    pub calls: Vec<CallSite>,
    /// Literals.
    pub literals: Vec<Literal>,
    /// SCL control metrics (SCL bodies only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control: Option<ControlMetrics>,
    /// The network content was read generically from a format whose structure is not verified
    /// against real exports (e.g. SimaticML StructuredText): accesses have kind `unknown`.
    pub unverified: bool,
}

/// Interface member, DB member or UDT member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Member {
    /// Name.
    pub name: String,
    /// Data type text as written (`Bool`, `"UDT_Motor"`, `Array[0..3] of Bool`, `_.FB`).
    pub datatype: String,
    /// Section (`Input`, `Output`, `InOut`, `Static`, `Temp`, `Constant`, `Return`, `None`).
    pub section: String,
    /// Start value text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub init: Option<String>,
    /// Comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Struct members / expanded instance members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Member>,
    /// Span of the declared name.
    #[serde(skip)]
    pub name_span: Option<Span>,
    /// Span of the data type text.
    #[serde(skip)]
    pub type_span: Option<Span>,
    /// 1-based declaration line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

impl Member {
    /// Name of the user type this member refers to (UDT or FB), if any: `"X"`, `_.X`, `Array[..] of "X"`.
    pub fn type_ref(&self) -> Option<String> {
        type_ref(&self.datatype)
    }
}

/// User type named by a data type text (`"X"`, `_.X`, `Array[..] of "X"`).
pub fn type_ref(datatype: &str) -> Option<String> {
    let t = datatype.trim();
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("array")
        && let Some(p) = lower.find(" of ")
    {
        return type_ref(&t[p + 4..]);
    }
    if let Some(rest) = t.strip_prefix('"') {
        return rest
            .split('"')
            .next()
            .map(str::to_string)
            .filter(|s| !s.is_empty());
    }
    if let Some(rest) = t.strip_prefix("_.") {
        let rest = rest.trim_matches('"');
        return (!rest.is_empty()).then(|| rest.to_string());
    }
    None
}

/// Array element type text, when `datatype` is an array.
pub fn array_element(datatype: &str) -> Option<&str> {
    let lower = datatype.trim_start().to_ascii_lowercase();
    if !lower.starts_with("array") {
        return None;
    }
    lower.find(" of ").map(|p| datatype.trim_start()[p + 4..].trim())
}

/// A program block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Block {
    /// Name.
    pub name: String,
    /// Kind.
    pub kind: BlockKind,
    /// Programming language (`LAD`, `SCL`, `DB`, ...).
    pub language: String,
    /// Block number, when the export carries one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    /// File (relative).
    pub file: String,
    /// Format of the file.
    pub format: SourceFormat,
    /// Block title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Block comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Interface (top-level members with their section).
    pub members: Vec<Member>,
    /// FC return type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_type: Option<String>,
    /// Networks.
    pub networks: Vec<Network>,
    /// Instance DB: FB name; DB derived from a UDT: UDT name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub db_type: Option<String>,
    /// Span of the `db_type` reference (quotes included).
    #[serde(skip)]
    pub db_type_span: Option<Span>,
    /// Span of the name in the header / `<Name>` element.
    #[serde(skip)]
    pub name_span: Option<Span>,
    /// Start value assignments (`BEGIN` section of a DB source).
    pub inits: Vec<Access>,
    /// 1-based header line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

impl Block {
    /// Top-level member by name.
    pub fn member(&self, name: &str) -> Option<&Member> {
        find_member(&self.members, name)
    }

    /// Members of a section.
    pub fn section<'a>(&'a self, section: &'a str) -> impl Iterator<Item = &'a Member> + 'a {
        self.members
            .iter()
            .filter(move |m| m.section.eq_ignore_ascii_case(section))
    }

    /// Location of the block header.
    pub fn location(&self) -> Location {
        Location {
            file: self.file.clone(),
            unit: self.name.clone(),
            network: None,
            line: self.line,
            part: None,
        }
    }
}

/// Finds a member by name (exact, then ASCII case-insensitive).
pub fn find_member<'a>(members: &'a [Member], name: &str) -> Option<&'a Member> {
    members
        .iter()
        .find(|m| m.name == name)
        .or_else(|| members.iter().find(|m| m.name.eq_ignore_ascii_case(name)))
}

/// A PLC data type (UDT).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Udt {
    /// Name.
    pub name: String,
    /// File.
    pub file: String,
    /// Format.
    pub format: SourceFormat,
    /// Members (section `None`).
    pub members: Vec<Member>,
    /// Span of the name in the header.
    #[serde(skip)]
    pub name_span: Option<Span>,
    /// Comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// 1-based header line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// A PLC tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Tag {
    /// Name.
    pub name: String,
    /// Data type.
    pub datatype: String,
    /// Address (`%I0.0`).
    #[serde(default)]
    pub address: String,
    /// Comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// A tag table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagTable {
    /// Table name.
    pub name: String,
    /// File.
    pub file: String,
    /// Tags.
    pub tags: Vec<Tag>,
}

/// One unit read from a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unit {
    /// Program block.
    Block(Block),
    /// PLC data type.
    Udt(Udt),
    /// Tag table.
    TagTable(TagTable),
}

/// A problem reading one file (non-fatal: the file is skipped or partially read).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LoadDiagnostic {
    /// File.
    pub file: String,
    /// Message.
    pub message: String,
}

/// A file of the export set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SourceFile {
    /// Path relative to the export directory (`/` separators).
    pub path: String,
    /// Format.
    pub format: SourceFormat,
    /// SHA-256 of the content (hex).
    pub sha256: String,
    /// Size in bytes.
    pub bytes: u64,
    /// The file starts with a UTF-8 byte order mark (spans are relative to the text after it;
    /// add 3 to get file byte offsets).
    pub bom: bool,
}

/// Something that yields analysis units: the built-in readers, or an adapter over another IR
/// (e.g. the `tia-ir` SimaticML IR, once it exists).
pub trait SourceDoc {
    /// Format of the underlying document.
    fn format(&self) -> SourceFormat;
    /// Units of the document; `file` is the relative path used in locations.
    fn units(&self, file: &str) -> Result<Vec<Unit>, String>;
}

/// An export set: every block, UDT and tag table found, plus the files they came from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Project {
    /// Files (sorted by path).
    pub files: Vec<SourceFile>,
    /// Blocks (sorted by name).
    pub blocks: Vec<Block>,
    /// UDTs (sorted by name).
    pub udts: Vec<Udt>,
    /// Tag tables (sorted by name).
    pub tag_tables: Vec<TagTable>,
    /// Per-file problems.
    pub diagnostics: Vec<LoadDiagnostic>,
    /// SHA-256 over the sorted `(path, sha256)` list (hex).
    pub hash: String,
    /// Decoded text of every file (UTF-8 BOM removed; spans index into this text). Used by the
    /// rename planner to build exact edits.
    pub texts: std::collections::BTreeMap<String, std::sync::Arc<str>>,
}

impl Project {
    /// Block by name (exact, then case-insensitive).
    pub fn block(&self, name: &str) -> Option<&Block> {
        self.blocks
            .iter()
            .find(|b| b.name == name)
            .or_else(|| self.blocks.iter().find(|b| b.name.eq_ignore_ascii_case(name)))
    }

    /// UDT by name.
    pub fn udt(&self, name: &str) -> Option<&Udt> {
        self.udts
            .iter()
            .find(|u| u.name == name)
            .or_else(|| self.udts.iter().find(|u| u.name.eq_ignore_ascii_case(name)))
    }

    /// Tag by name with its table.
    pub fn tag(&self, name: &str) -> Option<(&TagTable, &Tag)> {
        let exact = self
            .tag_tables
            .iter()
            .find_map(|t| t.tags.iter().find(|g| g.name == name).map(|g| (t, g)));
        exact.or_else(|| {
            self.tag_tables.iter().find_map(|t| {
                t.tags
                    .iter()
                    .find(|g| g.name.eq_ignore_ascii_case(name))
                    .map(|g| (t, g))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_refs() {
        assert_eq!(type_ref("\"UDT_Motor\""), Some("UDT_Motor".into()));
        assert_eq!(type_ref("_.T_LADSUB_53"), Some("T_LADSUB_53".into()));
        assert_eq!(type_ref("Array[0..3] of \"U\""), Some("U".into()));
        assert_eq!(type_ref("Bool"), None);
        assert_eq!(type_ref("TON_TIME"), None);
        assert_eq!(array_element("Array[0..3] of Bool"), Some("Bool"));
        assert_eq!(array_element("Bool"), None);
    }

    #[test]
    fn operand_text_is_canonical() {
        let op = Operand {
            scope: Scope::Global,
            components: vec![
                Component {
                    name: "DB".into(),
                    index: None,
                    span: None,
                },
                Component {
                    name: "a b".into(),
                    index: Some("3".into()),
                    span: None,
                },
            ],
        };
        assert_eq!(op.text(), "\"DB\".\"a b\"[3]");
        let l = Operand {
            scope: Scope::Local,
            components: vec![Component {
                name: "a".into(),
                index: None,
                span: None,
            }],
        };
        assert_eq!(l.text(), "#a");
    }
}
