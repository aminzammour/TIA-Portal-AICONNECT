//! AC-002 (default readonly, writes ⇒ PERMISSION_MODE; edit mode works; X needs confirm) and
//! AC-094 (audit log without source/secrets; path traversal rejected).

mod common;

use common::{FB, TABLE};
use serde_json::{Value, json};

fn create(name: &str) -> Value {
    json!({"action":"create_tag","table":TABLE,"name":name,"datatype":"Bool","address":"%M10.0"})
}

#[test]
fn ac002_default_mode_is_readonly_and_denies_writes() {
    let mut s = common::start(&[]);
    s.open_sample();
    let env = s.err("tia_tags", create("NewTag"), "PERMISSION_MODE");
    common::assert_envelope(&env);
    // ADR-0029: the person switches the running server (no restart).
    let hint = env["error"]["hint"].as_str().unwrap();
    assert!(
        hint.contains("config set mode edit --pid") && hint.contains("no restart"),
        "{hint}"
    );
    s.err(
        "tia_tags",
        json!({"action":"delete_tag","table":TABLE,"name":"Start","confirm":true}),
        "PERMISSION_MODE",
    );
    s.err(
        "tia_blocks",
        json!({"action":"compile","path":"PLC_1"}),
        "PERMISSION_MODE",
    );
    s.err("tia_session", json!({"action":"save"}), "PERMISSION_MODE");
    // Nothing changed.
    let tags = s.ok("tia_tags", json!({"action":"list_tags","table":TABLE}));
    let names: Vec<&str> = tags["data"]["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(!names.contains(&"NewTag"));
    assert!(names.contains(&"Start"));
}

#[test]
fn ac002_mode_from_env_cannot_be_raised_by_the_agent() {
    let mut s = common::start_with_env(&[], &[("TIA_MCP_MODE", "readonly")]);
    let env = s.ok("tia_server", json!({"action":"info"}));
    assert_eq!(env["data"]["mode"], "readonly");
    // There is no action to change the mode; an unknown field is a validation error.
    s.err(
        "tia_server",
        json!({"action":"info","mode":"edit"}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn ac002_edit_mode_allows_writes_and_destructive_needs_confirm() {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    let env = s.ok("tia_tags", create("NewTag"));
    assert_eq!(env["data"]["changed"], true);
    assert_eq!(env["data"]["tag"]["name"], "NewTag");

    let del = json!({"action":"delete_tag","table":TABLE,"name":"NewTag"});
    let env = s.err("tia_tags", del.clone(), "CONFIRMATION_REQUIRED");
    assert!(env["error"]["hint"].as_str().unwrap().contains("confirm:true"));

    let mut confirmed = del;
    confirmed["confirm"] = json!(true);
    let env = s.ok("tia_tags", confirmed);
    assert_eq!(env["data"]["changed"], true);
    assert!(
        env["data"]["snapshot_id"].as_str().is_some(),
        "X takes a snapshot first: {env}"
    );

    let env = s.ok("tia_blocks", json!({"action":"compile","path":"PLC_1"}));
    assert!(env["data"]["state"].is_string());
    s.ok("tia_session", json!({"action":"save"}));
}

#[test]
fn ac094_path_traversal_and_outside_roots_are_rejected() {
    let mut s = common::start(&[]);
    s.ok("tia_session", json!({"action":"launch"}));
    let sep = std::path::MAIN_SEPARATOR;
    let traversal = format!("{}{sep}..{sep}..{sep}Sample.ap21", s.fixtures.display());
    let outside = std::env::temp_dir().join("elsewhere").join("Sample.ap21");
    for p in [
        traversal,
        outside.display().to_string(),
        "Sample.ap21".to_owned(),
        String::new(),
    ] {
        let env = s.err(
            "tia_session",
            json!({"action":"open_project","path":p}),
            "VALIDATION_FAILED",
        );
        common::assert_envelope(&env);
    }
    let dir_escape = format!("{}{sep}..", s.fixtures.display());
    s.err(
        "tia_session",
        json!({"action":"create_project","dir":format!("{dir_escape}{sep}..{sep}..{sep}x"),"name":"P"}),
        "PERMISSION_MODE",
    );
    // Inside the root works.
    let p = s.sample_path();
    s.ok("tia_session", json!({"action":"open_project","path":p}));
}

#[test]
fn ac094_create_project_dir_is_guarded_in_edit_mode() {
    let mut s = common::start(&["--mode", "edit"]);
    s.ok("tia_session", json!({"action":"launch"}));
    let sep = std::path::MAIN_SEPARATOR;
    let escape = format!("{}{sep}..{sep}..{sep}x", s.fixtures.display());
    s.err(
        "tia_session",
        json!({"action":"create_project","dir":escape,"name":"P"}),
        "VALIDATION_FAILED",
    );
    let inside = s.fixtures.join("new").display().to_string();
    let env = s.ok(
        "tia_session",
        json!({"action":"create_project","dir":inside,"name":"P","dry_run":true}),
    );
    assert_eq!(env["data"]["dry_run"], true);
}

#[test]
fn retrieve_archive_needs_edit_mode_and_guards_both_paths() {
    let sep = std::path::MAIN_SEPARATOR;
    // readonly refuses (class W), before any path is looked at.
    let mut s = common::start(&[]);
    s.ok("tia_session", json!({"action":"launch"}));
    let archive = s.fixtures.join("Plant.zap21");
    std::fs::write(&archive, br#"{"fake":"project"}"#).unwrap();
    let target = s.fixtures.join("retrieved").display().to_string();
    let args =
        json!({"action":"retrieve_archive","archive":archive.display().to_string(),"target_dir":target});
    let env = s.err("tia_session", args.clone(), "PERMISSION_MODE");
    common::assert_envelope(&env);
    drop(s);

    let mut s = common::start(&["--mode", "edit"]);
    s.ok("tia_session", json!({"action":"launch"}));
    let archive = s.fixtures.join("Plant.zap21");
    std::fs::write(&archive, br#"{"fake":"project"}"#).unwrap();
    let archive = archive.display().to_string();
    let target = s.fixtures.join("retrieved");
    let outside = std::env::temp_dir().join("elsewhere");
    // Archive outside the roots, archive escaping by traversal, target outside the roots.
    for (a, t) in [
        (
            outside.join("Plant.zap21").display().to_string(),
            target.display().to_string(),
        ),
        (
            format!("{}{sep}..{sep}..{sep}Plant.zap21", s.fixtures.display()),
            target.display().to_string(),
        ),
        (archive.clone(), outside.join("retrieved").display().to_string()),
        (
            archive.clone(),
            format!("{}{sep}..{sep}..{sep}r", s.fixtures.display()),
        ),
    ] {
        let env = s.err(
            "tia_session",
            json!({"action":"retrieve_archive","archive":a,"target_dir":t}),
            "VALIDATION_FAILED",
        );
        common::assert_envelope(&env);
    }
    assert!(!target.exists());
    // Inside the roots: retrieved and opened; the archive is untouched.
    let env = s.ok(
        "tia_session",
        json!({"action":"retrieve_archive","archive":archive,"target_dir":target.display().to_string()}),
    );
    assert_eq!(env["data"]["project"]["name"], "Plant");
    assert_eq!(env["data"]["upgraded"], false);
    assert_eq!(env["data"]["source_version"], "V21");
    assert!(target.join("Plant.ap21").is_file());
    assert!(std::path::Path::new(&archive).is_file());
}

#[test]
fn ac094_audit_log_has_no_source_or_secrets() {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    // A secret in an (invalid) argument and a source export.
    s.err(
        "tia_session",
        json!({"action":"open_project","path":"x","password":"hunter2-secret"}),
        "VALIDATION_FAILED",
    );
    let env = s.ok("tia_blocks", json!({"action":"export_source","path":FB}));
    let id = env["data"]["export_id"].as_str().unwrap().to_owned();
    let src = s.ok("tia_exports", json!({"action":"read","export_id":id}));
    let body = src["data"]["content"].as_str().unwrap().to_owned();
    assert!(body.len() > 20, "{body}");
    s.ok(
        "tia_tags",
        json!({"action":"create_tag","table":TABLE,"name":"Aud","datatype":"Bool","comment":"c"}),
    );

    let lines = s.audit_lines();
    assert!(lines.len() >= 6, "{lines:?}");
    let all = lines.join("\n");
    assert!(
        !all.contains("hunter2-secret"),
        "secret leaked into the audit log"
    );
    // No line of the exported source appears in the audit log.
    for l in body.lines().map(str::trim).filter(|l| l.len() > 12) {
        assert!(!all.contains(l), "source line `{l}` leaked into the audit log");
    }
    for l in &lines {
        let v: Value = serde_json::from_str(l).unwrap();
        for k in ["ts", "session_id", "tool", "action", "class", "ok", "elapsed_ms"] {
            assert!(v.get(k).is_some(), "audit line without {k}: {l}");
        }
    }
    let codes: Vec<Value> = lines
        .iter()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["error_code"].clone())
        .collect();
    assert!(codes.contains(&json!("VALIDATION_FAILED")));
}
