//! T2 (AC-063): `tia_hw(action=plan|apply)` against the fake worker — plan → apply → oracle clean and a
//! converged re-plan; `PLAN_STALE` after an interleaved write; a failing change rolls the project back to the
//! exact pre-apply hash; compile errors roll back; deletes / risks need confirm; readonly refuses apply.
//! Type identifiers come from `catalog_search` (never written here).

mod common;

use serde_json::{Value, json};

struct Types {
    cpu: String,
    im: String,
    di: String,
    dq: String,
}

fn first_type(s: &mut common::Server, filter: &str, compatible_with: Option<&str>) -> String {
    let mut args = json!({"action":"catalog_search","filter":filter});
    if let Some(c) = compatible_with {
        args["compatible_with"] = json!(c);
    }
    let env = s.ok("tia_hw", args);
    env["data"]["entries"][0]["type_identifier"]
        .as_str()
        .unwrap_or_else(|| panic!("no catalog entry for {filter}: {env}"))
        .to_owned()
}

fn types(s: &mut common::Server) -> Types {
    let cpu = first_type(s, "6ES7 511-1AK02-0AB0/V2.8", None);
    let im = first_type(s, "OrderNumber:6ES7 155-6AU01-0BN0/V4.2", None);
    let di = first_type(s, "6ES7 131-6BF01-0BA0/V0.0", Some(&im));
    let dq = first_type(s, "6ES7 132-6BF01-0BA0/V0.0", Some(&im));
    Types { cpu, im, di, dq }
}

/// CPU + ET 200SP with one module, subnet PN_1, IO system IO_1.
fn spec(t: &Types, module: &str, et_ip: &str) -> Value {
    json!({
        "devices": [
            { "name": "HW_PLC", "type": t.cpu,
              "interfaces": [ { "name": "X1", "ip": "192.168.0.1/24", "subnet": "PN_1" } ] },
            { "name": "HW_ET", "type": t.im,
              "modules": [ { "slot": 1, "type": module, "name": "HW_DI" } ],
              "interfaces": [ { "ip": et_ip, "pn_name": "hw-et", "io_system": "IO_1" } ] }
        ],
        "subnets": [ { "name": "PN_1" } ],
        "io_systems": [ { "name": "IO_1", "controller": { "device": "HW_PLC", "interface": "X1" } } ]
    })
}

fn plan(s: &mut common::Server, spec: &Value) -> Value {
    s.ok("tia_hw", json!({"action":"plan","spec":spec}))["data"].clone()
}

fn kinds(plan: &Value) -> Vec<String> {
    plan["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["op"].as_str().unwrap().to_owned())
        .collect()
}

fn project_hash(s: &mut common::Server) -> String {
    s.ok("tia_project", json!({"action":"describe"}))["data"]["hash"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn edit_server(extra: &[&str]) -> common::Server {
    let mut args = vec!["--mode", "edit"];
    args.extend_from_slice(extra);
    let mut s = common::start(&args);
    s.open_sample();
    s
}

#[test]
fn plan_apply_oracle_clean_then_converged_and_stale_after_interleaved_write() {
    let mut s = edit_server(&[]);
    let t = types(&mut s);
    let desired = spec(&t, &t.di, "192.168.0.20/24");
    let h0 = project_hash(&mut s);
    let p = plan(&mut s, &desired);
    assert_eq!(project_hash(&mut s), h0, "plan changes nothing");
    let k = kinds(&p);
    for want in [
        "create_device",
        "plug_module",
        "set_attributes",
        "create_subnet",
        "connect_interface",
        "create_io_system",
        "assign_to_io_system",
    ] {
        assert!(k.contains(&want.to_owned()), "{want} missing in {k:?}");
    }
    assert_eq!(p["requires_confirm"], false, "{p}");
    assert!(p["changes"].as_array().unwrap().iter().all(|c| c["class"] == "W"));
    let id = p["plan_id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("hwp-"));

    let env = s.ok("tia_hw", json!({"action":"apply","plan_id":id}));
    common::assert_envelope(&env);
    let d = &env["data"];
    assert_eq!(d["applied"], true, "{d}");
    assert_eq!(d["oracle"]["ok"], true);
    assert_eq!(d["report"]["ok"], true);
    assert_eq!(d["report"]["done"].as_array().unwrap().len(), k.len());
    assert!(d["snapshot_id"].is_string());
    assert!(
        d["working_copy"]["working_copy"].is_string(),
        "first write makes the working copy: {d}"
    );
    assert!(
        d["compile"].as_array().unwrap().iter().all(|c| c["errors"] == 0),
        "{d}"
    );
    // The project really has it.
    let nets = s.ok("tia_hw", json!({"action":"list_subnets"}));
    let pn = &nets["data"]["subnets"][0];
    assert_eq!(pn["name"], "PN_1");
    assert_eq!(pn["io_systems"][0]["name"], "IO_1");
    assert_eq!(pn["io_systems"][0]["devices"].as_array().unwrap().len(), 1);
    let node = s.ok(
        "tia_hw",
        json!({"action":"get_attributes","path":"Devices/HW_ET/HW_ET/PROFINET interface","scope":"node",
               "names":["Address","PnDeviceName"]}),
    );
    assert_eq!(node["data"]["values"]["Address"], "192.168.0.20");
    assert_eq!(node["data"]["values"]["PnDeviceName"], "hw-et");
    // A plan is consumed by its apply.
    s.err("tia_hw", json!({"action":"apply","plan_id":id}), "NOT_FOUND");
    // Converged: the same spec plans nothing.
    let again = plan(&mut s, &desired);
    assert_eq!(again["empty"], true, "{again}");

    // PLAN_STALE: plan an IP change, then change the same node behind the plan's back.
    let p2 = plan(&mut s, &spec(&t, &t.di, "192.168.0.21/24"));
    assert_eq!(kinds(&p2), ["set_attributes"]);
    assert_eq!(
        p2["requires_confirm"], true,
        "IP change in an IO system is a risk: {p2}"
    );
    let id2 = p2["plan_id"].as_str().unwrap().to_owned();
    s.ok(
        "tia_hw",
        json!({"action":"set_attributes","path":"Devices/HW_PLC/HW_PLC/PROFINET interface_1","scope":"node",
               "values":[{"name":"Address","value":"192.168.0.5"}]}),
    );
    let env = s.err(
        "tia_hw",
        json!({"action":"apply","plan_id":id2,"confirm":true}),
        "PLAN_STALE",
    );
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("action=plan"),
        "{env}"
    );
    // Re-plan sees both differences and applies cleanly.
    let p3 = plan(&mut s, &spec(&t, &t.di, "192.168.0.21/24"));
    assert_eq!(kinds(&p3), ["set_attributes", "set_attributes"]);
    let id3 = p3["plan_id"].as_str().unwrap().to_owned();
    let env = s.ok("tia_hw", json!({"action":"apply","plan_id":id3,"confirm":true}));
    assert_eq!(env["data"]["oracle"]["ok"], true);
    assert_eq!(plan(&mut s, &spec(&t, &t.di, "192.168.0.21/24"))["empty"], true);
    // The audit log records the apply with its snapshot.
    assert!(
        s.audit_lines()
            .iter()
            .any(|l| l.contains("\"action\":\"apply\"") && l.contains("snapshot_id")),
        "audit"
    );
}

#[test]
fn deletes_and_replacements_need_confirm() {
    let mut s = edit_server(&[]);
    let t = types(&mut s);
    let id = plan(&mut s, &spec(&t, &t.di, "192.168.0.20/24"))["plan_id"]
        .as_str()
        .unwrap()
        .to_owned();
    s.ok("tia_hw", json!({"action":"apply","plan_id":id}));
    // Another module type at slot 1: unplug (class X, risk) + plug.
    let p = plan(&mut s, &spec(&t, &t.dq, "192.168.0.20/24"));
    assert_eq!(p["requires_confirm"], true);
    assert!(
        p["risks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["code"] == "RISK_REPLACE_MODULE"),
        "{p}"
    );
    let unplug = p["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["op"] == "unplug_module")
        .unwrap()
        .clone();
    assert_eq!(unplug["class"], "X");
    let id = p["plan_id"].as_str().unwrap().to_owned();
    let h = project_hash(&mut s);
    s.err(
        "tia_hw",
        json!({"action":"apply","plan_id":id}),
        "CONFIRMATION_REQUIRED",
    );
    assert_eq!(project_hash(&mut s), h, "refused apply changes nothing");
    let env = s.ok("tia_hw", json!({"action":"apply","plan_id":id,"confirm":true}));
    assert_eq!(env["data"]["oracle"]["ok"], true);
    let list = s.ok("tia_hw", json!({"action":"list","device":"Devices/HW_ET"}));
    let di = list["data"]["devices"][0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["path"] == "Devices/HW_ET/HW_DI")
        .unwrap()
        .clone();
    assert_eq!(di["type_identifier"], json!(t.dq));
}

#[test]
fn a_failing_change_rolls_back_to_the_exact_pre_apply_hash() {
    let mut s = edit_server(&[]);
    let t = types(&mut s);
    // Make the working copy first, so the hash below is the copy's.
    s.ok("tia_hw", json!({"action":"create_subnet","name":"PN_X"}));
    let h = project_hash(&mut s);
    // An ET 200SP module on the CPU rail: valid syntax, the plan is fine, CanPlugNew refuses at apply.
    let bad = json!({ "devices": [ { "name": "HW_PLC2", "type": t.cpu,
        "modules": [ { "slot": 2, "type": t.di, "name": "HW_BAD" } ] } ] });
    let p = plan(&mut s, &bad);
    assert_eq!(kinds(&p), ["create_device", "plug_module"]);
    let id = p["plan_id"].as_str().unwrap().to_owned();
    let env = s.err(
        "tia_hw",
        json!({"action":"apply","plan_id":id}),
        "VALIDATION_FAILED",
    );
    let msg = env["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("c002-plug_module") && msg.contains("rolled back"),
        "{msg}"
    );
    assert_eq!(project_hash(&mut s), h, "rollback restores the exact state");
    s.err(
        "tia_hw",
        json!({"action":"describe","path":"Devices/HW_PLC2"}),
        "NOT_FOUND",
    );
}

#[test]
fn compile_errors_roll_back_and_readonly_refuses_apply() {
    let mut s = edit_server(&["--fake-arg", "--fail-compile"]);
    let t = types(&mut s);
    s.ok("tia_hw", json!({"action":"create_subnet","name":"PN_X"}));
    let h = project_hash(&mut s);
    let id = plan(&mut s, &spec(&t, &t.di, "192.168.0.20/24"))["plan_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let env = s.err("tia_hw", json!({"action":"apply","plan_id":id}), "COMPILE_FAILED");
    assert!(
        env["error"]["message"].as_str().unwrap().contains("rolled back"),
        "{env}"
    );
    assert_eq!(project_hash(&mut s), h);

    let mut ro = common::start(&[]);
    ro.open_sample();
    let t = types(&mut ro);
    let id = plan(&mut ro, &spec(&t, &t.di, "192.168.0.20/24"))["plan_id"]
        .as_str()
        .unwrap()
        .to_owned();
    ro.err(
        "tia_hw",
        json!({"action":"apply","plan_id":id}),
        "PERMISSION_MODE",
    );
    // An invalid spec is VALIDATION_FAILED with the issue code.
    let env = ro.err(
        "tia_hw",
        json!({"action":"plan","spec":{"devices":[{"name":"X","type":"not a type id"}]}}),
        "VALIDATION_FAILED",
    );
    assert!(env["error"]["message"].as_str().unwrap().contains("HW_"), "{env}");
}

#[test]
fn interfaces_by_item_name_or_label_are_the_same_interface() {
    let mut s = edit_server(&[]);
    let t = types(&mut s);
    let by_name = |t: &Types| {
        json!({
            "devices": [ { "name": "HW_PLC", "type": t.cpu,
                "interfaces": [ { "name": "PROFINET interface_1", "ip": "192.168.0.1/24", "subnet": "PN_1" } ] } ],
            "subnets": [ { "name": "PN_1" } ],
            "io_systems": [ { "name": "IO_1",
                "controller": { "device": "HW_PLC", "interface": "PROFINET interface_1" } } ]
        })
    };
    let id = plan(&mut s, &by_name(&t))["plan_id"].as_str().unwrap().to_owned();
    let env = s.ok("tia_hw", json!({"action":"apply","plan_id":id}));
    assert_eq!(env["data"]["oracle"]["ok"], true, "{env}");
    assert_eq!(plan(&mut s, &by_name(&t))["empty"], true);
    let by_label = json!({
        "devices": [ { "name": "HW_PLC", "type": t.cpu,
            "interfaces": [ { "name": "X1", "ip": "192.168.0.1/24", "subnet": "PN_1" } ] } ],
        "subnets": [ { "name": "PN_1" } ],
        "io_systems": [ { "name": "IO_1", "controller": { "device": "HW_PLC", "interface": "X1" } } ]
    });
    assert_eq!(plan(&mut s, &by_label)["empty"], true);
}
