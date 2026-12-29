//! SIMATIC SD (`.s7dcl`) text format: parser, printer, normalizer and builder, focused on LAD.
//!
//! Grammar facts come from `docs/research/lad-format.md` and from real V21 exports. The model is
//! **lossless**: [`parse`] followed by [`SdDocument::print`] reproduces the input byte for byte.
//! Constructs the parser does not understand are kept verbatim ([`Element::Raw`],
//! [`VarSection::Raw`], [`NetworkBody::Raw`], [`SdBlock::tail_raw`]); formatting that differs from
//! the canonical TIA layout is kept in `verbatim` fields, which [`SdDocument::print_canonical`]
//! ignores. Code that edits a parsed tree should call [`SdDocument::clear_verbatim`] first so the
//! printer re-renders the edited parts.
//!
//! SCL networks (`S7_Language := "SCL"`) are kept as opaque raw text.

mod builder;
pub mod check;
pub mod edit;
mod lexer;
mod normalize;
mod parser;
mod printer;
pub mod texts;

pub use builder::LadBuilder;
pub use normalize::{Diff, NormalizeOptions, normalize, semantic_eq, semantic_eq_with};
pub use parser::{ParseError, parse};
pub(crate) use printer::print_network;

use std::fmt;

/// Line terminator style of a document (TIA writes CRLF on Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Newline {
    /// `\n`
    #[default]
    Lf,
    /// `\r\n`
    CrLf,
}

/// One `key := "value"` entry of a pragma block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PragmaEntry {
    /// Pragma key, e.g. `S7_Language`.
    pub key: String,
    /// Value between the double quotes, kept exactly as written.
    pub value: String,
}

/// A pragma block `{ k := "v"; ... }`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pragma {
    /// Entries in source order.
    pub entries: Vec<PragmaEntry>,
    /// Layout: one entry per line (`true`) or `{ k := "v" }` on one line (`false`).
    /// TIA uses one line exactly when there is a single entry (block header: always multi-line).
    pub multiline: bool,
}

impl Pragma {
    /// Empty pragma.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builder-style: adds or replaces an entry and applies the TIA layout rule.
    #[must_use]
    pub fn with(mut self, key: &str, value: &str) -> Self {
        self.set(key, value);
        self
    }

    /// Value of `key`, if present.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.value.as_str())
    }

    /// Adds or replaces an entry; layout becomes multi-line when there is more than one entry.
    pub fn set(&mut self, key: &str, value: &str) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
            e.value = value.to_string();
        } else {
            self.entries.push(PragmaEntry {
                key: key.to_string(),
                value: value.to_string(),
            });
        }
        self.multiline = self.entries.len() > 1;
    }

    /// Removes an entry; returns its value.
    pub fn remove(&mut self, key: &str) -> Option<String> {
        let pos = self.entries.iter().position(|e| e.key == key)?;
        let v = self.entries.remove(pos).value;
        self.multiline = self.entries.len() > 1;
        Some(v)
    }
}

/// Kind of program unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    /// `ORGANIZATION_BLOCK`
    OrganizationBlock,
    /// `FUNCTION_BLOCK`
    FunctionBlock,
    /// `FUNCTION`
    Function,
    /// `DATA_BLOCK`
    DataBlock,
    /// `TYPE` (PLC data type)
    Type,
    /// Any other top-level keyword; its body is kept but not interpreted.
    Other(String),
}

impl BlockKind {
    /// Keyword as written in SD.
    pub fn keyword(&self) -> &str {
        match self {
            Self::OrganizationBlock => "ORGANIZATION_BLOCK",
            Self::FunctionBlock => "FUNCTION_BLOCK",
            Self::Function => "FUNCTION",
            Self::DataBlock => "DATA_BLOCK",
            Self::Type => "TYPE",
            Self::Other(k) => k,
        }
    }

    /// Inverse of [`BlockKind::keyword`].
    pub fn from_keyword(k: &str) -> Self {
        match k {
            "ORGANIZATION_BLOCK" => Self::OrganizationBlock,
            "FUNCTION_BLOCK" => Self::FunctionBlock,
            "FUNCTION" => Self::Function,
            "DATA_BLOCK" => Self::DataBlock,
            "TYPE" => Self::Type,
            other => Self::Other(other.to_string()),
        }
    }
}

/// A connection point: the left power rail or a named branch wire (`wire#w1`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WireRef {
    /// `wire#powerrail`
    Powerrail,
    /// `wire#<id>`, ids are `w1`, `w2`, ... on export.
    Named(String),
}

impl WireRef {
    /// Parses `wire#...` (prefix case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.len() < 5 || !s[..5].eq_ignore_ascii_case("wire#") {
            return None;
        }
        let id = &s[5..];
        if id.is_empty() {
            return None;
        }
        if id.eq_ignore_ascii_case("powerrail") {
            Some(Self::Powerrail)
        } else {
            Some(Self::Named(id.to_string()))
        }
    }

    /// Named wire.
    pub fn named(id: &str) -> Self {
        Self::Named(id.to_string())
    }
}

impl fmt::Display for WireRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Powerrail => f.write_str("wire#powerrail"),
            Self::Named(id) => write!(f, "wire#{id}"),
        }
    }
}

/// Classification of an operand text (informational).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperandKind {
    /// Empty (e.g. an unconnected output `et =>`).
    Empty,
    /// `"Tag"` or `"DB".member...`
    Global,
    /// `#local...`
    Local,
    /// `wire#...`
    Wire,
    /// Number, typed literal (`T#5s`, `16#FF`), `TRUE`/`FALSE`, string.
    Literal,
    /// Anything else (expressions).
    Expr,
}

/// An operand or expression, kept as the exact source text (trimmed).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Operand {
    /// Source text.
    pub text: String,
}

impl Operand {
    /// Operand from text.
    pub fn new(text: &str) -> Self {
        Self {
            text: text.trim().to_string(),
        }
    }

    /// Wire reference, if the operand is exactly one.
    pub fn wire(&self) -> Option<WireRef> {
        WireRef::parse(&self.text)
    }

    /// Coarse classification.
    pub fn kind(&self) -> OperandKind {
        let t = self.text.as_str();
        if t.is_empty() {
            return OperandKind::Empty;
        }
        if self.wire().is_some() {
            return OperandKind::Wire;
        }
        let toks = lexer::tokenize(t);
        let single = toks.len() == 1;
        if t.starts_with('#') && !t.contains(' ') {
            return OperandKind::Local;
        }
        if t.starts_with('"') && !t.contains(' ') {
            return OperandKind::Global;
        }
        if single {
            let k = toks[0].kind;
            if matches!(
                k,
                lexer::TokKind::Number | lexer::TokKind::Typed | lexer::TokKind::Str
            ) || t.eq_ignore_ascii_case("TRUE")
                || t.eq_ignore_ascii_case("FALSE")
            {
                return OperandKind::Literal;
            }
        }
        if toks.len() == 2 && &t[toks[0].start..toks[0].end] == "-" && toks[1].kind == lexer::TokKind::Number
        {
            return OperandKind::Literal;
        }
        OperandKind::Expr
    }
}

impl From<&str> for Operand {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

/// Direction of a named argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgDir {
    /// `name := value`
    In,
    /// `name => value`
    Out,
}

impl ArgDir {
    /// Assignment operator.
    pub fn op(self) -> &'static str {
        match self {
            Self::In => ":=",
            Self::Out => "=>",
        }
    }
}

/// Named argument of a box / call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arg {
    /// Parameter name (`in`, `out1`, `pt`, ...).
    pub name: String,
    /// `:=` or `=>`.
    pub dir: ArgDir,
    /// Actual parameter (may be empty for an unconnected output).
    pub value: Operand,
}

/// A LAD element written in call syntax: `Contact( x )`, `Move( in := 0, out1 => #x )`,
/// `#Timers.T1.TON( pt := ..., et => ... )`, `#Inst( ... )`, `"Fc"( ... )`, `Not()`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Call {
    /// Element pragma written on the line before (e.g. `{ S7_Templates := "time_type := Time" }`).
    pub pragma: Option<Pragma>,
    /// Instance the call is made on (`#Timers.T1` in `#Timers.T1.TON(...)`, or `#Inst` in
    /// `#Inst(...)`). Split heuristic: a callee with a selector path whose last selector is an
    /// unquoted identifier is `instance.name`; otherwise the whole callee is the instance and
    /// `name` is empty. Printing `instance` + `.` + `name` is always lossless.
    pub instance: Option<Operand>,
    /// Instruction or block name (`Contact`, `Move`, `TON`, `"deviceState"`); empty for a direct
    /// instance call.
    pub name: String,
    /// Named arguments in source order (printed after positional ones).
    pub args: Vec<Arg>,
    /// Positional operands (`Contact( "Start" )`).
    pub positional: Vec<Operand>,
    /// TIA writes a whitespace-only line right before the box. Real V21 (lad-loop run
    /// 20261208-111550-lad1): for a box WITHOUT element pragma (`Move`, `Mul`, `Div`, `Add` without
    /// template) the line coincides with SimaticML `Part/@DisabledENO="true"`; a box WITH an element
    /// pragma (`Add`/`Sub` with `SrcType`, `Convert`, `Inc`, `Xor`) has no such line in SD yet is
    /// `DisabledENO="true"` in SimaticML, and `S7_GenerateENO := "TRUE"` in its pragma means
    /// `DisabledENO="false"` (`LIMIT`). Semantic: compared by [`semantic_eq`]; hand-written text
    /// must not put a blank line before a box unless this is meant.
    pub disabled_eno: bool,
}

impl Call {
    /// Callee as printed.
    pub fn callee(&self) -> String {
        match &self.instance {
            Some(i) if self.name.is_empty() => i.text.clone(),
            Some(i) => format!("{}.{}", i.text, self.name),
            None => self.name.clone(),
        }
    }
}

/// One element of a rung, in editor order (left to right, top to bottom).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Element {
    /// Instruction / box / call.
    Call(Call),
    /// Branch point `wire#wN` inside a rung.
    Wire(WireRef),
    /// Unrecognized text, kept verbatim (may span several lines; continuation lines keep their
    /// original indentation).
    Raw(String),
}

/// `RUNG <start> ... END_RUNG [<end>]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rung {
    /// Origin of the rung.
    pub start: WireRef,
    /// Elements.
    pub elements: Vec<Element>,
    /// Wire the rung joins at its end, if any.
    pub end: Option<WireRef>,
}

/// Body of a network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkBody {
    /// LAD rungs.
    Lad(Vec<Rung>),
    /// Opaque text (SCL networks, or a graphic body the parser does not understand): every line
    /// between `NETWORK` and `END_NETWORK`, newline-terminated, exactly as in the source.
    Raw(String),
}

/// `[pragma] NETWORK ... END_NETWORK`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    /// Network pragma (`S7_Language`, `S7_NetworkTitle`, `S7_NetworkComment`, ...).
    pub pragmas: Option<Pragma>,
    /// Content.
    pub body: NetworkBody,
    /// Blank lines before the network (trivia).
    pub blank_before: usize,
    /// Exact body text when it differs from the canonical rendering of `body` (trivia).
    pub verbatim: Option<String>,
}

impl Network {
    /// New LAD network with `{ S7_Language := "LAD" }`.
    pub fn lad(rungs: Vec<Rung>) -> Self {
        Self {
            pragmas: Some(Pragma::new().with("S7_Language", "LAD")),
            body: NetworkBody::Lad(rungs),
            blank_before: 0,
            verbatim: None,
        }
    }

    /// `S7_Language` pragma value.
    pub fn language(&self) -> Option<&str> {
        self.pragmas.as_ref()?.get("S7_Language")
    }

    /// `S7_NetworkTitle` pragma value (an MLC text id on export).
    pub fn title(&self) -> Option<&str> {
        self.pragmas.as_ref()?.get("S7_NetworkTitle")
    }
}

/// One interface member (`name : Type [:= init];` or a `STRUCT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Pragma written before the member.
    pub pragma: Option<Pragma>,
    /// Name as written (quotes included when quoted, e.g. `"M"`).
    pub name: String,
    /// Type text (`Bool`, `Array[1..2] of _.UDT`, `STRUCT`).
    pub ty: String,
    /// Initial value text.
    pub init: Option<String>,
    /// Members of a `STRUCT` (type text ends with `STRUCT`), closed by `END_STRUCT;`.
    pub children: Option<Vec<Member>>,
}

impl Member {
    /// Leaf member.
    pub fn new(name: &str, ty: &str) -> Self {
        Self {
            pragma: None,
            name: name.to_string(),
            ty: ty.to_string(),
            init: None,
            children: None,
        }
    }
}

/// An interface section or the body of a `TYPE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VarSection {
    /// `VAR_INPUT` ... `END_VAR` (keyword line kept as written: `VAR`, `VAR_TEMP`, `VAR RETAIN`,
    /// `VAR CONSTANT`, ...).
    Vars {
        /// Section keyword line (trimmed).
        keyword: String,
        /// Members.
        members: Vec<Member>,
        /// Blank lines before (trivia).
        blank_before: usize,
        /// Exact text when it differs from the canonical rendering (trivia).
        verbatim: Option<String>,
    },
    /// Members of a `TYPE ... END_TYPE` unit (no `VAR` wrapper).
    TypeBody {
        /// Members.
        members: Vec<Member>,
        /// Exact text when it differs from the canonical rendering (trivia).
        verbatim: Option<String>,
    },
    /// Text the parser did not understand (full lines, newline-terminated).
    Raw {
        /// Exact text.
        text: String,
        /// Blank lines before (trivia).
        blank_before: usize,
    },
}

/// The program unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdBlock {
    /// Unit kind.
    pub kind: BlockKind,
    /// Name without quotes (for `TYPE`: the first member's name, informational only).
    pub name: String,
    /// Whether the name is written in double quotes (`DATA_BLOCK` names are not).
    pub name_quoted: bool,
    /// Text after `:` in the header: return type of a `FUNCTION` (`Void`), type of a derived
    /// `DATA_BLOCK` (`UDT_Settings`).
    pub return_type: Option<String>,
    /// Pragma between the header line and the first section (not followed by `NETWORK`).
    pub attrs: Option<Pragma>,
    /// Interface sections (or the `TYPE` body).
    pub sections: Vec<VarSection>,
    /// Networks.
    pub networks: Vec<Network>,
    /// Unparsed remainder of the body (full lines), kept verbatim.
    pub tail_raw: Option<String>,
    /// Blank lines before the `END_...` line (trivia).
    pub blank_before_end: usize,
}

impl SdBlock {
    /// Empty block.
    pub fn new(kind: BlockKind, name: &str) -> Self {
        let name_quoted = !matches!(kind, BlockKind::DataBlock | BlockKind::Type);
        Self {
            kind,
            name: name.to_string(),
            name_quoted,
            return_type: None,
            attrs: None,
            sections: Vec::new(),
            networks: Vec::new(),
            tail_raw: None,
            blank_before_end: 0,
        }
    }
}

/// A parsed `.s7dcl` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdDocument {
    /// UTF-8 BOM present (TIA writes one).
    pub bom: bool,
    /// Line terminator style.
    pub newline: Newline,
    /// Leading block pragma (`S7_Optimized`, `S7_PreferredLanguage`, `S7_Version`, ...).
    pub header_pragmas: Option<Pragma>,
    /// The unit.
    pub block: SdBlock,
    /// Text after the `END_...` keyword (normally one newline).
    pub trailing: String,
    /// Whole-file text (after the BOM, original newlines) when no structured rendering
    /// reproduces it (last-resort fallback; trivia).
    pub verbatim: Option<String>,
}

impl SdDocument {
    /// New document with the given block, BOM + CRLF like TIA.
    pub fn new(block: SdBlock) -> Self {
        Self {
            bom: true,
            newline: Newline::CrLf,
            header_pragmas: None,
            block,
            trailing: "\n".to_string(),
            verbatim: None,
        }
    }

    /// Drops all `verbatim` overrides so that the printer renders the tree canonically.
    pub fn clear_verbatim(&mut self) {
        self.verbatim = None;
        for s in &mut self.block.sections {
            match s {
                VarSection::Vars { verbatim, .. } | VarSection::TypeBody { verbatim, .. } => {
                    *verbatim = None;
                }
                VarSection::Raw { .. } => {}
            }
        }
        for n in &mut self.block.networks {
            n.verbatim = None;
        }
    }

    /// Places where the parser had to keep text verbatim instead of (or on top of) the structured
    /// model. Empty means the canonical printer alone reproduces the source. SCL network bodies
    /// are opaque by design and not listed.
    pub fn fallbacks(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.verbatim.is_some() {
            out.push("document: verbatim".to_string());
        }
        for (i, s) in self.block.sections.iter().enumerate() {
            match s {
                VarSection::Vars { verbatim, .. } | VarSection::TypeBody { verbatim, .. } => {
                    if verbatim.is_some() {
                        out.push(format!("section #{}: verbatim", i + 1));
                    }
                }
                VarSection::Raw { .. } => out.push(format!("section #{}: raw", i + 1)),
            }
        }
        for (i, n) in self.block.networks.iter().enumerate() {
            if let Some(v) = &n.verbatim
                && !same_but_trailing_space(v, &n.body)
            {
                out.push(format!("network #{}: verbatim", i + 1));
            }
            match &n.body {
                NetworkBody::Raw(_) => {
                    let lang = n.language().unwrap_or("");
                    if !lang.eq_ignore_ascii_case("SCL") {
                        out.push(format!("network #{}: raw {lang} body", i + 1));
                    }
                }
                NetworkBody::Lad(rungs) => {
                    for (r, rung) in rungs.iter().enumerate() {
                        for (e, el) in rung.elements.iter().enumerate() {
                            if matches!(el, Element::Raw(_)) {
                                out.push(format!(
                                    "network #{} rung #{} element #{}: raw",
                                    i + 1,
                                    r + 1,
                                    e + 1
                                ));
                            }
                        }
                    }
                }
            }
        }
        if self.block.tail_raw.is_some() {
            out.push("block: raw tail".to_string());
        }
        out
    }
}

/// The kept text of a network body equals its canonical rendering except for spaces at line
/// ends (agents and editors strip them; TIA writes e.g. `et =>  ` and `"; ` with them): the
/// network is fully understood, so this is no fallback (the text is still kept byte-exact).
fn same_but_trailing_space(kept: &str, body: &NetworkBody) -> bool {
    let mut canon = String::new();
    printer::network_body(&mut canon, body);
    kept.lines()
        .map(str::trim_end)
        .eq(canon.lines().map(str::trim_end))
}
