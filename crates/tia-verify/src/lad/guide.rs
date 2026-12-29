//! The SIMATIC SD / LAD writing guide (ADR-0030): `tests/lad/guide.toml` (our prose, topics, case
//! lists) + the cases + their real-TIA results (`verified.json`) + TIA's re-exports (goldens) ->
//! `docs/sd-lad-guide.md` (people) and `docs/sd-lad-guide.json` (served by tia-mcp,
//! `tia_blocks(action=sd_reference)` and resource `tia://docs/sd-lad`).
//!
//! Only cases that passed on real TIA give examples (TIA's own SD re-export, with run id and
//! build); cases TIA refused are listed with its message; cases never run on real TIA are named as
//! not verified, without code. Deterministic: a test keeps the committed files current.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::case::LadCase;
use super::ledger::{Ledger, LedgerEntry};

/// `tests/lad/guide.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuideSource {
    pub title: String,
    pub intro: String,
    pub topic: Vec<TopicSource>,
}

/// One topic of the guide.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopicSource {
    pub id: String,
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub cases: Vec<String>,
    /// Show the whole document of the first example (header pragma included).
    #[serde(default)]
    pub document: bool,
    /// Show the `.s7res` the case sent with the document.
    #[serde(default)]
    pub resources: bool,
    /// List every case real TIA refused (with its message).
    #[serde(default)]
    pub refused: bool,
}

impl GuideSource {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let g: Self = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let mut ids = std::collections::BTreeSet::new();
        for t in &g.topic {
            if !ids.insert(t.id.as_str())
                || t.id.is_empty()
                || !t.id.chars().all(|c| c.is_ascii_lowercase() || c == '_')
            {
                bail!(
                    "{}: topic id `{}` is empty, not lower_snake or used twice",
                    path.display(),
                    t.id
                );
            }
        }
        Ok(g)
    }
}

/// The served form (`docs/sd-lad-guide.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guide {
    pub title: String,
    /// What the guide is and how it was verified (markdown).
    pub intro: String,
    pub topics: Vec<Topic>,
    /// Instruction label (case `instructions`) -> topics showing it and its status.
    pub instructions: BTreeMap<String, InstructionEntry>,
    /// Real runs the examples come from.
    pub runs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Topic {
    pub id: String,
    pub title: String,
    /// Markdown of the topic (prose + examples).
    pub markdown: String,
    /// Cases shown as verified examples.
    pub verified_cases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionEntry {
    pub topics: Vec<String>,
    /// `verified` / `refused` / `not_verified`.
    pub status: String,
    /// Verified pins (SD names) when the instruction is in `tia_ir::sd::check::VERIFIED_INSTRUCTIONS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<Vec<String>>,
}

fn status_line(e: &LedgerEntry) -> String {
    let build = e
        .tia_build
        .as_deref()
        .map(|b| format!(" build {b}"))
        .unwrap_or_default();
    format!("{}{build}, run `{}` ({})", e.tia_version, e.run_id, e.date)
}

/// TIA's SD re-export of a case (golden), BOM stripped, LF.
fn golden(golden_dir: &Path, id: &str) -> Option<String> {
    let t = std::fs::read_to_string(golden_dir.join(format!("{id}.s7dcl"))).ok()?;
    Some(t.trim_start_matches('\u{feff}').replace("\r\n", "\n"))
}

/// The golden without the block pragma (examples other than "document" ones).
fn without_header(doc: &str) -> String {
    let mut lines = doc.lines().peekable();
    let mut out = String::new();
    if lines.peek().is_some_and(|l| l.trim() == "{") {
        for l in lines.by_ref() {
            if l.trim() == "}" {
                break;
            }
        }
    }
    for l in lines {
        out.push_str(l.trim_end());
        out.push('\n');
    }
    out
}

fn fence(s: &mut String, lang: &str, body: &str) {
    let _ = writeln!(s, "```{lang}");
    s.push_str(body);
    if !body.ends_with('\n') {
        s.push('\n');
    }
    s.push_str("```\n\n");
}

fn one_line(s: &str) -> String {
    let t = s.replace(['\r', '\n'], " ");
    if t.chars().count() > 300 {
        format!("{}...", t.chars().take(300).collect::<String>())
    } else {
        t
    }
}

/// What TIA did with a case that did not pass: refused it (import / compile), or accepted it and wrote it back
/// differently (compare).
fn verdict(e: &LedgerEntry) -> &'static str {
    if e.failure.as_deref().is_some_and(|f| f.starts_with("compare:")) {
        "Accepted by TIA, written back differently"
    } else {
        "Refused by TIA"
    }
}

/// Renders the guide. Unknown case ids in the source are an error.
pub fn render(
    src: &GuideSource,
    cases: &[LadCase],
    ledger: &Ledger,
    golden_dir: &Path,
) -> Result<(String, Guide)> {
    let by_id: BTreeMap<&str, &LadCase> = cases.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut runs = std::collections::BTreeSet::new();
    let mut topics = Vec::new();
    let mut instr_topics: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in &src.topic {
        let mut md = String::new();
        md.push_str(t.text.trim());
        md.push_str("\n\n");
        let mut verified = Vec::new();
        let mut not_verified = Vec::new();
        for (k, id) in t.cases.iter().enumerate() {
            let c = by_id
                .get(id.as_str())
                .with_context(|| format!("guide topic `{}` names unknown case `{id}`", t.id))?;
            for i in &c.instructions {
                let v = instr_topics.entry(i.clone()).or_default();
                if !v.contains(&t.id) {
                    v.push(t.id.clone());
                }
            }
            match ledger.cases.get(id.as_str()) {
                Some(e) if e.status == "pass" => {
                    let Some(doc) = golden(golden_dir, id) else {
                        bail!("case `{id}` passed but has no golden in {}", golden_dir.display());
                    };
                    runs.insert(e.run_id.clone());
                    let _ = writeln!(
                        md,
                        "**`{id}`**: {}. Verified on {}: TIA's re-export.\n",
                        c.description.trim_end_matches('.'),
                        status_line(e)
                    );
                    let body = if t.document && k == 0 {
                        doc
                    } else {
                        without_header(&doc)
                    };
                    fence(&mut md, "s7dcl", &body);
                    if t.resources
                        && let Some(r) = c.resources()
                    {
                        md.push_str("The `.s7res` sent with it:\n\n");
                        fence(&mut md, "yaml", &r);
                    }
                    verified.push(id.clone());
                }
                Some(e) => {
                    runs.insert(e.run_id.clone());
                    let _ = writeln!(
                        md,
                        "**`{id}`**: {}. **{}** on {}: {}\n",
                        c.description.trim_end_matches('.'),
                        verdict(e),
                        status_line(e),
                        one_line(e.failure.as_deref().unwrap_or(e.status.as_str()))
                    );
                    md.push_str("Rungs sent (do not copy):\n\n");
                    for n in &c.networks {
                        fence(&mut md, "s7dcl", n.lad.trim_start_matches('\n'));
                    }
                }
                None => not_verified.push(format!("`{id}` ({})", c.description.trim_end_matches('.'))),
            }
        }
        if !not_verified.is_empty() {
            let _ = writeln!(
                md,
                "Not yet run on real TIA (no example until verified): {}.\n",
                not_verified.join("; ")
            );
        }
        if t.refused {
            let mut any = false;
            for c in cases {
                let Some(e) = ledger.cases.get(&c.id).filter(|e| e.status != "pass") else {
                    continue;
                };
                any = true;
                runs.insert(e.run_id.clone());
                let _ = writeln!(
                    md,
                    "- **`{}`**: {}. {} on {}: {}",
                    c.id,
                    c.description.trim_end_matches('.'),
                    verdict(e),
                    status_line(e),
                    one_line(e.failure.as_deref().unwrap_or(e.status.as_str()))
                );
            }
            if !any {
                md.push_str("- (none recorded)\n");
            }
            md.push('\n');
        }
        topics.push(Topic {
            id: t.id.clone(),
            title: t.title.clone(),
            markdown: md.trim_end().to_owned() + "\n",
            verified_cases: verified,
        });
    }
    let mut instructions = BTreeMap::new();
    for c in cases {
        for i in &c.instructions {
            let status = |cs: &mut dyn Iterator<Item = &LadCase>| -> String {
                let entries: Vec<&LedgerEntry> = cs.filter_map(|c| ledger.cases.get(&c.id)).collect();
                if entries.iter().any(|e| e.status == "pass") {
                    "verified".into()
                } else if entries.is_empty() {
                    "not_verified".into()
                } else {
                    "refused".into()
                }
            };
            let s = status(&mut cases.iter().filter(|x| x.instructions.contains(i)));
            let pins = tia_ir::sd::check::verified_pins(i.split(' ').next().unwrap_or(i))
                .filter(|_| s == "verified")
                .map(|p| p.iter().map(|x| (*x).to_owned()).collect());
            instructions.insert(
                i.clone(),
                InstructionEntry {
                    topics: instr_topics.get(i).cloned().unwrap_or_default(),
                    status: s,
                    pins,
                },
            );
        }
    }
    let guide = Guide {
        title: src.title.clone(),
        intro: src.intro.trim().to_owned() + "\n",
        topics,
        instructions,
        runs: runs.into_iter().collect(),
    };
    Ok((markdown(&guide), guide))
}

/// The people's page.
fn markdown(g: &Guide) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "# {}\n", g.title);
    s.push_str(
        "Generated by `cargo run -p tia-verify --bin lad-loop -- --doc-only` from `tests/lad/guide.toml`, \
         `tests/lad/cases/`, `tests/golden/lad/verified.json` and the goldens. **Do not edit by hand.** \
         Served by tia-mcp as `tia_blocks(action=sd_reference)` and resource `tia://docs/sd-lad`.\n\n",
    );
    s.push_str(&g.intro);
    s.push_str("\n## Topics\n\n");
    for t in &g.topics {
        let _ = writeln!(s, "- `{}`: {}", t.id, t.title);
    }
    s.push('\n');
    for t in &g.topics {
        let _ = writeln!(s, "## `{}`: {}\n", t.id, t.title);
        s.push_str(&t.markdown);
        s.push('\n');
    }
    s.push_str("## Instructions\n\n| Instruction | Status | Verified pins | Topics |\n|---|---|---|---|\n");
    for (name, e) in &g.instructions {
        let pins = e.pins.as_ref().map_or(String::new(), |p| {
            if p.is_empty() {
                "positional".to_owned()
            } else {
                p.join(", ")
            }
        });
        let _ = writeln!(
            s,
            "| {} | {} | {} | {} |",
            name.replace('|', "\\|"),
            e.status,
            pins,
            e.topics
                .iter()
                .map(|t| format!("`{t}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    s
}

/// Renders and writes `<doc_dir>/sd-lad-guide.md` and `.json`.
pub fn write(
    guide_source: &Path,
    cases: &[LadCase],
    ledger: &Ledger,
    golden_dir: &Path,
    doc_dir: &Path,
) -> Result<()> {
    let src = GuideSource::load(guide_source)?;
    let (md, g) = render(&src, cases, ledger, golden_dir)?;
    std::fs::create_dir_all(doc_dir)?;
    std::fs::write(doc_dir.join("sd-lad-guide.md"), md)?;
    std::fs::write(
        doc_dir.join("sd-lad-guide.json"),
        serde_json::to_string_pretty(&g)? + "\n",
    )?;
    Ok(())
}
