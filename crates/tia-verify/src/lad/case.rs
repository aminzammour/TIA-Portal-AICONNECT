//! LAD loop cases (`tests/lad/cases/NN_<name>.toml`) and the SD document built from them.
//!
//! A case is a tiny LAD block written in SIMATIC SD rung syntax (the same text TIA exports), so a
//! future agent can read and write cases without learning a second DSL:
//!
//! ```toml
//! description = "Normally open contact drives a coil"
//! instructions = ["Contact", "Coil"]     # what the case proves (docs/lad-instructions.md)
//! expected = "pass"                      # "pass": syntax from our sources; "unknown": experiment
//! source = "help H-SD-LAD; real corpus"  # where the syntax comes from
//! block = "FC"                           # "FC" (default) or "FB" (needed for statics / instances)
//!
//! [interface]                            # "name : Type [:= init]"
//! input = ["a : Bool"]
//! output = ["q : Bool"]
//!
//! [[network]]
//! lad = """
//! RUNG wire#powerrail
//!     Contact( #a )
//!     Coil( #q )
//! END_RUNG
//! """
//! ```
//!
//! Operands must be the case's own interface members (`#a`) or objects of the fixture project
//! (`tests/fixtures/sample.v21.json`: tags `"Start"`, `"Stop"`, `"MotorOn"`, blocks such as
//! `"FC_Scale"`), so no customer data is ever needed. The block is named `T_LAD_<stem>` (FC) or
//! `T_LADFB_<stem>` (FB).
//!
//! An empty line inside a rung right before a box is TIA's disabled-ENO marker (SimaticML
//! `DisabledENO`); write it where TIA does (real V21: new `Move`, `Mul`, `Div` and template-less
//! `Add` boxes are re-exported ENO-disabled). Do not use blank lines for layout inside a rung.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tia_ir::sd::{self, Element, LadBuilder, Member, NetworkBody, NormalizeOptions, OperandKind, SdDocument};

/// What we expect real TIA to do with a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expected {
    /// The syntax comes from a real export or the installed help: a failure is a regression.
    Pass,
    /// The syntax is a guess (not in our sources): the loop run is the experiment.
    Unknown,
}

/// Block kind of a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CaseBlock {
    #[default]
    #[serde(rename = "FC")]
    Fc,
    #[serde(rename = "FB")]
    Fb,
    /// LAD in an organization block (no number: TIA assigns a free one).
    #[serde(rename = "OB")]
    Ob,
}

/// Interface members, one `name : Type [:= init]` string each.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseInterface {
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default)]
    pub output: Vec<String>,
    #[serde(default)]
    pub in_out: Vec<String>,
    /// FB only.
    #[serde(default, rename = "static")]
    pub statics: Vec<String>,
    #[serde(default)]
    pub temp: Vec<String>,
}

/// One LAD network: rung text in SD syntax (indentation free).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseNetwork {
    pub lad: String,
    /// Network title / comment (plain text). Written as MLC ids in the `.s7dcl` and the texts in
    /// a generated `.s7res`; compared only with `compare_texts = true`.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub comment: Option<String>,
}

/// Objects a case needs before its block can be imported (created in order, deleted in reverse
/// order after the case). Names must start with `T_LAD` (synthetic objects only).
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SetupStep {
    /// `blocks.create_from_source` with an SCL source (FB, FC, global DB, UDT).
    SclSource { file_name: String, text: String },
    /// `db.create_instance` of FB `fb` (block name) named `name`.
    InstanceDb { name: String, fb: String },
}

impl SetupStep {
    /// Names of the global objects this step creates.
    pub fn names(&self) -> Vec<String> {
        match self {
            Self::InstanceDb { name, .. } => vec![name.clone()],
            Self::SclSource { text, .. } => text
                .lines()
                .filter_map(|l| {
                    let l = l.trim_start();
                    let kw = ["FUNCTION_BLOCK", "FUNCTION", "DATA_BLOCK", "TYPE"]
                        .iter()
                        .find(|k| l.starts_with(*k) && l[k.len()..].starts_with(char::is_whitespace))?;
                    let rest = l[kw.len()..].trim_start().strip_prefix('"')?;
                    rest.split('"').next().map(str::to_owned)
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseFile {
    description: String,
    instructions: Vec<String>,
    expected: Expected,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    block: CaseBlock,
    #[serde(default)]
    interface: CaseInterface,
    #[serde(default)]
    setup: Vec<SetupStep>,
    /// Compare network titles / comments (resolved to their texts through the `.s7res`).
    /// Check that `#` operands are interface members and globals fixture objects (default true;
    /// `false` only for negative experiments such as an undeclared operand).
    #[serde(default = "yes")]
    check_operands: bool,
    #[serde(default)]
    compare_texts: bool,
    network: Vec<CaseNetwork>,
}

/// A loaded, validated case.
#[derive(Debug, Clone)]
pub struct LadCase {
    /// File stem, e.g. `01_contact_coil`.
    pub id: String,
    pub path: PathBuf,
    pub description: String,
    pub instructions: Vec<String>,
    pub expected: Expected,
    pub source: Option<String>,
    pub notes: Option<String>,
    pub block: CaseBlock,
    pub interface: CaseInterface,
    pub setup: Vec<SetupStep>,
    pub check_operands: bool,
    pub compare_texts: bool,
    pub networks: Vec<CaseNetwork>,
}

/// Names of global objects the fixture project provides (tags, blocks, UDTs).
#[derive(Debug, Clone, Default)]
pub struct FixtureNames {
    names: BTreeSet<String>,
}

impl FixtureNames {
    /// Reads `tests/fixtures/sample.v21.json` (tag names, block names, UDT names).
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let v: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .with_context(|| format!("parsing {}", path.display()))?;
        let mut names = BTreeSet::new();
        let last = |p: &str| p.rsplit('/').next().unwrap_or(p).to_owned();
        if let Some(tags) = v.pointer("/tag_table/tags").and_then(|t| t.as_array()) {
            names.extend(tags.iter().filter_map(|t| t["name"].as_str()).map(str::to_owned));
        }
        for ptr in ["/expect/blocks", "/expect/created_by_tia"] {
            if let Some(bs) = v.pointer(ptr).and_then(|t| t.as_array()) {
                names.extend(bs.iter().filter_map(|b| b["path"].as_str()).map(last));
            }
        }
        if let Some(us) = v.pointer("/expect/udts").and_then(|t| t.as_array()) {
            names.extend(us.iter().filter_map(|u| u.as_str()).map(str::to_owned));
        }
        if names.is_empty() {
            bail!("{}: no tag, block or UDT names found", path.display());
        }
        Ok(Self { names })
    }

    /// From an explicit list (tests).
    pub fn from_names<I: IntoIterator<Item = S>, S: Into<String>>(it: I) -> Self {
        Self {
            names: it.into_iter().map(Into::into).collect(),
        }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.names.contains(name)
    }
}

/// `name : Type [:= init]`.
pub fn parse_member(s: &str) -> Result<Member> {
    let (name, rest) = s
        .split_once(':')
        .with_context(|| format!("member `{s}`: expected `name : Type [:= init]`"))?;
    let name = name.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("member `{s}`: name must be a plain identifier");
    }
    let rest = rest.trim();
    // `rest` may start with `=` when the line was `name := x` (no type).
    if rest.starts_with('=') {
        bail!("member `{s}`: missing type");
    }
    // `st : STRUCT { x : Bool; n : Int }`
    if rest.len() >= 6 && rest[..6].eq_ignore_ascii_case("STRUCT") {
        let body = rest[6..]
            .trim()
            .strip_prefix('{')
            .and_then(|b| b.trim_end().trim_end_matches(';').strip_suffix('}'))
            .with_context(|| {
                format!("member `{s}`: write a struct as `name : STRUCT {{ a : Bool; b : Int }}`")
            })?;
        let children = body
            .split(';')
            .filter(|c| !c.trim().is_empty())
            .map(parse_member)
            .collect::<Result<Vec<_>>>()?;
        if children.is_empty() {
            bail!("member `{s}`: empty STRUCT");
        }
        let mut m = Member::new(name, "STRUCT");
        m.children = Some(children);
        return Ok(m);
    }
    let (ty, init) = match rest.split_once(":=") {
        Some((t, i)) => (t.trim(), Some(i.trim().trim_end_matches(';').trim().to_owned())),
        None => (rest.trim_end_matches(';').trim(), None),
    };
    if ty.is_empty() {
        bail!("member `{s}`: missing type");
    }
    let mut m = Member::new(name, ty);
    m.init = init;
    Ok(m)
}

impl LadCase {
    /// Loads and validates one case file.
    pub fn load(path: &Path) -> Result<Self> {
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .context("case file name is not UTF-8")?
            .to_owned();
        let ok_id = id.len() > 3
            && id.as_bytes()[..2].iter().all(u8::is_ascii_digit)
            && id.as_bytes()[2] == b'_'
            && id[3..]
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !ok_id {
            bail!(
                "{}: case file names must look like `NN_lower_snake.toml`",
                path.display()
            );
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let f: CaseFile = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        if f.instructions.is_empty() {
            bail!(
                "{}: `instructions` must name at least one instruction",
                path.display()
            );
        }
        if f.network.is_empty() {
            bail!("{}: at least one [[network]] is required", path.display());
        }
        if f.block != CaseBlock::Fb && !f.interface.statics.is_empty() {
            bail!(
                "{}: only an FB has static members (an FC has no static); use block = \"FB\"",
                path.display()
            );
        }
        Ok(Self {
            id,
            path: path.to_owned(),
            description: f.description,
            instructions: f.instructions,
            expected: f.expected,
            source: f.source,
            notes: f.notes,
            block: f.block,
            interface: f.interface,
            setup: f.setup,
            check_operands: f.check_operands,
            compare_texts: f.compare_texts,
            networks: f.network,
        })
    }

    /// Loads every `*.toml` in `dir`, sorted by file name. Duplicate numbers are an error.
    pub fn load_dir(dir: &Path) -> Result<Vec<Self>> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .with_context(|| format!("reading cases dir {}", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        files.sort();
        let cases = files.iter().map(|p| Self::load(p)).collect::<Result<Vec<_>>>()?;
        let mut seen = BTreeSet::new();
        for c in &cases {
            if !seen.insert(&c.id[..2]) {
                bail!("case number {} is used twice ({})", &c.id[..2], c.id);
            }
        }
        Ok(cases)
    }

    /// Name of the block in the PLC.
    pub fn block_name(&self) -> String {
        match self.block {
            CaseBlock::Fc => format!("T_LAD_{}", self.id),
            CaseBlock::Fb => format!("T_LADFB_{}", self.id),
            CaseBlock::Ob => format!("T_LADOB_{}", self.id),
        }
    }

    fn sections(&self) -> [(&'static str, &[String]); 5] {
        let i = &self.interface;
        [
            ("VAR_INPUT", &i.input),
            ("VAR_OUTPUT", &i.output),
            ("VAR_IN_OUT", &i.in_out),
            ("VAR", &i.statics),
            ("VAR_TEMP", &i.temp),
        ]
    }

    /// `.s7res` text for the network titles / comments (`None` when there are none).
    pub fn resources(&self) -> Option<String> {
        let mut s = String::from(
            "MultiLingualTexts:
",
        );
        let mut any = false;
        for (i, n) in self.networks.iter().enumerate() {
            for (prefix, text) in [("c", &n.comment), ("t", &n.title)] {
                if let Some(t) = text {
                    any = true;
                    s.push_str(&format!(
                        "  - id: MLC_{prefix}{}
    en-US: {t}
",
                        i + 1
                    ));
                }
            }
        }
        any.then_some(s)
    }

    /// MLC id → text of [`Self::resources`].
    pub fn texts(&self) -> std::collections::BTreeMap<String, String> {
        self.resources().map(|r| parse_s7res(&r)).unwrap_or_default()
    }

    /// Builds the intended document (canonical TIA layout, LF, no BOM).
    pub fn build(&self, fixture: &FixtureNames) -> Result<SdDocument> {
        let name = self.block_name();
        let mut b = match self.block {
            CaseBlock::Fc => LadBuilder::function(&name, "Void"),
            CaseBlock::Fb => LadBuilder::function_block(&name),
            CaseBlock::Ob => LadBuilder::organization_block(&name),
        };
        let mut locals = BTreeSet::new();
        for (kw, members) in self.sections() {
            for m in members {
                let m = parse_member(m).with_context(|| format!("case {}", self.id))?;
                locals.insert(m.name.to_ascii_lowercase());
                b = b.member(kw, m);
            }
        }
        let mut doc = b.build();
        let has_sections = !doc.block.sections.is_empty();
        for (i, n) in self.networks.iter().enumerate() {
            let mut net =
                parse_network(&n.lad).with_context(|| format!("case {} network #{}", self.id, i + 1))?;
            net.blank_before = usize::from(i == 0 && has_sections);
            let p = net.pragmas.get_or_insert_with(sd::Pragma::new);
            if n.comment.is_some() {
                p.set("S7_NetworkComment", &format!("MLC_c{}", i + 1));
            }
            if n.title.is_some() {
                p.set("S7_NetworkTitle", &format!("MLC_t{}", i + 1));
            }
            doc.block.networks.push(net);
        }
        doc.bom = false;
        doc.newline = sd::Newline::Lf;
        doc.clear_verbatim();
        // What we send is exactly what we compare against: re-parse the printed text.
        let text = doc.print_canonical();
        let doc = sd::parse(&text)
            .map_err(|e| anyhow::anyhow!("case {}: built document does not parse: {e}", self.id))?;
        let mut known = fixture.clone();
        for s in &self.setup {
            for n in s.names() {
                if !n.starts_with("T_LAD") {
                    bail!(
                        "case {}: setup object `{n}` must be named T_LAD... (synthetic objects only)",
                        self.id
                    );
                }
                known.names.insert(n);
            }
        }
        if self.check_operands {
            check_operands(&doc, &locals, &known).with_context(|| format!("case {}", self.id))?;
        }
        Ok(doc)
    }
}

fn yes() -> bool {
    true
}

/// Parses rung text (`RUNG ... END_RUNG` lines) as one LAD network.
fn parse_network(lad: &str) -> Result<sd::Network> {
    let mut src = String::from("FUNCTION \"X\" : Void\n    { S7_Language := \"LAD\" }\n    NETWORK\n");
    // An empty line inside a rung, right before a box, is TIA's disabled-ENO marker: keep it there
    // (and only there: blank lines before `RUNG` / at the edges are layout).
    let lines: Vec<&str> = lad.lines().collect();
    let mut seen_rung = false;
    for (i, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            let next = lines[i + 1..].iter().map(|l| l.trim()).find(|l| !l.is_empty());
            let before_box = next.is_some_and(|n| !n.starts_with("RUNG") && !n.starts_with("END_RUNG"));
            if seen_rung && before_box {
                src.push('\n');
            }
            continue;
        }
        seen_rung = true;
        src.push_str("        ");
        src.push_str(line.trim_end());
        src.push('\n');
    }
    src.push_str("    END_NETWORK\nEND_FUNCTION\n");
    let doc = sd::parse(&src).map_err(|e| anyhow::anyhow!("rung text does not parse: {e}"))?;
    let mut net = doc
        .block
        .networks
        .into_iter()
        .next()
        .context("rung text produced no network")?;
    if !matches!(net.body, NetworkBody::Lad(_)) {
        bail!("rung text is not LAD (expected `RUNG ... END_RUNG` blocks)");
    }
    net.verbatim = None;
    Ok(net)
}

/// Every `#local` root must be an interface member; every `"Global"` a fixture object.
fn check_operands(doc: &SdDocument, locals: &BTreeSet<String>, fixture: &FixtureNames) -> Result<()> {
    let mut bad = Vec::new();
    let check = |text: &str, kind: OperandKind| -> Option<String> {
        match kind {
            OperandKind::Local => {
                let rest = &text[1..];
                let root = rest.split(['.', '[']).next().unwrap_or("").trim_matches('"');
                if !locals.contains(&root.to_ascii_lowercase()) {
                    return Some(format!(
                        "`{text}`: #{root} is not an interface member of the case"
                    ));
                }
            }
            OperandKind::Global => {
                let root = text[1..].split('"').next().unwrap_or("");
                if !fixture.contains(root) {
                    return Some(format!(
                        "`{text}`: \"{root}\" is not an object of the fixture project"
                    ));
                }
            }
            _ => {}
        }
        None
    };
    for n in &doc.block.networks {
        let NetworkBody::Lad(rungs) = &n.body else {
            continue;
        };
        for el in rungs.iter().flat_map(|r| &r.elements) {
            match el {
                Element::Call(c) => {
                    if c.instance.is_none() && c.name.starts_with('"') {
                        bad.extend(check(&c.name, OperandKind::Global));
                    }
                    for o in c
                        .instance
                        .iter()
                        .chain(&c.positional)
                        .chain(c.args.iter().map(|a| &a.value))
                    {
                        bad.extend(check(&o.text, o.kind()));
                    }
                }
                Element::Raw(t) => {
                    bad.push(format!("`{}`: not understood by the tia-ir SD parser", t.trim()))
                }
                Element::Wire(_) => {}
            }
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        bail!("invalid operands: {}", bad.join("; "))
    }
}

/// `.s7res` (`MultiLingualTexts:` / `  - id: MLC_x` / `    en-US: text`) → id → first text.
/// Only single-line values are understood (quotes stripped); anything else is skipped.
pub fn parse_s7res(text: &str) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let mut id: Option<String> = None;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("- id:") {
            id = Some(rest.trim().to_owned());
        } else if let (Some(cur), Some((_, v))) = (&id, t.split_once(':')) {
            let v = v.trim();
            let v = v
                .strip_prefix('"')
                .and_then(|x| x.strip_suffix('"'))
                .or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
                .unwrap_or(v);
            out.entry(cur.clone()).or_insert_with(|| v.to_owned());
        }
    }
    out
}

/// Replaces MLC ids in title / comment pragmas by `text:<resolved>` (unknown ids stay as they are).
pub fn resolve_texts(doc: &SdDocument, texts: &std::collections::BTreeMap<String, String>) -> SdDocument {
    const KEYS: [&str; 4] = [
        "S7_NetworkTitle",
        "S7_NetworkComment",
        "S7_BlockTitle",
        "S7_BlockComment",
    ];
    let mut d = doc.clone();
    let fix = |p: &mut sd::Pragma| {
        for e in &mut p.entries {
            if KEYS.contains(&e.key.as_str())
                && let Some(t) = texts.get(&e.value)
            {
                e.value = format!("text:{t}");
            }
        }
    };
    if let Some(p) = &mut d.header_pragmas {
        fix(p);
    }
    for n in &mut d.block.networks {
        if let Some(p) = &mut n.pragmas {
            fix(p);
        }
    }
    d
}

/// Comparison options of the loop: network titles and comments (MLC text ids) are ignored.
pub fn compare_options() -> NormalizeOptions {
    NormalizeOptions {
        ignore_network_titles: true,
        ignore_comments: true,
        case_sensitive: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> FixtureNames {
        FixtureNames::from_names(["Start", "Stop", "MotorOn", "FC_Scale"])
    }

    fn write_case(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    const OK: &str = r#"
description = "d"
instructions = ["Contact", "Coil"]
expected = "pass"
[interface]
input = ["a : Bool", "n : Int := 5"]
output = ["q : Bool"]
[[network]]
lad = """
RUNG wire#powerrail
    Contact( #a )
  I_Contact( "Stop" )
    Coil( #q )
END_RUNG
"""
"#;

    #[test]
    fn member_syntax() {
        let m = parse_member("n : Int := 5").unwrap();
        assert_eq!(
            (m.name.as_str(), m.ty.as_str(), m.init.as_deref()),
            ("n", "Int", Some("5"))
        );
        let m = parse_member(" t1 : TON_TIME ").unwrap();
        assert_eq!((m.name.as_str(), m.ty.as_str(), m.init), ("t1", "TON_TIME", None));
        assert!(parse_member("x").is_err());
        assert!(parse_member("bad name : Bool").is_err());
        assert!(parse_member("x : ").is_err());
    }

    #[test]
    fn builds_canonical_fc() {
        let d = tempfile::tempdir().unwrap();
        let c = LadCase::load(&write_case(d.path(), "01_ok.toml", OK)).unwrap();
        assert_eq!(c.block_name(), "T_LAD_01_ok");
        let doc = c.build(&fixture()).unwrap();
        let text = doc.print();
        let expected = "{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}\nFUNCTION \"T_LAD_01_ok\" : Void\n    VAR_INPUT\n        a : Bool;\n        n : Int := 5;\n    END_VAR\n    VAR_OUTPUT\n        q : Bool;\n    END_VAR\n\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( #a )\n            I_Contact( \"Stop\" )\n            Coil( #q )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";
        assert_eq!(text, expected);
        assert!(doc.fallbacks().is_empty());
    }

    #[test]
    fn rejects_foreign_operands_statics_in_fc_and_bad_names() {
        let d = tempfile::tempdir().unwrap();
        let bad = OK.replace("#q", "#nope").replace("\"Stop\"", "\"Customer_Tag\"");
        let c = LadCase::load(&write_case(d.path(), "02_bad.toml", &bad)).unwrap();
        let e = format!("{:#}", c.build(&fixture()).unwrap_err());
        assert!(e.contains("#nope") && e.contains("Customer_Tag"), "{e}");

        let st = OK.replace("output = [", "static = [\"t : TON_TIME\"]\noutput = [");
        let e = format!(
            "{:#}",
            LadCase::load(&write_case(d.path(), "03_st.toml", &st)).unwrap_err()
        );
        assert!(e.contains("no static"), "{e}");

        assert!(LadCase::load(&write_case(d.path(), "Bad.toml", OK)).is_err());
        let unknown_field = format!("{OK}\nwhatever = 1\n");
        assert!(LadCase::load(&write_case(d.path(), "04_x.toml", &unknown_field)).is_err());
    }

    #[test]
    fn fb_with_static_instance_call() {
        let d = tempfile::tempdir().unwrap();
        let src = r#"
description = "TON"
instructions = ["TON"]
expected = "pass"
block = "FB"
[interface]
input = ["start : Bool"]
output = ["done : Bool", "elapsed : Time"]
static = ["T1 : TON_TIME"]
[[network]]
lad = """
RUNG wire#powerrail
    Contact( #start )
    { S7_Templates := "time_type := Time" }
    #T1.TON(
        pt := T#5s,
        et => #elapsed
    )
    Coil( #done )
END_RUNG
"""
"#;
        let c = LadCase::load(&write_case(d.path(), "05_ton.toml", src)).unwrap();
        let doc = c.build(&fixture()).unwrap();
        let t = doc.print();
        assert!(t.contains("FUNCTION_BLOCK \"T_LADFB_05_ton\"\n"), "{t}");
        assert!(
            t.contains("    VAR\n        T1 : TON_TIME;\n    END_VAR\n"),
            "{t}"
        );
        assert!(doc.fallbacks().is_empty());
    }

    #[test]
    fn empty_line_before_a_box_is_the_disabled_eno_marker_only_there() {
        let net = parse_network(
            "\nRUNG wire#powerrail\n    Contact( #a )\n\n    Move(\n        in := 0,\n        out1 => #b\n    )\nEND_RUNG\n\nRUNG wire#powerrail\n    Contact( #b )\nEND_RUNG\n\n",
        )
        .unwrap();
        let NetworkBody::Lad(rungs) = &net.body else {
            panic!()
        };
        let flags: Vec<Vec<bool>> = rungs
            .iter()
            .map(|r| {
                r.elements
                    .iter()
                    .map(|e| matches!(e, Element::Call(c) if c.disabled_eno))
                    .collect()
            })
            .collect();
        assert_eq!(flags, vec![vec![false, true], vec![false]]);
    }

    #[test]
    fn fixture_names_from_sample_spec() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/sample.v21.json");
        let f = FixtureNames::load(&p).unwrap();
        for n in [
            "Start",
            "Stop",
            "MotorOn",
            "FC_Scale",
            "FB_Motor",
            "UDT_Motor",
            "Main",
        ] {
            assert!(f.contains(n), "{n}");
        }
    }
}

#[cfg(test)]
mod format_tests {
    use super::*;

    #[test]
    fn struct_members_setup_names_and_texts() {
        let m = parse_member("st : STRUCT { x : Bool; n : Int := 3 }").unwrap();
        assert_eq!(m.ty, "STRUCT");
        let c = m.children.unwrap();
        assert_eq!((c[0].name.as_str(), c[1].init.as_deref()), ("x", Some("3")));
        assert!(parse_member("st : STRUCT { }").is_err());
        assert!(parse_member("st : STRUCT x").is_err());

        let s = SetupStep::SclSource {
            file_name: "f.scl".into(),
            text: "FUNCTION_BLOCK \"T_LADSUB_1\"\nVAR\nEND_VAR\nDATA_BLOCK \"T_LADDB_1\"\n".into(),
        };
        assert_eq!(s.names(), vec!["T_LADSUB_1", "T_LADDB_1"]);

        let res = "\u{feff}MultiLingualTexts:\n  - id: MLC_a\n    en-US: Hello world\n  - id: MLC_b\n    en-US: 'quoted'\n";
        let t = parse_s7res(res);
        assert_eq!(t["MLC_a"], "Hello world");
        assert_eq!(t["MLC_b"], "quoted");
        let doc = sd::parse(
            "FUNCTION \"F\" : Void\n    {\n        S7_Language := \"LAD\";\n        S7_NetworkTitle := \"MLC_a\"\n    }\n    NETWORK\n        RUNG wire#powerrail\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n",
        )
        .unwrap();
        let r = resolve_texts(&doc, &t);
        assert_eq!(r.block.networks[0].title(), Some("text:Hello world"));
    }
}
