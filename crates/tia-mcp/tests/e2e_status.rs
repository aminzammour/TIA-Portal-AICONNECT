//! T2 (ADR-0024): the local status channel and the log file read by tia-mcp-control. A real
//! `tia-mcp --fake` publishes `<data dir>/status/<pid>.json`, keeps it current while the session
//! changes, flags the situations that need the user, writes its log file, and removes the status file
//! when it stops.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;
use tia_mcp::status::{self, AttentionKind, Liveness, ServerStatus};

/// Wait until the status file of `pid` satisfies `pred` (the server publishes every second).
fn wait_status(data: &Path, pid: u32, what: &str, pred: impl Fn(&ServerStatus) -> bool) -> ServerStatus {
    let dir = status::status_dir(data);
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last = None;
    loop {
        let entries = status::read_all(&dir, status::now_ms());
        if let Some(e) = entries.into_iter().find(|e| e.pid == pid) {
            assert_eq!(e.liveness, Liveness::Live);
            if let Ok(s) = e.status {
                if pred(&s) {
                    return s;
                }
                last = Some(s);
            }
        }
        assert!(
            Instant::now() < deadline,
            "status of {pid} never showed {what}; last: {last:#?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn server_publishes_its_status_and_removes_it_on_exit() {
    let mut s = common::start(&["--edit-strategy=direct"]);
    let pid = s.client.pid();
    let data = s.data.clone();
    // Before any TIA action: mode, strategy, client, no worker yet, log file.
    let st = wait_status(&data, pid, "the client", |st| st.client.is_some());
    assert_eq!(st.schema, status::SCHEMA);
    assert_eq!(st.pid, pid);
    assert_eq!(st.mode, "readonly");
    assert_eq!(st.edit_strategy, "direct");
    assert_eq!(st.client.as_ref().unwrap().name, "tia-mcp-e2e");
    assert_eq!(st.worker.state, "none");
    assert!(st.tia.is_none() && st.project.is_none());
    let log = PathBuf::from(st.log_file.clone().expect("log file on by default"));
    assert!(log.starts_with(data.join("logs")), "{}", log.display());

    // Launch with UI and open a project: TIA pid, UI, project, no unsaved changes.
    s.ok("tia_session", json!({"action":"launch","ui":true}));
    let p = s.fixtures.join("Sample.ap21");
    s.ok(
        "tia_session",
        json!({"action":"open_project","path":p.display().to_string()}),
    );
    let st = wait_status(&data, pid, "the open project", |st| st.project.is_some());
    let tia = st.tia.as_ref().unwrap();
    assert_eq!(tia.connection, "launched");
    assert!(tia.pid.is_some());
    assert_eq!(tia.ui, Some(true));
    assert!(st.project.as_ref().unwrap().path.ends_with("Sample.ap21"));
    assert!(!st.project.as_ref().unwrap().unsaved_changes);
    assert_eq!(st.worker.state, "ready");
    assert!(st.calls.total >= 2);

    // A refused write is the last error (readonly).
    s.err(
        "tia_tags",
        json!({"action":"create_tag","table":common::TABLE,"name":"x","datatype":"Bool"}),
        "PERMISSION_MODE",
    );
    let st = wait_status(&data, pid, "the last error", |st| st.last_error.is_some());
    let e = st.last_error.unwrap();
    assert_eq!(
        (e.tool.as_str(), e.action.as_str(), e.code.as_str()),
        ("tia_tags", "create_tag", "PERMISSION_MODE")
    );
    // No argument value is ever published.
    let text = std::fs::read_to_string(status::status_file(&status::status_dir(&data), pid)).unwrap();
    assert!(!text.contains("\"datatype\""), "{text}");

    // The log file has the start and the client, nothing of the arguments.
    let log_text = std::fs::read_to_string(&log).unwrap();
    assert!(log_text.contains("tia-mcp starting"), "{log_text}");
    assert!(log_text.contains("MCP client connected"), "{log_text}");

    // Clean exit: the status file is gone.
    s.client.shutdown();
    let f = status::status_file(&status::status_dir(&data), pid);
    let deadline = Instant::now() + Duration::from_secs(10);
    while f.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!f.exists(), "status file left behind: {}", f.display());
}

#[test]
fn approval_prompt_is_flagged_for_the_user() {
    let mut s = common::start(&["--fake-arg", "--awaiting-approval"]);
    let pid = s.client.pid();
    s.err(
        "tia_session",
        json!({"action":"launch"}),
        "AWAITING_USER_APPROVAL",
    );
    let st = wait_status(&s.data, pid, "the approval", |st| !st.attention.is_empty());
    assert_eq!(st.attention[0].kind, AttentionKind::OpennessApproval);
    assert_eq!(st.attention[0].action, "launch");
}

#[test]
fn no_log_file_switch() {
    let s = common::start(&["--no-log-file"]);
    let pid = s.client.pid();
    let st = wait_status(&s.data, pid, "the client", |st| st.client.is_some());
    assert!(st.log_file.is_none());
    assert!(!s.data.join("logs").exists());
}

/// A client that sends `initialize` a while after starting the server (Claude Code does): the status
/// still names it. rmcp 3.12 returns from `serve` before `initialize`, so the name is taken there.
#[test]
fn a_client_that_initializes_late_is_still_named() {
    use std::io::Write;
    use std::process::Stdio;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let mut server = tia_mcp::spawn::command(common::tia_mcp_exe())
        .args(["--fake", "--data-dir"])
        .arg(&data)
        .env("TIA_MCP_FAKE_WORKER", common::fake_worker())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = server.id();
    // Published before any client spoke: no name yet.
    let st = wait_status(&data, pid, "a status", |_| true);
    assert!(st.client.is_none(), "{:?}", st.client);
    std::thread::sleep(Duration::from_millis(1500));
    let mut stdin = server.stdin.take().unwrap();
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18",
        "capabilities":{},"clientInfo":{"name":"late-client","version":"9"}}});
    writeln!(stdin, "{init}").unwrap();
    stdin.flush().unwrap();
    let st = wait_status(&data, pid, "the late client", |st| st.client.is_some());
    let c = st.client.unwrap();
    assert_eq!(
        (c.name.as_str(), c.version.as_deref()),
        ("late-client", Some("9"))
    );
    drop(stdin);
    let _ = server.wait();
}

/// A client that skips `initialize` (MCP 2026-07-28, as Claude Code does) names itself in the
/// `_meta` of each request: the status shows that name, not "unknown agent".
#[test]
fn a_client_without_initialize_is_named_from_the_request_meta() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let mut server = tia_mcp::spawn::command(common::tia_mcp_exe())
        .args(["--fake", "--data-dir"])
        .arg(&data)
        .env("TIA_MCP_FAKE_WORKER", common::fake_worker())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = server.id();
    let mut stdin = server.stdin.take().unwrap();
    let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{
        "io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":{},
        "io.modelcontextprotocol/clientInfo":{"name":"stateless-client","version":"3"}}}});
    writeln!(stdin, "{req}").unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let answer: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert!(answer["result"]["tools"].is_array(), "{answer}");
    let st = wait_status(&data, pid, "the client", |st| st.client.is_some());
    let c = st.client.unwrap();
    assert_eq!(
        (c.name.as_str(), c.version.as_deref()),
        ("stateless-client", Some("3"))
    );
    drop(stdin);
    let _ = server.wait();
}
