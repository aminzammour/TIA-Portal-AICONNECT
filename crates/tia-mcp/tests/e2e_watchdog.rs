//! AC-021 (T2): the watchdog tells an Openness approval prompt and a modal TIA Portal dialog from a
//! plain hang, through the real MCP stdio path (`tia-mcp` â‡„ supervisor â‡„ `tia-fake-worker`):
//!
//! * `--approval-pending`: `session.launch` / `session.attach` block while TIA Portal waits for the
//!   user â†’ `AWAITING_USER_APPROVAL` early (before the long watchdog), hint to the AllowList script;
//! * `--modal-dialog=<method>`: the call exceeds its timeout while a modal dialog is shown â†’
//!   `TIA_DIALOG_BLOCKED` with the dialog title (never answered by tia-mcp);
//! * `--hang-on=<method>` without any window â†’ `TIMEOUT`.
//!
//! ADR-0019: in every case the call is NOT cancelled and the worker is NOT replaced: it is `busy`
//! (the call goes on in TIA Portal), later calls wait and then fail retryable, and
//! `tia_session(action=status)` reports the busy worker without restarting it. Only
//! `status(restart=true)` replaces it; closing a launched TIA Portal with an open project that may
//! be unsaved also needs `confirm=true`.

mod common;

use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Timeouts Ã— 0.05: fast 0.5 s, normal 6 s, long 90 s, watchdog probe every 0.25 s.
const SCALE: (&str, &str) = ("TIA_MCP_TIMEOUT_SCALE", "0.05");

fn hint(env: &Value) -> &str {
    env["error"]["hint"].as_str().unwrap_or_default()
}

fn message(env: &Value) -> &str {
    env["error"]["message"].as_str().unwrap_or_default()
}

fn warning_codes(env: &Value) -> Vec<String> {
    env["warnings"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|w| w["code"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The worker stays busy (never restarted by itself): a later call fails retryable after waiting,
/// `status` reports `busy` without restarting, and only an explicit restart replaces the worker
/// (`launched`: a launched TIA Portal with an open project, which needs `confirm`).
fn assert_busy_then_explicit_restart(s: &mut common::Server, launched: bool) {
    let env = s.call("tia_project", json!({"action":"list_devices"}));
    assert_eq!(env["ok"], false, "{env}");
    let code = env["error"]["code"].as_str().unwrap_or_default();
    assert!(
        matches!(code, "TIMEOUT" | "TIA_DIALOG_BLOCKED" | "AWAITING_USER_APPROVAL"),
        "{env}"
    );
    assert_eq!(env["error"]["retryable"], true, "{env}");
    assert!(message(&env).contains("was not sent"), "{env}");

    let t = Instant::now();
    let env = s.ok("tia_session", json!({"action":"status"}));
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "status must not wait for the busy worker"
    );
    assert_eq!(env["data"]["recovered"], false, "{env}");
    assert_eq!(env["data"]["worker"]["state"], "busy", "{env}");
    assert!(warning_codes(&env).contains(&"WORKER_BUSY".to_owned()), "{env}");
    assert_eq!(env["data"]["connected"], launched, "{env}");

    if launched {
        let env = s.err(
            "tia_session",
            json!({"action":"status","restart":true}),
            "CONFIRMATION_REQUIRED",
        );
        assert!(message(&env).contains("would close the TIA Portal"), "{env}");
        let env = s.ok(
            "tia_session",
            json!({"action":"status","restart":true,"confirm":true}),
        );
        assert!(warning_codes(&env).contains(&"TIA_CLOSED".to_owned()), "{env}");
        assert_eq!(env["data"]["recovered"], true, "{env}");
    } else {
        let env = s.ok("tia_session", json!({"action":"status","restart":true}));
        assert_eq!(env["data"]["recovered"], true, "{env}");
    }
    let env = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(env["data"]["worker"]["state"], "ready", "{env}");
    assert_eq!(env["data"]["connected"], false, "{env}");
}

#[test]
fn ac021_pending_approval_on_launch_is_reported_early() {
    let mut s = common::start_with_env(&["--fake-arg=--approval-pending"], &[SCALE]);
    let started = Instant::now();
    let env = s.err(
        "tia_session",
        json!({"action":"launch"}),
        "AWAITING_USER_APPROVAL",
    );
    common::assert_envelope(&env);
    // Two equal probe sightings, far below the long watchdog.
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(env["error"]["retryable"], true);
    assert!(message(&env).contains("simulated by --approval-pending"), "{env}");
    assert!(hint(&env).contains("scripts/openness-allowlist.ps1"), "{env}");
    assert!(hint(&env).contains("never clicks"), "{env}");
    assert_busy_then_explicit_restart(&mut s, false);
}

#[test]
fn ac021_pending_approval_on_attach() {
    let mut s = common::start_with_env(&["--fake-arg=--approval-pending"], &[SCALE]);
    let env = s.err(
        "tia_session",
        json!({"action":"attach"}),
        "AWAITING_USER_APPROVAL",
    );
    common::assert_envelope(&env);
    assert!(hint(&env).contains("openness-allowlist.ps1"), "{env}");
    assert_busy_then_explicit_restart(&mut s, false);
    // The fresh worker still has the prompt pending: detected again, the server stays usable.
    s.err(
        "tia_session",
        json!({"action":"attach"}),
        "AWAITING_USER_APPROVAL",
    );
    s.ok("tia_server", json!({"action":"info"}));
}

#[test]
fn ac021_modal_dialog_at_timeout_names_the_dialog() {
    let mut s = common::start_with_env(&["--fake-arg=--modal-dialog=project.tree"], &[SCALE]);
    s.open_sample();
    let started = Instant::now();
    let env = s.err("tia_project", json!({"action":"tree"}), "TIA_DIALOG_BLOCKED");
    common::assert_envelope(&env);
    // Classified when the normal timeout (6 s) expires, not earlier and not much later.
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(5900), "{took:?}");
    assert!(took < Duration::from_secs(30), "{took:?}");
    assert_eq!(env["error"]["retryable"], true);
    assert!(
        message(&env).contains("\"Fake modal dialog (simulated by --modal-dialog)\""),
        "{env}"
    );
    assert!(message(&env).contains("watchdog"), "{env}");
    assert!(
        hint(&env).contains("close the dialog in TIA Portal yourself"),
        "{env}"
    );
    assert_busy_then_explicit_restart(&mut s, true);
    // Other methods are not affected by the simulated dialog after the restart.
    s.ok("tia_session", json!({"action":"launch"}));
    let p = s.sample_path();
    s.ok("tia_session", json!({"action":"open_project","path":p}));
    s.ok("tia_project", json!({"action":"list_devices"}));
}

#[test]
fn ac021_plain_hang_is_a_timeout_and_the_worker_is_kept() {
    let mut s = common::start_with_env(&["--fake-arg=--hang-on=project.tree"], &[SCALE]);
    s.open_sample();
    let pid = |v: &Value| v["data"]["worker"]["pid"].clone();
    let before = s.ok("tia_server", json!({"action":"info"}));
    let env = s.err("tia_project", json!({"action":"tree"}), "TIMEOUT");
    common::assert_envelope(&env);
    assert!(message(&env).contains("did not complete within"), "{env}");
    assert!(message(&env).contains("still running in TIA Portal"), "{env}");
    assert!(hint(&env).contains("no restart is needed"), "{env}");
    let during = s.ok("tia_server", json!({"action":"info"}));
    assert_eq!(
        pid(&before),
        pid(&during),
        "a timeout must not replace the worker"
    );
    assert_busy_then_explicit_restart(&mut s, true);
    let after = s.ok("tia_server", json!({"action":"info"}));
    if !pid(&before).is_null() {
        assert_ne!(
            pid(&before),
            pid(&after),
            "an explicit restart starts a new worker process"
        );
    }
}

#[test]
fn ac021_probes_do_not_disturb_normal_calls() {
    // Probing is on (fake advertises `ui_probe`) and a compile in flight takes several probe
    // periods: it completes normally.
    let mut s = common::start_with_env(
        &["--mode", "edit", "--fake-arg=--compile-delay-ms=2500"],
        &[SCALE],
    );
    s.open_sample();
    let env = s.call("tia_blocks", json!({"action":"compile","path":"PLC_1"}));
    assert_ne!(env["error"]["code"], "TIMEOUT", "{env}");
    assert_ne!(env["error"]["code"], "TIA_DIALOG_BLOCKED", "{env}");
    s.ok("tia_project", json!({"action":"list_devices"}));
}
