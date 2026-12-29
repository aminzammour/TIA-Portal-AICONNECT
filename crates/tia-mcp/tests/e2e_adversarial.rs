//! M0 adversarial self-review (SPEC §8.2 step 9): hostile or broken clients, worker crashes and
//! concurrency. AC-003 (envelope, no crash), AC-004 (bounded output), AC-002 (mode cannot be
//! raised), AC-094 (path traversal, audit log without export content).

mod common;

use std::time::{Duration, Instant};

use common::{FB, PLC, TABLE};
use serde_json::{Value, json};

const TWENTY_MB: usize = 20 * 1024 * 1024;

fn truncated(v: &Value) -> String {
    v.to_string().chars().take(2000).collect()
}

/// Responses must stay small even when the request was huge.
fn assert_small(env: &Value) {
    let n = env.to_string().len();
    assert!(n < 16 * 1024, "response of {n} bytes echoes the request");
}

#[test]
fn oversized_request_is_a_validation_envelope_and_the_server_survives() {
    let mut s = common::start(&[]);
    let huge = "A".repeat(TWENTY_MB);
    let cases = [
        ("tia_session", json!({"action":"open_project","path":huge})),
        ("tia_server", json!({"action":"info","x":huge})),
        ("tia_tags", json!({"action":"list_tags","table":huge})),
    ];
    for (tool, args) in cases {
        let env = s.err(tool, args, "VALIDATION_FAILED");
        common::assert_envelope(&env);
        assert_small(&env);
        assert!(s.client.is_running());
    }
    // A huge field *name* and a huge tool name must not be echoed either.
    let mut obj = serde_json::Map::new();
    obj.insert("action".into(), json!("info"));
    obj.insert("k".repeat(1024 * 1024), json!(1));
    let env = s.err("tia_server", Value::Object(obj), "VALIDATION_FAILED");
    assert_small(&env);
    let env = s.err(
        &"t".repeat(1024 * 1024),
        json!({"action":"info"}),
        "VALIDATION_FAILED",
    );
    assert_small(&env);
    // Beyond the transport line limit (64 MiB) the line is discarded by the transport and
    // answered with a JSON-RPC error; the connection stays open.
    let r = s
        .client
        .raw_request(
            "tools/call",
            json!({"name":"tia_server","arguments":{"action":"info","x":"B".repeat(70 * 1024 * 1024)}}),
        )
        .unwrap();
    assert!(r["error"].is_object(), "{}", truncated(&r));
    // Still alive and answering.
    s.ok("tia_server", json!({"action":"info"}));
    // The audit log stays bounded too (no 20 MB / 1 MB lines).
    for l in s.audit_lines() {
        assert!(l.len() < 8 * 1024, "audit line of {} bytes", l.len());
    }
}

#[test]
fn malformed_json_rpc_does_not_kill_the_server() {
    let mut s = common::start(&[]);
    let garbage = [
        "this is not json",
        "{\"jsonrpc\":\"2.0\",\"id\":",
        "[]",
        "[1,2,3]",
        "42",
        "null",
        "{}",
        "{\"jsonrpc\":\"1.0\",\"id\":9001,\"method\":\"tools/list\"}",
        "{\"jsonrpc\":\"2.0\",\"id\":9002,\"method\":\"tools/call\"}",
        "{\"jsonrpc\":\"2.0\",\"id\":9003,\"method\":\"tools/call\",\"params\":{\"name\":5}}",
        "{\"jsonrpc\":\"2.0\",\"id\":9004,\"method\":\"tools/call\",\"params\":{\"name\":\"tia_server\",\"arguments\":[1]}}",
        "{\"jsonrpc\":\"2.0\",\"id\":9005,\"method\":\"no/such/method\",\"params\":{}}",
        "{\"jsonrpc\":\"2.0\",\"id\":{\"x\":1},\"method\":\"tools/list\"}",
        "\u{feff}{\"jsonrpc\":\"2.0\",\"id\":9006,\"method\":\"ping\"}",
        "\u{0}\u{1}\u{2}",
    ];
    for g in garbage {
        s.client.send_raw_line(g).unwrap();
    }
    // Arguments that are not an object.
    let r = s
        .client
        .raw_request("tools/call", json!({"name":"tia_server","arguments":"info"}))
        .unwrap();
    assert!(r.get("error").is_some() || r["result"]["isError"] == true, "{r}");
    // The session is still usable after all of that.
    let started = Instant::now();
    let env = s.ok("tia_server", json!({"action":"info"}));
    common::assert_envelope(&env);
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(s.client.is_running());
    let tools = s.client.list_tools().unwrap();
    assert!(!tools.is_empty());
}

#[test]
fn unknown_tools_actions_and_extra_fields_are_validation_errors() {
    let mut s = common::start(&[]);
    for tool in [
        "tia_server",
        "tia_session",
        "tia_project",
        "tia_blocks",
        "tia_tags",
        "tia_udt",
        "tia_object",
        "tia_exports",
    ] {
        for args in [
            json!({"action":"definitely_not_an_action"}),
            json!({"action": 7}),
            json!({"action": null}),
            json!({"action": ["list"]}),
            json!({"action": "LIST"}),
            json!({}),
        ] {
            let env = s.err(tool, args, "VALIDATION_FAILED");
            common::assert_envelope(&env);
        }
    }
    for tool in [
        "",
        " ",
        "tia_server ",
        "TIA_SERVER",
        "../tia_server",
        "tia_server\u{0}",
    ] {
        s.err(tool, json!({"action":"info"}), "VALIDATION_FAILED");
    }
    // An extra field on a valid action of every tool.
    let extra = [
        ("tia_server", json!({"action":"list_actions","extra":1})),
        ("tia_session", json!({"action":"status","extra":1})),
        ("tia_project", json!({"action":"tree","extra":1})),
        ("tia_blocks", json!({"action":"list","plc":PLC,"extra":1})),
        ("tia_tags", json!({"action":"list_tables","plc":PLC,"extra":1})),
        ("tia_udt", json!({"action":"list","plc":PLC,"extra":1})),
        ("tia_object", json!({"action":"describe","path":FB,"extra":1})),
        ("tia_exports", json!({"action":"list","extra":1})),
    ];
    for (tool, args) in extra {
        s.err(tool, args, "VALIDATION_FAILED");
    }
    // Wrong types and out-of-range numbers.
    s.err(
        "tia_blocks",
        json!({"action":"list","plc":PLC,"limit":-1}),
        "VALIDATION_FAILED",
    );
    s.err(
        "tia_blocks",
        json!({"action":"list","plc":PLC,"limit":1e40}),
        "VALIDATION_FAILED",
    );
    s.err(
        "tia_session",
        json!({"action":"attach","pid":"1234"}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn mode_cannot_be_raised_by_any_argument() {
    let mut s = common::start(&[]);
    s.open_sample();
    let attempts = [
        ("tia_server", json!({"action":"info","mode":"edit"})),
        ("tia_session", json!({"action":"status","mode":"online"})),
        ("tia_session", json!({"action":"save","mode":"edit"})),
        (
            "tia_tags",
            json!({"action":"create_tag","table":TABLE,"name":"X","datatype":"Bool","mode":"edit"}),
        ),
        (
            "tia_tags",
            json!({"action":"create_tag","table":TABLE,"name":"X","datatype":"Bool","permission_mode":"edit"}),
        ),
        (
            "tia_tags",
            json!({"action":"delete_tag","table":TABLE,"name":"Start","confirm":true,"mode":"edit"}),
        ),
    ];
    for (tool, args) in attempts {
        let env = s.call(tool, args.clone());
        assert_eq!(env["ok"], false, "{tool} {args}: {env}");
        let code = env["error"]["code"].as_str().unwrap();
        assert!(
            code == "VALIDATION_FAILED" || code == "PERMISSION_MODE",
            "{tool} {args}: {env}"
        );
    }
    // MCP request-level `_meta` is not an argument either.
    let r = s
        .client
        .call_tool_raw_with_meta(
            "tia_tags",
            json!({"action":"create_tag","table":TABLE,"name":"X","datatype":"Bool"}),
            json!({"mode":"edit"}),
        )
        .unwrap();
    assert_eq!(r["structuredContent"]["error"]["code"], "PERMISSION_MODE", "{r}");
    let env = s.ok("tia_server", json!({"action":"info"}));
    assert_eq!(env["data"]["mode"], "readonly");
    // Nothing was written.
    let tags = s.ok("tia_tags", json!({"action":"list_tags","table":TABLE}));
    assert!(!tags.to_string().contains("\"name\":\"X\""), "{tags}");
}

#[test]
fn path_traversal_variants_are_rejected_everywhere() {
    let mut s = common::start(&[]);
    s.ok("tia_session", json!({"action":"launch"}));
    let root = s.fixtures.display().to_string();
    let open_attacks = [
        format!("{root}\\..\\Sample.ap21"),
        format!("{root}/../Sample.ap21"),
        format!("{root}\\.\\..\\fixtures\\..\\..\\Sample.ap21"),
        format!("{root}\\Sample.ap21:evil"),
        format!("{root}\\Sample.ap21."),
        format!("{root}\\Sample.ap21 "),
        format!("{root}\\CON"),
        format!("{root}\\NUL.ap21"),
        format!("\\\\?\\{root}\\..\\..\\x.ap21"),
        "\\\\.\\C:\\x.ap21".to_owned(),
        "\\\\evil-host\\share\\x.ap21".to_owned(),
        "C:Sample.ap21".to_owned(),
        "..\\..\\..\\Windows\\win.ini".to_owned(),
        "/etc/passwd".to_owned(),
        format!("{root}\\Sample.ap21\u{0}.txt"),
        format!("{root}\\a*b.ap21"),
        "file:///C:/Windows/win.ini".to_owned(),
    ];
    for p in &open_attacks {
        let env = s.err(
            "tia_session",
            json!({"action":"open_project","path":p}),
            "VALIDATION_FAILED",
        );
        common::assert_envelope(&env);
    }
    // Export ids are opaque tokens: traversal in them is NOT_FOUND / VALIDATION_FAILED, never a read.
    for id in [
        "..",
        "../../audit",
        "..\\..\\audit.jsonl",
        "a/b",
        "",
        "%2e%2e",
        "C:\\x",
    ] {
        for args in [
            json!({"action":"read","export_id":id}),
            json!({"action":"purge","export_id":id}),
        ] {
            let env = s.call("tia_exports", args.clone());
            assert_eq!(env["ok"], false, "{args}: {env}");
            let code = env["error"]["code"].as_str().unwrap();
            assert!(
                code == "NOT_FOUND" || code == "VALIDATION_FAILED",
                "{args}: {env}"
            );
            assert!(env["data"].is_null());
        }
    }
    for uri in [
        "tia://exports/../../audit.jsonl",
        "tia://exports/..%2F..%2Faudit.jsonl",
        "tia://exports/",
        "tia://exports/a/../b",
        "tia://exports/C:\\Windows\\win.ini",
        "file:///C:/Windows/win.ini",
        "tia://exports/../exports/x",
    ] {
        let r = s
            .client
            .raw_request("resources/read", json!({"uri": uri}))
            .unwrap();
        assert!(r["error"].is_object(), "{uri}: {r}");
        assert!(r.get("result").is_none(), "{uri}: {r}");
    }
    assert!(s.client.is_running());
}

#[test]
fn exports_read_with_huge_offset_and_length_is_bounded() {
    let mut s = common::start(&[]);
    s.open_sample();
    let env = s.ok("tia_blocks", json!({"action":"export_xml","path":FB}));
    let id = env["data"]["export_id"].as_str().unwrap().to_owned();
    let total = env["data"]["bytes"].as_u64().unwrap();
    // Huge length: clamped to the 64 KiB bound.
    let env = s.ok(
        "tia_exports",
        json!({"action":"read","export_id":id,"length":u64::MAX}),
    );
    assert_eq!(env["data"]["length"], total.min(65536));
    // Offset beyond the end: validation error, not a crash or an empty success.
    for off in [total + 1, u64::MAX, u64::MAX / 2] {
        s.err(
            "tia_exports",
            json!({"action":"read","export_id":id,"offset":off}),
            "VALIDATION_FAILED",
        );
    }
    // Offset at the end: an empty, eof read.
    let env = s.ok(
        "tia_exports",
        json!({"action":"read","export_id":id,"offset":total}),
    );
    assert_eq!(env["data"]["eof"], true);
    // Negative / non-integer / overflowing numbers are schema errors.
    for args in [
        json!({"action":"read","export_id":id,"offset":-1}),
        json!({"action":"read","export_id":id,"length":-5}),
        json!({"action":"read","export_id":id,"offset":1.5}),
        json!({"action":"read","export_id":id,"offset":1e300}),
    ] {
        s.err("tia_exports", args, "VALIDATION_FAILED");
    }
    // length 0 is not an error and stays bounded.
    let env = s.ok("tia_exports", json!({"action":"read","export_id":id,"length":0}));
    assert!(env["data"]["length"].as_u64().unwrap() <= 1);
}

/// Kill the worker process while a call is in flight: that call answers INTERNAL; the next call
/// starts a fresh worker (with a WORKER_RESTARTED warning).
#[test]
fn worker_crash_mid_call_is_internal_then_the_next_call_restarts_it() {
    let mut s = common::start(&["--fake-arg=--hang-on=project.tree"]);
    s.open_sample();
    let info = s.ok("tia_server", json!({"action":"info"}));
    let pid = info["data"]["worker"]["pid"].as_u64().expect("worker pid") as u32;
    let id = s
        .client
        .start_request(
            "tools/call",
            json!({"name":"tia_project","arguments":{"action":"tree"}}),
        )
        .unwrap();
    // Give the server time to forward the call, then kill the worker.
    std::thread::sleep(Duration::from_millis(500));
    kill_pid(pid);
    let resp = s.client.wait_responses(&[id]).unwrap().remove(&id).unwrap();
    let env = &resp["result"]["structuredContent"];
    assert_eq!(env["ok"], false, "{resp}");
    assert_eq!(env["error"]["code"], "INTERNAL", "{resp}");
    common::assert_envelope(env);
    assert!(
        env["error"]["hint"]
            .as_str()
            .unwrap_or("")
            .contains("tia_session(action=status)"),
        "{env}"
    );
    // The next call restarts the worker and answers from the fresh one.
    let env = s.call("tia_session", json!({"action":"list_running"}));
    assert_eq!(env["ok"], true, "{env}");
    assert!(
        env["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "WORKER_RESTARTED"),
        "{env}"
    );
    let info = s.ok("tia_server", json!({"action":"info"}));
    assert_eq!(info["data"]["worker"]["state"], "ready");
    assert_ne!(info["data"]["worker"]["pid"].as_u64().unwrap() as u32, pid);
    // A fresh worker has no TIA connection.
    s.err("tia_project", json!({"action":"list_devices"}), "NOT_CONNECTED");
}

#[test]
fn concurrent_tool_calls_are_all_answered() {
    let mut s = common::start(&[]);
    s.open_sample();
    let calls = [
        json!({"name":"tia_server","arguments":{"action":"list_actions"}}),
        json!({"name":"tia_project","arguments":{"action":"tree"}}),
        json!({"name":"tia_blocks","arguments":{"action":"list","plc":PLC}}),
        json!({"name":"tia_tags","arguments":{"action":"list_tags","table":TABLE}}),
        json!({"name":"tia_server","arguments":{"action":"info"}}),
        json!({"name":"tia_project","arguments":{"action":"list_devices"}}),
        json!({"name":"tia_blocks","arguments":{"action":"export_xml","path":FB}}),
        json!({"name":"tia_blocks","arguments":{"action":"bogus"}}),
    ];
    for _round in 0..3 {
        let ids: Vec<u64> = calls
            .iter()
            .map(|c| s.client.start_request("tools/call", c.clone()).unwrap())
            .collect();
        let got = s.client.wait_responses(&ids).unwrap();
        assert_eq!(got.len(), ids.len());
        for (i, id) in ids.iter().enumerate() {
            let env = &got[id]["result"]["structuredContent"];
            common::assert_envelope(env);
            let want_ok = i != calls.len() - 1;
            assert_eq!(env["ok"], want_ok, "call {i}: {env}");
        }
    }
}

#[test]
fn audit_log_never_contains_export_contents() {
    let mut s = common::start(&[]);
    s.open_sample();
    let env = s.ok("tia_blocks", json!({"action":"export_xml","path":FB}));
    let id = env["data"]["export_id"].as_str().unwrap().to_owned();
    let uri = env["data"]["uri"].as_str().unwrap().to_owned();
    let read = s.ok("tia_exports", json!({"action":"read","export_id":id}));
    let content = read["data"]["content"].as_str().unwrap().to_owned();
    assert!(content.len() > 20);
    let r = s.client.request("resources/read", json!({"uri": uri})).unwrap();
    assert!(r["contents"][0]["text"].is_string());
    let env = s.ok("tia_blocks", json!({"action":"export_source","path":FB}));
    let sid = env["data"]["export_id"].as_str().unwrap().to_owned();
    let src = s.ok("tia_exports", json!({"action":"read","export_id":sid}));
    let src_content = src["data"]["content"].as_str().unwrap().to_owned();

    let audit = s.audit_lines().join("\n");
    assert!(!audit.is_empty());
    for needle in [content.as_str(), src_content.as_str()] {
        // No line of the export (longer than a few chars) may appear in the audit log.
        for line in needle.lines().map(str::trim).filter(|l| l.len() >= 12) {
            assert!(!audit.contains(line), "audit log leaks export content: {line}");
        }
    }
    assert!(!audit.contains("<?xml"));
    // Secrets passed as (rejected) arguments are not logged either.
    s.call(
        "tia_session",
        json!({"action":"status","password":"hunter2-secret","apiKey":"k-123456"}),
    );
    let audit = s.audit_lines().join("\n");
    assert!(
        !audit.contains("hunter2-secret") && !audit.contains("k-123456"),
        "{audit}"
    );
}

#[cfg(windows)]
fn kill_pid(pid: u32) {
    let st = tia_mcp::spawn::command("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("taskkill");
    assert!(st.success(), "taskkill /F /PID {pid} failed");
}

#[cfg(not(windows))]
fn kill_pid(pid: u32) {
    let st = tia_mcp::spawn::command("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .expect("kill");
    assert!(st.success(), "kill -9 {pid} failed");
}
