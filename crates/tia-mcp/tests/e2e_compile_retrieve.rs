//! T2 (fake worker), field log 2026-12-15:
//! * a compile message list that does not hold every message says so (`listing`, warning
//!   `COMPILE_MESSAGES_TRUNCATED`, `meta.truncated`) and lists errors first, then warnings, then info;
//! * a compile tells that the project is now modified and that saving is up to the person;
//! * a long `retrieve_archive` answers within the wait budget with `retrieve_in_progress`, keeps running,
//!   `status` reports it without asking the busy worker, and a later call or status gets the outcome.

mod common;

use std::time::{Duration, Instant};

use common::PLC;
use serde_json::{Value, json};

fn warning_codes(env: &Value) -> Vec<String> {
    env["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w["code"].as_str().map(str::to_owned))
        .collect()
}

fn hints(env: &Value) -> String {
    env["next_hints"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn compile_list_over_the_cap_lists_errors_first_and_says_it_is_incomplete() {
    // 2 errors, 30 warnings, 50 info, info generated first (like TIA's per-block lines).
    let mut s = common::start(&[
        "--mode",
        "edit",
        "--edit-strategy=direct",
        "--fake-arg=--compile-messages=2,30,50",
    ]);
    s.open_sample();
    let env = s.ok(
        "tia_blocks",
        json!({"action":"compile","path":PLC,"max_messages":10}),
    );
    let d = &env["data"];
    let msgs = d["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 10, "{env}");
    let sev: Vec<&str> = msgs.iter().map(|m| m["severity"].as_str().unwrap()).collect();
    assert_eq!(&sev[..2], ["error", "error"], "{sev:?}");
    assert!(sev[2..].iter().all(|s| *s == "warning"), "{sev:?}");
    let l = &d["listing"];
    assert_eq!(l["truncated"], true, "{l}");
    assert_eq!(l["max"], 10);
    assert_eq!(l["total"], json!({"error": 2, "warning": 30, "info": 50}), "{l}");
    assert_eq!(l["listed"], json!({"error": 2, "warning": 8, "info": 0}), "{l}");
    // TIA's own counts are kept as reported.
    assert_eq!(d["warnings"], 30);
    assert!(
        warning_codes(&env).contains(&"COMPILE_MESSAGES_TRUNCATED".to_owned()),
        "{env}"
    );
    assert_eq!(env["meta"]["truncated"], true, "{env}");
    // The diagnostics are the listed messages.
    assert_eq!(env["diagnostics"].as_array().unwrap().len(), 10);

    // severity=error: only errors, all of them, nothing admitted missing.
    let env = s.ok(
        "tia_blocks",
        json!({"action":"compile","path":PLC,"severity":"error"}),
    );
    let l = &env["data"]["listing"];
    assert_eq!(l["filter"], "error", "{l}");
    assert_eq!(l["truncated"], false, "{l}");
    assert_eq!(env["data"]["messages"].as_array().unwrap().len(), 2);
    assert_eq!(l["total"]["info"], 50);
    assert!(!warning_codes(&env).contains(&"COMPILE_MESSAGES_TRUNCATED".to_owned()));

    // Everything fits: TIA's order kept, not truncated.
    let env = s.ok("tia_blocks", json!({"action":"compile","path":PLC}));
    let l = &env["data"]["listing"];
    assert_eq!(l["truncated"], false, "{l}");
    assert_eq!(env["data"]["messages"][0]["severity"], "info", "{env}");
    assert_eq!(env["meta"]["truncated"], false);
}

#[test]
fn compile_says_the_project_is_modified_and_saving_is_up_to_the_person() {
    let mut s = common::start(&["--mode", "edit", "--edit-strategy=direct"]);
    s.open_sample();
    let env = s.ok("tia_blocks", json!({"action":"compile","path":PLC}));
    assert_eq!(env["data"]["project_modified"], true, "{env}");
    assert_eq!(env["data"]["unsaved_changes"], true, "{env}");
    let h = hints(&env);
    assert!(
        h.contains("compiling changed the compile state of the project open in TIA Portal")
            && h.contains("never saves on its own")
            && h.contains("up to the person"),
        "{h}"
    );
    // A dry run compiles nothing and claims nothing.
    let env = s.ok(
        "tia_blocks",
        json!({"action":"compile","path":PLC,"dry_run":true}),
    );
    assert!(env["data"].get("project_modified").is_none(), "{env}");
    // Edit strategy copy: the working copy is named.
    let mut s = common::start(&["--mode", "edit", "--edit-strategy=copy"]);
    s.open_sample();
    let env = s.ok("tia_blocks", json!({"action":"compile","path":PLC}));
    assert_eq!(env["data"]["project_modified"], true, "{env}");
    assert!(hints(&env).contains("working copy"), "{env}");
}

fn archive(s: &common::Server) -> (String, String) {
    let a = s.fixtures.join("LineA.zap21");
    std::fs::write(&a, br#"{"fake":"project"}"#).unwrap();
    (
        a.display().to_string(),
        s.fixtures.join("retrieved").display().to_string(),
    )
}

#[test]
fn long_retrieve_answers_in_progress_and_finishes_in_the_background() {
    let mut s = common::start_with_env(
        &[
            "--mode",
            "edit",
            "--fake-arg=--delay-first=session.retrieve_archive=4000",
        ],
        &[("TIA_MCP_EXPORT_WAIT_S", "1")],
    );
    s.ok("tia_session", json!({"action":"launch"}));
    let (a, t) = archive(&s);
    let args = json!({"action":"retrieve_archive","archive":a,"target_dir":t});
    let started = Instant::now();
    let env = s.ok("tia_session", args.clone());
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "answered within the wait budget"
    );
    let d = &env["data"];
    assert_eq!(d["status"], "retrieve_in_progress", "{env}");
    assert_eq!(d["state"], "running", "{env}");
    assert!(d["elapsed_s"].is_u64() && d["phase"].is_string(), "{env}");
    assert!(
        warning_codes(&env).contains(&"RETRIEVE_IN_PROGRESS".to_owned()),
        "{env}"
    );
    assert!(hints(&env).contains("continues in TIA Portal"), "{env}");

    // status answers at once from what the server knows and names the retrieve.
    let t0 = Instant::now();
    let st = s.ok("tia_session", json!({"action":"status"}));
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "status did not wait for the worker"
    );
    assert_eq!(st["data"]["busy"], "retrieve_archive", "{st}");
    assert_eq!(st["data"]["retrieve"]["state"], "running", "{st}");
    assert!(
        warning_codes(&st).contains(&"RETRIEVE_IN_PROGRESS".to_owned()),
        "{st}"
    );

    // Another call that needs the worker is refused fast and says why.
    let e = s.err("tia_project", json!({"action":"list_plc_software"}), "TIMEOUT");
    assert!(
        e["error"]["message"].as_str().unwrap().contains("retrieving"),
        "{e}"
    );

    // status reports the completion without repeating the retrieve.
    let mut done = None;
    for _ in 0..60 {
        let st = s.ok("tia_session", json!({"action":"status"}));
        if st["data"]["retrieve"]["state"] == "completed" {
            done = Some(st);
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let st = done.expect("the retrieve finished in the background");
    assert_eq!(st["data"]["retrieve"]["project"]["name"], "LineA", "{st}");
    assert_eq!(st["data"]["project"]["name"], "LineA", "{st}");
    // The same call again delivers the result (project open) once.
    let env = s.ok("tia_session", args);
    assert_eq!(env["data"]["project"]["name"], "LineA", "{env}");
    assert!(env["data"].get("status").is_none(), "{env}");
    let st = s.ok("tia_session", json!({"action":"status"}));
    assert!(st["data"].get("retrieve").is_none(), "delivered: {st}");
    // The project is usable.
    s.ok("tia_project", json!({"action":"list_plc_software"}));
}

#[test]
fn quick_retrieve_answers_directly_and_a_different_one_waits_its_turn() {
    let mut s = common::start_with_env(
        &[
            "--mode",
            "edit",
            "--fake-arg=--delay-first=session.retrieve_archive=3000",
        ],
        &[("TIA_MCP_EXPORT_WAIT_S", "1")],
    );
    s.ok("tia_session", json!({"action":"launch"}));
    let (a, t) = archive(&s);
    let env = s.ok(
        "tia_session",
        json!({"action":"retrieve_archive","archive":a,"target_dir":t}),
    );
    assert_eq!(env["data"]["status"], "retrieve_in_progress", "{env}");
    // A different retrieve while one runs: refused, the running one is named.
    let other = s.fixtures.join("LineB").display().to_string();
    let e = s.err(
        "tia_session",
        json!({"action":"retrieve_archive","archive":a,"target_dir":other}),
        "VALIDATION_FAILED",
    );
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .contains("another retrieve is running"),
        "{e}"
    );
    // Repeating the same call waits again and finally gets the project.
    let mut last = Value::Null;
    for _ in 0..30 {
        last = s.ok(
            "tia_session",
            json!({"action":"retrieve_archive","archive":a,"target_dir":t}),
        );
        if last["data"]["status"] != "retrieve_in_progress" {
            break;
        }
    }
    assert_eq!(last["data"]["project"]["name"], "LineA", "{last}");
}
