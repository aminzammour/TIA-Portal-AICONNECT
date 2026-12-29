//! T2: the LAD write loop against the fake worker (in process).
//!
//! The fake stores the imported SD document and re-exports it verbatim, so these tests prove the
//! loop's PLUMBING only (import → compile → export → unzip/read → compare → golden → cleanup,
//! summary, ledger, doc). They say nothing about what real TIA accepts: that is the T3 run
//! `lad-loop --worker <Worker.V21.exe>` on a copy of the fixture project.

use std::path::{Path, PathBuf};

use serde_json::Value;
use tia_supervisor::CallError;
use tia_verify::lad::{
    FakeBackend, FixtureNames, GoldenOutcome, LadCase, LadWorker, Ledger, LoopConfig, WorkerInfo, run_loop,
};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture() -> FixtureNames {
    FixtureNames::load(&repo().join("tests/fixtures/sample.v21.json")).unwrap()
}

fn config(tmp: &Path, run_id: &str) -> LoopConfig {
    LoopConfig {
        run_id: run_id.into(),
        out_dir: tmp.join("out").join(run_id),
        project: r"C:\fixtures\Sample.ap21".into(),
        plc: None,
        ui: false,
        golden_dir: tmp.join("golden"),
        doc_path: tmp.join("docs/lad-instructions.md"),
        accept_goldens: false,
        snapshot: true,
    }
}

/// The fake, presented as a real worker: exercises the golden / ledger / doc path that only real
/// runs take. Never used outside these tests.
struct PretendReal {
    inner: FakeBackend,
    info: WorkerInfo,
}

impl PretendReal {
    fn new(export_dir: &Path) -> Self {
        let inner = FakeBackend::new(export_dir).unwrap();
        let mut info = inner.info().clone();
        info.fake = false;
        info.tia_build = Some("test-build".into());
        Self { inner, info }
    }
}

impl LadWorker for PretendReal {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError> {
        self.inner.call(method, params)
    }
    fn info(&self) -> &WorkerInfo {
        &self.info
    }
    fn shutdown(&mut self) {
        self.inner.shutdown();
    }
}

#[test]
fn every_repo_case_passes_the_fake_plumbing_and_touches_no_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let cases = LadCase::load_dir(&repo().join("tests/lad/cases")).unwrap();
    assert!(cases.len() >= 40, "initial case set is present");
    let cfg = config(tmp.path(), "fake-run");
    let mut w = FakeBackend::new(&cfg.out_dir.join("exports")).unwrap();
    let s = run_loop(&mut w, &cases, &fixture(), &cfg).unwrap();
    w.shutdown();
    // Cases that use undeclared operands on purpose (`check_operands = false`, e.g. 89) are refused by the
    // fake compiler too, at stage compile: that is the plumbing working, not a failure.
    let deliberate: Vec<&str> = cases
        .iter()
        .filter(|c| !c.check_operands)
        .map(|c| c.id.as_str())
        .collect();
    let failed: Vec<String> = s
        .cases
        .iter()
        .filter(|c| c.status != "pass")
        .filter(|c| !(deliberate.contains(&c.case.as_str()) && c.stage.as_deref() == Some("compile")))
        .map(|c| format!("{} {:?} {:?} {:?}", c.case, c.stage, c.messages, c.diffs))
        .collect();
    assert!(failed.is_empty(), "fake plumbing failures: {failed:#?}");
    assert!(s.ok());
    assert!(s.worker.fake && s.note.is_some(), "fake runs are labelled");
    assert_eq!(s.totals.discovered, 0, "a fake pass never counts as a discovery");
    assert!(
        s.cases
            .iter()
            .filter(|c| !deliberate.contains(&c.case.as_str()))
            .all(|c| c.cleanup == "deleted" && c.golden == GoldenOutcome::Skipped)
    );
    assert!(
        !cfg.golden_dir.exists(),
        "fake runs never write goldens or the ledger"
    );
    assert!(
        !cfg.doc_path.exists(),
        "fake runs never write docs/lad-instructions.md"
    );
    assert!(cfg.out_dir.join("lad-instructions.preview.md").is_file());
    let summary: Value =
        serde_json::from_str(&std::fs::read_to_string(cfg.out_dir.join("summary.json")).unwrap()).unwrap();
    assert_eq!(summary["totals"]["cases"], cases.len());
    let one = cfg.out_dir.join(&cases[0].id);
    for f in [
        "intent.s7dcl",
        "reexport.s7dcl",
        "reexport.canonical.s7dcl",
        "export.xml",
        "result.json",
    ] {
        assert!(one.join(f).is_file(), "{f}");
    }
}

fn write_case(dir: &Path, name: &str, operand: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let body = format!(
        "description = \"d\"\ninstructions = [\"Contact\", \"Coil\"]\nexpected = \"pass\"\n\
         [interface]\ninput = [\"a : Bool\"]\n[[network]]\nlad = \"\"\"\nRUNG wire#powerrail\n    \
         Contact( #a )\n    Coil( {operand} )\nEND_RUNG\n\"\"\"\n"
    );
    std::fs::write(dir.join(name), body).unwrap();
}

#[test]
fn compile_failure_is_a_fail_with_tia_messages_and_the_block_is_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let cases_dir = tmp.path().join("cases");
    write_case(&cases_dir, "01_ghost.toml", "\"Ghost\"");
    let cases = LadCase::load_dir(&cases_dir).unwrap();
    // The case validator accepts "Ghost"; the (fake) compiler does not know it.
    let fx = FixtureNames::from_names(["Ghost"]);
    let cfg = config(tmp.path(), "fail-run");
    let mut w = FakeBackend::new(&cfg.out_dir.join("exports")).unwrap();
    let s = run_loop(&mut w, &cases, &fx, &cfg).unwrap();
    let c = &s.cases[0];
    assert_eq!(c.status, "fail");
    assert_eq!(c.stage.as_deref(), Some("compile"));
    assert_eq!(c.error_code.as_deref(), Some("COMPILE_FAILED"));
    assert!(c.messages.iter().any(|m| m.contains("Ghost")), "{:?}", c.messages);
    assert_eq!(
        c.cleanup, "not_found",
        "a new block that does not compile is rolled back"
    );
    assert!(!s.ok(), "an expected-pass case that fails makes the run fail");
    assert_eq!(s.totals.unexpected_fail, 1);
}

#[test]
fn real_path_writes_goldens_ledger_doc_and_never_overwrites_a_changed_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let cases_dir = tmp.path().join("cases");
    write_case(&cases_dir, "01_q.toml", "\"MotorOn\"");
    let cases = LadCase::load_dir(&cases_dir).unwrap();

    let cfg = config(tmp.path(), "run-1");
    let mut w = PretendReal::new(&cfg.out_dir.join("exports"));
    let s = run_loop(&mut w, &cases, &fixture(), &cfg).unwrap();
    assert!(s.ok());
    assert_eq!(s.cases[0].golden, GoldenOutcome::Written);
    let golden = cfg.golden_dir.join("01_q.s7dcl");
    let text = std::fs::read_to_string(&golden).unwrap();
    assert!(
        !text.starts_with('\u{feff}') && !text.contains('\r'),
        "goldens are LF without BOM"
    );
    assert!(text.contains("Coil( \"MotorOn\" )"));
    assert!(cfg.golden_dir.join("01_q.xml").is_file());
    let ledger = Ledger::load(&cfg.golden_dir.join("verified.json")).unwrap();
    assert_eq!(ledger.cases["01_q"].status, "pass");
    assert_eq!(ledger.cases["01_q"].run_id, "run-1");
    let doc = std::fs::read_to_string(&cfg.doc_path).unwrap();
    assert!(
        doc.contains("| Coil | `01_q` | verified on V21 build test-build (run `run-1`"),
        "{doc}"
    );

    // Second run: identical re-export -> unchanged.
    let cfg2 = config(tmp.path(), "run-2");
    let mut w = PretendReal::new(&cfg2.out_dir.join("exports"));
    let s = run_loop(&mut w, &cases, &fixture(), &cfg2).unwrap();
    assert_eq!(s.cases[0].golden, GoldenOutcome::Unchanged);

    // Someone else's golden differs: reported, not overwritten.
    std::fs::write(&golden, "different\n").unwrap();
    let cfg3 = config(tmp.path(), "run-3");
    let mut w = PretendReal::new(&cfg3.out_dir.join("exports"));
    let s = run_loop(&mut w, &cases, &fixture(), &cfg3).unwrap();
    assert_eq!(s.cases[0].status, "golden_changed");
    assert!(!s.ok());
    assert_eq!(std::fs::read_to_string(&golden).unwrap(), "different\n");
    assert!(cfg3.out_dir.join("01_q/golden.new.s7dcl").is_file());
}

#[test]
fn committed_doc_matches_cases_and_ledger() {
    let cases = LadCase::load_dir(&repo().join("tests/lad/cases")).unwrap();
    let fx = fixture();
    for c in &cases {
        c.build(&fx).unwrap_or_else(|e| panic!("{}: {e:#}", c.id));
    }
    let ledger = Ledger::load(&repo().join("tests/golden/lad/verified.json")).unwrap();
    let committed = std::fs::read_to_string(repo().join("docs/lad-instructions.md"))
        .unwrap()
        .replace("\r\n", "\n");
    assert!(
        committed == tia_verify::lad::render_doc(&cases, &ledger),
        "docs/lad-instructions.md is stale: run `cargo run -p tia-verify --bin lad-loop -- --doc-only`"
    );
}

/// Records `blocks.delete` calls and their outcome.
struct Recording {
    inner: FakeBackend,
    deletes: Vec<(String, bool)>,
}

impl LadWorker for Recording {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, CallError> {
        let path = params["path"].as_str().map(str::to_owned);
        let r = self.inner.call(method, params);
        if method == "blocks.delete" {
            self.deletes.push((path.unwrap_or_default(), r.is_ok()));
        }
        r
    }
    fn info(&self) -> &WorkerInfo {
        self.inner.info()
    }
    fn shutdown(&mut self) {
        self.inner.shutdown();
    }
}

#[test]
fn setup_objects_are_created_before_and_deleted_after_the_case_block() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cases = LadCase::load_dir(&repo().join("tests/lad/cases")).unwrap();
    cases.retain(|c| c.id == "51_idb_call");
    assert_eq!(cases.len(), 1);
    let cfg = config(tmp.path(), "setup-run");
    let mut w = Recording {
        inner: FakeBackend::new(&cfg.out_dir.join("exports")).unwrap(),
        deletes: Vec::new(),
    };
    let s = run_loop(&mut w, &cases, &fixture(), &cfg).unwrap();
    assert_eq!(s.cases[0].status, "pass", "{:?}", s.cases[0].messages);
    let names: Vec<(&str, bool)> = w
        .deletes
        .iter()
        .map(|(p, ok)| (p.rsplit('/').next().unwrap(), *ok))
        .collect();
    assert_eq!(
        names,
        vec![
            ("T_LAD_51_idb_call", true),
            ("T_LADIDB_51", true),
            ("T_LADSUB_51", true)
        ]
    );
}
