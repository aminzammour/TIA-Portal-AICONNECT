//! T2: tag table files, bulk tag creation / updates with the conflict report, multilingual tag
//! comments and I/O addresses (docs/worker-protocol.md §6.9) against the fake worker, edit strategy
//! direct (ADR-0020). The same flow runs on real TIA as tests/scenarios/t3-tags-io.yaml.

mod common;

use common::{PLC, TABLE};
use serde_json::{Value, json};

fn direct() -> common::Server {
    let mut s = common::start(&["--mode", "edit", "--edit-strategy=direct"]);
    s.open_sample();
    s
}

fn tags(s: &mut common::Server) -> Vec<(String, String, String)> {
    s.ok("tia_tags", json!({"action":"list_tags","table":TABLE}))["data"]["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["name"].as_str().unwrap().to_owned(),
                t["datatype"].as_str().unwrap().to_owned(),
                t["address"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect()
}

fn codes(env: &Value) -> Vec<String> {
    env["diagnostics"]
        .as_array()
        .map(|d| {
            d.iter()
                .map(|x| x["code"].as_str().unwrap_or("").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn bulk_create_reports_conflicts_and_is_all_or_nothing() {
    let mut s = direct();
    let before = tags(&mut s);
    // A name already in the PLC refuses the whole call, nothing is written.
    let env = s.err(
        "tia_tags",
        json!({"action":"create_tags_bulk","table":TABLE,"tags":[
            {"name":"New_1","datatype":"Bool","address":"%M100.0"},
            {"name":"Start","datatype":"Bool","address":"%M100.1"}
        ]}),
        "VALIDATION_FAILED",
    );
    assert!(codes(&env).contains(&"name_exists".to_owned()), "{env}");
    assert_eq!(tags(&mut s), before);
    // Duplicate names inside the request too.
    let env = s.err(
        "tia_tags",
        json!({"action":"create_tags_bulk","table":TABLE,"tags":[
            {"name":"Twice","datatype":"Bool"},{"name":"Twice","datatype":"Int"}
        ]}),
        "VALIDATION_FAILED",
    );
    assert!(codes(&env).contains(&"duplicate_name".to_owned()), "{env}");
    // An address already used is a warning; dry_run writes nothing.
    let args = json!({"action":"create_tags_bulk","table":TABLE,"dry_run":true,"tags":[
        {"name":"Alias_Start","datatype":"Bool","address":"%I0.0"},
        {"name":"Level","datatype":"Int","address":"%MW20","comments":{"de-DE":"Füllstand"}}
    ]});
    let env = s.ok("tia_tags", args.clone());
    assert_eq!(env["data"]["conflicts"][0]["kind"], "duplicate_address", "{env}");
    assert_eq!(env["warnings"][0]["code"], "TAG_ADDRESS_CONFLICT", "{env}");
    assert_eq!(tags(&mut s), before);
    // Refused calls and dry runs leave the open project without unsaved changes (ADR-0020).
    assert_ne!(env["data"]["unsaved_changes"], true, "{env}");
    let st = s.ok("tia_session", json!({"action":"status"}));
    assert_eq!(st["data"]["unsaved_changes"], false, "{st}");
    let mut real = args;
    real["dry_run"] = json!(false);
    let env = s.ok("tia_tags", real);
    assert_eq!(env["data"]["created"], json!(["Alias_Start", "Level"]), "{env}");
    assert_eq!(tags(&mut s).len(), before.len() + 2);
    // Limits.
    s.err(
        "tia_tags",
        json!({"action":"create_tags_bulk","table":TABLE,"tags":[]}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn set_tag_in_place_with_multilingual_comments_and_bulk() {
    let mut s = direct();
    let env = s.ok(
        "tia_tags",
        json!({"action":"set_tag","table":TABLE,"name":"Start","address":"%I1.0",
               "comment":"Start button","comments":{"de-DE":"Starttaster"},"writable":false}),
    );
    let t = &env["data"]["tag"];
    assert_eq!(t["address"], "%I1.0", "{env}");
    assert_eq!(t["comments"]["de-DE"], "Starttaster", "{env}");
    assert_eq!(t["comments"]["en-US"], "Start button", "{env}");
    // A culture that is not a project language.
    s.err(
        "tia_tags",
        json!({"action":"set_tag","table":TABLE,"name":"Start","comments":{"xx-XX":"?"}}),
        "VALIDATION_FAILED",
    );
    // Bulk: one bad tag ⇒ nothing changes.
    let before = tags(&mut s);
    s.err(
        "tia_tags",
        json!({"action":"set_tags_bulk","table":TABLE,"tags":[
            {"name":"Stop","address":"%I1.1"},{"name":"Missing","address":"%I1.2"}
        ]}),
        "VALIDATION_FAILED",
    );
    assert_eq!(tags(&mut s), before);
    let env = s.ok(
        "tia_tags",
        json!({"action":"set_tags_bulk","table":TABLE,"tags":[
            {"name":"Stop","address":"%I1.1"},{"name":"MotorOn","comment":"Motor"}
        ]}),
    );
    assert_eq!(env["data"]["changed"], true, "{env}");
    assert!(tags(&mut s).contains(&("Stop".into(), "Bool".into(), "%I1.1".into())));
    s.ok(
        "tia_tags",
        json!({"action":"rename_tag","table":TABLE,"name":"Stop","new_name":"Stop_PB"}),
    );
    assert!(tags(&mut s).iter().any(|t| t.0 == "Stop_PB"));
}

#[test]
fn export_and_import_a_tag_table() {
    let mut s = direct();
    let env = s.ok("tia_tags", json!({"action":"export_table","table":TABLE}));
    let id = env["data"]["export_id"].as_str().unwrap().to_owned();
    let text = s.ok("tia_exports", json!({"action":"read","export_id":id}))["data"]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text.contains("SW.Tags.PlcTagTable"), "{text}");
    // Same table again without overwrite: ALREADY_EXISTS; with overwrite it needs confirm.
    s.err(
        "tia_tags",
        json!({"action":"import_table","plc":PLC,"export_id":id}),
        "ALREADY_EXISTS",
    );
    let env = s.call(
        "tia_tags",
        json!({"action":"import_table","plc":PLC,"export_id":id,"overwrite":true}),
    );
    assert_eq!(env["ok"], false, "{env}");
    let before = tags(&mut s);
    s.ok(
        "tia_tags",
        json!({"action":"import_table","plc":PLC,"export_id":id,"overwrite":true,"confirm":true}),
    );
    assert_eq!(tags(&mut s), before);
    // The same tags under another table name collide with the default table: refused.
    let copy = text.replace("<Name>Default tag table</Name>", "<Name>Copy</Name>");
    assert_ne!(copy, text, "export carries the table name");
    let env = s.err(
        "tia_tags",
        json!({"action":"import_table","plc":PLC,"document":copy}),
        "VALIDATION_FAILED",
    );
    assert!(codes(&env).contains(&"name_exists".to_owned()), "{env}");
    // A new table from a file in the allowed roots.
    let fresh = copy
        .replace(">MotorOn<", ">Q_Motor<")
        .replace(">Start<", ">I_Start<")
        .replace(">Stop<", ">I_Stop<");
    let file = s.fixtures.join("io.xml");
    std::fs::write(&file, &fresh).unwrap();
    let env = s.ok(
        "tia_tags",
        json!({"action":"import_table","plc":PLC,"file":file.display().to_string()}),
    );
    assert_eq!(env["data"]["table_name"], "Copy", "{env}");
    // Every address is already used by the default table: warnings, not errors.
    assert!(!env["data"]["conflicts"].as_array().unwrap().is_empty(), "{env}");
    // Outside the allowed roots.
    let outside = s.tmp.path().join("io.xml");
    std::fs::write(&outside, &fresh).unwrap();
    let env = s.call(
        "tia_tags",
        json!({"action":"import_table","plc":PLC,"file":outside.display().to_string()}),
    );
    assert_eq!(env["ok"], false, "{env}");
}

#[test]
fn io_addresses_list_and_set() {
    let mut s = direct();
    s.ok(
        "tia_hw",
        json!({"action":"create_device","type_identifier":"OrderNumber:6ES7 155-6AU01-0BN0/V4.2","name":"ET_1"}),
    );
    for (t, n, pos) in [
        ("OrderNumber:6ES7 131-6BF01-0BA0/V0.0", "DI_1", 1),
        ("OrderNumber:6ES7 132-6BF01-0BA0/V0.0", "DQ_1", 2),
    ] {
        s.ok(
            "tia_hw",
            json!({"action":"plug_module","parent":"Devices/ET_1/Rack_0","type_identifier":t,"name":n,"position":pos}),
        );
    }
    let env = s.ok("tia_hw", json!({"action":"list_addresses","path":"Devices/ET_1"}));
    let a = env["data"]["addresses"].as_array().unwrap();
    assert_eq!(a.len(), 2, "{env}");
    assert_eq!(a[0]["item"], "Devices/ET_1/DI_1/DI_1");
    assert_eq!(a[0]["io_type"], json!(["input"]));
    let env = s.ok(
        "tia_hw",
        json!({"action":"set_attributes","path":"Devices/ET_1/DI_1/DI_1","scope":"address","index":0,
               "values":[{"name":"StartAddress","value":10}]}),
    );
    assert_eq!(env["data"]["readback"]["StartAddress"], 10, "{env}");
    let env = s.ok(
        "tia_hw",
        json!({"action":"describe","path":"Devices/ET_1/DI_1/DI_1"}),
    );
    assert_eq!(env["data"]["addresses"][0]["start_address"], 10, "{env}");
}
