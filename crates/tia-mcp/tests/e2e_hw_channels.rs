//! T2: channels of a device item and their parameters (docs/worker-protocol.md §6.10) against the
//! fake worker, edit strategy direct (ADR-0020). The same flow runs on real TIA as
//! tests/scenarios/t3-hw-channels.yaml (ET 200SP AQ 2xI ST: output type and range per channel).

mod common;

use serde_json::{Value, json};

const AQ: &str = "OrderNumber:6ES7 135-6GB00-0BA1/V1.0";
const SUB: &str = "Devices/ET_1/AQ_1/AQ_1";

fn station() -> common::Server {
    let mut s = common::start(&["--mode", "edit", "--edit-strategy=direct"]);
    s.open_sample();
    s.ok(
        "tia_hw",
        json!({"action":"create_device","type_identifier":"OrderNumber:6ES7 155-6AU01-0BN0/V4.2","name":"ET_1"}),
    );
    s.ok(
        "tia_hw",
        json!({"action":"plug_module","parent":"Devices/ET_1/Rack_0","type_identifier":AQ,"name":"AQ_1","position":1}),
    );
    s
}

fn set(s: &mut common::Server, name: &str, value: Value) -> Value {
    s.call(
        "tia_hw",
        json!({"action":"set_attributes","path":SUB,"scope":"channel","index":0,
               "values":[{"name":name,"value":value}]}),
    )
}

#[test]
fn channels_list_describe_and_set() {
    let mut s = station();
    // The station lists both output channels of the AQ module with their parameters.
    let env = s.ok("tia_hw", json!({"action":"list_channels","path":"Devices/ET_1"}));
    let c = env["data"]["channels"].as_array().unwrap();
    assert_eq!(c.len(), 2, "{env}");
    assert_eq!(c[0]["item"], SUB);
    assert_eq!(
        (c[0]["index"].clone(), c[0]["number"].clone()),
        (json!(0), json!(0))
    );
    assert_eq!(c[1]["number"], 1);
    assert_eq!(c[0]["io_type"], "output");
    assert_eq!(c[0]["type"], "analog");
    assert_eq!(c[0]["attributes"]["OperatingType"], "Current", "{env}");
    assert_eq!(c[0]["attributes"]["OperatingRange"], "Value4To20mA", "{env}");
    assert!(c[0].get("infos").is_none());
    // infos: access modes, the value enum and its members.
    let env = s.ok(
        "tia_hw",
        json!({"action":"list_channels","path":"Devices/ET_1/AQ_1","infos":true}),
    );
    let infos = env["data"]["channels"][0]["infos"].as_array().unwrap().clone();
    let range = infos.iter().find(|i| i["name"] == "OperatingRange").unwrap();
    assert_eq!(range["access"], "readwrite");
    assert_eq!(range["value_enum"], "OperatingRange");
    assert!(
        range["enum_values"]
            .as_array()
            .unwrap()
            .contains(&json!("Value0To20mA"))
    );
    let number = infos.iter().find(|i| i["name"] == "Number").unwrap();
    assert_eq!(number["access"], "read");
    // Not recursive on the module: its channels sit on the built-in sub item.
    let env = s.ok(
        "tia_hw",
        json!({"action":"list_channels","path":"Devices/ET_1/AQ_1","recursive":false}),
    );
    assert!(env["data"]["channels"].as_array().unwrap().is_empty(), "{env}");
    // describe of the sub item shows its own channels.
    let env = s.ok("tia_hw", json!({"action":"describe","path":SUB}));
    assert_eq!(env["data"]["channels"].as_array().unwrap().len(), 2, "{env}");
    // Write 0..20 mA on channel 0 (class W, read back); channel 1 keeps 4..20 mA.
    let env = set(&mut s, "OperatingRange", json!("Value0To20mA"));
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["readback"]["OperatingRange"], "Value0To20mA");
    let env = s.ok(
        "tia_hw",
        json!({"action":"get_attributes","path":SUB,"scope":"channel","index":1,"names":["OperatingRange"]}),
    );
    assert_eq!(env["data"]["values"]["OperatingRange"], "Value4To20mA");
    // Not a member of the enum: refused before writing, with the allowed members.
    let env = set(&mut s, "OperatingRange", json!("FourToTwenty"));
    assert_eq!(env["error"]["code"], "VALIDATION_FAILED", "{env}");
    // A member the module does not accept (voltage range on a current module): TIA refuses it.
    let env = set(&mut s, "OperatingRange", json!("PlusMinus10V"));
    assert_eq!(env["error"]["code"], "VALIDATION_FAILED", "{env}");
    assert!(
        env["error"]["message"].as_str().unwrap().contains("TIA rejected"),
        "{env}"
    );
    let env = s.ok(
        "tia_hw",
        json!({"action":"get_attributes","path":SUB,"scope":"channel","index":0,"names":["OperatingRange"]}),
    );
    assert_eq!(
        env["data"]["values"]["OperatingRange"], "Value0To20mA",
        "unchanged"
    );
    // A read-only attribute and an index out of range.
    let env = set(&mut s, "Number", json!(5));
    assert_eq!(env["error"]["code"], "UNSUPPORTED_BY_API", "{env}");
    let env = s.call(
        "tia_hw",
        json!({"action":"get_attributes","path":SUB,"scope":"channel","index":7}),
    );
    assert_eq!(env["error"]["code"], "NOT_FOUND", "{env}");
    // Deactivating the channel hides its range (as real TIA does).
    let env = set(&mut s, "OperatingType", json!("Deactivated"));
    assert_eq!(env["ok"], true, "{env}");
    let env = s.ok(
        "tia_hw",
        json!({"action":"get_attributes","path":SUB,"scope":"channel","index":0}),
    );
    assert!(env["data"]["values"].get("OperatingRange").is_none(), "{env}");
}
