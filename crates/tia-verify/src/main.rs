//! tia-verify CLI — builds `artifacts/verify-report.json` step by step.
//!
//! Exit codes: `finalize` exits 0 iff overall is pass, 1 if overall is fail,
//! 2 on usage or I/O errors.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use tia_verify::{Check, Overall, Status, TierId, VerifyReport};

#[derive(Parser)]
#[command(name = "tia-verify", about = "tia-mcp verify-report tool (SPEC §7.6)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create an empty report.
    New {
        #[arg(long)]
        run_id: String,
        #[arg(long)]
        out: PathBuf,
        /// doctor.json to read installed TIA versions from (ignored if missing).
        #[arg(long, default_value = "artifacts/doctor.json")]
        doctor: PathBuf,
    },
    /// Add (or replace) a check in a tier.
    AddCheck {
        #[arg(long)]
        report: PathBuf,
        #[arg(long)]
        tier: TierId,
        #[arg(long)]
        id: String,
        #[arg(long)]
        status: Status,
        #[arg(long)]
        required: bool,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long, default_value_t = 0)]
        duration_ms: u64,
        #[arg(long = "log")]
        log: Option<String>,
        /// TIA version the check ran against.
        #[arg(long = "tia-version")]
        tia_version: Option<String>,
        /// Failing test id (repeatable).
        #[arg(long = "failing-test")]
        failing_tests: Vec<String>,
    },
    /// Compute tier and overall status, copy AC statuses, validate, print summary.
    Finalize {
        #[arg(long)]
        report: PathBuf,
        #[arg(long, default_value = "STATUS.json")]
        status_json: PathBuf,
    },
    /// Print the JSON Schema of the report.
    Schema,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tia-verify: error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    match Cli::parse().cmd {
        Cmd::New { run_id, out, doctor } => {
            let host = std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "unknown".into());
            let mut r = VerifyReport::new(run_id, host);
            r.git_sha = git(&["rev-parse", "HEAD"]).map(|s| s.trim().to_string());
            r.git_dirty = git(&["status", "--porcelain"]).map(|s| !s.trim().is_empty());
            r.versions_installed = read_doctor_versions(&doctor);
            save(&out, &r)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::AddCheck {
            report,
            tier,
            id,
            status,
            required,
            reason,
            duration_ms,
            log,
            tia_version,
            failing_tests,
        } => {
            let mut r = load(&report)?;
            r.add_check(
                tier,
                Check {
                    id,
                    required,
                    status,
                    reason,
                    duration_ms,
                    version: tia_version,
                    log_path: log,
                    failing_tests: if failing_tests.is_empty() {
                        None
                    } else {
                        Some(failing_tests)
                    },
                },
            );
            save(&report, &r)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Finalize { report, status_json } => {
            let mut r = load(&report)?;
            let text = std::fs::read_to_string(&status_json)
                .with_context(|| format!("reading {}", status_json.display()))?;
            let status: serde_json::Value =
                serde_json::from_str(&text).with_context(|| format!("parsing {}", status_json.display()))?;
            r.copy_acceptance(&status)
                .context("copying AC statuses from STATUS.json")?;
            r.finalize();
            tia_verify::validate(&serde_json::to_value(&r)?)?;
            save(&report, &r)?;
            print!("{}", r.summary());
            Ok(if r.overall == Overall::Pass {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Cmd::Schema => {
            print!("{}", tia_verify::schema_text());
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn git(args: &[&str]) -> Option<String> {
    let out = tia_supervisor::spawn::command("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn read_doctor_versions(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    // doctor.json is written by Windows PowerShell and may carry a BOM.
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}')) else {
        return Vec::new();
    };
    let mut out: Vec<String> = v
        .get("installations")
        .and_then(|i| i.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|i| i.get("version")?.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out.dedup();
    out
}

fn load(path: &Path) -> Result<VerifyReport> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .with_context(|| format!("parsing {}", path.display()))
}

fn save(path: &Path, r: &VerifyReport) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut text = serde_json::to_string_pretty(r)?;
    text.push('\n');
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}
