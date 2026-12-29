//! Fault flags of the real binary (`docs/worker-protocol.md` §8), driven over stdio.
#![allow(clippy::disallowed_methods)] // test harness: console children of the console test runner (ADR-0027)

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_tia-fake-worker");

fn line(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string() + "\n"
}

fn hello() -> String {
    line(
        1,
        "worker.hello",
        json!({"protocol_version":1,"client":"faults/0"}),
    )
}

fn open_sample() -> String {
    line(2, "session.launch", json!({"ui":false}))
        + &line(
            3,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap21"}),
        )
}

/// Feed all of `input`, close stdin, collect every response line and the exit status.
fn session(args: &[&str], input: &str) -> (Vec<Value>, i32) {
    let mut child = Command::new(BIN)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let lines = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    (lines, out.status.code().unwrap_or(-1))
}

fn by_id(resps: &[Value], id: u64) -> &Value {
    resps
        .iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("no response {id} in {resps:?}"))
}

#[test]
fn eof_exits_zero() {
    let (r, code) = session(&[], &hello());
    assert_eq!(code, 0);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0]["result"]["worker"], "tia-fake-worker");
}

#[test]
fn fail_compile_reports_error_state_with_block_path() {
    let input = hello()
        + &open_sample()
        + &line(
            4,
            "plc.compile",
            json!({"path":"PLC_1/Program blocks/Motors/FB_Motor"}),
        );
    let (r, _) = session(&["--fail-compile"], &input);
    let res = &by_id(&r, 4)["result"];
    assert_eq!(res["state"], "error");
    assert_eq!(res["errors"], 1);
    assert_eq!(res["messages"][0]["path"], "PLC_1/Program blocks/Motors/FB_Motor");
}

#[test]
fn dialog_block_blocks_everything_but_status_and_worker() {
    let input = hello()
        + &line(2, "session.status", json!({}))
        + &line(3, "session.launch", json!({"ui":false}))
        + &line(4, "worker.shutdown", json!({}));
    let (r, code) = session(&["--dialog-block"], &input);
    assert_eq!(code, 0);
    assert!(by_id(&r, 2)["result"].is_object());
    let e = &by_id(&r, 3)["error"];
    assert_eq!(e["code"], -32000);
    assert_eq!(e["data"]["tia_code"], "TIA_DIALOG_BLOCKED");
    assert_eq!(e["data"]["retryable"], true);
    assert!(by_id(&r, 4)["result"].is_object());
}

/// The supervisor handshake is `worker.hello` + `session.configure`; a modal TIA dialog must not
/// break it (configure only sets the export folder), so the MCP layer can still report status.
#[test]
fn dialog_block_keeps_the_handshake_and_status_working() {
    let export_dir = std::env::temp_dir().join(format!("tia-fake-dialog-{}", std::process::id()));
    let input = hello()
        + &line(
            2,
            "session.configure",
            json!({"export_dir": export_dir.display().to_string()}),
        )
        + &line(3, "session.status", json!({}))
        + &line(4, "project.list_devices", json!({}))
        + &line(5, "session.list_running", json!({}))
        + &line(6, "worker.shutdown", json!({}));
    let (r, code) = session(&["--dialog-block"], &input);
    let _ = std::fs::remove_dir_all(&export_dir);
    assert_eq!(code, 0);
    assert!(by_id(&r, 2)["result"].is_object(), "{:?}", by_id(&r, 2));
    assert_eq!(by_id(&r, 3)["result"]["connected"], false);
    for id in [4, 5] {
        assert_eq!(
            by_id(&r, id)["error"]["data"]["tia_code"],
            "TIA_DIALOG_BLOCKED",
            "{:?}",
            by_id(&r, id)
        );
    }
    assert!(by_id(&r, 6)["result"].is_object());
}

#[test]
fn awaiting_approval_on_launch() {
    let input = hello() + &line(2, "session.launch", json!({"ui":true}));
    let (r, _) = session(&["--awaiting-approval"], &input);
    let e = &by_id(&r, 2)["error"]["data"];
    assert_eq!(e["tia_code"], "AWAITING_USER_APPROVAL");
    assert_eq!(e["retryable"], true);
}

#[test]
fn version_and_no_capability() {
    let input = hello()
        + &line(2, "session.launch", json!({"ui":false}))
        + &line(
            3,
            "session.open_project",
            json!({"path": r"C:\fixtures\Sample.ap19"}),
        )
        + &line(4, "udt.list", json!({"plc":"PLC_1"}))
        + &line(
            5,
            "blocks.export",
            json!({"path":"PLC_1/Program blocks/Main","format":"simatic_sd"}),
        );
    let (r, _) = session(&["--version", "V19", "--no-capability=udt.list"], &input);
    let caps = &by_id(&r, 1)["result"]["capabilities"];
    assert_eq!(by_id(&r, 1)["result"]["tia_version"], "V19");
    assert_eq!(caps["udt.list"]["status"], "unsupported");
    assert_eq!(caps["block.export.simatic_sd"]["min_version"], "V21");
    assert!(by_id(&r, 3)["result"].is_object());
    assert_eq!(
        by_id(&r, 4)["error"]["data"]["tia_code"],
        "UNSUPPORTED_ON_VERSION"
    );
    assert_eq!(
        by_id(&r, 5)["error"]["data"]["tia_code"],
        "UNSUPPORTED_ON_VERSION"
    );
}

#[test]
fn unknown_capability_flag_is_rejected() {
    let (_, code) = session(&["--no-capability=not.a.key"], "");
    assert_ne!(code, 0);
    let (_, code) = session(&["--fail-import"], "");
    assert_eq!(code, 0, "--fail-import is accepted");
}

#[test]
fn hang_on_never_replies_until_cancel() {
    let mut child = Command::new(BIN)
        .args(["--hang-on=project.hash"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(serde_json::from_str(&l).unwrap());
        }
    });
    let send = |s: &mut std::process::ChildStdin, text: String| {
        s.write_all(text.as_bytes()).unwrap();
        s.flush().unwrap();
    };
    send(
        &mut stdin,
        hello() + &open_sample() + &line(4, "project.hash", json!({})),
    );
    for id in 1..=3 {
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap()["id"], id);
    }
    send(&mut stdin, line(5, "session.status", json!({})));
    assert!(
        rx.recv_timeout(Duration::from_millis(500)).is_err(),
        "nothing may be answered while the hung request runs"
    );
    send(
        &mut stdin,
        json!({"jsonrpc":"2.0","method":"$/cancel","params":{"id":4}}).to_string() + "\n",
    );
    let next = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        next["id"], 5,
        "queued request runs after the cancel; the hung one never answers"
    );
    drop(stdin);
    assert!(child.wait().unwrap().success());
}
