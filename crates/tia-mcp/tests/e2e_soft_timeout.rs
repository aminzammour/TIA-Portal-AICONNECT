//! ADR-0019 (T2): a call past its timeout is a *soft* timeout. Reported user bug: on a real
//! project of ~930 blocks the first `blocks.list` after opening took 7-10 s (then `fast` = 10 s), a
//! compile in edit mode (which lists the blocks for the working-copy inventory) timed out, the
//! worker became degraded, `tia_session(status)` restarted it and the TIA Portal it had launched was
//! closed. Now: retryable `TIMEOUT`, the worker is kept (`busy`), it is `ready` again as soon as the
//! late answer arrives, and the TIA Portal session survives.
//!
//! The fake's `--delay-first=<method>=<ms>` makes only the first call of a method slow (cold).

mod common;

use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Timeouts × 0.05: fast 0.5 s, normal 6 s, long 90 s.
const SCALE: (&str, &str) = ("TIA_MCP_TIMEOUT_SCALE", "0.05");

fn hint(env: &Value) -> &str {
    env["error"]["hint"].as_str().unwrap_or_default()
}

fn message(env: &Value) -> &str {
    env["error"]["message"].as_str().unwrap_or_default()
}

fn worker_pid(s: &mut common::Server) -> Value {
    s.ok("tia_server", json!({"action":"info"}))["data"]["worker"]["pid"].clone()
}

#[test]
fn cold_list_past_its_timeout_keeps_worker_and_tia() {
    let mut s = common::start_with_env(&["--fake-arg=--delay-first=blocks.list=9000"], &[SCALE]);
    s.open_sample();
    let tia_pid = s.ok("tia_session", json!({"action":"status"}))["data"]["tia_pid"].clone();
    let pid = worker_pid(&mut s);

    let t = Instant::now();
    let env = s.err("tia_blocks", json!({"action":"list","plc":"PLC_1"}), "TIMEOUT");
    common::assert_envelope(&env);
    let took = t.elapsed();
    assert!(took >= Duration::from_millis(5900), "{took:?}");
    assert!(
        took < Duration::from_secs(9),
        "the caller must not wait for the late answer: {took:?}"
    );
    assert_eq!(env["error"]["retryable"], true, "{env}");
    assert!(message(&env).contains("still running in TIA Portal"), "{env}");
    assert!(hint(&env).contains("no restart is needed"), "{env}");

    // status: busy, not restarted, TIA still connected.
    let env = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(env["data"]["recovered"], false, "{env}");
    assert_eq!(env["data"]["worker"]["state"], "busy", "{env}");
    assert_eq!(env["data"]["worker"]["method"], "blocks.list", "{env}");
    assert_eq!(env["data"]["connected"], true, "{env}");

    // The retry waits for the running call (~3 s left, 6 s of patience) and succeeds.
    let env = s.ok("tia_blocks", json!({"action":"list","plc":"PLC_1"}));
    assert!(
        env["data"]["blocks"].as_array().is_some_and(|b| !b.is_empty()),
        "{env}"
    );

    let env = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(env["data"]["worker"]["state"], "ready", "{env}");
    assert_eq!(env["data"]["recovered"], false, "{env}");
    assert_eq!(env["data"]["connected"], true, "{env}");
    assert_eq!(
        env["data"]["tia_pid"], tia_pid,
        "the TIA Portal session must survive"
    );
    assert_eq!(worker_pid(&mut s), pid, "the worker must not be restarted");
}

#[test]
fn compile_in_edit_mode_with_a_cold_inventory_recovers_without_restart() {
    let mut s = common::start_with_env(
        &["--mode", "edit", "--fake-arg=--delay-first=blocks.list=9000"],
        &[SCALE],
    );
    s.open_sample();
    let pid = worker_pid(&mut s);
    // The working copy needs the inventory (blocks.list): it times out, nothing is changed.
    let env = s.err(
        "tia_blocks",
        json!({"action":"compile","path":"PLC_1"}),
        "TIMEOUT",
    );
    assert_eq!(env["error"]["retryable"], true, "{env}");
    // The retry works on the same worker and the same TIA Portal.
    let mut ok = None;
    let mut last = Value::Null;
    for _ in 0..3 {
        let env = s.call("tia_blocks", json!({"action":"compile","path":"PLC_1"}));
        if env["ok"] == true {
            ok = Some(env);
            break;
        }
        assert_eq!(env["error"]["code"], "TIMEOUT", "{env}");
        assert_eq!(env["error"]["retryable"], true, "{env}");
        last = env;
    }
    assert!(ok.is_some(), "the compile retry must succeed: {last}");
    let env = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(env["data"]["worker"]["state"], "ready", "{env}");
    assert_eq!(env["data"]["connected"], true, "{env}");
    assert_eq!(worker_pid(&mut s), pid, "the worker must not be restarted");
}

#[test]
fn explicit_restart_of_an_idle_worker_with_a_saved_project_needs_no_confirm() {
    let mut s = common::start_with_env(&[], &[SCALE]);
    s.open_sample();
    let pid = worker_pid(&mut s);
    let env = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(env["data"]["recovered"], false, "{env}");
    // Nothing unsaved (TIA Portal says so): restart closes TIA Portal without asking, and says so.
    let env = s.ok("tia_session", json!({"action":"status","restart":true}));
    assert_eq!(env["data"]["recovered"], true, "{env}");
    let codes: Vec<&str> = env["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["code"].as_str())
        .collect();
    assert!(codes.contains(&"TIA_CLOSED"), "{env}");
    assert_eq!(env["data"]["connected"], false, "{env}");
    assert_ne!(worker_pid(&mut s), pid);
}
