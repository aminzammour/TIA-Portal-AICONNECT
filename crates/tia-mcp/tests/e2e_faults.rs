//! AC-003: every response is an envelope, invalid arguments give VALIDATION_FAILED (not a protocol
//! crash), and the fake worker's fault flags map to the stable error codes.

mod common;

use common::{FB, PLC, TABLE};
use serde_json::json;

#[test]
fn ac003_invalid_arguments_are_validation_envelopes() {
    let mut s = common::start(&[]);
    let cases = [
        ("tia_blocks", json!({})),
        ("tia_blocks", json!({"action":"nope"})),
        ("tia_blocks", json!({"action":"list"})),
        ("tia_blocks", json!({"action":"list","plc":PLC,"limit":"ten"})),
        ("tia_blocks", json!({"action":"get_interface","path":"a//b"})),
        (
            "tia_tags",
            json!({"action":"create_tag","table":TABLE,"name":"x","datatype":"Bool","bogus":1}),
        ),
        ("tia_unknown", json!({"action":"list"})),
        ("tia_exports", json!({"action":"read"})),
    ];
    for (tool, args) in cases {
        let env = s.err(tool, args, "VALIDATION_FAILED");
        common::assert_envelope(&env);
    }
    // Still alive and answering.
    s.ok("tia_server", json!({"action":"info"}));
}

#[test]
fn ac003_worker_errors_are_envelopes() {
    let mut s = common::start(&[]);
    let env = s.err("tia_project", json!({"action":"tree"}), "NOT_CONNECTED");
    common::assert_envelope(&env);
    s.ok("tia_session", json!({"action":"launch"}));
    s.err("tia_project", json!({"action":"describe"}), "NO_PROJECT_OPEN");
    let old = s.fixtures.join("Old.ap19").display().to_string();
    s.err(
        "tia_session",
        json!({"action":"open_project","path":old}),
        "UNSUPPORTED_ON_VERSION",
    );
    let p = s.sample_path();
    s.ok("tia_session", json!({"action":"open_project","path":p}));
    let env = s.err(
        "tia_blocks",
        json!({"action":"get_interface","path":"PLC_1/Program blocks/Nope"}),
        "NOT_FOUND",
    );
    common::assert_envelope(&env);
    let env = s.ok("tia_blocks", json!({"action":"get_interface","path":FB}));
    common::assert_envelope(&env);
}

#[test]
fn ac003_dialog_block() {
    let mut s = common::start(&["--fake-arg", "--dialog-block"]);
    // A modal TIA dialog does not break the worker handshake: the worker starts, status and
    // capabilities answer (status reports the session as not connected; the blocked state
    // itself shows up as TIA_DIALOG_BLOCKED on every call that has to reach TIA Portal).
    let env = s.ok("tia_session", json!({"action":"status"}));
    common::assert_envelope(&env);
    assert_eq!(env["data"]["connected"], false, "{env}");
    assert_eq!(env["data"]["worker"]["state"], "ready", "{env}");
    assert_eq!(env["data"]["recovered"], false, "{env}");
    let env = s.ok("tia_server", json!({"action":"get_capabilities"}));
    assert_eq!(env["meta"]["tia_version"], "V21");
    for (tool, args) in [
        ("tia_session", json!({"action":"launch"})),
        ("tia_session", json!({"action":"list_running"})),
        ("tia_project", json!({"action":"tree"})),
        ("tia_blocks", json!({"action":"list","plc":"PLC_1"})),
    ] {
        let env = s.err(tool, args, "TIA_DIALOG_BLOCKED");
        common::assert_envelope(&env);
        assert_eq!(env["error"]["retryable"], true);
        assert!(env["error"]["hint"].as_str().unwrap().contains("dialog"), "{env}");
    }
    // The worker stays healthy (a blocked call is not a crash or a timeout).
    let env = s.ok("tia_server", json!({"action":"info"}));
    assert_eq!(env["data"]["worker"]["state"], "ready", "{env}");
}

#[test]
fn ac003_hang_gives_timeout_worker_kept_restart_only_on_request() {
    let mut s = common::start_with_env(
        &["--fake-arg=--hang-on=project.tree"],
        &[("TIA_MCP_TIMEOUT_SCALE", "0.05")],
    );
    s.open_sample();
    let started = std::time::Instant::now();
    let env = s.err("tia_project", json!({"action":"tree"}), "TIMEOUT");
    common::assert_envelope(&env);
    assert!(started.elapsed().as_secs() < 30);
    assert_eq!(env["error"]["retryable"], true);
    // ADR-0019: the worker is busy, not degraded: other calls wait, then fail retryable.
    let env = s.err("tia_project", json!({"action":"list_devices"}), "TIMEOUT");
    assert_eq!(env["error"]["retryable"], true);
    assert!(
        env["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("wait until the running call ends"),
        "{env}"
    );
    // status reports the busy worker and keeps it (and the TIA Portal it launched).
    let env = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(env["data"]["recovered"], false, "{env}");
    assert_eq!(env["data"]["worker"]["state"], "busy", "{env}");
    assert_eq!(env["data"]["connected"], true, "{env}");
    // Restarting closes the launched TIA Portal: only on request, and with confirm.
    s.err(
        "tia_session",
        json!({"action":"status","restart":true}),
        "CONFIRMATION_REQUIRED",
    );
    let env = s.ok(
        "tia_session",
        json!({"action":"status","restart":true,"confirm":true}),
    );
    assert_eq!(env["data"]["recovered"], true, "{env}");
    assert_eq!(env["data"]["worker"]["state"], "ready");
    s.ok("tia_session", json!({"action":"launch"}));
    let p = s.sample_path();
    s.ok("tia_session", json!({"action":"open_project","path":p}));
    s.ok("tia_project", json!({"action":"list_devices"}));
}

#[test]
fn ac003_missing_capability_is_unsupported_on_version() {
    let mut s = common::start(&["--mode", "edit", "--fake-arg=--no-capability=tags.create"]);
    s.open_sample();
    let env = s.err(
        "tia_tags",
        json!({"action":"create_tag","table":TABLE,"name":"X1","datatype":"Bool"}),
        "UNSUPPORTED_ON_VERSION",
    );
    common::assert_envelope(&env);
    assert!(env["error"]["message"].as_str().unwrap().contains("tags.create"));
    s.ok("tia_tags", json!({"action":"list_tags","table":TABLE}));
}

#[test]
fn ac003_v19_has_no_simatic_sd_export() {
    let mut s = common::start(&["--fake-arg", "--version=V19"]);
    s.ok("tia_session", json!({"action":"launch"}));
    let env = s.err(
        "tia_blocks",
        json!({"action":"export_simatic_sd","path":FB}),
        "UNSUPPORTED_ON_VERSION",
    );
    assert!(env["error"]["hint"].as_str().unwrap().contains("V21"), "{env}");
    assert_eq!(env["meta"]["tia_version"], "V19");
}

#[test]
fn sd_export_refused_by_tia_falls_back_to_simatic_ml() {
    let mut s = common::start(&["--fake-arg=--fail-sd-export"]);
    s.open_sample();
    let env = s.ok("tia_blocks", json!({"action":"export_simatic_sd","path":FB}));
    let d = &env["data"];
    assert_eq!(d["format"], "xml", "{env}");
    assert_eq!(d["requested_format"], "simatic_sd");
    assert_eq!(d["media_type"], "application/xml");
    assert_eq!(d["fallback"]["code"], "SD_FALLBACK_XML");
    let reason = d["fallback"]["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("OPENNESS_EXCEPTION: Error when calling method 'ExportAsDocuments'"),
        "{reason}"
    );
    assert_eq!(env["warnings"][0]["code"], "SD_FALLBACK_XML", "{env}");
    // The SimaticML export is a normal export of the session.
    let id = d["export_id"].as_str().unwrap();
    let r = s.ok("tia_exports", json!({"action":"read","export_id":id}));
    assert!(r["data"]["content"].as_str().unwrap().contains("FB_Motor"), "{r}");
}

#[test]
fn sd_export_errors_without_a_fallback() {
    let mut s = common::start(&["--fake-arg=--fail-sd-export"]);
    s.open_sample();
    // A missing block stays NOT_FOUND (no SimaticML attempt).
    s.err(
        "tia_blocks",
        json!({"action":"export_simatic_sd","path":"PLC_1/Program blocks/NoSuchBlock"}),
        "NOT_FOUND",
    );
}
