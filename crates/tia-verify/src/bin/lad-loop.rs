//! lad-loop — autonomous LAD write loop (AC-043).
//!
//! ```text
//! cargo run -p tia-verify --bin lad-loop -- --worker <Worker.V21.exe|fake> \
//!     --project <copy of the fixture .ap21> --cases tests/lad/cases --out artifacts/lad/<run_id>
//! cargo run -p tia-verify --bin lad-loop -- --doc-only      # regenerate docs/lad-instructions.md
//! ```
//!
//! `--worker fake` runs the in-process fake worker, which echoes the SD document: plumbing only,
//! never written to goldens / verified.json / docs. Exit: 0 every `expected = "pass"` case passed
//! and no golden changed; 1 otherwise; 2 usage or infrastructure error.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::Parser;
use tia_verify::lad::{
    FakeBackend, FixtureNames, LadCase, LadWorker, Ledger, LoopConfig, ProcessBackend, render_doc, run_loop,
};

/// Project path the fake worker knows (no file needed).
const FAKE_PROJECT: &str = r"C:\fixtures\Sample.ap21";

#[derive(Parser)]
#[command(
    name = "lad-loop",
    about = "LAD write loop: case -> SD -> TIA import/compile -> re-export -> compare -> golden"
)]
struct Cli {
    /// Worker executable (e.g. %LOCALAPPDATA%\tia-mcp\workers\V21\Worker.V21.exe) or `fake`.
    #[arg(long, required_unless_present_any = ["doc_only", "recompare"])]
    worker: Option<String>,
    /// Project file to open: a COPY of the fixture project (scripts/t3.ps1 shows how to make one).
    /// Default for `--worker fake`: C:\fixtures\Sample.ap21 (known to the fake).
    #[arg(long)]
    project: Option<String>,
    #[arg(long, default_value = "tests/lad/cases")]
    cases: PathBuf,
    /// Output folder; default artifacts/lad/<run_id>. The run id defaults to the folder name.
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long)]
    run_id: Option<String>,
    /// Only cases whose id contains this text.
    #[arg(long)]
    filter: Option<String>,
    /// PLC software name (default: the first PLC of the project).
    #[arg(long)]
    plc: Option<String>,
    /// Launch TIA Portal with its UI (watch the working copy).
    #[arg(long)]
    ui: bool,
    #[arg(long, default_value = "tests/fixtures/sample.v21.json")]
    fixture: PathBuf,
    #[arg(long, default_value = "tests/golden/lad")]
    golden_dir: PathBuf,
    #[arg(long, default_value = "docs/lad-instructions.md")]
    doc: PathBuf,
    /// Source of the SD writing guide (rendered next to --doc as sd-lad-guide.md / .json).
    #[arg(long, default_value = "tests/lad/guide.toml")]
    guide: PathBuf,
    /// Overwrite goldens that differ from the new re-export (after review only).
    #[arg(long)]
    accept_goldens: bool,
    /// Do not take a snapshot at the start (no restore if a cleanup fails).
    #[arg(long)]
    no_snapshot: bool,
    /// Only validate the cases and regenerate the doc from tests/golden/lad/verified.json.
    #[arg(long)]
    doc_only: bool,
    /// Offline: compare the current cases (and normalizer) against the SD re-exports of an earlier
    /// run folder (`<dir>/<case>/reexport.s7dcl`); no worker, nothing written.
    #[arg(long, value_name = "RUN_DIR")]
    recompare: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("lad-loop: error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn default_run_id() -> String {
    // 2026-12-08T10:15:00.123Z -> 20261208-101500-lad
    let t = tia_verify::now_rfc3339();
    let digits: String = t.chars().filter(char::is_ascii_digit).collect();
    format!("{}-{}-lad", &digits[..8], &digits[8..14])
}

fn load_cases(dir: &Path, filter: Option<&str>, fixture: &FixtureNames) -> Result<Vec<LadCase>> {
    let mut cases = LadCase::load_dir(dir)?;
    if let Some(f) = filter {
        cases.retain(|c| c.id.contains(f));
    }
    if cases.is_empty() {
        bail!("no cases selected in {}", dir.display());
    }
    let broken: Vec<String> = cases
        .iter()
        .filter_map(|c| c.build(fixture).err().map(|e| format!("{e:#}")))
        .collect();
    if !broken.is_empty() {
        bail!(
            "{} case(s) do not build:\n  {}",
            broken.len(),
            broken.join("\n  ")
        );
    }
    Ok(cases)
}

fn recompare(dir: &Path, cases: &[LadCase], fixture: &FixtureNames) -> Result<bool> {
    let mut ok = true;
    for c in cases {
        let path = dir.join(&c.id).join("reexport.s7dcl");
        let Ok(text) = std::fs::read_to_string(&path) else {
            println!("{:<26} no re-export", c.id);
            continue;
        };
        let intent = c.build(fixture)?;
        let back = tia_ir::sd::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        match tia_ir::sd::semantic_eq_with(&intent, &back, tia_verify::lad::case::compare_options()) {
            Ok(()) => println!("{:<26} equal", c.id),
            Err(diffs) => {
                ok = false;
                println!("{:<26} DIFF", c.id);
                for d in diffs {
                    println!("    {d}");
                }
                if let Some(e) = tia_verify::lad::runner::eno_report(&intent, &back) {
                    println!("    {}", e.summary());
                }
            }
        }
    }
    Ok(ok)
}

/// `docs/lad-instructions.md` and the SD guide (`docs/sd-lad-guide.md` / `.json`) from every case and
/// the ledger. Returns the number of cases.
fn write_docs(cli: &Cli, fixture: &FixtureNames) -> Result<usize> {
    let cases = load_cases(&cli.cases, None, fixture)?;
    let ledger = Ledger::load(&cli.golden_dir.join("verified.json"))?;
    std::fs::write(&cli.doc, render_doc(&cases, &ledger))
        .with_context(|| format!("writing {}", cli.doc.display()))?;
    let dir = cli.doc.parent().unwrap_or_else(|| Path::new("."));
    tia_verify::lad::guide::write(&cli.guide, &cases, &ledger, &cli.golden_dir, dir)?;
    Ok(cases.len())
}

fn run() -> Result<bool> {
    let cli = Cli::parse();
    let fixture = FixtureNames::load(&cli.fixture)?;
    if let Some(dir) = &cli.recompare {
        let cases = load_cases(&cli.cases, cli.filter.as_deref(), &fixture)?;
        return recompare(dir, &cases, &fixture);
    }
    if cli.doc_only {
        let n = write_docs(&cli, &fixture)?;
        eprintln!(
            "lad-loop: {n} case(s) valid; wrote {} and the SD guide ({})",
            cli.doc.display(),
            cli.guide.display()
        );
        return Ok(true);
    }
    let cases = load_cases(&cli.cases, cli.filter.as_deref(), &fixture)?;
    let run_id = cli
        .run_id
        .clone()
        .or_else(|| {
            cli.out
                .as_ref()
                .and_then(|o| o.file_name())
                .and_then(|n| n.to_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(default_run_id);
    let out = cli
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from("artifacts/lad").join(&run_id));
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let out = std::path::absolute(&out)?;
    let export_dir = out.join("exports");
    std::fs::create_dir_all(&export_dir)?;
    let worker_arg = cli.worker.clone().unwrap_or_default();
    let fake = worker_arg.eq_ignore_ascii_case("fake");
    let project = match (&cli.project, fake) {
        (Some(p), _) => p.clone(),
        (None, true) => FAKE_PROJECT.to_owned(),
        (None, false) => {
            bail!("--project is required with a real worker (use a copy of the fixture project)")
        }
    };
    let mut worker: Box<dyn LadWorker> = if fake {
        Box::new(FakeBackend::new(&export_dir).map_err(|e| anyhow::anyhow!("fake worker: {e}"))?)
    } else {
        Box::new(
            ProcessBackend::spawn(Path::new(&worker_arg), &export_dir)
                .map_err(|e| anyhow::anyhow!("starting worker {worker_arg}: {e}"))?,
        )
    };
    let cfg = LoopConfig {
        run_id,
        out_dir: out.clone(),
        project,
        plc: cli.plc.clone(),
        ui: cli.ui,
        golden_dir: cli.golden_dir.clone(),
        doc_path: cli.doc.clone(),
        accept_goldens: cli.accept_goldens,
        snapshot: !cli.no_snapshot,
    };
    let result = run_loop(worker.as_mut(), &cases, &fixture, &cfg);
    worker.shutdown();
    let s = result?;
    if !s.worker.fake {
        // All cases (a --filter run renders the pages from every case and the updated ledger).
        write_docs(&cli, &fixture)?;
    }
    let t = &s.totals;
    println!(
        "lad-loop {}: {} case(s) on {} {}{}: pass {} (discovered {}), fail {} (unexpected {}), golden changed {}, broken {}; summary {}",
        s.run_id,
        t.cases,
        s.worker.worker,
        s.worker.tia_version,
        if s.worker.fake {
            " [FAKE: plumbing only]"
        } else {
            ""
        },
        t.pass,
        t.discovered,
        t.fail,
        t.unexpected_fail,
        t.golden_changed,
        t.error,
        out.join("summary.json").display()
    );
    Ok(s.ok())
}
