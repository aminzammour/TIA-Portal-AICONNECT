//! ir-loop — structured IR edit loop on real TIA (AC-041 T3) and FBD instructions (AC-043).
//!
//! ```text
//! cargo run -p tia-verify --bin ir-loop -- --worker <Worker.V21.exe> [--suite ir|fbd] [--views]
//! cargo run -p tia-verify --bin ir-loop -- --suite fbd --recompare tests/golden/fbd   # offline
//! cargo run -p tia-verify --bin ir-loop -- --suite ir --doc-only
//! ```
//!
//! Without `--project`, a real run copies the fixture folder (`.tia-fixtures/V21`) to
//! `tmp/irloop-<run_id>` and opens `Sample/Sample.ap21` there (the fixture is never touched).
//! Exit: 0 all expected cases passed and no golden changed; 1 otherwise; 2 usage/infrastructure.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use tia_verify::ir::case::ALL_OP_KINDS;
use tia_verify::ir::doc::render_doc;
use tia_verify::ir::runner::Recompared;
use tia_verify::ir::{IrCase, IrLoopConfig, recompare, run_ir_loop};
use tia_verify::lad::{FakeBackend, LadWorker, Ledger, ProcessBackend};

const FAKE_PROJECT: &str = r"C:\fixtures\Sample.ap21";

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Suite {
    /// Edit-op cases: tests/ir/cases, goldens tests/golden/ir, page docs/ir-ops.md, blocks T_IR_*.
    Ir,
    /// FBD instructions: tests/fbd/cases, goldens tests/golden/fbd, page docs/fbd-instructions.md, blocks T_FBD_*.
    Fbd,
}

impl Suite {
    fn defaults(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Suite::Ir => ("tests/ir/cases", "tests/golden/ir", "docs/ir-ops.md", "T_IR_"),
            Suite::Fbd => (
                "tests/fbd/cases",
                "tests/golden/fbd",
                "docs/fbd-instructions.md",
                "T_FBD_",
            ),
        }
    }
}

#[derive(Parser)]
#[command(
    name = "ir-loop",
    about = "IR edit loop: golden -> EditOps -> validate -> import_xml -> compile -> re-export -> compare"
)]
struct Cli {
    /// Worker executable (e.g. %LOCALAPPDATA%\tia-mcp\workers\V21\Worker.V21.exe) or `fake`.
    #[arg(long, required_unless_present_any = ["doc_only", "recompare"])]
    worker: Option<String>,
    #[arg(long, value_enum, default_value = "ir")]
    suite: Suite,
    /// Project to open; default: a fresh copy of --fixture-dir under tmp/irloop-<run_id>.
    #[arg(long)]
    project: Option<String>,
    #[arg(long, default_value = ".tia-fixtures/V21")]
    fixture_dir: PathBuf,
    #[arg(long)]
    cases: Option<PathBuf>,
    #[arg(long, default_value = "tests/golden")]
    golden_root: PathBuf,
    #[arg(long)]
    golden_dir: Option<PathBuf>,
    #[arg(long)]
    doc: Option<PathBuf>,
    /// Block name prefix.
    #[arg(long)]
    prefix: Option<String>,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long)]
    run_id: Option<String>,
    #[arg(long)]
    filter: Option<String>,
    #[arg(long)]
    plc: Option<String>,
    #[arg(long)]
    ui: bool,
    #[arg(long)]
    accept_goldens: bool,
    /// Also export DB_Global, DB_Motor1 and UDT_Motor as SimaticML (tests/golden/views).
    #[arg(long)]
    views: bool,
    /// Only check the cases and regenerate the page from the ledger.
    #[arg(long)]
    doc_only: bool,
    /// Offline: compare against `<dir>/<case>/export.xml` (run folder) or `<dir>/<case>.xml` (goldens).
    #[arg(long, value_name = "RUN_DIR")]
    recompare: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("ir-loop: error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn default_run_id() -> String {
    let t = tia_verify::now_rfc3339();
    let digits: String = t.chars().filter(char::is_ascii_digit).collect();
    format!("{}-{}-ir", &digits[..8], &digits[8..14])
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    for e in std::fs::read_dir(from).with_context(|| format!("reading {}", from.display()))? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), &target).with_context(|| format!("copying {}", e.path().display()))?;
        }
    }
    Ok(())
}

fn run() -> Result<bool> {
    let cli = Cli::parse();
    let (d_cases, d_golden, d_doc, d_prefix) = cli.suite.defaults();
    let cases_dir = cli.cases.clone().unwrap_or_else(|| d_cases.into());
    let golden_dir = cli.golden_dir.clone().unwrap_or_else(|| d_golden.into());
    let doc = cli.doc.clone().unwrap_or_else(|| d_doc.into());
    let prefix = cli.prefix.clone().unwrap_or_else(|| d_prefix.into());
    let mut cases = IrCase::load_dir(&cases_dir)?;
    if let Some(f) = &cli.filter {
        cases.retain(|c| c.id.contains(f.as_str()));
    }
    if cases.is_empty() {
        bail!("no cases selected in {}", cases_dir.display());
    }
    if cli.suite == Suite::Ir && cli.filter.is_none() {
        let missing: Vec<&str> = ALL_OP_KINDS
            .iter()
            .filter(|k| !cases.iter().any(|c| c.op_kinds().iter().any(|o| o == *k)))
            .copied()
            .collect();
        if !missing.is_empty() {
            bail!("op kinds without a case: {}", missing.join(", "));
        }
    }
    if let Some(dir) = &cli.recompare {
        let mut ok = true;
        for (id, r) in recompare(dir, &cases, &cli.golden_root, &prefix) {
            match r {
                Recompared::Equal { rules_needed } => {
                    println!("{id:<34} equal  rules: {}", rules_needed.join(", "));
                }
                Recompared::Refused(m) => println!("{id:<34} refused as expected: {m}"),
                Recompared::Missing => println!("{id:<34} no re-export"),
                Recompared::Differs(d) => {
                    ok = false;
                    println!("{id:<34} DIFF");
                    for x in d {
                        println!("    {x}");
                    }
                }
                Recompared::Broken(m) => {
                    ok = false;
                    println!("{id:<34} BROKEN {m}");
                }
            }
        }
        return Ok(ok);
    }
    if cli.doc_only {
        let ledger = Ledger::load(&golden_dir.join("verified.json"))?;
        std::fs::write(&doc, render_doc(&doc, &cases, &ledger, &golden_dir))
            .with_context(|| format!("writing {}", doc.display()))?;
        eprintln!("ir-loop: {} case(s) valid; wrote {}", cases.len(), doc.display());
        return Ok(true);
    }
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
        .unwrap_or_else(|| PathBuf::from("artifacts/ir").join(&run_id));
    std::fs::create_dir_all(&out)?;
    let out = std::path::absolute(&out)?;
    let export_dir = out.join("exports");
    std::fs::create_dir_all(&export_dir)?;
    let worker_arg = cli.worker.clone().unwrap_or_default();
    let fake = worker_arg.eq_ignore_ascii_case("fake");
    let project = match (&cli.project, fake) {
        (Some(p), _) => p.clone(),
        (None, true) => FAKE_PROJECT.to_owned(),
        (None, false) => {
            let copy = std::path::absolute(PathBuf::from("tmp").join(format!("irloop-{run_id}")))?;
            if copy.exists() {
                bail!("{} exists already; pick another --run-id", copy.display());
            }
            copy_dir(&cli.fixture_dir, &copy)?;
            let p = copy.join("Sample").join("Sample.ap21");
            if !p.is_file() {
                bail!("no Sample/Sample.ap21 in the fixture copy {}", copy.display());
            }
            eprintln!("ir-loop: fixture copied to {}", copy.display());
            p.to_string_lossy().into_owned()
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
    let cfg = IrLoopConfig {
        run_id,
        out_dir: out.clone(),
        project,
        plc: cli.plc.clone(),
        ui: cli.ui,
        golden_root: cli.golden_root.clone(),
        golden_dir,
        doc_path: Some(doc),
        block_prefix: prefix,
        accept_goldens: cli.accept_goldens,
        views: cli.views,
    };
    let result = run_ir_loop(worker.as_mut(), &cases, &cfg);
    worker.shutdown();
    let s = result?;
    let t = &s.totals;
    println!(
        "ir-loop {}: {} case(s) on {} {}{}: pass {} (discovered {}), fail {} (unexpected {}), golden changed {}, broken {}; views {}; summary {}",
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
        s.views.len(),
        out.join("summary.json").display()
    );
    Ok(s.ok())
}
