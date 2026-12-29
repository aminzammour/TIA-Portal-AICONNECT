//! End-to-end test of the CLI: new → add-check → finalize, exit codes follow the rules.

use std::path::Path;
use std::process::Command;

fn bin() -> Command {
    tia_supervisor::spawn::command(env!("CARGO_BIN_EXE_tia-verify"))
}

fn run(dir: &Path, args: &[&str]) -> i32 {
    let out = bin().current_dir(dir).args(args).output().unwrap();
    out.status.code().unwrap()
}

fn write_status(dir: &Path) {
    std::fs::write(
        dir.join("STATUS.json"),
        r#"{"schema":1,"acceptance":{"AC-090":{"milestone":"M0","status":"in_progress"}}}"#,
    )
    .unwrap();
}

#[test]
fn finalize_exit_code_follows_rules() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    write_status(d);
    assert_eq!(run(d, &["new", "--run-id", "r1", "--out", "rep.json"]), 0);
    assert_eq!(
        run(
            d,
            &[
                "add-check",
                "--report",
                "rep.json",
                "--tier",
                "T0",
                "--id",
                "fmt",
                "--status",
                "pass",
                "--required"
            ]
        ),
        0
    );
    assert_eq!(
        run(
            d,
            &[
                "add-check",
                "--report",
                "rep.json",
                "--tier",
                "T0",
                "--id",
                "dotnet-build",
                "--status",
                "skipped",
                "--reason",
                "no workers yet",
            ]
        ),
        0
    );
    assert_eq!(
        run(
            d,
            &["finalize", "--report", "rep.json", "--status-json", "STATUS.json"]
        ),
        0
    );

    let rep: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(d.join("rep.json")).unwrap()).unwrap();
    assert_eq!(rep["overall"], "pass");
    assert_eq!(rep["acceptance"]["AC-090"]["status"], "in_progress");
    assert_eq!(rep["tiers"]["T3"]["status"], "skipped");
    assert!(rep["finished_at"].is_string());

    // A required skipped check turns the run into a failure.
    assert_eq!(
        run(
            d,
            &[
                "add-check",
                "--report",
                "rep.json",
                "--tier",
                "T3",
                "--id",
                "t3-integration",
                "--status",
                "skipped",
                "--required",
                "--reason",
                "not implemented",
            ]
        ),
        0
    );
    assert_eq!(
        run(
            d,
            &["finalize", "--report", "rep.json", "--status-json", "STATUS.json"]
        ),
        1
    );
}

#[test]
fn bad_input_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(run(dir.path(), &["finalize", "--report", "missing.json"]), 2);
    let out = bin().args(["add-check", "--status", "ok"]).output().unwrap();
    assert_ne!(out.status.code().unwrap(), 0);
}

#[test]
fn schema_subcommand_prints_schema() {
    let out = bin().arg("schema").output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap(), tia_verify::schema_text());
}
