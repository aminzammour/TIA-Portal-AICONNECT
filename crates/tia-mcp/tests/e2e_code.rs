//! T2: `tia_code` against the fake worker (ADR-0014) — analysis on the cached export set (AC-050..052
//! through MCP), patch of a real LAD SimaticML block with snapshot / compile / rollback, diff vs the
//! snapshot (AC-051), rename plan + apply with compile (AC-044), PLAN_STALE, readonly refusals, and
//! AC-053: analysis completes while a compile holds the worker.

mod common;

use std::time::{Duration, Instant};

use common::{PLC, TABLE};
use serde_json::{Value, json};

const LAD: &str = "T_LAD_45_fixture_tags";
const LAD_PATH: &str = "PLC_1/Program blocks/T_LAD_45_fixture_tags";
/// Fake compile delay (ms): long enough to observe an analysis completing during the compile.
const COMPILE_DELAY_MS: u64 = 1500;

/// Real V21 LAD export reading `"Start"` / `"Stop"` and writing `"MotorOn"` (tags of the sample).
fn golden_45() -> String {
    let p =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/lad/45_fixture_tags.xml");
    std::fs::read_to_string(p).unwrap()
}

fn code(s: &mut common::Server, args: Value) -> Value {
    s.ok("tia_code", args)
}

fn warning_codes(env: &Value) -> Vec<String> {
    env["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap().to_owned())
        .collect()
}

fn hash(s: &mut common::Server) -> String {
    s.ok("tia_project", json!({"action":"describe"}))["data"]["hash"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Edit-mode server with the sample open and golden 45 imported (the first write makes the working copy).
fn edit_server() -> common::Server {
    let delay = format!("--fake-arg=--compile-delay-ms={COMPILE_DELAY_MS}");
    let mut s = common::start(&["--mode", "edit", &delay]);
    s.open_sample();
    let env = s.ok(
        "tia_blocks",
        json!({"action":"import_xml","plc":PLC,"document":golden_45()}),
    );
    assert_eq!(env["data"]["imported"][0], LAD_PATH, "{env}");
    assert_eq!(env["data"]["working_copy"]["reused"], false, "{env}");
    s
}

#[test]
fn readonly_analysis_and_refused_writes() {
    let mut s = common::start(&[]);
    s.open_sample();
    let env = code(&mut s, json!({"action":"parse","plc":PLC}));
    common::assert_envelope(&env);
    let d = &env["data"];
    assert!(d["set"]["set_id"].as_str().unwrap().starts_with("set-"), "{env}");
    // FB_Motor and FC_Scale come as SCL sources; the fake's own XML of other blocks is no SimaticML.
    assert!(d["counts"]["blocks"].as_u64().unwrap() >= 2, "{env}");
    assert_eq!(d["counts"]["tags"], 3, "{env}");
    assert!(
        warning_codes(&env).contains(&"LOAD_DIAGNOSTICS".to_owned()),
        "{env}"
    );
    let syms: Vec<&str> = d["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["symbol"]["name"].as_str().unwrap_or(""))
        .collect();
    assert!(
        syms.contains(&"MotorOn") && syms.contains(&"FB_Motor"),
        "{syms:?}"
    );
    // Paging.
    let p1 = code(&mut s, json!({"action":"parse","plc":PLC,"limit":2}));
    assert_eq!(p1["data"]["symbols"].as_array().unwrap().len(), 2);
    let cur = p1["data"]["next_cursor"].as_str().unwrap().to_owned();
    let p2 = code(&mut s, json!({"action":"parse","plc":PLC,"limit":2,"cursor":cur}));
    assert_ne!(p1["data"]["symbols"], p2["data"]["symbols"]);
    // The second call reuses the set (same hash).
    assert_eq!(p1["data"]["set"]["set_id"], d["set"]["set_id"]);
    let ex = code(&mut s, json!({"action":"explain","plc":PLC,"block":"FC_Scale"}));
    assert_eq!(ex["data"]["schema"], "tia-analysis/explain/v1");
    assert_eq!(ex["data"]["digest"]["name"], "FC_Scale");
    s.err(
        "tia_code",
        json!({"action":"explain","plc":PLC,"block":"Nope"}),
        "NOT_FOUND",
    );
    let un = code(&mut s, json!({"action":"unused","plc":PLC}));
    assert_eq!(un["data"]["counts"]["tags"], 3, "{un}");
    // Writes are refused in readonly; the rename plan is a read (class R).
    s.err(
        "tia_code",
        json!({"action":"patch","path":LAD_PATH,"ops":[{"op":"set_network_title","network":{"index":0},"text":"x"}]}),
        "PERMISSION_MODE",
    );
    let plan = code(
        &mut s,
        json!({"action":"refactor_rename_symbol","plc":PLC,"symbol":"tag:Stop","new_name":"StopCmd"}),
    );
    let id = plan["data"]["plan_id"].as_str().unwrap().to_owned();
    s.err(
        "tia_code",
        json!({"action":"apply","plan_id":id}),
        "PERMISSION_MODE",
    );
    // Reuse without a set of another PLC.
    s.err(
        "tia_code",
        json!({"action":"metrics","plc":"PLC_X","cache":"reuse"}),
        "NOT_FOUND",
    );
    // Bad inline lint rules are a validation error.
    s.err(
        "tia_code",
        json!({"action":"lint","plc":PLC,"rules":"version = 99\nnope = 1"}),
        "VALIDATION_FAILED",
    );
    // tia_code tool annotations.
    let tools = s.client.list_tools().unwrap();
    let t = tools.iter().find(|t| t["name"] == "tia_code").unwrap();
    assert_eq!(t["annotations"]["readOnlyHint"], false);
    assert_eq!(t["annotations"]["destructiveHint"], true);
}

#[test]
fn analysis_patch_diff_and_rollback_on_a_lad_block() {
    let mut s = edit_server();
    let parsed = code(&mut s, json!({"action":"parse","plc":PLC}));
    let set1 = parsed["data"]["set"]["set_id"].as_str().unwrap().to_owned();
    // The imported block is inconsistent (like real TIA): the set build compiles it first, never drops it.
    assert!(
        warning_codes(&parsed).contains(&"BLOCKS_COMPILED_FOR_EXPORT".to_owned()),
        "{parsed}"
    );
    assert_eq!(parsed["data"]["set"]["compiled"], json!([LAD_PATH]), "{parsed}");
    assert_eq!(parsed["data"]["set"]["skipped_total"], 0, "{parsed}");
    // explain / find_references / read_write_map / call_graph / metrics / duplicates / lint on the LAD block.
    let ex = code(&mut s, json!({"action":"explain","plc":PLC,"block":LAD}));
    let dg = &ex["data"]["digest"];
    assert_eq!(dg["language"], "LAD", "{ex}");
    assert!(dg["globals_written"].to_string().contains("MotorOn"), "{dg}");
    assert!(dg["globals_read"].to_string().contains("Start"), "{dg}");
    let refs = code(
        &mut s,
        json!({"action":"find_references","plc":PLC,"symbol":"MotorOn"}),
    );
    assert_eq!(refs["data"]["symbol"], "tag:MotorOn");
    let r = refs["data"]["references"].as_array().unwrap();
    assert!(
        r.iter()
            .any(|x| x["location"]["unit"] == LAD && x["kind"] == "write"),
        "{refs}"
    );
    let rw = code(
        &mut s,
        json!({"action":"read_write_map","plc":PLC,"operand":"motoron"}),
    );
    let g = &rw["data"]["globals"][0];
    assert!(g["writers"].to_string().contains(LAD), "{rw}");
    let rwb = code(&mut s, json!({"action":"read_write_map","plc":PLC,"block":LAD}));
    assert!(rwb["data"]["writes"].to_string().contains("MotorOn"), "{rwb}");
    let cg = code(&mut s, json!({"action":"call_graph","plc":PLC}));
    assert!(
        cg["data"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["name"] == LAD)
    );
    let me = code(&mut s, json!({"action":"metrics","plc":PLC,"block":LAD}));
    assert_eq!(me["data"]["blocks"][0]["networks"], 1, "{me}");
    code(
        &mut s,
        json!({"action":"duplicates","plc":PLC,"min_instructions":1}),
    );
    let lint = code(&mut s, json!({"action":"lint","plc":PLC,"block":LAD}));
    assert_eq!(lint["data"]["rules"], "policy/lint-rules.toml");
    let naming = |v: &Value| {
        v["data"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["rule"] == "naming")
    };
    assert!(naming(&lint), "T_LAD_45 breaks the FC_ prefix rule: {lint}");
    let rules = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/lint-rules.toml"),
    )
    .unwrap()
    .replace("\r\n", "\n")
    .replace("[naming]\nenabled = true", "[naming]\nenabled = false");
    let inline = code(
        &mut s,
        json!({"action":"lint","plc":PLC,"rules":rules,"block":LAD}),
    );
    assert_eq!(inline["data"]["rules"], "inline");
    assert!(!naming(&inline), "{inline}");

    // patch: dry run returns the diff and changes nothing.
    let h0 = hash(&mut s);
    let title = json!([{"op":"set_network_title","network":{"index":0},"text":"Motor on while started"}]);
    let dry = code(
        &mut s,
        json!({"action":"patch","path":LAD_PATH,"ops":title,"dry_run":true}),
    );
    assert_eq!(dry["data"]["changed"], true, "{dry}");
    assert_eq!(dry["data"]["dry_run"], true);
    assert!(
        dry["data"]["diff"][0]["changes"].as_array().unwrap().len() == 1,
        "{dry}"
    );
    assert_eq!(hash(&mut s), h0);
    // A refused op changes nothing either.
    let bad = s.err(
        "tia_code",
        json!({"action":"patch","path":LAD_PATH,"ops":[{"op":"set_operand","network":{"index":0},"uid":"999","operand":{"global":{"path":[{"name":"Stop"}]}}}]}),
        "VALIDATION_FAILED",
    );
    assert!(
        bad["error"]["message"].as_str().unwrap().contains("edit op 0"),
        "{bad}"
    );
    assert_eq!(hash(&mut s), h0);
    // Real patch: snapshot bound to the cached set, import, compile 0 errors.
    let p = code(&mut s, json!({"action":"patch","path":LAD_PATH,"ops":title}));
    let snap = p["data"]["snapshot_id"].as_str().unwrap().to_owned();
    assert_eq!(p["data"]["before_set"], set1.as_str(), "{p}");
    assert_eq!(p["data"]["compile"]["errors"], 0, "{p}");
    assert_eq!(p["data"]["imported"][0], LAD_PATH, "{p}");
    let h1 = hash(&mut s);
    assert_ne!(h1, h0);
    // Idempotent: the same op again changes nothing (no snapshot).
    let again = code(&mut s, json!({"action":"patch","path":LAD_PATH,"ops":title}));
    assert_eq!(again["data"]["changed"], false, "{again}");
    assert!(again["data"].get("snapshot_id").is_none());
    // diff project vs snapshot: the LAD block changed (network title), nothing else.
    let d = code(&mut s, json!({"action":"diff","plc":PLC,"a":snap,"b":"current"}));
    assert_eq!(d["data"]["a"]["side"], "snapshot");
    assert_eq!(d["data"]["summary"]["changed"], 1, "{d}");
    let b = &d["data"]["blocks"][0];
    assert_eq!(b["name"], LAD);
    assert!(
        b["networks"].to_string().contains("Motor on while started"),
        "{d}"
    );
    // Same diff by set ids; a set against itself is empty.
    let set2 = d["data"]["b"]["set"]["set_id"].as_str().unwrap().to_owned();
    let d2 = code(&mut s, json!({"action":"diff","plc":PLC,"a":set1,"b":set2}));
    assert_eq!(d2["data"]["summary"], d["data"]["summary"]);
    let d3 = code(&mut s, json!({"action":"diff","plc":PLC,"a":set2,"b":set2}));
    assert_eq!(d3["data"]["summary"]["changed"], 0);
    s.err(
        "tia_code",
        json!({"action":"diff","plc":PLC,"a":"snap-unknown","b":"current"}),
        "NOT_FOUND",
    );
    // An export folder outside the allowed roots is refused.
    let outside = if cfg!(windows) { r"C:\Windows" } else { "/etc" };
    let e = s.call(
        "tia_code",
        json!({"action":"diff","plc":PLC,"a":outside,"b":"current"}),
    );
    assert_eq!(e["ok"], false, "{e}");

    // A patch that does not compile is rolled back (COMPILE_FAILED with the compile diagnostics).
    let undefined = json!([{"op":"set_operand","network":{"index":0},"uid":"23","operand":{"global":{"path":[{"name":"NoSuchTag"}]}}}]);
    let f = s.err(
        "tia_code",
        json!({"action":"patch","path":LAD_PATH,"ops":undefined}),
        "COMPILE_FAILED",
    );
    assert!(
        f["error"]["message"].as_str().unwrap().contains("rolled back"),
        "{f}"
    );
    assert!(f["diagnostics"].to_string().contains("NoSuchTag"), "{f}");
    assert_eq!(
        hash(&mut s),
        h1,
        "the rollback restores the state before the patch"
    );
    // SCL blocks cannot be patched as SimaticML (the fake exports no SimaticML for them).
    s.err(
        "tia_code",
        json!({"action":"patch","path":common::FB,"ops":title}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn ac053_analysis_completes_while_a_compile_holds_the_worker() {
    let mut s = edit_server();
    code(&mut s, json!({"action":"parse","plc":PLC}));
    let start = Instant::now();
    let compile = s
        .client
        .start_request(
            "tools/call",
            json!({"name":"tia_blocks","arguments":{"action":"compile","path":PLC}}),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let explain = s
        .client
        .start_request(
            "tools/call",
            json!({"name":"tia_code","arguments":{"action":"explain","plc":PLC,"block":LAD}}),
        )
        .unwrap();
    let mut order = Vec::new();
    let mut envs = std::collections::BTreeMap::new();
    while order.len() < 2 {
        let m = s.client.next_message(Duration::from_secs(30)).unwrap();
        if let Some(id) = m.get("id").and_then(Value::as_u64)
            && (id == compile || id == explain)
        {
            order.push((id, start.elapsed()));
            envs.insert(id, m["result"]["structuredContent"].clone());
        }
    }
    let ex = &envs[&explain];
    assert_eq!(ex["ok"], true, "{ex}");
    assert_eq!(ex["data"]["digest"]["name"], LAD);
    assert_eq!(
        order[0].0, explain,
        "the analysis must finish before the compile: {order:?}"
    );
    assert!(
        order[0].1 < Duration::from_millis(COMPILE_DELAY_MS),
        "analysis took until {:?}",
        order[0].1
    );
    assert!(
        warning_codes(ex).contains(&"CACHE_NOT_REVALIDATED".to_owned()),
        "{ex}"
    );
    let c = &envs[&compile];
    assert_eq!(c["ok"], true, "{c}");
    assert_eq!(c["data"]["errors"], 0, "{c}");
    // cache=reuse never calls the worker; auto revalidates when the worker is idle.
    let r = code(&mut s, json!({"action":"metrics","plc":PLC,"cache":"reuse"}));
    assert!(!warning_codes(&r).contains(&"CACHE_NOT_REVALIDATED".to_owned()));
}

#[test]
fn rename_tag_used_in_a_lad_block_and_plan_stale() {
    let mut s = edit_server();
    let plan = code(
        &mut s,
        json!({"action":"refactor_rename_symbol","plc":PLC,"symbol":"MotorOn","new_name":"MotorRunning"}),
    );
    let d = &plan["data"];
    assert_eq!(d["symbol"], "tag:MotorOn", "{plan}");
    assert_eq!(d["complete"], true, "{plan}");
    assert_eq!(d["conflicts"], json!([]));
    assert_eq!(d["worker_ops"][0]["method"], "tags.rename_tag", "{plan}");
    assert_eq!(d["worker_ops"][0]["table"], TABLE, "{plan}");
    assert!(
        d["affected"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["path"] == LAD_PATH),
        "{plan}"
    );
    assert!(d["unreachable"].to_string().contains("hmi"));
    let id = d["plan_id"].as_str().unwrap().to_owned();
    // A conflicting rename cannot be applied.
    let conflict = code(
        &mut s,
        json!({"action":"refactor_rename_symbol","plc":PLC,"symbol":"MotorOn","new_name":"Start"}),
    );
    assert!(!conflict["data"]["conflicts"].as_array().unwrap().is_empty());
    s.err(
        "tia_code",
        json!({"action":"apply","plan_id":conflict["data"]["plan_id"]}),
        "VALIDATION_FAILED",
    );
    s.err(
        "tia_code",
        json!({"action":"apply","plan_id":"code-000000000000"}),
        "NOT_FOUND",
    );
    // Apply: tag renamed by the worker, the LAD block re-imported (the fake keeps its SimaticML), compile 0.
    let a = code(&mut s, json!({"action":"apply","plan_id":id}));
    assert_eq!(a["data"]["applied"], true, "{a}");
    assert_eq!(a["data"]["compile"]["errors"], 0, "{a}");
    let units = a["data"]["units"].as_array().unwrap();
    assert!(
        units
            .iter()
            .any(|u| u["path"] == LAD_PATH && u["action"] == "imported"),
        "{a}"
    );
    assert!(a["data"]["snapshot_id"].is_string());
    let tags = s.ok("tia_tags", json!({"action":"list_tags","table":TABLE}));
    let names = tags["data"]["tags"].to_string();
    assert!(
        names.contains("MotorRunning") && !names.contains("\"MotorOn\""),
        "{tags}"
    );
    let refs = code(
        &mut s,
        json!({"action":"find_references","plc":PLC,"symbol":"tag:MotorRunning"}),
    );
    assert!(refs["data"]["references"].to_string().contains(LAD), "{refs}");
    // The applied plan is gone.
    s.err("tia_code", json!({"action":"apply","plan_id":id}), "NOT_FOUND");

    // Member rename in an SCL block: regenerated from its source.
    let mp = code(
        &mut s,
        json!({"action":"refactor_rename_symbol","plc":PLC,"symbol":"member:block:FB_Motor/state","new_name":"phase"}),
    );
    assert_eq!(mp["data"]["conflicts"], json!([]), "{mp}");
    let mid = mp["data"]["plan_id"].as_str().unwrap().to_owned();
    let ma = s.call("tia_code", json!({"action":"apply","plan_id":mid,"confirm":true}));
    assert_eq!(ma["ok"], true, "{ma}");
    assert!(ma["data"]["units"].to_string().contains("regenerated"), "{ma}");
    let iface = s.ok("tia_blocks", json!({"action":"get_interface","path":common::FB}));
    assert!(iface["data"].to_string().contains("phase"), "{iface}");

    // PLAN_STALE: the project changes between plan and apply.
    let stale = code(
        &mut s,
        json!({"action":"refactor_rename_symbol","plc":PLC,"symbol":"Stop","new_name":"StopCmd"}),
    );
    let sid = stale["data"]["plan_id"].as_str().unwrap().to_owned();
    s.ok(
        "tia_tags",
        json!({"action":"create_tag","table":TABLE,"name":"Extra","datatype":"Bool","address":"%M9.0"}),
    );
    s.err("tia_code", json!({"action":"apply","plan_id":sid}), "PLAN_STALE");
}
