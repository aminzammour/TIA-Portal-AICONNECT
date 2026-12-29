//! The loop: for each case build SD → `blocks.import_sd` → `plc.compile` → `blocks.export`
//! (simatic_sd + xml) → `semantic_eq` → golden → `blocks.delete`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{Value, json};
use tia_ir::sd::{self, Newline, SdDocument};
use tia_supervisor::CallError;

use super::case::{Expected, FixtureNames, LadCase, SetupStep, compare_options, parse_s7res, resolve_texts};
use super::ledger::{Ledger, LedgerEntry, render_doc};
use super::unzip::read_zip;
use super::worker::{LadWorker, WorkerInfo};

/// Bounds for messages copied from TIA into reports.
const MAX_MESSAGES: usize = 50;
const MAX_MESSAGE_CHARS: usize = 1000;

/// Settings of one loop run.
#[derive(Debug, Clone)]
pub struct LoopConfig {
    pub run_id: String,
    /// `artifacts/lad/<run_id>`: per-case files and `summary.json`.
    pub out_dir: PathBuf,
    /// Project file to open (a copy of the fixture project for real runs).
    pub project: String,
    /// PLC software name; default: the first one of the project.
    pub plc: Option<String>,
    /// Launch TIA with its UI (so the working copy can be watched).
    pub ui: bool,
    /// `tests/golden/lad`: goldens and `verified.json`.
    pub golden_dir: PathBuf,
    /// `docs/lad-instructions.md`.
    pub doc_path: PathBuf,
    /// Overwrite goldens that differ (otherwise: status `golden_changed`, golden untouched).
    pub accept_goldens: bool,
    /// Take a snapshot first; restore it at the end if a cleanup failed.
    pub snapshot: bool,
}

/// Outcome of the golden step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoldenOutcome {
    /// No golden existed: written.
    Written,
    /// Identical to the existing golden.
    Unchanged,
    /// Differs from the existing golden: NOT overwritten, candidate in the case's out dir.
    Changed,
    /// Differed and was overwritten because `accept_goldens` was set.
    Accepted,
    /// Not touched: fake worker or the case did not pass.
    Skipped,
}

/// Result of one case.
#[derive(Debug, Clone, Serialize)]
pub struct CaseResult {
    pub case: String,
    pub block: String,
    pub instructions: Vec<String>,
    pub expected: Expected,
    /// `pass`, `fail`, `golden_changed` or `error` (the case itself is broken).
    pub status: String,
    /// Stage that failed: build, import, compile, export_sd, export_xml, parse_reexport, compare, golden.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// TIA / worker messages (bounded).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
    /// Compile warnings (bounded).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Semantic differences intent → re-export.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diffs: Vec<String>,
    /// Places where the re-export needed parser fallbacks (raw text).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reexport_fallbacks: Vec<String>,
    /// Disabled-ENO marker (whitespace-only line before a box) differs between intent and
    /// re-export; `only_difference` says whether ENO is the only reason for the mismatch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eno: Option<EnoReport>,
    pub golden: GoldenOutcome,
    /// `deleted`, `not_found` or `failed: ...`.
    pub cleanup: String,
    pub duration_ms: u64,
}

/// Disabled-ENO comparison (SD: whitespace-only line before a box; SimaticML `DisabledENO`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnoReport {
    /// Boxes marked ENO-disabled in the intent / in TIA's re-export.
    pub intent_disabled: usize,
    pub reexport_disabled: usize,
    /// Intent and re-export are equal once the ENO marker is ignored.
    pub only_difference: bool,
}

impl EnoReport {
    pub fn summary(&self) -> String {
        format!(
            "ENO: TIA's re-export marks {} box(es) as ENO-disabled (blank line before the box), the intent {}; {}",
            self.reexport_disabled,
            self.intent_disabled,
            if self.only_difference {
                "this is the ONLY difference (adapt the intent to TIA's default)"
            } else {
                "other differences remain"
            }
        )
    }
}

fn calls_mut(doc: &mut SdDocument) -> impl Iterator<Item = &mut sd::Call> {
    doc.block.networks.iter_mut().flat_map(|n| match &mut n.body {
        sd::NetworkBody::Lad(rungs) => rungs
            .iter_mut()
            .flat_map(|r| r.elements.iter_mut())
            .filter_map(|e| match e {
                sd::Element::Call(c) => Some(c),
                _ => None,
            })
            .collect::<Vec<_>>(),
        sd::NetworkBody::Raw(_) => Vec::new(),
    })
}

/// `Some` when the disabled-ENO markers of the two documents differ.
pub fn eno_report(intent: &SdDocument, reexport: &SdDocument) -> Option<EnoReport> {
    let (mut a, mut b) = (intent.clone(), reexport.clone());
    let count = |d: &mut SdDocument| calls_mut(d).filter(|c| c.disabled_eno).count();
    let (ia, ib) = (count(&mut a), count(&mut b));
    let differs = {
        let ma: Vec<bool> = calls_mut(&mut a).map(|c| c.disabled_eno).collect();
        let mb: Vec<bool> = calls_mut(&mut b).map(|c| c.disabled_eno).collect();
        ma != mb
    };
    if !differs {
        return None;
    }
    calls_mut(&mut a).for_each(|c| c.disabled_eno = false);
    calls_mut(&mut b).for_each(|c| c.disabled_eno = false);
    Some(EnoReport {
        intent_disabled: ia,
        reexport_disabled: ib,
        only_difference: sd::semantic_eq_with(&a, &b, compare_options()).is_ok(),
    })
}

/// `summary.json`.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub run_id: String,
    pub started_at: String,
    pub finished_at: String,
    pub worker: WorkerInfo,
    /// Present for fake runs: what the run does and does not prove.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub project: String,
    pub plc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    /// Restored at the end because a cleanup failed.
    pub snapshot_restored: bool,
    pub totals: Totals,
    pub cases: Vec<CaseResult>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Totals {
    pub cases: usize,
    pub pass: usize,
    pub fail: usize,
    pub golden_changed: usize,
    pub error: usize,
    /// Failed cases whose `expected` is `pass` (regressions / wrong facts).
    pub unexpected_fail: usize,
    /// Passed cases whose `expected` is `unknown` (new syntax facts; always 0 for the fake).
    pub discovered: usize,
}

impl Summary {
    /// Exit 0 only if every `expected: pass` case passed, no golden changed and no case is broken.
    pub fn ok(&self) -> bool {
        self.totals.unexpected_fail == 0 && self.totals.golden_changed == 0 && self.totals.error == 0
    }
}

pub const FAKE_NOTE: &str = "fake worker: it stores the imported SD document and re-exports it verbatim \
(canonical layout); a pass validates the loop's plumbing only and says nothing about real TIA. Goldens, \
verified.json and docs/lad-instructions.md are not touched.";

pub(crate) fn bound(s: &str) -> String {
    if s.chars().count() > MAX_MESSAGE_CHARS {
        format!("{}...", s.chars().take(MAX_MESSAGE_CHARS).collect::<String>())
    } else {
        s.to_owned()
    }
}

pub(crate) fn message_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => {
            let d = o.get("description").and_then(Value::as_str)?;
            let path = o.get("path").and_then(Value::as_str).unwrap_or("");
            let sev = o.get("severity").and_then(Value::as_str).unwrap_or("");
            Some(format!("[{sev}] {path}: {d}"))
        }
        _ => None,
    }
}

/// Worker error → message lines (TIA's own messages from `details.messages`).
pub(crate) fn error_messages(e: &CallError) -> Vec<String> {
    let mut out = vec![bound(&e.message)];
    if let Some(ms) = e
        .details
        .as_ref()
        .and_then(|d| d.get("messages"))
        .and_then(Value::as_array)
    {
        out.extend(ms.iter().filter_map(message_text).map(|m| bound(&m)));
    }
    if let Some(h) = &e.hint {
        out.push(bound(&format!("hint: {h}")));
    }
    out.truncate(MAX_MESSAGES);
    out
}

pub(crate) fn compile_messages(v: &Value, severity: &str) -> Vec<String> {
    v["messages"]
        .as_array()
        .map(|ms| {
            ms.iter()
                .filter(|m| m["severity"].as_str() == Some(severity))
                .filter_map(message_text)
                .map(|m| bound(&m))
                .take(MAX_MESSAGES)
                .collect()
        })
        .unwrap_or_default()
}

/// Canonical text kept as a golden: our printer, LF, no BOM (git-friendly; TIA writes BOM + CRLF).
pub fn canonical_text(doc: &SdDocument) -> String {
    let mut d = doc.clone();
    d.clear_verbatim();
    d.bom = false;
    d.newline = Newline::Lf;
    d.print_canonical()
}

pub(crate) fn normalize_xml(s: &str) -> String {
    s.trim_start_matches('\u{feff}').replace("\r\n", "\n")
}

/// Writes or compares the goldens of `case` (`<dir>/<case>.s7dcl`, `<dir>/<case>.xml`). A golden
/// that differs is never overwritten unless `accept`; the candidate goes to `out_case_dir`.
pub fn apply_golden(
    dir: &Path,
    case: &str,
    sd_text: &str,
    xml_text: &str,
    accept: bool,
    out_case_dir: &Path,
) -> Result<GoldenOutcome> {
    apply_golden_files(
        dir,
        &[
            (format!("{case}.s7dcl"), sd_text),
            (format!("{case}.xml"), xml_text),
        ],
        accept,
        out_case_dir,
    )
}

/// Writes or compares golden files `<dir>/<file name>`. A golden that differs is never
/// overwritten unless `accept`; the candidate goes to `<out_case_dir>/golden.new.<ext>`
/// (`ext` = the file name after its first `.`).
pub fn apply_golden_files(
    dir: &Path,
    files: &[(String, &str)],
    accept: bool,
    out_case_dir: &Path,
) -> Result<GoldenOutcome> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut outcome = GoldenOutcome::Unchanged;
    for (name, text) in files {
        let path = dir.join(name);
        let ext = name.split_once('.').map_or(name.as_str(), |(_, e)| e);
        match std::fs::read_to_string(&path) {
            Ok(old) if old == *text => {}
            Ok(_) if accept => {
                std::fs::write(&path, text)?;
                outcome = GoldenOutcome::Accepted;
            }
            Ok(_) => {
                std::fs::write(out_case_dir.join(format!("golden.new.{ext}")), text)?;
                outcome = GoldenOutcome::Changed;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::write(&path, text)?;
                if outcome == GoldenOutcome::Unchanged {
                    outcome = GoldenOutcome::Written;
                }
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }
    Ok(outcome)
}

/// SD export file(s) → (`.s7dcl` text, optional `.s7res` text). A `.zip` (or `application/zip`)
/// is unpacked in memory.
fn read_sd_export(export: &Value) -> Result<(String, Option<String>)> {
    let path = export["path"].as_str().context("export ref without path")?;
    let bytes = std::fs::read(path).with_context(|| format!("reading export {path}"))?;
    let is_zip = export["media_type"].as_str() == Some("application/zip")
        || path.to_ascii_lowercase().ends_with(".zip");
    if !is_zip {
        return Ok((String::from_utf8(bytes).context("SD export is not UTF-8")?, None));
    }
    let entries = read_zip(&bytes)?;
    let pick = |ext: &str| -> Result<Option<String>> {
        let mut found = entries
            .iter()
            .filter(|e| e.name.to_ascii_lowercase().ends_with(ext));
        let first = found.next();
        anyhow::ensure!(
            found.next().is_none(),
            "SD export zip holds several `{ext}` files"
        );
        first
            .map(|e| String::from_utf8(e.data.clone()).with_context(|| format!("`{}` is not UTF-8", e.name)))
            .transpose()
    };
    let doc = pick(".s7dcl")?.context("SD export zip has no .s7dcl entry")?;
    Ok((doc, pick(".s7res")?))
}

struct CaseRun<'a> {
    w: &'a mut dyn LadWorker,
    cfg: &'a LoopConfig,
    plc: &'a str,
    fixture: &'a FixtureNames,
}

impl CaseRun<'_> {
    fn run(&mut self, c: &LadCase) -> Result<CaseResult> {
        let t0 = Instant::now();
        let dir = self.cfg.out_dir.join(&c.id);
        std::fs::create_dir_all(&dir)?;
        let mut r = CaseResult {
            case: c.id.clone(),
            block: c.block_name(),
            instructions: c.instructions.clone(),
            expected: c.expected,
            status: "fail".into(),
            stage: None,
            error_code: None,
            messages: Vec::new(),
            warnings: Vec::new(),
            diffs: Vec::new(),
            reexport_fallbacks: Vec::new(),
            eno: None,
            golden: GoldenOutcome::Skipped,
            cleanup: "not_needed".into(),
            duration_ms: 0,
        };
        let default_path = format!("{}/Program blocks/{}", self.plc, r.block);
        match c.build(self.fixture) {
            Err(e) => {
                r.status = "error".into();
                r.stage = Some("build".into());
                r.messages.push(format!("{e:#}"));
            }
            Ok(intent) => {
                let created = self.setup(c, &mut r);
                if r.stage.is_none() {
                    let path = self.steps(c, &intent, &dir, &mut r)?;
                    r.cleanup = self.cleanup(path.as_deref().unwrap_or(&default_path));
                }
                // Setup objects last, in reverse order (the case block references them).
                for p in created.iter().rev() {
                    let outcome = self.cleanup(p);
                    if outcome.starts_with("failed") {
                        r.cleanup = format!("setup object {p}: {outcome}");
                    }
                }
            }
        }
        r.duration_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
        std::fs::write(dir.join("result.json"), serde_json::to_string_pretty(&r)? + "\n")?;
        Ok(r)
    }

    fn fail(r: &mut CaseResult, stage: &str, e: &CallError) {
        r.stage = Some(stage.into());
        r.error_code = Some(e.code.as_str().to_owned());
        r.messages.extend(error_messages(e));
    }

    /// Runs the TIA steps; returns the block path once the block exists.
    fn steps(
        &mut self,
        c: &LadCase,
        intent: &SdDocument,
        dir: &Path,
        r: &mut CaseResult,
    ) -> Result<Option<String>> {
        let text = intent.print();
        std::fs::write(dir.join("intent.s7dcl"), &text)?;
        // 2. import (the worker compiles after import; a new block that does not compile is deleted).
        let imported = self.w.call("blocks.import_sd", {
            let mut p = json!({"plc": self.plc, "name": r.block, "document": text, "overwrite": true});
            if let Some(res) = c.resources() {
                std::fs::write(dir.join("intent.s7res"), &res)?;
                p["resources"] = Value::String(res);
            }
            p
        });
        let imported = match imported {
            Ok(v) => v,
            Err(e) => {
                let stage = if e.code.as_str() == "COMPILE_FAILED" {
                    "compile"
                } else {
                    "import"
                };
                Self::fail(r, stage, &e);
                return Ok(None);
            }
        };
        if let Some(ms) = imported["messages"].as_array() {
            r.warnings.extend(
                ms.iter()
                    .filter_map(message_text)
                    .map(|m| bound(&format!("import: {m}"))),
            );
        }
        let path = imported["imported"][0].as_str().map_or_else(
            || format!("{}/Program blocks/{}", self.plc, r.block),
            str::to_owned,
        );
        // 2b. explicit compile of the block.
        match self.w.call("plc.compile", json!({"path": path})) {
            Err(e) => {
                Self::fail(r, "compile", &e);
                return Ok(Some(path));
            }
            Ok(v) => {
                r.warnings.extend(compile_messages(&v, "warning"));
                if v["state"].as_str() == Some("error") || v["errors"].as_u64().unwrap_or(0) > 0 {
                    r.stage = Some("compile".into());
                    r.messages.extend(compile_messages(&v, "error"));
                    return Ok(Some(path));
                }
            }
        }
        // 3. exports.
        let sd_ref = match self
            .w
            .call("blocks.export", json!({"path": path, "format": "simatic_sd"}))
        {
            Ok(v) => v,
            Err(e) => {
                Self::fail(r, "export_sd", &e);
                return Ok(Some(path));
            }
        };
        let (reexport, res) = match read_sd_export(&sd_ref) {
            Ok(x) => x,
            Err(e) => {
                r.stage = Some("export_sd".into());
                r.messages.push(format!("{e:#}"));
                return Ok(Some(path));
            }
        };
        std::fs::write(dir.join("reexport.s7dcl"), &reexport)?;
        if let Some(res) = &res {
            std::fs::write(dir.join("reexport.s7res"), res)?;
        }
        let xml = match self
            .w
            .call("blocks.export", json!({"path": path, "format": "xml"}))
        {
            Ok(v) => match v["path"].as_str().map(std::fs::read_to_string) {
                Some(Ok(x)) => Some(normalize_xml(&x)),
                Some(Err(e)) => {
                    r.stage = Some("export_xml".into());
                    r.messages.push(format!("reading the XML export failed: {e}"));
                    None
                }
                None => {
                    r.stage = Some("export_xml".into());
                    r.messages.push("XML export ref without path".into());
                    None
                }
            },
            Err(e) => {
                Self::fail(r, "export_xml", &e);
                None
            }
        };
        if let Some(x) = &xml {
            std::fs::write(dir.join("export.xml"), x)?;
        }
        // 4. compare.
        let back = match sd::parse(&reexport) {
            Ok(d) => d,
            Err(e) => {
                r.stage.get_or_insert_with(|| "parse_reexport".into());
                r.messages.push(format!("the SD re-export does not parse: {e}"));
                return Ok(Some(path));
            }
        };
        r.reexport_fallbacks = back.fallbacks();
        let canonical = canonical_text(&back);
        std::fs::write(dir.join("reexport.canonical.s7dcl"), &canonical)?;
        let (cmp_intent, cmp_back, opts) = if c.compare_texts {
            // Titles / comments: compare the TEXTS (MLC ids are regenerated on export).
            let mine = c.texts();
            let theirs = match (&res, self.w.info().fake) {
                (Some(r), _) => parse_s7res(r),
                // The fake does not keep resources; it echoes the ids, so ours resolve them.
                (None, true) => mine.clone(),
                (None, false) => Default::default(),
            };
            let mut o = compare_options();
            o.ignore_network_titles = false;
            o.ignore_comments = false;
            (resolve_texts(intent, &mine), resolve_texts(&back, &theirs), o)
        } else {
            (intent.clone(), back.clone(), compare_options())
        };
        if let Err(diffs) = sd::semantic_eq_with(&cmp_intent, &cmp_back, opts) {
            r.diffs = diffs
                .iter()
                .map(|d| bound(&d.to_string()))
                .take(MAX_MESSAGES)
                .collect();
            r.eno = eno_report(intent, &back);
            let mut text = r.diffs.join("\n") + "\n";
            if let Some(e) = &r.eno {
                text.push_str(&format!("{}\n", e.summary()));
            }
            std::fs::write(dir.join("diff.txt"), text)?;
            r.stage.get_or_insert_with(|| "compare".into());
        }
        let Some(xml) = xml else {
            return Ok(Some(path));
        };
        if r.stage.is_some() {
            return Ok(Some(path));
        }
        // 5. goldens (real TIA only).
        r.status = "pass".into();
        if !self.w.info().fake {
            r.golden = apply_golden(
                &self.cfg.golden_dir,
                &r.case,
                &canonical,
                &xml,
                self.cfg.accept_goldens,
                dir,
            )?;
            if r.golden == GoldenOutcome::Changed {
                r.status = "golden_changed".into();
                r.stage = Some("golden".into());
                r.messages.push(format!(
                    "the re-export differs from tests/golden/lad/{}.*; candidates written to {} (rerun with --accept-goldens after review)",
                    r.case,
                    dir.display()
                ));
            }
        }
        Ok(Some(path))
    }

    /// 1b. Creates the case's setup objects (see [`run_setup`]). A failure sets `r.stage = "setup"`.
    fn setup(&mut self, c: &LadCase, r: &mut CaseResult) -> Vec<String> {
        let (created, err) = run_setup(self.w, self.plc, &c.setup);
        if let Some(e) = err {
            Self::fail(r, "setup", &e);
        }
        created
    }

    /// 6. delete the block so cases stay independent.
    fn cleanup(&mut self, path: &str) -> String {
        delete_block(self.w, path)
    }
}

/// Creates setup objects in order; returns their paths (also after a failure, so the ones
/// already created can be deleted) and the first error.
pub(crate) fn run_setup(
    w: &mut dyn LadWorker,
    plc: &str,
    steps: &[SetupStep],
) -> (Vec<String>, Option<CallError>) {
    let mut created = Vec::new();
    for step in steps {
        let res = match step {
            SetupStep::SclSource { file_name, text } => w
                .call(
                    "blocks.create_from_source",
                    json!({"plc": plc, "file_name": file_name, "source_text": text, "overwrite": true}),
                )
                .map(|v| {
                    v["generated"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect())
                        .unwrap_or_default()
                }),
            SetupStep::InstanceDb { name, fb } => w
                .call(
                    "db.create_instance",
                    json!({"plc": plc, "name": name, "fb": format!("{plc}/Program blocks/{fb}")}),
                )
                .map(|v| {
                    v["path"]
                        .as_str()
                        .map(str::to_owned)
                        .into_iter()
                        .collect::<Vec<String>>()
                }),
        };
        match res {
            Ok(paths) => created.extend(paths),
            Err(e) if e.code.as_str() == "ALREADY_EXISTS" => {
                // Left over from an aborted run: reuse it, delete it afterwards.
                if let SetupStep::InstanceDb { name, .. } = step {
                    created.push(format!("{plc}/Program blocks/{name}"));
                }
            }
            Err(e) => return (created, Some(e)),
        }
    }
    (created, None)
}

/// Deletes a block: `deleted`, `not_found` or `failed: ...`.
pub(crate) fn delete_block(w: &mut dyn LadWorker, path: &str) -> String {
    match w.call("blocks.delete", json!({"path": path})) {
        Ok(_) => "deleted".into(),
        Err(e) if e.code.as_str() == "NOT_FOUND" => "not_found".into(),
        Err(e) => format!("failed: {}: {}", e.code.as_str(), bound(&e.message)),
    }
}

fn totals(cases: &[CaseResult], fake: bool) -> Totals {
    let mut t = Totals {
        cases: cases.len(),
        ..Totals::default()
    };
    for c in cases {
        match c.status.as_str() {
            "pass" => {
                t.pass += 1;
                if c.expected == Expected::Unknown && !fake {
                    t.discovered += 1;
                }
            }
            "golden_changed" => t.golden_changed += 1,
            "error" => t.error += 1,
            _ => {
                t.fail += 1;
                if c.expected == Expected::Pass {
                    t.unexpected_fail += 1;
                }
            }
        }
    }
    t
}

pub(crate) fn setup_err(step: &str, e: CallError) -> anyhow::Error {
    anyhow::anyhow!(
        "{step} failed: {}: {}",
        e.code.as_str(),
        error_messages(&e).join(" | ")
    )
}

/// Runs every case; writes `summary.json` and (real worker only) the ledger and the doc.
pub fn run_loop(
    w: &mut dyn LadWorker,
    cases: &[LadCase],
    fixture: &FixtureNames,
    cfg: &LoopConfig,
) -> Result<Summary> {
    let started_at = crate::now_rfc3339();
    std::fs::create_dir_all(&cfg.out_dir).with_context(|| format!("creating {}", cfg.out_dir.display()))?;
    w.call("session.launch", json!({"ui": cfg.ui}))
        .map_err(|e| setup_err("session.launch", e))?;
    w.call("session.open_project", json!({"path": cfg.project}))
        .map_err(|e| setup_err("session.open_project", e))?;
    let plc = match &cfg.plc {
        Some(p) => p.clone(),
        None => {
            let v = w
                .call("project.list_plc_software", json!({}))
                .map_err(|e| setup_err("project.list_plc_software", e))?;
            v["plcs"][0]["name"]
                .as_str()
                .context("the project has no PLC software")?
                .to_owned()
        }
    };
    let snapshot_id = if cfg.snapshot {
        let v = w
            .call(
                "snapshot.create",
                json!({"label": format!("lad-loop {}", cfg.run_id)}),
            )
            .map_err(|e| setup_err("snapshot.create", e))?;
        v["snapshot_id"].as_str().map(str::to_owned)
    } else {
        None
    };
    let mut results = Vec::new();
    for c in cases {
        let mut run = CaseRun {
            w: &mut *w,
            cfg,
            plc: &plc,
            fixture,
        };
        let r = run.run(c)?;
        eprintln!(
            "lad-loop: {:<32} {:<14} {}",
            r.case,
            r.status,
            r.stage.as_deref().map(|s| format!("at {s}")).unwrap_or_default()
        );
        results.push(r);
    }
    let cleanup_failed = results.iter().any(|r| r.cleanup.starts_with("failed"));
    let mut snapshot_restored = false;
    if cleanup_failed && let Some(id) = &snapshot_id {
        match w.call("snapshot.restore", json!({"snapshot_id": id})) {
            Ok(_) => snapshot_restored = true,
            Err(e) => eprintln!("lad-loop: snapshot.restore failed: {}", e.message),
        }
    }
    let _ = w.call("session.disconnect", json!({}));
    let info = w.info().clone();
    let totals = totals(&results, info.fake);
    let summary = Summary {
        run_id: cfg.run_id.clone(),
        started_at,
        finished_at: crate::now_rfc3339(),
        note: info.fake.then(|| FAKE_NOTE.to_owned()),
        worker: info,
        project: cfg.project.clone(),
        plc,
        snapshot_id,
        snapshot_restored,
        totals,
        cases: results,
    };
    std::fs::write(
        cfg.out_dir.join("summary.json"),
        serde_json::to_string_pretty(&summary)? + "\n",
    )?;
    let ledger_path = cfg.golden_dir.join("verified.json");
    let mut ledger = Ledger::load(&ledger_path)?;
    if summary.worker.fake {
        // Preview only: what the page would look like; the real page is never touched by a fake run.
        std::fs::write(
            cfg.out_dir.join("lad-instructions.preview.md"),
            render_doc(cases, &ledger),
        )?;
    } else {
        let date = summary.started_at.get(..10).unwrap_or("").to_owned();
        for r in summary.cases.iter().filter(|r| r.status != "error") {
            ledger.cases.insert(
                r.case.clone(),
                LedgerEntry {
                    status: r.status.clone(),
                    tia_version: summary.worker.tia_version.clone(),
                    tia_build: summary.worker.tia_build.clone(),
                    run_id: summary.run_id.clone(),
                    date: date.clone(),
                    failure: r.stage.as_ref().map(|s| {
                        let first = r
                            .diffs
                            .first()
                            .or(r.messages.first())
                            .map(String::as_str)
                            .unwrap_or("");
                        format!("{s}: {first}")
                    }),
                },
            );
        }
        ledger.save(&ledger_path)?;
        if let Some(d) = cfg.doc_path.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&cfg.doc_path, render_doc(cases, &ledger))?;
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_written_unchanged_changed_accepted() {
        let d = tempfile::tempdir().unwrap();
        let (g, out) = (d.path().join("g"), d.path().join("o"));
        std::fs::create_dir_all(&out).unwrap();
        assert_eq!(
            apply_golden(&g, "01_x", "sd", "xml", false, &out).unwrap(),
            GoldenOutcome::Written
        );
        assert_eq!(
            apply_golden(&g, "01_x", "sd", "xml", false, &out).unwrap(),
            GoldenOutcome::Unchanged
        );
        assert_eq!(
            apply_golden(&g, "01_x", "sd2", "xml", false, &out).unwrap(),
            GoldenOutcome::Changed
        );
        assert_eq!(
            std::fs::read_to_string(g.join("01_x.s7dcl")).unwrap(),
            "sd",
            "never silently overwritten"
        );
        assert_eq!(
            std::fs::read_to_string(out.join("golden.new.s7dcl")).unwrap(),
            "sd2"
        );
        assert_eq!(
            apply_golden(&g, "01_x", "sd2", "xml", true, &out).unwrap(),
            GoldenOutcome::Accepted
        );
        assert_eq!(std::fs::read_to_string(g.join("01_x.s7dcl")).unwrap(), "sd2");
    }

    #[test]
    fn disabled_eno_is_reported_clearly() {
        let intent = "FUNCTION \"F\" : Void\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Move(\n                in := 0,\n                out1 => #b\n            )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";
        let marked = intent.replace("            Move(", "            \n            Move(");
        let (a, b) = (sd::parse(intent).unwrap(), sd::parse(&marked).unwrap());
        assert!(eno_report(&a, &a).is_none());
        let e = eno_report(&a, &b).unwrap();
        assert_eq!(
            (e.intent_disabled, e.reexport_disabled, e.only_difference),
            (0, 1, true)
        );
        assert!(e.summary().contains("ONLY difference"));
        let other = sd::parse(&marked.replace("in := 0", "in := 1")).unwrap();
        assert!(!eno_report(&a, &other).unwrap().only_difference);
    }

    #[test]
    fn sd_export_plain_and_zip() {
        let d = tempfile::tempdir().unwrap();
        let plain = d.path().join("b.s7dcl");
        std::fs::write(&plain, "doc").unwrap();
        let r = read_sd_export(&json!({"path": plain, "media_type": "text/plain"})).unwrap();
        assert_eq!(r, ("doc".to_owned(), None));
        let z = d.path().join("b.s7dcl.zip");
        let bytes = super::super::unzip::tests::make_zip(&[("b.s7dcl", b"doc2"), ("b.s7res", b"res")], true);
        std::fs::write(&z, bytes).unwrap();
        let r = read_sd_export(&json!({"path": z, "media_type": "application/zip"})).unwrap();
        assert_eq!(r, ("doc2".to_owned(), Some("res".to_owned())));
    }

    #[test]
    fn worker_errors_carry_tia_messages() {
        let e = CallError::new(tia_protocol::ErrorCode::CompileFailed, "compile failed").with_details(json!({
            "messages": ["plain", {"path": "P/b", "severity": "error", "description": "Tag #x not defined."}]
        }));
        assert_eq!(
            error_messages(&e),
            vec!["compile failed", "plain", "[error] P/b: Tag #x not defined."]
        );
    }
}
