//! T2 (ADR-0027): a server always ends, and ends cleanly, with its worker: when the MCP client closes
//! stdin, when the control app asks it to stop (`<pid>.stop`), and when its parent process (the client)
//! dies while stdin stays open. A TIA Portal it launched WITH user interface is always left open (amendment
//! 2026-12-10: with or without unsaved changes, with or without a project); a headless one is closed (its
//! unsaved changes are reported lost). An older worker without `shutdown_keep_ui` keeps the previous behaviour.
//! Real `tia-mcp --fake` processes.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tia_mcp::lifetime::{self, StopReason, StopReport};
use tia_mcp::scenario::running_process;
use tia_mcp::status::{self, ServerStatus};

/// Bound for "the server and its worker are gone" after the trigger.
const EXIT_WITHIN: Duration = Duration::from_secs(20);

fn wait_status(data: &Path, pid: u32, what: &str, pred: impl Fn(&ServerStatus) -> bool) -> ServerStatus {
    let dir = status::status_dir(data);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(Ok(s)) = status::read_all(&dir, status::now_ms())
            .into_iter()
            .find(|e| e.pid == pid)
            .map(|e| e.status)
            && pred(&s)
        {
            return s;
        }
        assert!(Instant::now() < deadline, "status of {pid} never showed {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_gone(pid: u32, what: &str, within: Duration) {
    let deadline = Instant::now() + within;
    while running_process(pid).unwrap().is_some() {
        assert!(
            Instant::now() < deadline,
            "{what} (pid {pid}) still runs after {within:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn wait_report(data: &Path, pid: u32) -> StopReport {
    let dir = status::status_dir(data);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(r) = lifetime::read_report(&dir, pid) {
            return r;
        }
        assert!(Instant::now() < deadline, "no stop report of {pid}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Launch (with UI), open the sample, optionally change it; returns the worker pid.
fn session(s: &mut common::Server, change: bool) -> u32 {
    session_with(s, change, json!({"action":"launch","ui":true}))
}

fn session_with(s: &mut common::Server, change: bool, launch: Value) -> u32 {
    s.ok("tia_session", launch);
    let p = s.sample_path();
    s.ok("tia_session", json!({"action":"open_project","path":p}));
    if change {
        s.ok(
            "tia_tags",
            json!({"action":"create_tag","table":common::TABLE,"name":"NewTag","datatype":"Bool","address":"%M90.0"}),
        );
    }
    let pid = s.client.pid();
    let st = wait_status(&s.data, pid, "the worker pid and the project", |st| {
        st.worker.pid.is_some() && st.project.as_ref().is_some_and(|p| p.unsaved_changes == change)
    });
    st.worker.pid.unwrap()
}

#[test]
fn stdin_eof_stops_server_and_worker_and_keeps_unsaved_tia_open() {
    let mut s = common::start(&["--mode", "edit", "--edit-strategy=direct"]);
    let pid = s.client.pid();
    let worker = session(&mut s, true);
    assert!(running_process(worker).unwrap().is_some());

    let t = Instant::now();
    s.client.shutdown_timeout = EXIT_WITHIN;
    let code = s.client.shutdown();
    assert_eq!(
        code,
        Some(0),
        "the server did not exit by itself:\n{}",
        s.client.stderr()
    );
    wait_gone(worker, "the worker", Duration::from_secs(5));
    eprintln!("server + worker gone {:?} after stdin EOF", t.elapsed());

    let r = wait_report(&s.data, pid);
    assert_eq!(r.reason, StopReason::StdinClosed);
    assert_eq!(r.worker_pid, Some(worker));
    let tia = r.tia.expect("tia");
    assert_eq!(
        (tia.connection.as_str(), tia.left.as_str()),
        ("launched", "kept_open"),
        "{}",
        r.message
    );
    assert!(tia.project.unwrap().ends_with("Sample.ap21"));
    assert!(r.message.contains("left OPEN"), "{}", r.message);
    assert!(!status::status_file(&status::status_dir(&s.data), pid).exists());
}

/// ADR-0027 (decision 2026-12-10, "always with a user interface"): a launch without `ui` starts TIA Portal
/// with its user interface, so unsaved changes survive the stop (kept_open).
#[test]
fn launch_defaults_to_the_user_interface() {
    let mut s = common::start(&["--mode", "edit", "--edit-strategy=direct"]);
    let pid = s.client.pid();
    let worker = session_with(&mut s, true, json!({"action":"launch"}));
    let st = wait_status(&s.data, pid, "the tia ui flag", |st| {
        st.tia.as_ref().is_some_and(|t| t.ui.is_some())
    });
    assert_eq!(st.tia.unwrap().ui, Some(true));
    s.client.shutdown_timeout = EXIT_WITHIN;
    assert_eq!(s.client.shutdown(), Some(0));
    wait_gone(worker, "the worker", Duration::from_secs(5));
    let r = wait_report(&s.data, pid);
    assert_eq!(
        r.tia.map(|t| t.left),
        Some("kept_open".to_owned()),
        "{}",
        r.message
    );
}

/// ADR-0027: a headless TIA Portal (explicit `ui:false`) does not outlive its worker (T3 V21): with unsaved
/// changes the stop report says it was closed and the changes are lost, never `kept_open`. Stdin EOF and the
/// stop request of the control app.
#[test]
fn headless_with_unsaved_changes_is_reported_closed_and_lost() {
    for via_request in [false, true] {
        let mut s = common::start(&["--mode", "edit", "--edit-strategy=direct"]);
        let pid = s.client.pid();
        let worker = session_with(&mut s, true, json!({"action":"launch","ui":false}));
        s.client.shutdown_timeout = EXIT_WITHIN;
        if via_request {
            status::request_stop(&status::status_dir(&s.data), pid).unwrap();
            assert!(s.client.wait_exit(EXIT_WITHIN).is_some(), "{}", s.client.stderr());
        } else {
            assert_eq!(s.client.shutdown(), Some(0));
        }
        wait_gone(worker, "the worker", Duration::from_secs(5));
        let r = wait_report(&s.data, pid);
        let tia = r.tia.clone().expect("tia");
        assert_eq!(
            (tia.connection.as_str(), tia.left.as_str()),
            ("launched", lifetime::LEFT_UNSAVED_LOST),
            "{}",
            r.message
        );
        assert!(
            r.message.contains("LOST") && !r.message.contains("left OPEN"),
            "{}",
            r.message
        );
        let log = s.client.stderr();
        assert!(log.contains("changes LOST"), "worker log: {log}");
    }
}

/// A headless TIA Portal without unsaved changes is closed by a stop request of the app (before the amendment of
/// 2026-12-10 this test used a UI instance; that one now stays open: see the tests below).
#[test]
fn stop_request_of_the_app_closes_a_saved_headless_tia_and_exits() {
    let mut s = common::start(&["--edit-strategy=direct"]);
    let pid = s.client.pid();
    let worker = session_with(&mut s, false, json!({"action":"launch","ui":false}));
    let dir = status::status_dir(&s.data);

    status::request_stop(&dir, pid).unwrap();
    let deadline = Instant::now() + EXIT_WITHIN;
    while s.client.is_running() {
        assert!(
            Instant::now() < deadline,
            "no exit after the stop request:\n{}",
            s.client.stderr()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    wait_gone(worker, "the worker", Duration::from_secs(5));
    let r = wait_report(&s.data, pid);
    assert_eq!(r.reason, StopReason::StopRequest);
    assert_eq!(
        r.tia.as_ref().map(|t| t.left.as_str()),
        Some("closed"),
        "{}",
        r.message
    );
    assert!(
        !status::stop_request_file(&dir, pid).exists(),
        "the request was consumed"
    );
    assert!(!status::status_file(&dir, pid).exists());
    let log = s.client.stderr();
    assert!(
        log.contains("stop requested") && log.contains("tia-mcp stopped"),
        "{log}"
    );
}

/// Stop one server (stdin EOF or a stop request) and return its report.
fn stop(s: &mut common::Server, worker: u32, via_request: bool) -> StopReport {
    let pid = s.client.pid();
    s.client.shutdown_timeout = EXIT_WITHIN;
    if via_request {
        status::request_stop(&status::status_dir(&s.data), pid).unwrap();
        assert!(s.client.wait_exit(EXIT_WITHIN).is_some(), "{}", s.client.stderr());
    } else {
        assert_eq!(s.client.shutdown(), Some(0), "{}", s.client.stderr());
    }
    wait_gone(worker, "the worker", Duration::from_secs(5));
    wait_report(&s.data, pid)
}

/// ADR-0027 amendment 2026-12-10 (owner: a TIA Portal with user interface that the person may be using is never
/// closed by the server): a UI instance WITHOUT unsaved changes stays open too, on stdin EOF and on a stop request,
/// and the report says why and how to reach it again (attach).
#[test]
fn a_ui_tia_without_unsaved_changes_stays_open() {
    for via_request in [false, true] {
        let mut s = common::start(&["--mode", "edit", "--edit-strategy=direct"]);
        let worker = session(&mut s, false);
        let r = stop(&mut s, worker, via_request);
        let tia = r.tia.clone().expect("tia");
        assert_eq!(
            (tia.connection.as_str(), tia.left.as_str(), tia.unsaved_changes),
            ("launched", "kept_open", false),
            "{}",
            r.message
        );
        assert!(
            r.message.contains("left OPEN")
                && r.message
                    .contains("never closes a TIA Portal with user interface")
                && r.message.contains("action=attach")
                && !r.message.contains("unsaved"),
            "{}",
            r.message
        );
    }
}

/// The report of a UI instance with unsaved changes names them.
#[test]
fn a_ui_tia_with_unsaved_changes_stays_open_and_the_report_says_so() {
    let mut s = common::start(&["--mode", "edit", "--edit-strategy=direct"]);
    let worker = session(&mut s, true);
    let r = stop(&mut s, worker, true);
    let tia = r.tia.clone().expect("tia");
    assert_eq!(
        (tia.left.as_str(), tia.unsaved_changes),
        ("kept_open", true),
        "{}",
        r.message
    );
    assert!(
        r.message.contains("unsaved changes") && r.message.contains("save them"),
        "{}",
        r.message
    );
}

/// Field log 2026-12-15: the worker could not read `IsModified` at the stop (the project object was disposed, e.g.
/// the person or another server closed the project): the report says the state is unknown instead of claiming
/// unsaved changes, even though this server had written to the project before.
#[test]
fn unreadable_modified_state_is_reported_unknown_not_unsaved() {
    let mut s = common::start(&[
        "--mode",
        "edit",
        "--edit-strategy=direct",
        "--fake-arg=--modified-unreadable",
    ]);
    let worker = session(&mut s, true);
    let r = stop(&mut s, worker, true);
    let tia = r.tia.clone().expect("tia");
    assert_eq!(
        (tia.left.as_str(), tia.unsaved_changes, tia.unsaved_unknown),
        ("kept_open", false, true),
        "{}",
        r.message
    );
    assert!(
        r.message.contains("left OPEN")
            && r.message.contains("UNKNOWN")
            && !r.message.contains("with the unsaved changes"),
        "{}",
        r.message
    );
}

/// A UI instance without any project open stays open too.
#[test]
fn a_ui_tia_without_a_project_stays_open() {
    let mut s = common::start(&["--edit-strategy=direct"]);
    let pid = s.client.pid();
    s.ok("tia_session", json!({"action":"launch","ui":true}));
    let worker = wait_status(&s.data, pid, "the worker pid and the connection", |st| {
        st.worker.pid.is_some() && st.tia.is_some()
    })
    .worker
    .pid
    .unwrap();
    let r = stop(&mut s, worker, false);
    let tia = r.tia.clone().expect("tia");
    assert_eq!(
        (tia.left.as_str(), tia.project),
        ("kept_open", None),
        "{}",
        r.message
    );
    assert!(r.message.contains("no project"), "{}", r.message);
}

/// A worker installed before the amendment (no `shutdown_keep_ui` feature) keeps the old behaviour, and the report
/// tells what really happened: a clean UI instance is closed, one with unsaved changes is kept.
#[test]
fn an_older_worker_without_keep_ui_keeps_the_old_behaviour() {
    let old = [
        "--edit-strategy=direct",
        "--fake-arg",
        "--no-feature=shutdown_keep_ui",
    ];
    let mut s = common::start(&old);
    let worker = session(&mut s, false);
    let r = stop(&mut s, worker, false);
    assert_eq!(
        r.tia.as_ref().map(|t| t.left.as_str()),
        Some("closed"),
        "{}",
        r.message
    );
    assert!(r.message.contains("was closed"), "{}", r.message);
    let mut args = old.to_vec();
    args.extend(["--mode", "edit"]);
    let mut s = common::start(&args);
    let worker = session(&mut s, true);
    let r = stop(&mut s, worker, false);
    assert_eq!(
        r.tia.as_ref().map(|t| t.left.as_str()),
        Some("kept_open"),
        "{}",
        r.message
    );
}

#[test]
fn calls_during_a_stop_are_refused() {
    // A stop request while idle: the server goes down; a racing call gets an envelope, not a new worker.
    let mut s = common::start(&[]);
    let pid = s.client.pid();
    let dir = status::status_dir(&s.data);
    wait_status(&s.data, pid, "the client", |st| st.client.is_some());
    status::request_stop(&dir, pid).unwrap();
    let deadline = Instant::now() + EXIT_WITHIN;
    while s.client.is_running() {
        if let Ok(env) = s.client.call("tia_session", json!({"action":"status"}))
            && env["ok"] == false
        {
            // Refused (stopping), or a call already on its way when the worker was shut down.
            let code = env["error"]["code"].as_str().unwrap_or_default().to_owned();
            assert!(code == "NOT_CONNECTED" || code == "INTERNAL", "{env}");
        }
        assert!(Instant::now() < deadline, "no exit after the stop request");
        std::thread::sleep(Duration::from_millis(100));
    }
    let r = wait_report(&s.data, pid);
    assert_eq!(r.reason, StopReason::StopRequest);
    assert!(r.tia.is_none(), "{r:?}");
}

/// The client dies but its pipe to the server stays open (here: held by the test): the server notices
/// that its parent is gone, stops, and takes its worker with it.
#[test]
fn server_and_worker_exit_when_the_parent_dies() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let fixtures = tmp.path().join("fixtures");
    std::fs::create_dir_all(&fixtures).unwrap();
    std::fs::write(fixtures.join("Sample.ap21"), b"").unwrap();
    let exe = common::tia_mcp_exe();
    let args = [
        "--fake".to_owned(),
        "--data-dir".to_owned(),
        data.display().to_string(),
        "--allowed-root".to_owned(),
        fixtures.display().to_string(),
    ];
    // The parent: a shell that waits for the server; the test keeps the server's stdio pipes.
    let mut parent = if cfg!(windows) {
        let mut c = tia_mcp::spawn::command("cmd.exe");
        let line = std::iter::once(exe.display().to_string())
            .chain(args.iter().cloned())
            .map(|a| format!("\"{a}\""))
            .collect::<Vec<_>>()
            .join(" ");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.raw_arg(format!("/d /s /c \"{line}\""));
        }
        c
    } else {
        let mut c = tia_mcp::spawn::command("sh");
        c.arg("-c").arg("\"$0\" \"$@\"; true").arg(&exe).args(&args);
        c
    };
    let mut parent = parent
        .env("TIA_MCP_FAKE_WORKER", common::fake_worker())
        .env("TIA_MCP_LOG", "debug")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = parent.stdin.take().unwrap();
    let stdout = parent.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str(&l)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });
    let mut send = |v: Value| {
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
    };
    send(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"parent-test","version":"1"}}}),
    );
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}));
    send(
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tia_session","arguments":{"action":"launch","ui":false}}}),
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let v = rx.recv_timeout(Duration::from_secs(60)).expect("server answer");
        if v["id"] == 2 {
            break;
        }
        assert!(Instant::now() < deadline);
    }
    // The server's pid is the name of its status file.
    let dir = status::status_dir(&data);
    let deadline = Instant::now() + Duration::from_secs(30);
    let (server, worker) = loop {
        let found = status::read_all(&dir, status::now_ms())
            .into_iter()
            .find_map(|e| {
                let s = e.status.ok()?;
                Some((e.pid, s.worker.pid?, s.parent))
            });
        if let Some((server, worker, Some(parent_info))) = found {
            assert_eq!(parent_info.pid, parent.id(), "the recorded parent is the shell");
            break (server, worker);
        }
        assert!(Instant::now() < deadline, "no status with worker and parent");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(running_process(server).unwrap().is_some());

    // The client dies; stdin stays open (the test still holds it).
    let t = Instant::now();
    parent.kill().unwrap();
    let _ = parent.wait();
    wait_gone(server, "the server", Duration::from_secs(30));
    wait_gone(worker, "the worker", Duration::from_secs(5));
    eprintln!("server + worker gone {:?} after the parent died", t.elapsed());
    let r = wait_report(&data, server);
    assert_eq!(r.reason, StopReason::ParentExited);
    assert_eq!(r.tia.map(|t| t.left), Some("closed".to_owned()));
    drop(send);
}
