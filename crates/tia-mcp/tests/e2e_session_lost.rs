//! T2 (ADR-0019 amendment 2026-12-14) against the fake worker: the person closes the project in the TIA Portal
//! user interface, or TIA Portal exits (crash) during a call. The session forgets what is gone, says why, and
//! open_project / close_project / launch work at once, without a disconnect.

mod common;

use common::PLC;
use serde_json::{Value, json};

/// One LAD network on the sample project's global tags (same document shape as e2e_sd_write.rs).
const DOC: &str = "{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}\nFUNCTION \"T_Sd\" : Void\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( \"Start\" )\n            Coil( \"MotorOn\" )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";

fn hints(env: &Value) -> String {
    env["next_hints"].to_string()
}

fn block_names(s: &mut common::Server) -> Vec<String> {
    let env = s.ok("tia_blocks", json!({"action":"list","plc":PLC,"limit":500}));
    env["data"]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["name"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn project_closed_in_tia_is_reported_and_close_open_work_without_disconnect() {
    let mut s = common::start(&[
        "--mode",
        "edit",
        "--edit-strategy=direct",
        "--fake-arg=--project-closed-in-tia-on=project.hash",
    ]);
    s.open_sample();
    let path = s.sample_path();
    let pid = s.ok("tia_session", json!({"action":"status"}))["data"]["tia_pid"].clone();
    // The person closes the project in TIA Portal while the agent asks for it.
    let env = s.err("tia_project", json!({"action":"describe"}), "NO_PROJECT_OPEN");
    common::assert_envelope(&env);
    let msg = env["error"]["message"].as_str().unwrap();
    assert!(msg.contains("closed in TIA Portal"), "{env}");
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("open_project"),
        "{env}"
    );
    // status: connected, no project, the closed one named; no degradation.
    let st = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(st["data"]["connected"], true, "{st}");
    assert!(st["data"].get("project").is_none(), "{st}");
    assert_eq!(st["data"]["project_closed_in_tia"], path.as_str(), "{st}");
    assert!(st["data"].get("degraded").is_none(), "{st}");
    assert!(hints(&st).contains("was closed in TIA Portal"), "{st}");
    // describe again: answered from status, same reason.
    let env = s.err("tia_project", json!({"action":"describe"}), "NO_PROJECT_OPEN");
    assert!(
        env["error"]["message"]
            .as_str()
            .unwrap()
            .contains("closed in TIA Portal"),
        "{env}"
    );
    // attach to the pid of this session: the session is kept (no "already connected").
    let env = s.ok("tia_session", json!({"action":"attach","pid":pid}));
    assert_eq!(env["data"]["connected"], true, "{env}");
    // close_project: nothing to close, not an error.
    let env = s.ok("tia_session", json!({"action":"close_project"}));
    assert_eq!(env["data"]["already_closed"], true, "{env}");
    assert!(
        env["data"]["note"]
            .as_str()
            .unwrap()
            .contains("already closed in TIA Portal"),
        "{env}"
    );
    // open_project works at once and the session is usable again.
    let env = s.ok("tia_session", json!({"action":"open_project","path":path}));
    assert_eq!(env["data"]["project"]["name"], "Sample", "{env}");
    assert!(env["data"].get("project_closed_in_tia").is_none(), "{env}");
    s.ok("tia_project", json!({"action":"describe"}));
}

fn crash_in_lad_check_tia(strategy: &str) {
    let strategy_arg = format!("--edit-strategy={strategy}");
    let mut s = common::start(&[
        "--mode",
        "edit",
        &strategy_arg,
        "--fake-arg=--tia-exits-on=blocks.import_sd",
    ]);
    s.open_sample();
    let before = block_names(&mut s);
    let pid = s.ok("tia_session", json!({"action":"status"}))["data"]["tia_pid"].clone();
    // TIA Portal crashes while lad_check_tia imports its temporary block.
    let env = s.err(
        "tia_blocks",
        json!({"action":"lad_check_tia","plc":PLC,"document":DOC}),
        "NOT_CONNECTED",
    );
    common::assert_envelope(&env);
    let msg = env["error"]["message"].as_str().unwrap();
    assert!(msg.contains("exited (closed or crashed)"), "{env}");
    let hint = env["error"]["hint"].as_str().unwrap();
    assert!(hint.contains("no disconnect is needed"), "{env}");
    // status says what happened, without asking for a disconnect.
    let st = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(st["data"]["connected"], false, "{st}");
    assert_eq!(st["data"]["tia_exited"], true, "{st}");
    assert_eq!(st["data"]["degraded"], true, "{st}");
    assert_eq!(st["data"]["tia_pid"], pid, "{st}");
    assert!(
        st["data"]["degraded_reason"]
            .as_str()
            .unwrap()
            .contains("blocks.import_sd"),
        "{st}"
    );
    assert!(hints(&st).contains("has exited"), "{st}");
    // Any other call names the exit and points to launch / attach.
    let env = s.err("tia_blocks", json!({"action":"list","plc":PLC}), "NOT_CONNECTED");
    assert!(
        env["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("no disconnect is needed"),
        "{env}"
    );
    // launch works at once; the project reopens without the temporary block.
    s.ok("tia_session", json!({"action":"launch","ui":false}));
    let p = s.sample_path();
    s.ok("tia_session", json!({"action":"open_project","path":p}));
    let after = block_names(&mut s);
    assert_eq!(after, before);
    assert!(!after.iter().any(|n| n.starts_with("TiaMcpCheck_")), "{after:?}");
    // lad_check_tia works again (the fault was consumed) and cleans up its block.
    let ok = s.ok(
        "tia_blocks",
        json!({"action":"lad_check_tia","plc":PLC,"document":DOC}),
    );
    assert_eq!(ok["data"]["tia"]["cleanup"], json!(["deleted"]), "{ok}");
    assert!(!block_names(&mut s).iter().any(|n| n.starts_with("TiaMcpCheck_")));
}

#[test]
fn tia_crash_during_lad_check_tia_direct_then_launch_at_once() {
    crash_in_lad_check_tia("direct");
}

#[test]
fn tia_crash_during_lad_check_tia_copy_then_launch_at_once() {
    crash_in_lad_check_tia("copy");
}

/// The connection is lost while the TIA Portal this server launched still runs: calls and status say so (not
/// exited), attach to its pid connects again with the project and keeps the ownership.
#[test]
fn connection_lost_with_tia_alive_reconnects_by_pid() {
    let mut s = common::start(&["--fake-arg=--connection-lost-on=blocks.list"]);
    s.open_sample();
    let pid = s.ok("tia_session", json!({"action":"status"}))["data"]["tia_pid"]
        .as_u64()
        .unwrap();
    let e = s.err("tia_blocks", json!({"action":"list","plc":PLC}), "NOT_CONNECTED");
    assert!(
        e.to_string()
            .contains(&format!("tia_session(action=attach, pid={pid})")),
        "{e}"
    );
    let st = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(st["data"]["connected"], false, "{st}");
    assert_eq!(st["data"]["tia_exited"], false, "{st}");
    assert!(
        hints(&st).contains(&format!("pid={pid}")),
        "status names the attach: {st}"
    );
    let st = s.ok("tia_session", json!({"action":"attach","pid":pid}));
    assert_eq!(st["data"]["connected"], true, "{st}");
    assert_eq!(st["data"]["mode"], "launched", "{st}");
    assert!(!block_names(&mut s).is_empty());
}

#[test]
fn disconnect_after_tia_exited_reports_exited() {
    let mut s = common::start(&["--fake-arg=--tia-exits-on=blocks.list"]);
    s.open_sample();
    s.err("tia_blocks", json!({"action":"list","plc":PLC}), "NOT_CONNECTED");
    let env = s.ok("tia_session", json!({"action":"disconnect"}));
    assert_eq!(env["data"]["closed"], "exited", "{env}");
    let st = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(st["data"]["connected"], false, "{st}");
    assert_eq!(st["data"]["mode"], "none", "{st}");
}
