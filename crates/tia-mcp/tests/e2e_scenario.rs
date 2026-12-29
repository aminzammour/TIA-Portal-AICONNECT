//! `tia-mcp e2e <scenario>` (behind scripts/mcp-e2e.ps1) runs tests/scenarios/*.yaml; AC-005
//! "generic stdio exercised by mcp-e2e".

mod common;

use std::path::Path;

fn run_scenario(path: &Path) -> (bool, String) {
    let out = tia_mcp::spawn::command(common::tia_mcp_exe())
        .arg("e2e")
        .arg(path)
        .env("TIA_MCP_FAKE_WORKER", common::fake_worker())
        .output()
        .expect("run tia-mcp e2e");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
fn smoke_scenario_passes() {
    let scenarios = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/scenarios");
    let mut ran = 0;
    for entry in std::fs::read_dir(&scenarios).expect("tests/scenarios") {
        let p = entry.unwrap().path();
        if p.extension().is_some_and(|e| e == "yaml") {
            let (ok, text) = run_scenario(&p);
            assert!(ok, "{} failed:\n{text}", p.display());
            assert!(text.contains("steps passed"), "{text}");
            ran += 1;
        }
    }
    assert!(ran >= 1, "no scenarios found");
}

#[test]
fn failing_expectation_fails_the_run() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("bad.yaml");
    std::fs::write(
        &p,
        r#"# expects the wrong error code
{ "name": "bad", "steps": [
  { "name": "readonly create", "tool": "tia_tags",
    "args": { "action": "create_tag", "table": "PLC_1/PLC tags/T", "name": "X", "datatype": "Bool" },
    "expect": { "ok": false, "error_code": "NOT_FOUND" } } ] }
"#,
    )
    .unwrap();
    let (ok, text) = run_scenario(&p);
    assert!(!ok, "a wrong expectation must fail:\n{text}");
    assert!(text.contains("FAIL bad: readonly create"), "{text}");
}

#[test]
fn only_flags_project_and_allowed_root() {
    let tmp = tempfile::tempdir().unwrap();
    let proj_dir = tmp.path().join("copy");
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::write(proj_dir.join("Sample.ap21"), b"").unwrap();
    let p = tmp.path().join("flags.yaml");
    std::fs::write(
        &p,
        r#"# ${project} comes from --project; real_only steps are skipped with the fake
{ "name": "flags", "steps": [
  { "name": "launch", "tool": "tia_session", "args": { "action": "launch", "ui": false } },
  { "name": "open", "tool": "tia_session", "args": { "action": "open_project", "path": "${project}" },
    "expect": { "ok": true, "data": { "project": { "name": "Sample" } } } },
  { "name": "real only", "real_only": true, "tool": "tia_blocks", "args": { "action": "no_such_action" } },
  { "name": "fake only", "fake_only": true, "tool": "tia_server", "args": { "action": "info" } } ] }
"#,
    )
    .unwrap();
    let out = tia_mcp::spawn::command(common::tia_mcp_exe())
        .arg("e2e")
        .arg(&p)
        .arg("--project")
        .arg(proj_dir.join("Sample.ap21"))
        .arg("--allowed-root")
        .arg(&proj_dir)
        .arg("--mode")
        .arg("readonly")
        .env("TIA_MCP_FAKE_WORKER", common::fake_worker())
        .output()
        .expect("run tia-mcp e2e");
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("skip flags: real only (real worker only)"),
        "{text}"
    );
    assert!(text.contains("ok   flags: fake only"), "{text}");
    assert!(text.contains("flags: 3 steps passed, 1 skipped"), "{text}");

    // Without --allowed-root the copied project is outside every allowed root: the path guard refuses it.
    let out = tia_mcp::spawn::command(common::tia_mcp_exe())
        .arg("e2e")
        .arg(&p)
        .arg("--project")
        .arg(proj_dir.join("Sample.ap21"))
        .env("TIA_MCP_FAKE_WORKER", common::fake_worker())
        .output()
        .expect("run tia-mcp e2e");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("FAIL flags: open"), "{text}");
}

#[test]
fn sessions_are_separate_servers() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("sessions.yaml");
    std::fs::write(
        &p,
        r#"# main launches; session b is another server (own fake worker) and stays disconnected
{ "name": "sessions", "steps": [
  { "name": "main launch", "tool": "tia_session", "args": { "action": "launch", "ui": false },
    "save": { "pid": "/data/tia_pid" } },
  { "name": "b is not connected", "session": "b", "tool": "tia_session", "args": { "action": "status" },
    "expect": { "ok": true, "data": { "connected": false } } },
  { "name": "stop b", "session": "b", "shutdown": true },
  { "name": "main keeps its pid (typed substitution)", "tool": "tia_session", "args": { "action": "status" },
    "expect": { "ok": true, "data": { "connected": true, "tia_pid": "${pid}" } } },
  { "name": "stopping b twice fails", "session": "b", "shutdown": true } ] }
"#,
    )
    .unwrap();
    let (ok, text) = run_scenario(&p);
    assert!(!ok, "{text}");
    assert!(text.contains("ok   sessions: b is not connected"), "{text}");
    assert!(text.contains("ok   sessions: main keeps its pid"), "{text}");
    assert!(
        text.contains("FAIL sessions: stopping b twice fails: session `b` is not running"),
        "{text}"
    );
    assert!(text.contains("1 of 5 steps failed"), "{text}");
}
