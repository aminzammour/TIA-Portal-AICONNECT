//! The IR loop and its offline re-comparison.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{Value, json};
use tia_ir::xml::model::FlgItem;
use tia_ir::xml::{NetworkBody, Severity, SimaticDocument};
use tia_supervisor::CallError;

use super::case::{Built, IrCase, IrExpected, op_kind};
use super::doc::render_doc;
use super::normalize::{self, N};
use crate::lad::ledger::{Ledger, LedgerEntry};
use crate::lad::runner::{
    GoldenOutcome, apply_golden_files, bound, compile_messages, delete_block, error_messages, normalize_xml,
    run_setup, setup_err,
};
use crate::lad::worker::{LadWorker, WorkerInfo};

const MAX_MESSAGES: usize = 50;

/// Settings of one run.
#[derive(Debug, Clone)]
pub struct IrLoopConfig {
    pub run_id: String,
    /// `artifacts/ir/<run_id>`.
    pub out_dir: PathBuf,
    pub project: String,
    pub plc: Option<String>,
    pub ui: bool,
    /// `tests/golden` (start documents `<golden_root>/<start.golden>.xml`, views).
    pub golden_root: PathBuf,
    /// Re-export goldens and `verified.json` (`tests/golden/ir` or `tests/golden/fbd`).
    pub golden_dir: PathBuf,
    /// Generated page (`docs/ir-ops.md`, `docs/fbd-instructions.md`).
    pub doc_path: Option<PathBuf>,
    /// Block names: `<prefix><case id>`.
    pub block_prefix: String,
    pub accept_goldens: bool,
    /// Also export the fixture's DB/UDT/instance DB as SimaticML views (`<golden_root>/views`).
    pub views: bool,
}

/// Result of one case.
#[derive(Debug, Clone, Serialize)]
pub struct IrCaseResult {
    pub case: String,
    pub block: String,
    pub expected: IrExpected,
    pub ops: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<String>,
    /// `pass`, `fail`, `golden_changed` or `error`.
    pub status: String,
    /// setup, start, apply, validate, import, compile, export, compare, expect, golden.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Refused cases: what the IR said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    #[serde(flatten)]
    pub eval: Evaluation,
    pub golden: GoldenOutcome,
    pub cleanup: String,
    pub duration_ms: u64,
}

/// Comparison of the edited IR with TIA's re-export.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Evaluation {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diffs: Vec<String>,
    /// Normalisation rules without which this case would differ (evidence per rule).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules_needed: Vec<String>,
    /// Differences before normalisation.
    pub raw_diff_count: usize,
    /// Nodes the typed IR does not model (kept verbatim) in the edited document / found
    /// unchanged in the re-export.
    pub unknown_nodes: usize,
    pub unknown_survived: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub expect_failures: Vec<String>,
}

impl Evaluation {
    pub fn ok(&self) -> bool {
        self.diffs.is_empty()
            && self.expect_failures.is_empty()
            && self.unknown_survived == self.unknown_nodes
    }
}

/// One exported fixture object (DB/UDT view check).
#[derive(Debug, Clone, Serialize)]
pub struct ViewResult {
    pub path: String,
    pub kind: Option<String>,
    pub byte_exact: bool,
    pub canonical_exact: bool,
    pub unknown_nodes: usize,
    pub validation_errors: Vec<String>,
    pub members: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub golden: Option<GoldenOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct IrTotals {
    pub cases: usize,
    pub pass: usize,
    pub fail: usize,
    pub golden_changed: usize,
    pub error: usize,
    pub unexpected_fail: usize,
    pub discovered: usize,
}

/// `summary.json`.
#[derive(Debug, Clone, Serialize)]
pub struct IrSummary {
    pub run_id: String,
    pub started_at: String,
    pub finished_at: String,
    pub worker: WorkerInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub project: String,
    pub plc: String,
    pub totals: IrTotals,
    /// Rule → cases that needed it.
    pub rule_evidence: BTreeMap<String, Vec<String>>,
    /// Op kind → cases that passed with it (TIA accepted the result).
    pub op_coverage: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<ViewResult>,
    pub cases: Vec<IrCaseResult>,
}

impl IrSummary {
    pub fn ok(&self) -> bool {
        self.totals.unexpected_fail == 0
            && self.totals.golden_changed == 0
            && self.totals.error == 0
            && self
                .views
                .iter()
                .all(|v| v.error.is_none() && v.golden != Some(GoldenOutcome::Changed))
    }
}

pub const FAKE_NOTE: &str =
    "fake worker: plumbing only; says nothing about real TIA. Goldens, ledgers and docs are not touched.";

/// Elements the typed IR keeps verbatim, rendered.
fn unknown_subtrees(doc: &SimaticDocument) -> Vec<N> {
    let mut out = Vec::new();
    let model = doc.model();
    let root = N::from_element(&doc.xml().root);
    for u in &model.unknown {
        // path like /Document[0]/SW.Blocks.FC[1]/X[2] -> element-child indices below the root.
        let idx: Vec<usize> = u
            .path
            .split('/')
            .filter(|s| !s.is_empty())
            .skip(1)
            .filter_map(|s| {
                s.rsplit_once('[')
                    .and_then(|(_, i)| i.trim_end_matches(']').parse().ok())
            })
            .collect();
        let mut n = &root;
        let mut ok = true;
        for k in idx {
            match n.children.get(k) {
                Some(c) => n = c,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && n.name == u.name {
            out.push(n.clone());
        }
    }
    // STL / GRAPH / other network bodies are kept verbatim too (NetworkBody::Other).
    root.walk(&mut |x| {
        if x.name == "NetworkSource"
            && let Some(c) = x.children.first()
            && !matches!(c.name.as_str(), "FlgNet" | "StructuredText")
        {
            out.push(c.clone());
        }
    });
    out
}

fn contains_subtree(hay: &N, needle: &N) -> bool {
    let mut found = false;
    let want = needle.render();
    hay.walk(&mut |x| {
        if !found && x.name == needle.name && x.render() == want {
            found = true;
        }
    });
    found
}

fn find_member<'a>(
    sections: &'a [tia_ir::xml::model::Section],
    spec: &str,
) -> (Option<&'a tia_ir::xml::model::Member>, Option<String>) {
    let (path, ty) = match spec.split_once(':') {
        Some((p, t)) => (p.trim(), Some(t.trim().to_owned())),
        None => (spec.trim(), None),
    };
    let mut parts = path.split('.');
    let sec = parts.next().unwrap_or("");
    let Some(s) = sections.iter().find(|s| s.name == sec) else {
        return (None, ty);
    };
    let mut list = &s.members;
    let mut found = None;
    for name in parts {
        found = list.iter().find(|m| m.name == name);
        match found {
            Some(m) => list = &m.members,
            None => return (None, ty),
        }
    }
    (found, ty)
}

fn check_expect(c: &IrCase, export: &str, doc: &SimaticDocument) -> Vec<String> {
    let e = &c.expect;
    let m = doc.model();
    let mut out = Vec::new();
    if let Some(n) = e.networks
        && m.networks.len() != n
    {
        out.push(format!(
            "networks: expected {n}, re-export has {}",
            m.networks.len()
        ));
    }
    if !e.languages.is_empty() {
        let got: Vec<String> = m
            .networks
            .iter()
            .map(|n| n.language.clone().unwrap_or_default())
            .collect();
        if got != e.languages {
            out.push(format!("languages: expected {:?}, got {got:?}", e.languages));
        }
    }
    if !e.parts.is_empty() {
        let got: Vec<Vec<String>> = m
            .networks
            .iter()
            .map(|n| match &n.body {
                NetworkBody::FlgNet(f) => {
                    let mut v: Vec<String> = f
                        .parts
                        .iter()
                        .filter_map(|p| match p {
                            FlgItem::Part(p) => Some(p.name.clone()),
                            FlgItem::Call(c) => c.name.clone(),
                            _ => None,
                        })
                        .collect();
                    v.sort();
                    v
                }
                _ => Vec::new(),
            })
            .collect();
        let want: Vec<Vec<String>> = e
            .parts
            .iter()
            .map(|v| {
                let mut v = v.clone();
                v.sort();
                v
            })
            .collect();
        if got != want {
            out.push(format!("parts: expected {want:?}, got {got:?}"));
        }
    }
    for spec in &e.members {
        match find_member(&m.interface, spec) {
            (None, _) => out.push(format!("member `{spec}` missing in the re-export")),
            (Some(mem), Some(ty)) if mem.datatype != ty => {
                out.push(format!("member `{spec}`: re-export has type {}", mem.datatype))
            }
            _ => {}
        }
    }
    for spec in &e.absent_members {
        if find_member(&m.interface, spec).0.is_some() {
            out.push(format!("member `{spec}` should be gone but is in the re-export"));
        }
    }
    for s in &e.contains {
        if !export.contains(s.as_str()) {
            out.push(format!("re-export does not contain `{s}`"));
        }
    }
    out
}

/// Compares the edited document with TIA's re-export and checks the case's expectations.
pub fn evaluate(c: &IrCase, intent: &SimaticDocument, export: &str) -> Result<Evaluation> {
    let export = normalize_xml(export);
    let back =
        SimaticDocument::parse(&export).map_err(|e| anyhow::anyhow!("re-export does not parse: {e}"))?;
    let a = N::from_element(&intent.xml().root);
    let b = N::from_element(&back.xml().root);
    let cmp = normalize::compare(&a, &b);
    let unknown = unknown_subtrees(intent);
    let survived = unknown.iter().filter(|u| contains_subtree(&b, u)).count();
    Ok(Evaluation {
        diffs: cmp.diffs,
        rules_needed: cmp.rules_needed,
        raw_diff_count: cmp.raw_diff_count,
        unknown_nodes: unknown.len(),
        unknown_survived: survived,
        expect_failures: check_expect(c, &export, &back),
    })
}

fn new_result(c: &IrCase, prefix: &str) -> IrCaseResult {
    IrCaseResult {
        case: c.id.clone(),
        block: c.block_name(prefix),
        expected: c.expected,
        ops: c.ops.iter().map(op_kind).collect(),
        instructions: c.instructions.clone(),
        status: "fail".into(),
        stage: None,
        error_code: None,
        messages: Vec::new(),
        warnings: Vec::new(),
        refusal: None,
        eval: Evaluation::default(),
        golden: GoldenOutcome::Skipped,
        cleanup: "not_needed".into(),
        duration_ms: 0,
    }
}

fn fail_call(r: &mut IrCaseResult, stage: &str, e: &CallError) {
    r.stage = Some(stage.into());
    r.error_code = Some(e.code.as_str().to_owned());
    r.messages.extend(error_messages(e));
}

/// Builds a case offline; `Err` = broken case (status `error`).
fn build(
    c: &IrCase,
    start_xml: &str,
    block: &str,
    r: &mut IrCaseResult,
) -> Result<Option<Box<SimaticDocument>>> {
    let built = c.build(start_xml, block)?;
    if c.expected == IrExpected::Refused {
        match c.check_refusal(&built) {
            Ok(msg) => {
                r.status = "pass".into();
                r.refusal = Some(bound(&msg));
            }
            Err(msg) => {
                r.stage = Some("apply".into());
                r.messages.push(bound(&msg));
            }
        }
        return Ok(None);
    }
    match built {
        Built::Refused { index, error } => {
            r.stage = Some("apply".into());
            r.error_code = Some(error.code.to_owned());
            r.messages.push(bound(&format!(
                "op {index} ({}): {error}",
                op_kind(&c.ops[index])
            )));
            Ok(None)
        }
        Built::Invalid { issues } => {
            r.stage = Some("validate".into());
            r.messages
                .extend(issues.iter().map(|i| bound(&i.to_string())).take(MAX_MESSAGES));
            Ok(None)
        }
        Built::Ok { doc, issues, .. } => {
            r.warnings.extend(
                issues
                    .iter()
                    .filter(|i| i.severity == Severity::Warning)
                    .map(|i| bound(&format!("validate: {i}")))
                    .take(MAX_MESSAGES),
            );
            Ok(Some(doc))
        }
    }
}

fn read_export(v: &Value) -> Result<String> {
    let p = v["path"].as_str().context("export ref without path")?;
    let t = std::fs::read_to_string(p).with_context(|| format!("reading export {p}"))?;
    Ok(normalize_xml(&t))
}

struct Run<'a> {
    w: &'a mut dyn LadWorker,
    cfg: &'a IrLoopConfig,
    plc: &'a str,
}

impl Run<'_> {
    fn case(&mut self, c: &IrCase) -> Result<IrCaseResult> {
        let t0 = Instant::now();
        let dir = self.cfg.out_dir.join(&c.id);
        std::fs::create_dir_all(&dir)?;
        let mut r = new_result(c, &self.cfg.block_prefix);
        let (created, err) = run_setup(self.w, self.plc, &c.setup);
        if let Some(e) = err {
            fail_call(&mut r, "setup", &e);
        } else {
            let block_path = self.steps(c, &dir, &mut r)?;
            if let Some(p) = block_path {
                r.cleanup = delete_block(self.w, &p);
            }
        }
        for p in created.iter().rev() {
            let outcome = delete_block(self.w, p);
            if outcome.starts_with("failed") {
                r.cleanup = format!("setup object {p}: {outcome}");
            }
        }
        r.duration_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
        std::fs::write(dir.join("result.json"), serde_json::to_string_pretty(&r)? + "\n")?;
        Ok(r)
    }

    fn start_xml(&mut self, c: &IrCase, dir: &Path, r: &mut IrCaseResult) -> Result<Option<String>> {
        if let Some(p) = c.start_golden(&self.cfg.golden_root) {
            return std::fs::read_to_string(&p)
                .map(Some)
                .with_context(|| format!("reading start golden {}", p.display()));
        }
        let name = c.start.export.as_deref().unwrap_or_default();
        let path = format!("{}/Program blocks/{name}", self.plc);
        let v = match self
            .w
            .call("blocks.export", json!({"path": path, "format": "xml"}))
        {
            Ok(v) => v,
            Err(e) => {
                fail_call(r, "start", &e);
                return Ok(None);
            }
        };
        match read_export(&v) {
            Ok(x) => {
                std::fs::write(dir.join("start.xml"), &x)?;
                Ok(Some(x))
            }
            Err(e) => {
                r.stage = Some("start".into());
                r.messages.push(format!("{e:#}"));
                Ok(None)
            }
        }
    }

    /// Returns the block path once the block may exist in the project.
    fn steps(&mut self, c: &IrCase, dir: &Path, r: &mut IrCaseResult) -> Result<Option<String>> {
        let Some(start) = self.start_xml(c, dir, r)? else {
            return Ok(None);
        };
        let block = r.block.clone();
        let doc = match build(c, &start, &block, r) {
            Ok(Some(d)) => d,
            Ok(None) => return Ok(None),
            Err(e) => {
                r.status = "error".into();
                r.stage = Some("build".into());
                r.messages.push(format!("{e:#}"));
                return Ok(None);
            }
        };
        let intent_path = dir.join("intent.xml");
        std::fs::write(&intent_path, doc.write())?;
        let default_path = format!("{}/Program blocks/{}", self.plc, r.block);
        let imported = match self.w.call(
            "blocks.import_xml",
            json!({"plc": self.plc, "path": std::path::absolute(&intent_path)?, "overwrite": true}),
        ) {
            Ok(v) => v,
            Err(e) => {
                fail_call(r, "import", &e);
                return Ok(Some(default_path));
            }
        };
        let path = imported["imported"][0]
            .as_str()
            .map_or(default_path, str::to_owned);
        match self.w.call("plc.compile", json!({"path": path})) {
            Err(e) => {
                fail_call(r, "compile", &e);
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
        let export = match self
            .w
            .call("blocks.export", json!({"path": path, "format": "xml"}))
        {
            Ok(v) => match read_export(&v) {
                Ok(x) => x,
                Err(e) => {
                    r.stage = Some("export".into());
                    r.messages.push(format!("{e:#}"));
                    return Ok(Some(path));
                }
            },
            Err(e) => {
                fail_call(r, "export", &e);
                return Ok(Some(path));
            }
        };
        std::fs::write(dir.join("export.xml"), &export)?;
        match evaluate(c, &doc, &export) {
            Err(e) => {
                r.stage = Some("compare".into());
                r.messages.push(format!("{e:#}"));
                return Ok(Some(path));
            }
            Ok(ev) => {
                if !ev.diffs.is_empty() {
                    std::fs::write(dir.join("diff.txt"), ev.diffs.join("\n") + "\n")?;
                    r.stage = Some("compare".into());
                } else if ev.unknown_survived != ev.unknown_nodes {
                    r.stage = Some("compare".into());
                    r.messages.push(format!(
                        "only {}/{} unmodelled node(s) survived",
                        ev.unknown_survived, ev.unknown_nodes
                    ));
                } else if !ev.expect_failures.is_empty() {
                    r.stage = Some("expect".into());
                }
                r.eval = ev;
            }
        }
        if r.stage.is_some() {
            return Ok(Some(path));
        }
        r.status = "pass".into();
        if !self.w.info().fake {
            let mut files = vec![(format!("{}.xml", c.id), export.as_str())];
            if c.start.export.is_some() {
                files.push((format!("{}.start.xml", c.id), start.as_str()));
            }
            r.golden = apply_golden_files(&self.cfg.golden_dir, &files, self.cfg.accept_goldens, dir)?;
            if r.golden == GoldenOutcome::Changed {
                r.status = "golden_changed".into();
                r.stage = Some("golden".into());
                r.messages.push(format!(
                    "the re-export differs from {}/{}.xml; candidate in {} (rerun with --accept-goldens after review)",
                    self.cfg.golden_dir.display(),
                    c.id,
                    dir.display()
                ));
            }
        }
        Ok(Some(path))
    }

    fn views(&mut self) -> Vec<ViewResult> {
        let targets = [
            (
                "blocks.export",
                format!("{}/Program blocks/DB_Global", self.plc),
                "DB_Global",
            ),
            (
                "blocks.export",
                format!("{}/Program blocks/Motors/DB_Motor1", self.plc),
                "DB_Motor1",
            ),
            (
                "udt.export",
                format!("{}/PLC data types/UDT_Motor", self.plc),
                "UDT_Motor",
            ),
        ];
        let dir = self.cfg.golden_root.join("views");
        let out_dir = self.cfg.out_dir.join("views");
        let _ = std::fs::create_dir_all(&out_dir);
        targets
            .iter()
            .map(|(method, path, name)| {
                let mut v = ViewResult {
                    path: path.clone(),
                    kind: None,
                    byte_exact: false,
                    canonical_exact: false,
                    unknown_nodes: 0,
                    validation_errors: Vec::new(),
                    members: 0,
                    golden: None,
                    error: None,
                };
                let text = match self
                    .w
                    .call(method, json!({"path": path, "format": "xml"}))
                    .map_err(|e| error_messages(&e).join(" | "))
                    .and_then(|r| read_export(&r).map_err(|e| format!("{e:#}")))
                {
                    Ok(t) => t,
                    Err(e) => {
                        v.error = Some(e);
                        return v;
                    }
                };
                let _ = std::fs::write(out_dir.join(format!("{name}.xml")), &text);
                match SimaticDocument::parse(&text) {
                    Err(e) => v.error = Some(format!("parse: {e}")),
                    Ok(d) => {
                        let m = d.model();
                        v.kind = Some(format!("{:?}", m.kind));
                        v.byte_exact = d.write() == text;
                        v.canonical_exact = d.write_canonical() == text;
                        v.unknown_nodes = m.unknown.len();
                        v.members = m.interface.iter().map(|s| s.members.len()).sum();
                        v.validation_errors = d
                            .validate()
                            .iter()
                            .filter(|i| i.severity == Severity::Error)
                            .map(ToString::to_string)
                            .collect();
                        if !self.w.info().fake {
                            v.golden = apply_golden_files(
                                &dir,
                                &[(format!("{name}.xml"), text.as_str())],
                                self.cfg.accept_goldens,
                                &out_dir,
                            )
                            .map_err(|e| v.error = Some(format!("{e:#}")))
                            .ok();
                        }
                    }
                }
                v
            })
            .collect()
    }
}

fn totals(cases: &[IrCaseResult], fake: bool) -> IrTotals {
    let mut t = IrTotals {
        cases: cases.len(),
        ..IrTotals::default()
    };
    for c in cases {
        match c.status.as_str() {
            "pass" => {
                t.pass += 1;
                if c.expected == IrExpected::Unknown && !fake {
                    t.discovered += 1;
                }
            }
            "golden_changed" => t.golden_changed += 1,
            "error" => t.error += 1,
            _ => {
                t.fail += 1;
                if c.expected != IrExpected::Unknown {
                    t.unexpected_fail += 1;
                }
            }
        }
    }
    t
}

/// Runs every case (one TIA session); writes `summary.json` and, for real workers, the ledger
/// and the page.
pub fn run_ir_loop(w: &mut dyn LadWorker, cases: &[IrCase], cfg: &IrLoopConfig) -> Result<IrSummary> {
    let started_at = crate::now_rfc3339();
    std::fs::create_dir_all(&cfg.out_dir)?;
    // Refused cases never need TIA: run them first, offline.
    let mut results = Vec::new();
    let needs_tia = cases.iter().any(|c| c.expected != IrExpected::Refused) || cfg.views;
    let mut plc = cfg.plc.clone().unwrap_or_default();
    if needs_tia {
        w.call("session.launch", json!({"ui": cfg.ui}))
            .map_err(|e| setup_err("session.launch", e))?;
        w.call("session.open_project", json!({"path": cfg.project}))
            .map_err(|e| setup_err("session.open_project", e))?;
        if plc.is_empty() {
            let v = w
                .call("project.list_plc_software", json!({}))
                .map_err(|e| setup_err("project.list_plc_software", e))?;
            plc = v["plcs"][0]["name"]
                .as_str()
                .context("the project has no PLC software")?
                .to_owned();
        }
    }
    let mut views = Vec::new();
    {
        let mut run = Run {
            w: &mut *w,
            cfg,
            plc: &plc,
        };
        for c in cases {
            let r = if c.expected == IrExpected::Refused {
                let t0 = Instant::now();
                let mut r = new_result(c, &cfg.block_prefix);
                let start = c
                    .start_golden(&cfg.golden_root)
                    .map(std::fs::read_to_string)
                    .transpose()?
                    .unwrap_or_default();
                if let Err(e) = build(c, &start, &r.block.clone(), &mut r) {
                    r.status = "error".into();
                    r.stage = Some("build".into());
                    r.messages.push(format!("{e:#}"));
                }
                r.duration_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
                let dir = cfg.out_dir.join(&c.id);
                std::fs::create_dir_all(&dir)?;
                std::fs::write(dir.join("result.json"), serde_json::to_string_pretty(&r)? + "\n")?;
                r
            } else {
                run.case(c)?
            };
            eprintln!(
                "ir-loop: {:<34} {:<14} {}",
                r.case,
                r.status,
                r.stage.as_deref().map(|s| format!("at {s}")).unwrap_or_default()
            );
            results.push(r);
        }
        if cfg.views && needs_tia {
            views = run.views();
        }
    }
    if needs_tia {
        let _ = w.call("session.disconnect", json!({}));
    }
    let info = w.info().clone();
    let mut rule_evidence: BTreeMap<String, Vec<String>> = normalize::RULES
        .iter()
        .map(|r| (r.id.to_owned(), Vec::new()))
        .collect();
    let mut op_coverage: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in &results {
        for id in &r.eval.rules_needed {
            rule_evidence.entry(id.clone()).or_default().push(r.case.clone());
        }
        if r.status == "pass" && r.expected != IrExpected::Refused {
            for k in &r.ops {
                let v = op_coverage.entry(k.clone()).or_default();
                if !v.contains(&r.case) {
                    v.push(r.case.clone());
                }
            }
        }
    }
    let summary = IrSummary {
        run_id: cfg.run_id.clone(),
        started_at,
        finished_at: crate::now_rfc3339(),
        note: info.fake.then(|| FAKE_NOTE.to_owned()),
        totals: totals(&results, info.fake),
        worker: info,
        project: cfg.project.clone(),
        plc,
        rule_evidence,
        op_coverage,
        views,
        cases: results,
    };
    std::fs::write(
        cfg.out_dir.join("summary.json"),
        serde_json::to_string_pretty(&summary)? + "\n",
    )?;
    if !summary.worker.fake {
        let ledger_path = cfg.golden_dir.join("verified.json");
        let mut ledger = Ledger::load(&ledger_path)?;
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
                            .eval
                            .diffs
                            .first()
                            .or(r.eval.expect_failures.first())
                            .or(r.messages.first())
                            .map(String::as_str)
                            .unwrap_or("");
                        format!("{s}: {first}")
                    }),
                },
            );
        }
        ledger.save(&ledger_path)?;
        if let Some(p) = &cfg.doc_path {
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::write(p, render_doc(p, cases, &ledger, &cfg.golden_dir))?;
        }
    }
    Ok(summary)
}

/// Offline outcome of one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recompared {
    Equal {
        rules_needed: Vec<String>,
    },
    Refused(String),
    Differs(Vec<String>),
    /// No re-export (or start) for the case in the folder.
    Missing,
    Broken(String),
}

fn first_existing(cands: &[PathBuf]) -> Option<PathBuf> {
    cands.iter().find(|p| p.is_file()).cloned()
}

/// Re-compares cases against the re-exports of a run folder (`<dir>/<case>/export.xml`) or of a
/// golden folder (`<dir>/<case>.xml`) with the current IR, ops and normalisation; no worker.
pub fn recompare(
    dir: &Path,
    cases: &[IrCase],
    golden_root: &Path,
    prefix: &str,
) -> Vec<(String, Recompared)> {
    cases
        .iter()
        .map(|c| {
            let res = (|| -> Result<Recompared> {
                let mut r = new_result(c, prefix);
                let start = match c.start_golden(golden_root) {
                    Some(p) => {
                        std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?
                    }
                    None => match first_existing(&[
                        dir.join(&c.id).join("start.xml"),
                        dir.join(format!("{}.start.xml", c.id)),
                    ]) {
                        Some(p) => std::fs::read_to_string(p)?,
                        None => return Ok(Recompared::Missing),
                    },
                };
                let block = r.block.clone();
                let doc = build(c, &start, &block, &mut r)?;
                if c.expected == IrExpected::Refused {
                    return Ok(if r.status == "pass" {
                        Recompared::Refused(r.refusal.unwrap_or_default())
                    } else {
                        Recompared::Differs(r.messages)
                    });
                }
                let Some(doc) = doc else {
                    return Ok(Recompared::Differs(r.messages));
                };
                let Some(exp) = first_existing(&[
                    dir.join(&c.id).join("export.xml"),
                    dir.join(format!("{}.xml", c.id)),
                ]) else {
                    return Ok(Recompared::Missing);
                };
                let ev = evaluate(c, &doc, &std::fs::read_to_string(exp)?)?;
                if ev.ok() {
                    Ok(Recompared::Equal {
                        rules_needed: ev.rules_needed,
                    })
                } else {
                    let mut d = ev.diffs;
                    d.extend(ev.expect_failures);
                    if ev.unknown_survived != ev.unknown_nodes {
                        d.push(format!(
                            "only {}/{} unmodelled node(s) survived",
                            ev.unknown_survived, ev.unknown_nodes
                        ));
                    }
                    Ok(Recompared::Differs(d))
                }
            })();
            (
                c.id.clone(),
                res.unwrap_or_else(|e| Recompared::Broken(format!("{e:#}"))),
            )
        })
        .collect()
}
