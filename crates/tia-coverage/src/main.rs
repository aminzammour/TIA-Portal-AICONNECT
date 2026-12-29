//! `tia-coverage` CLI — see `docs/coverage.md`.
//!
//! Exit codes: 0 ok, 1 `check` failed, 2 usage / IO / parse error.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand, ValueEnum};

use tia_coverage::check::{CheckOptions, check_file, check_tested, load_tests_index};
use tia_coverage::domains::DomainRules;
use tia_coverage::generic_tests::GenericTests;
use tia_coverage::inventory::RawInventory;
use tia_coverage::ledger::{Ledger, ledger_files};
use tia_coverage::method_classes::MethodClasses;
use tia_coverage::report::{self, LedgerStats};
use tia_coverage::rules::ClassRules;
use tia_coverage::seed::{SeedContext, seed};
use tia_coverage::{diff, report::splice_md};

#[derive(Parser)]
#[command(
    name = "tia-coverage",
    about = "Openness API coverage ledger: seed, check, report, diff"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
    Md,
}

#[derive(Subcommand)]
enum Cmd {
    /// Merge a raw Worker.Inspect inventory into a ledger.
    Seed {
        #[arg(long)]
        inventory: PathBuf,
        /// Ledger to update (default: <coverage-dir>/<tia_version>.json).
        #[arg(long)]
        ledger: Option<PathBuf>,
        /// Directory holding domains.toml and rules.toml.
        #[arg(long, default_value = "coverage")]
        coverage_dir: PathBuf,
        #[arg(long, default_value = "policy/method-classes.toml")]
        method_classes: PathBuf,
        /// Print the outcome without writing the ledger.
        #[arg(long)]
        dry_run: bool,
    },
    /// Fail (exit 1) on unclassified or malformed entries; print per-domain coverage.
    Check {
        #[arg(long, default_value = "coverage")]
        ledger_dir: PathBuf,
        /// JSON array of known test ids; without it test existence is not checked.
        #[arg(long)]
        tests_index: Option<PathBuf>,
        /// Generic-layer tests (AC-082); when the file exists every non-excluded entry of its
        /// `in_scope` domains must have a test.
        #[arg(long, default_value = "coverage/generic-tests.toml")]
        generic_tests: PathBuf,
        #[arg(long, default_value = "policy/method-classes.toml")]
        method_classes: PathBuf,
        /// Maximum issues printed per ledger.
        #[arg(long, default_value_t = 50)]
        max_issues: usize,
    },
    /// Per-domain coverage table.
    Report {
        #[arg(long, default_value = "coverage")]
        ledger_dir: PathBuf,
        /// Generic-layer tests for the `tested` column (ignored when missing).
        #[arg(long, default_value = "coverage/generic-tests.toml")]
        generic_tests: PathBuf,
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
        /// Write to this file instead of stdout. For `md`, if the file contains the report
        /// markers only the section between them is replaced.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Members added / removed / changed between two ledgers.
    Diff {
        a: PathBuf,
        b: PathBuf,
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn load_method_classes(path: &Path) -> anyhow::Result<Option<MethodClasses>> {
    if path.is_file() {
        Ok(Some(MethodClasses::load(path)?))
    } else {
        eprintln!("warning: {} not found; method classes not used", path.display());
        Ok(None)
    }
}

fn load_generic_tests(path: &Path) -> anyhow::Result<Option<GenericTests>> {
    if path.is_file() {
        Ok(Some(GenericTests::load(path)?))
    } else {
        eprintln!(
            "warning: {} not found; generic-layer tests not used",
            path.display()
        );
        Ok(None)
    }
}

fn load_stats(dir: &Path, generic: Option<&GenericTests>) -> anyhow::Result<Vec<LedgerStats>> {
    ledger_files(dir)?
        .iter()
        .map(|p| Ok(LedgerStats::compute_with(&Ledger::load(p)?, generic)))
        .collect()
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    match cli.cmd {
        Cmd::Seed {
            inventory,
            ledger,
            coverage_dir,
            method_classes,
            dry_run,
        } => {
            let inv = RawInventory::load(&inventory)?;
            let domains = DomainRules::load(&coverage_dir.join("domains.toml"))?;
            let rules = ClassRules::load(&coverage_dir.join("rules.toml"))?;
            let methods = load_method_classes(&method_classes)?.unwrap_or_default();
            let ledger_path =
                ledger.unwrap_or_else(|| coverage_dir.join(format!("{}.json", inv.tia_version)));
            let existing = if ledger_path.is_file() {
                Some(Ledger::load(&ledger_path)?)
            } else {
                None
            };
            let ctx = SeedContext {
                domains: &domains,
                rules: &rules,
                methods: &methods,
            };
            let (new, out) = seed(existing, &inv, &ctx)?;
            println!(
                "seed {}: {} entries; {} added, {} removed, {} reclassified, {} updated, {} manual kept",
                ledger_path.display(),
                new.entries.len(),
                out.added.len(),
                out.removed.len(),
                out.reclassified.len(),
                out.updated.len(),
                out.kept_manual
            );
            for id in &out.removed {
                println!("removed: {id}");
            }
            for (id, from, to) in &out.reclassified {
                println!("reclassified: {id} {} -> {}", from.as_str(), to.as_str());
            }
            let todo = new
                .entries
                .values()
                .filter(|e| e.class == tia_coverage::ledger::CoverageClass::Todo)
                .count();
            println!("todo: {todo}");
            if !dry_run {
                new.save(&ledger_path)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Check {
            ledger_dir,
            tests_index,
            method_classes,
            generic_tests,
            max_issues,
        } => {
            let generic = load_generic_tests(&generic_tests)?;
            let files = ledger_files(&ledger_dir)?;
            if files.is_empty() {
                println!(
                    "tia-coverage check: no ledgers yet (seed with Worker.Inspect) in {}",
                    ledger_dir.display()
                );
                return Ok(ExitCode::SUCCESS);
            }
            let tests_index = match &tests_index {
                Some(p) => Some(load_tests_index(p).with_context(|| format!("tests index {}", p.display()))?),
                None => {
                    eprintln!("warning: no --tests-index given; test id existence not checked");
                    None
                }
            };
            let opts = CheckOptions {
                tests_index,
                method_classes: load_method_classes(&method_classes)?,
            };
            let mut failed = false;
            let mut stats = Vec::new();
            for f in &files {
                let mut r = check_file(f, &opts);
                if let Some(g) = &generic
                    && let Ok(l) = Ledger::load(f)
                {
                    r.issues.extend(check_tested(&l, g, opts.tests_index.as_ref()));
                    r.stats = Some(LedgerStats::compute_with(&l, Some(g)));
                }
                if !r.passed() {
                    failed = true;
                    println!("FAIL {}: {} issue(s)", f.display(), r.issues.len());
                    for i in r.issues.iter().take(max_issues) {
                        println!("  {i}");
                    }
                    if r.issues.len() > max_issues {
                        println!("  ... and {} more", r.issues.len() - max_issues);
                    }
                } else {
                    println!("ok   {}", f.display());
                }
                stats.extend(r.stats);
            }
            print!("{}", report::render_text(&stats));
            if failed {
                println!("tia-coverage check: FAILED");
                Ok(ExitCode::from(1))
            } else {
                println!("tia-coverage check: passed ({} ledger(s))", files.len());
                Ok(ExitCode::SUCCESS)
            }
        }
        Cmd::Report {
            ledger_dir,
            format,
            generic_tests,
            out,
        } => {
            let generic = load_generic_tests(&generic_tests)?;
            let stats = load_stats(&ledger_dir, generic.as_ref())?;
            let text = match format {
                Format::Text => report::render_text(&stats),
                Format::Json => report::render_json(&stats),
                Format::Md => report::render_md(&stats),
            };
            match out {
                None => print!("{text}"),
                Some(path) => {
                    let existing = std::fs::read_to_string(&path).ok();
                    let content = match (format, existing.as_deref().and_then(|d| splice_md(d, &text))) {
                        (Format::Md, Some(spliced)) => spliced,
                        _ => text,
                    };
                    std::fs::write(&path, content).with_context(|| format!("write {}", path.display()))?;
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Diff { a, b, format } => {
            let la = Ledger::load(&a)?;
            let lb = Ledger::load(&b)?;
            let d = diff::diff(&la, &lb);
            match format {
                Format::Json => println!("{}", serde_json::to_string_pretty(&d)?),
                Format::Text => print!("{}", diff::render_text(&d)),
                Format::Md => bail!("diff supports --format text|json"),
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}
