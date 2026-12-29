//! T2 (fake worker) for M6: the generic object layer writes with the class gate of
//! policy/method-classes.toml (AC-082), the library actions and the data actions (AC-031).

mod common;

use common::{FB, TABLE};
use serde_json::json;

const FC: &str = "PLC_1/Program blocks/FC_Scale";

#[test]
fn ac082_invoke_class_comes_from_the_resolved_member() {
    let mut s = common::start(&[]);
    s.open_sample();
    // Property read: class R, allowed in readonly.
    let env = s.ok("tia_object", json!({"action":"invoke","path":FB,"method":"Name"}));
    assert_eq!(env["data"]["class"], "R");
    assert_eq!(
        env["data"]["member_id"],
        "P:Siemens.Engineering.SW.Blocks.PlcBlock.Name"
    );
    assert_eq!(env["data"]["result"], "FB_Motor");
    assert_eq!(env["data"]["invoked"], true);
    // Composition method classified R.
    let env = s.ok(
        "tia_object",
        json!({"action":"invoke","path":"PLC_1/Program blocks/Motors","composition":"Blocks","method":"Find","args":["FB_Motor"]}),
    );
    assert_eq!(env["data"]["class"], "R");
    assert_eq!(env["data"]["result"]["path"], FB);
    // Dry run of a class X member is allowed in readonly and reports the class.
    let env = s.ok(
        "tia_object",
        json!({"action":"invoke","path":FC,"method":"Delete","dry_run":true}),
    );
    assert_eq!(env["data"]["class"], "X");
    assert_eq!(env["data"]["invoked"], false);
    // Calling it in readonly is PERMISSION_MODE.
    s.err(
        "tia_object",
        json!({"action":"invoke","path":FC,"method":"Delete","confirm":true}),
        "PERMISSION_MODE",
    );
    // set_attributes is W: refused in readonly.
    s.err(
        "tia_object",
        json!({"action":"set_attributes","path":FC,"values":{"Number":7}}),
        "PERMISSION_MODE",
    );
    // Unknown members are NOT_FOUND, never a silent no-op.
    s.err(
        "tia_object",
        json!({"action":"invoke","path":FC,"method":"NoSuchMember","dry_run":true}),
        "NOT_FOUND",
    );
}

#[test]
fn ac082_class_x_needs_confirm_and_runs_after_a_snapshot_in_edit_mode() {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    s.err(
        "tia_object",
        json!({"action":"invoke","path":FC,"method":"Delete"}),
        "CONFIRMATION_REQUIRED",
    );
    let env = s.ok(
        "tia_object",
        json!({"action":"invoke","path":FC,"method":"Delete","confirm":true}),
    );
    assert_eq!(env["data"]["class"], "X");
    assert_eq!(env["data"]["invoked"], true);
    assert!(env["data"]["snapshot_id"].is_string(), "{env}");
    s.err("tia_object", json!({"action":"describe","path":FC}), "NOT_FOUND");
    // Attribute write (W) with read back; passwords are refused before any worker call.
    let env = s.ok(
        "tia_object",
        json!({"action":"set_attributes","path":FB,"values":{"AutoNumber":false,"Number":9}}),
    );
    assert_eq!(env["data"]["values"]["Number"], 9);
    s.err(
        "tia_object",
        json!({"action":"set_attributes","path":FB,"values":{"KnowHowPassword":"x"}}),
        "VALIDATION_FAILED",
    );
    // A $file argument outside the allowed roots is refused by the path guard.
    s.err(
        "tia_object",
        json!({"action":"invoke","path":FB,"method":"Export","args":[{"$file":"C:\\Windows\\x.xml"},"WithDefaults"]}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn ac082_embedded_policy_marks_unclassified_members() {
    // The fake resolves `Delete` of a tag to an id with an explicit pattern; a property read is
    // always R; nothing in the fake is unclassified, so the warning is checked on the pure
    // function (m6.rs unit test) and here only the presence of the `classified` flag.
    let mut s = common::start(&[]);
    s.open_sample();
    let env = s.ok(
        "tia_object",
        json!({"action":"invoke","path":format!("{TABLE}/Start"),"method":"Delete","dry_run":true}),
    );
    assert_eq!(env["data"]["classified"], true);
    assert_eq!(env["data"]["class"], "X");
}

#[test]
fn libraries_list_open_master_copy_and_instantiate() {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    let env = s.ok("tia_lib", json!({"action":"list_libraries"}));
    assert_eq!(env["data"]["libraries"][0]["name"], "Project library");
    let global = env["data"]["available"][0]["name"].as_str().unwrap().to_owned();
    let env = s.ok("tia_lib", json!({"action":"open_global","name":global}));
    assert_eq!(env["data"]["read_only"], true);
    let lib = env["data"]["path"].as_str().unwrap().to_owned();
    let env = s.ok("tia_lib", json!({"action":"list_types","library":lib}));
    assert!(!env["data"]["types"].as_array().unwrap().is_empty());
    // Master copy of a block, then a copy of it in another group after deleting the source.
    let env = s.ok("tia_lib", json!({"action":"create_master_copy","source":FC}));
    assert_eq!(env["data"]["path"], "Project library/Master copies/FC_Scale");
    s.err(
        "tia_lib",
        json!({"action":"create_master_copy","source":FC}),
        "ALREADY_EXISTS",
    );
    s.err(
        "tia_lib",
        json!({"action":"instantiate","source":"Project library/Master copies/FC_Scale","target":"PLC_1/Program blocks/Motors"}),
        "ALREADY_EXISTS",
    );
    s.ok("tia_blocks", json!({"action":"delete","path":FC,"confirm":true}));
    let env = s.ok(
        "tia_lib",
        json!({"action":"instantiate","source":"Project library/Master copies/FC_Scale","target":"PLC_1/Program blocks/Motors"}),
    );
    assert_eq!(env["data"]["created"][0], "PLC_1/Program blocks/Motors/FC_Scale");
    // open_global by file goes through the path guard.
    s.err(
        "tia_lib",
        json!({"action":"open_global","file":"C:\\Windows\\x.al21"}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn ac031_data_actions_round_trip_on_the_fake() {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    let src = "TYPE \"U_T2\"\nVERSION : 0.1\n   STRUCT\n      A : Int;\n   END_STRUCT;\n\nEND_TYPE\n";
    let env = s.ok("tia_udt", json!({"action":"create","plc":"PLC_1","source":src}));
    assert_eq!(env["data"]["generated"][0], "PLC_1/PLC data types/U_T2");
    let env = s.ok(
        "tia_udt",
        json!({"action":"export","path":"PLC_1/PLC data types/U_T2"}),
    );
    let id = env["data"]["export_id"].as_str().unwrap().to_owned();
    let sha = env["data"]["sha256"].clone();
    s.err(
        "tia_udt",
        json!({"action":"delete","path":"PLC_1/PLC data types/U_T2"}),
        "CONFIRMATION_REQUIRED",
    );
    s.ok(
        "tia_udt",
        json!({"action":"delete","path":"PLC_1/PLC data types/U_T2","confirm":true}),
    );
    s.ok("tia_udt", json!({"action":"import","plc":"PLC_1","export_id":id}));
    let env = s.ok(
        "tia_udt",
        json!({"action":"export","path":"PLC_1/PLC data types/U_T2"}),
    );
    assert_eq!(env["data"]["sha256"], sha);
    // document and export_id are exclusive.
    s.err(
        "tia_udt",
        json!({"action":"import","plc":"PLC_1"}),
        "VALIDATION_FAILED",
    );
    // Constants.
    s.ok(
        "tia_tags",
        json!({"action":"create_constant","table":TABLE,"name":"C_T2","datatype":"Int","value":"1"}),
    );
    let env = s.ok(
        "tia_object",
        json!({"action":"set_attributes","path":format!("{TABLE}/C_T2"),"values":{"Value":"2"}}),
    );
    assert_eq!(env["data"]["values"]["Value"], "2");
    let env = s.ok("tia_tags", json!({"action":"list_constants","table":TABLE}));
    assert_eq!(env["data"]["constants"][0]["value"], "2");
    s.ok(
        "tia_tags",
        json!({"action":"delete_constant","table":TABLE,"name":"C_T2","confirm":true}),
    );
    // DB: create, start values, interface.
    let db = "DATA_BLOCK \"D_T2\"\nVERSION : 0.1\n   VAR \n      X : Int := 1;\n   END_VAR\nBEGIN\nEND_DATA_BLOCK\n";
    s.ok(
        "tia_db",
        json!({"action":"create_global","plc":"PLC_1","source":db}),
    );
    s.ok(
        "tia_db",
        json!({"action":"set_start_values","path":"PLC_1/Program blocks/D_T2","values":{"X":"5"}}),
    );
    let env = s.ok(
        "tia_db",
        json!({"action":"read_interface","path":"PLC_1/Program blocks/D_T2"}),
    );
    assert!(env["data"].to_string().contains("\"5\""), "{env}");
    s.ok(
        "tia_db",
        json!({"action":"delete","path":"PLC_1/Program blocks/D_T2","confirm":true}),
    );
}

/// ADR-0026: class-D members (OnlineProvider.GoOnline / GoOffline, ...) are never invoked through the generic layer, in
/// any mode and with any token: PERMISSION_MODE naming the typed action; the dry run says so (invocable:false); and
/// tia_server(issue_token) for tia_object.invoke explains that it takes no token.
#[test]
fn adr0026_class_d_members_are_refused_with_the_typed_action() {
    for extra in [
        &[][..],
        &["--mode", "edit"][..],
        &["--mode", "online", "--allowed-target", "plcsim:tia-mcp-sim"][..],
    ] {
        let mut s = common::start(extra);
        s.open_sample();
        let env = s.ok(
            "tia_online",
            json!({"action":"download_check","plc":"PLC_1","target":{"kind":"plcsim","instance":"tia-mcp-sim"}}),
        );
        let cpu = env["data"]["configuration"]["cpu"].as_str().unwrap().to_owned();
        let call = |method: &str, dry: bool| json!({"action":"invoke","path":cpu,"service":"OnlineProvider","method":method,"dry_run":dry});
        for (method, typed) in [
            ("GoOnline", "tia_online(action=go_online)"),
            ("GoOffline", "tia_online(action=go_offline)"),
        ] {
            let env = s.ok("tia_object", call(method, true));
            assert_eq!(env["data"]["class"], "D", "{env}");
            assert_eq!(env["data"]["invocable"], false, "{env}");
            assert_eq!(env["data"]["invoked"], false, "{env}");
            assert!(
                env["warnings"].to_string().contains("CLASS_D_NOT_INVOCABLE"),
                "{env}"
            );
            let env = s.err("tia_object", call(method, false), "PERMISSION_MODE");
            let e = &env["error"];
            assert!(e["message"].as_str().unwrap().contains(typed), "{env}");
            assert!(e["hint"].as_str().unwrap().contains(typed), "{env}");
            let mut with_token = call(method, false);
            with_token["token"] = json!("t-anything");
            with_token["confirm"] = json!(true);
            s.err("tia_object", with_token, "PERMISSION_MODE");
        }
        if extra.contains(&"online") {
            let env = s.err(
                "tia_server",
                json!({"action":"issue_token","tool":"tia_object","arguments":call("GoOnline", false)}),
                "VALIDATION_FAILED",
            );
            assert!(
                env["error"]["hint"].as_str().unwrap().contains("go_online"),
                "{env}"
            );
        }
    }
}
