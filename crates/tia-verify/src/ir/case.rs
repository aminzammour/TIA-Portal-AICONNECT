//! IR loop cases (`tests/ir/cases/NN_<name>.toml`, FBD: `tests/fbd/cases/NN_<name>.toml`).
//!
//! A case starts from a real SimaticML block (a committed golden export, or a block exported
//! from the project after the case's setup) and applies typed edit ops (`tia_ir::xml::EditOp`,
//! written as TOML tables with `op = "..."`):
//!
//! ```toml
//! description = "Adds a contact/coil network after the existing one"
//! instructions = ["Contact", "Coil"]    # optional: what the case proves (FBD page)
//! expected = "pass"                     # "pass" | "unknown" (experiment) | "refused"
//! source = "..."                        # where the shapes come from
//! start = { golden = "lad/01_contact_coil" }    # tests/golden/<golden>.xml
//! # start = { export = "T_IRSTL_70" }           # a block of the project (after setup)
//!
//! [[ops]]
//! op = "add_network"
//! network = { language = "LAD", instructions = [ ... ] }
//!
//! [expect]                              # optional checks on TIA's re-export
//! networks = 2
//! languages = ["LAD", "LAD"]
//! parts = [["Coil", "Contact"], ["Coil", "Contact"]]   # Part/Call names per network, sorted
//! members = ["Input.b : Bool"]
//! absent_members = ["Input.a"]
//! contains = ["<Text>Start</Text>"]
//! refuse_code = "VALIDATION"            # expected = "refused": EditError code ...
//! refuse_issue = "SYMBOL_UNKNOWN"       # ... and one of its issue codes
//! ```
//!
//! The loop renames the block to `<prefix><id>` (an extra `set_attribute` op on the block
//! `Name`, applied first) so cases never collide with fixture objects.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tia_ir::xml::{AttributeTarget, EditError, EditOp, EditOutcome, Issue, Severity, SimaticDocument};

use crate::lad::case::SetupStep;

/// What we expect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IrExpected {
    /// Shapes from real exports / docs: a failure is a regression.
    Pass,
    /// A guess (e.g. FBD pin names not seen in an export yet): the run is the experiment.
    Unknown,
    /// The IR must refuse the ops before anything reaches TIA.
    Refused,
}

/// Start document.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    /// Golden export relative to `tests/golden`, without `.xml` (e.g. `lad/01_contact_coil`).
    #[serde(default)]
    pub golden: Option<String>,
    /// Name of a block in the project's `Program blocks` (exported at run time, after setup).
    #[serde(default)]
    pub export: Option<String>,
}

/// Checks on TIA's re-export.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub networks: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent_members: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refuse_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refuse_issue: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseFile {
    description: String,
    #[serde(default)]
    instructions: Vec<String>,
    expected: IrExpected,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    start: Start,
    #[serde(default)]
    setup: Vec<SetupStep>,
    #[serde(default)]
    ops: Vec<EditOp>,
    #[serde(default)]
    expect: Expect,
}

/// A loaded case.
#[derive(Debug, Clone)]
pub struct IrCase {
    pub id: String,
    pub path: PathBuf,
    pub description: String,
    pub instructions: Vec<String>,
    pub expected: IrExpected,
    pub source: Option<String>,
    pub notes: Option<String>,
    pub start: Start,
    pub setup: Vec<SetupStep>,
    pub ops: Vec<EditOp>,
    pub expect: Expect,
}

/// The edited document, or why the IR refused.
#[derive(Debug)]
pub enum Built {
    Ok {
        doc: Box<SimaticDocument>,
        outcomes: Vec<EditOutcome>,
        /// Validation issues of the edited document (warnings; errors make it `Invalid`).
        issues: Vec<Issue>,
    },
    /// `apply_all` refused op `index` (0-based in the case's `ops`).
    Refused { index: usize, error: EditError },
    /// The ops applied but the result has validation errors.
    Invalid { issues: Vec<Issue> },
}

/// The `op` tag of an edit op (`add_network`, ...).
pub fn op_kind(op: &EditOp) -> String {
    serde_json::to_value(op)
        .ok()
        .and_then(|v| v["op"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Every op kind (`EditOp` variants), for coverage checks.
pub const ALL_OP_KINDS: [&str; 16] = [
    "add_network",
    "replace_network",
    "delete_network",
    "move_network",
    "set_network_title",
    "set_network_comment",
    "add_instruction",
    "replace_instruction",
    "set_operand",
    "add_member",
    "modify_member",
    "delete_member",
    "rename_symbol",
    "change_type",
    "set_comment",
    "set_attribute",
];

impl IrCase {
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
        match (&f.start.golden, &f.start.export) {
            (Some(_), None) | (None, Some(_)) => {}
            _ => bail!(
                "{}: `start` needs exactly one of `golden` or `export`",
                path.display()
            ),
        }
        if f.ops.is_empty() {
            bail!("{}: at least one [[ops]] entry is required", path.display());
        }
        if f.expected == IrExpected::Refused && f.expect.refuse_code.is_none() {
            bail!(
                "{}: expected = \"refused\" needs expect.refuse_code",
                path.display()
            );
        }
        if f.expected == IrExpected::Refused && f.start.export.is_some() {
            bail!(
                "{}: refused cases must start from a golden (they never reach TIA)",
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
            start: f.start,
            setup: f.setup,
            ops: f.ops,
            expect: f.expect,
        })
    }

    /// Every `*.toml` in `dir`, sorted; duplicate numbers are an error.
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

    /// Block name in the PLC.
    pub fn block_name(&self, prefix: &str) -> String {
        format!("{prefix}{}", self.id)
    }

    /// Op kinds the case uses (sorted, unique).
    pub fn op_kinds(&self) -> Vec<String> {
        let s: BTreeSet<String> = self.ops.iter().map(op_kind).collect();
        s.into_iter().collect()
    }

    /// The golden start document path (`<golden_root>/<golden>.xml`), if any.
    pub fn start_golden(&self, golden_root: &Path) -> Option<PathBuf> {
        self.start
            .golden
            .as_ref()
            .map(|g| golden_root.join(format!("{g}.xml")))
    }

    /// Renames the block, then applies the ops (all or nothing) and validates.
    pub fn build(&self, start_xml: &str, block_name: &str) -> Result<Built> {
        let mut doc = SimaticDocument::parse(start_xml.trim_start_matches('\u{feff}'))
            .map_err(|e| anyhow::anyhow!("start document: {e}"))?;
        doc.apply(&EditOp::SetAttribute {
            target: AttributeTarget::Block,
            name: "Name".into(),
            value: Some(block_name.into()),
        })
        .map_err(|e| anyhow::anyhow!("renaming the start block: {e}"))?;
        match doc.apply_all(&self.ops) {
            Err((index, error)) => Ok(Built::Refused { index, error }),
            Ok(outcomes) => {
                let issues = doc.validate();
                if issues.iter().any(|i| i.severity == Severity::Error) {
                    return Ok(Built::Invalid { issues });
                }
                Ok(Built::Ok {
                    doc: Box::new(doc),
                    outcomes,
                    issues,
                })
            }
        }
    }

    /// For `expected = "refused"`: `Ok(description)` when the refusal matches `expect`.
    pub fn check_refusal(&self, built: &Built) -> std::result::Result<String, String> {
        let want_code = self.expect.refuse_code.as_deref().unwrap_or("");
        match built {
            Built::Refused { index, error } => {
                if error.code != want_code {
                    return Err(format!(
                        "op {index} refused with {} (expected {want_code}): {error}",
                        error.code
                    ));
                }
                if let Some(issue) = &self.expect.refuse_issue
                    && !error.issues.iter().any(|i| i.code == issue)
                {
                    return Err(format!(
                        "op {index} refused with {} but without issue {issue}: {error}",
                        error.code
                    ));
                }
                Ok(format!(
                    "op {index} ({}) refused: {error}",
                    op_kind(&self.ops[*index])
                ))
            }
            Built::Invalid { issues } => Err(format!(
                "ops applied; validation errors only afterwards: {}",
                issues
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            )),
            Built::Ok { .. } => Err("the ops were accepted (expected a refusal)".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_kinds_match_the_edit_op_enum() {
        let schema = serde_json::to_value(schemars::schema_for!(EditOp)).unwrap();
        let text = schema.to_string();
        for k in ALL_OP_KINDS {
            assert!(text.contains(&format!("\"{k}\"")), "{k} not an EditOp tag");
        }
        let n = text.matches("\"op\"").count();
        assert!(n >= ALL_OP_KINDS.len(), "schema has {n} op tags");
    }
}
