//! T2: `tia_code(action=find_references)` through TIA's own cross-references (ADR-0028, worker method
//! `xref.references`) against the fake worker: no export set is built for a native answer, the answer
//! agrees with the export set on the same project, `source=tia` fails instead of exporting, and a worker
//! without the capability falls back to the export set with a warning. The full comparison (SCL + LAD
//! users, DB members, tags) runs as tests/scenarios/t3-xref.yaml (T2 on the fake, T3 on real TIA).

mod common;

use common::PLC;
use serde_json::{Value, json};

fn find(s: &mut common::Server, symbol: &str, source: Option<&str>) -> Value {
    let mut a = json!({"action":"find_references","plc":PLC,"symbol":symbol});
    if let Some(src) = source {
        a["source"] = json!(src);
    }
    s.call("tia_code", a)
}

/// (unit, kind) without declarations; the export kind `instance_of` (a DB naming its FB) is TIA's
/// `instance` (ADR-0028).
fn units(env: &Value) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = env["data"]["references"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["kind"] != "declaration" && r["kind"] != "declaration_copy")
        .map(|r| {
            (
                r["location"]["unit"].as_str().unwrap().to_owned(),
                match r["kind"].as_str().unwrap() {
                    "instance_of" => "instance".to_owned(),
                    k => k.to_owned(),
                },
            )
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

#[test]
fn native_answer_without_export_and_same_as_export() {
    let mut s = common::start(&[]);
    s.open_sample();
    // The sample's FB_Motor is used by the instance DB DB_Motor1 only.
    let env = find(&mut s, "block:FB_Motor", None);
    common::assert_envelope(&env);
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["source"], "tia_xref", "{env}");
    assert!(
        env["data"].get("set").is_none(),
        "no export set for a native answer: {env}"
    );
    assert_eq!(
        env["data"]["object"], "PLC_1/Program blocks/Motors/FB_Motor",
        "{env}"
    );
    // Nothing was exported: the export folder of the session is empty.
    let ex = s.ok("tia_exports", json!({"action":"list"}));
    assert_eq!(ex["data"]["exports"].as_array().map_or(0, Vec::len), 0, "{ex}");
    let native = units(&env);
    let export = find(&mut s, "block:FB_Motor", Some("export"));
    assert_eq!(export["data"]["source"], "export_set", "{export}");
    assert_eq!(native, units(&export), "native {env}\nexport {export}");
}

#[test]
fn source_tia_fails_and_auto_falls_back_without_the_capability() {
    let mut s = common::start(&["--fake-arg=--no-capability=xref.references"]);
    s.open_sample();
    let env = find(&mut s, "block:FB_Motor", Some("tia"));
    assert_eq!(env["ok"], false, "{env}");
    assert_eq!(env["error"]["code"], "UNSUPPORTED_BY_API", "{env}");
    let env = find(&mut s, "block:FB_Motor", None);
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["source"], "export_set", "{env}");
    let codes: Vec<&str> = env["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"XREF_FROM_EXPORT"), "{env}");
}

#[test]
fn cache_reuse_keeps_auto_on_the_export_set() {
    let mut s = common::start(&[]);
    s.open_sample();
    // Build a set first, then cache=reuse must not ask the worker.
    let env = find(&mut s, "block:FB_Motor", Some("export"));
    assert_eq!(env["ok"], true, "{env}");
    let env = s.call(
        "tia_code",
        json!({"action":"find_references","plc":PLC,"symbol":"block:FB_Motor","cache":"reuse"}),
    );
    assert_eq!(env["data"]["source"], "export_set", "{env}");
}

/// AC-053 stays true: with a cached export set, find_references (source auto) answers from it while a
/// compile holds the worker instead of waiting for TIA's cross-references.
#[test]
fn busy_worker_with_a_cached_set_answers_from_the_export_set() {
    use std::time::{Duration, Instant};
    const DELAY_MS: u64 = 1500;
    let delay = format!("--fake-arg=--compile-delay-ms={DELAY_MS}");
    let mut s = common::start(&["--mode", "edit", &delay]);
    s.open_sample();
    assert_eq!(find(&mut s, "block:FB_Motor", Some("export"))["ok"], true);
    let start = Instant::now();
    let compile = s
        .client
        .start_request(
            "tools/call",
            json!({"name":"tia_blocks","arguments":{"action":"compile","path":PLC}}),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let refs = s
        .client
        .start_request(
            "tools/call",
            json!({"name":"tia_code","arguments":{"action":"find_references","plc":PLC,"symbol":"block:FB_Motor"}}),
        )
        .unwrap();
    let mut order = Vec::new();
    let mut envs = std::collections::BTreeMap::new();
    while order.len() < 2 {
        let m = s.client.next_message(Duration::from_secs(30)).unwrap();
        if let Some(id) = m.get("id").and_then(Value::as_u64)
            && (id == compile || id == refs)
        {
            order.push((id, start.elapsed()));
            envs.insert(id, m["result"]["structuredContent"].clone());
        }
    }
    let r = &envs[&refs];
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["data"]["source"], "export_set", "{r}");
    assert_eq!(
        order[0].0, refs,
        "find_references must not wait for the compile: {order:?}"
    );
    assert!(order[0].1 < Duration::from_millis(DELAY_MS), "{order:?}");
    assert_eq!(envs[&compile]["ok"], true);
}

#[test]
fn explicit_symbol_unknown_to_tia_is_not_found_without_export() {
    let mut s = common::start(&[]);
    s.open_sample();
    let env = find(&mut s, "block:NoSuchBlock", None);
    assert_eq!(env["ok"], false, "{env}");
    assert_eq!(env["error"]["code"], "NOT_FOUND", "{env}");
    let ex = s.ok("tia_exports", json!({"action":"list"}));
    assert_eq!(ex["data"]["exports"].as_array().map_or(0, Vec::len), 0, "{ex}");
}
