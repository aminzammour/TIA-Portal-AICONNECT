//! T2: showing objects in the TIA Portal editor (ADR-0018) against the fake worker —
//! `tia_session(action=show_in_editor | show_changes)`, the automatic opening after every
//! successful write (default on with a UI; `show:false`, `--no-auto-show`), headless sessions.

mod common;

use std::path::PathBuf;

use common::TABLE;
use serde_json::{Value, json};

const LAD: &str = "{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}\nFUNCTION \"T_Show\" : Void\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( \"Start\" )\n            Coil( \"MotorOn\" )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";
const BLOCK: &str = "PLC_1/Program blocks/T_Show";

/// `<fixtures>/Plant/Plant.ap21` (an empty file: the fake loads its sample project).
fn plant(s: &common::Server) -> PathBuf {
    let dir = s.fixtures.join("Plant");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Plant.ap21"), b"").unwrap();
    dir.join("Plant.ap21")
}

fn open(s: &mut common::Server, ui: bool) {
    let env = s.ok("tia_session", json!({"action":"launch","ui":ui}));
    assert_eq!(env["data"]["ui"], ui, "{env}");
    let p = plant(s);
    s.ok(
        "tia_session",
        json!({"action":"open_project","path":p.display().to_string()}),
    );
}

fn import_lad(s: &mut common::Server, extra: Value) -> Value {
    let mut args =
        json!({"action":"import_sd","plc":"PLC_1","name":"T_Show","document":LAD,"overwrite":true});
    if let (Value::Object(a), Value::Object(e)) = (&mut args, extra) {
        a.extend(e);
    }
    s.ok("tia_blocks", args)["data"].clone()
}

fn create_tag(s: &mut common::Server, name: &str, extra: Value) -> Value {
    let mut args = json!({"action":"create_tag","table":TABLE,"name":name,"datatype":"Bool"});
    if let (Value::Object(a), Value::Object(e)) = (&mut args, extra) {
        a.extend(e);
    }
    s.ok("tia_tags", args)["data"].clone()
}

fn warning_codes(env: &Value) -> Vec<String> {
    env["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn writes_open_their_objects_in_the_editor_and_show_changes_reopens_them() {
    let mut s = common::start(&["--mode", "edit"]);
    open(&mut s, true);

    // A LAD block write opens the block right away (default, no option needed).
    let d = import_lad(&mut s, json!({}));
    assert_eq!(d["shown_in_editor"], true, "{d}");
    assert_eq!(d["shown_paths"], json!([BLOCK]));
    // A tag write opens its table.
    let d = create_tag(&mut s, "T_S1", json!({}));
    assert_eq!(d["shown_in_editor"], true, "{d}");
    assert_eq!(d["shown_paths"], json!([TABLE]));
    // show:false per call.
    let d = create_tag(&mut s, "T_S2", json!({"show": false}));
    assert_eq!(d["shown_in_editor"], false);
    assert_eq!(d["shown_reason"], "disabled by show:false");
    // A dry run shows nothing and reports nothing.
    let d = create_tag(&mut s, "T_S3", json!({"dry_run": true}));
    assert!(d.get("shown_in_editor").is_none(), "{d}");

    // show_changes: the session's changed objects, newest first, once each.
    let env = s.ok("tia_session", json!({"action":"show_changes"}));
    let shown: Vec<&str> = env["data"]["shown"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["shown"].as_str().unwrap())
        .collect();
    assert_eq!(shown, [TABLE, BLOCK], "{env}");
    assert_eq!(env["data"]["total"], 2);
    assert_eq!(env["data"]["source"], "session_changes");
    // limit: the newest only, with a TRUNCATED warning.
    let env = s.ok("tia_session", json!({"action":"show_changes","limit":1}));
    assert_eq!(env["data"]["shown"][0]["shown"], TABLE);
    assert!(warning_codes(&env).contains(&"TRUNCATED".to_owned()), "{env}");
    // Explicit paths; a missing object is a warning, not a failure.
    let env = s.ok(
        "tia_session",
        json!({"action":"show_changes","paths":[BLOCK, "PLC_1/Program blocks/Nope"]}),
    );
    assert_eq!(env["data"]["shown"].as_array().unwrap().len(), 1);
    assert_eq!(warning_codes(&env), ["NOT_SHOWN"]);

    // show_in_editor: a tag opens its table; a device with a view; the project's network view.
    let env = s.ok(
        "tia_session",
        json!({"action":"show_in_editor","path": format!("{TABLE}/Start")}),
    );
    assert_eq!(env["data"]["shown"], TABLE);
    assert_eq!(env["data"]["kind"], "tag_table");
    assert_eq!(env["data"]["focused"], true, "{env}");
    let env = s.ok(
        "tia_session",
        json!({"action":"show_in_editor","path":"Devices/PLC_1","view":"device"}),
    );
    assert_eq!(env["data"]["kind"], "device");
    let env = s.ok("tia_session", json!({"action":"show_in_editor","view":"network"}));
    assert_eq!(env["data"]["kind"], "hw_editor");
    s.err(
        "tia_session",
        json!({"action":"show_in_editor","path":"PLC_1"}),
        "VALIDATION_FAILED",
    );
    // `show` belongs to writes only.
    s.err(
        "tia_blocks",
        json!({"action":"list","plc":"PLC_1","show":true}),
        "VALIDATION_FAILED",
    );
    s.err(
        "tia_tags",
        json!({"action":"create_tag","table":TABLE,"name":"X","datatype":"Bool","show":"yes"}),
        "VALIDATION_FAILED",
    );

    // Discard forgets the changes.
    s.ok("tia_session", json!({"action":"discard","confirm":true}));
    let env = s.ok("tia_session", json!({"action":"show_changes"}));
    assert_eq!(env["data"]["total"], 0);
}

#[test]
fn bulk_writes_open_at_most_five_editors() {
    let mut s = common::start(&["--mode", "edit"]);
    open(&mut s, true);
    let source: String = (1..=7)
        .map(|i| {
            format!(
                "FUNCTION \"T_Fc{i}\" : Int\n{{ S7_Optimized_Access := 'TRUE' }}\nVERSION : 0.1\nBEGIN\n\t#T_Fc{i} := {i};\nEND_FUNCTION\n\n"
            )
        })
        .collect();
    let env = s.ok(
        "tia_blocks",
        json!({"action":"create_from_source","plc":"PLC_1","file_name":"T_Many.scl","source":source}),
    );
    let d = &env["data"];
    assert_eq!(d["generated"].as_array().unwrap().len(), 7, "{d}");
    assert_eq!(d["shown_in_editor"], true);
    assert_eq!(d["shown_paths"].as_array().unwrap().len(), 5);
    assert_eq!(d["not_shown_paths"].as_array().unwrap().len(), 2);
}

#[test]
fn headless_session_reports_no_ui_without_failing_the_write() {
    let mut s = common::start(&["--mode", "edit"]);
    open(&mut s, false);
    let d = import_lad(&mut s, json!({}));
    assert_eq!(d["changed"], true);
    assert_eq!(d["shown_in_editor"], false);
    assert!(d["shown_reason"].as_str().unwrap().starts_with("no_ui"), "{d}");
    let d = create_tag(&mut s, "T_H1", json!({}));
    assert_eq!(d["shown_in_editor"], false);
    let env = s.err(
        "tia_session",
        json!({"action":"show_in_editor","path":BLOCK}),
        "UNSUPPORTED_BY_API",
    );
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("ui=true"),
        "{env}"
    );
    s.err(
        "tia_session",
        json!({"action":"show_changes"}),
        "UNSUPPORTED_BY_API",
    );
}

#[test]
fn no_auto_show_flag_and_readonly_mode() {
    let mut s = common::start(&["--mode", "edit", "--no-auto-show"]);
    open(&mut s, true);
    let d = import_lad(&mut s, json!({}));
    assert_eq!(d["shown_in_editor"], false);
    assert_eq!(d["shown_reason"], "disabled by --no-auto-show");
    let d = create_tag(&mut s, "T_N1", json!({"show": true}));
    assert_eq!(d["shown_in_editor"], true, "{d}");

    // Readonly: showing is class R.
    let mut s = common::start(&[]);
    s.ok("tia_session", json!({"action":"launch","ui":true}));
    let p = s.sample_path();
    s.ok("tia_session", json!({"action":"open_project","path":p}));
    let env = s.ok(
        "tia_session",
        json!({"action":"show_in_editor","path":"PLC_1/PLC data types/UDT_Motor"}),
    );
    assert_eq!(env["data"]["kind"], "plc_type");
}

#[test]
fn show_in_editor_brings_tia_to_the_front_and_lists_callers_from_a_cached_set() {
    // ADR-0018 amendment 2026-12-15.
    let mut s = common::start(&["--mode", "edit"]);
    open(&mut s, true);
    const FB: &str = "PLC_1/Program blocks/Motors/FB_Motor";
    // focus:false: measured, nothing forced (the fake TIA is not in front yet).
    let env = s.ok(
        "tia_session",
        json!({"action":"show_in_editor","path":FB,"focus":false}),
    );
    let d = &env["data"];
    assert_eq!(d["focused"], false, "{env}");
    assert_eq!(d["foreground"]["requested"], false);
    assert!(d.get("used_by").is_none(), "no export set yet: {env}");
    // Default: brought to the front.
    let env = s.ok("tia_session", json!({"action":"show_in_editor","path":FB}));
    let d = &env["data"];
    assert_eq!(d["focused"], true, "{env}");
    assert_eq!(d["foreground"]["method"], "set_foreground");
    // With an export set of PLC_1 in the session, a block lists where it is used (no TIA call).
    s.ok("tia_code", json!({"action":"call_graph","plc":"PLC_1"}));
    let env = s.ok("tia_session", json!({"action":"show_in_editor","path":FB}));
    let d = &env["data"];
    let used = d["used_by"].as_array().unwrap_or_else(|| panic!("{env}"));
    assert!(d["used_by_total"].as_u64().unwrap() >= used.len() as u64, "{env}");
    assert!(!used.is_empty(), "{env}");
    assert!(
        used.iter()
            .all(|u| u["block"].is_string() && u["kind"].is_string()),
        "{env}"
    );
    // The fake sample: DB_Motor1 is the instance DB of FB_Motor.
    assert!(
        used.iter()
            .any(|u| u["block"] == "DB_Motor1" && u["kind"] == "instance_db"),
        "{env}"
    );
    assert!(d["used_by_source"]["set_id"].is_string(), "{env}");
    assert_eq!(d["foreground"]["method"], "already");
    // show_changes focuses once, on the last editor, and reports it at the top.
    import_lad(&mut s, json!({"show": false}));
    let env = s.ok("tia_session", json!({"action":"show_changes"}));
    assert_eq!(env["data"]["focused"], true, "{env}");
    assert!(env["data"]["shown"][0].get("focused").is_none(), "{env}");
    // Auto-show after a write reports it too.
    let d = create_tag(&mut s, "T_F1", json!({}));
    assert_eq!(d["focused"], true, "{d}");
    s.err(
        "tia_session",
        json!({"action":"show_in_editor","path":FB,"focus":"yes"}),
        "VALIDATION_FAILED",
    );
}
