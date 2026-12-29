//! T2 (fake worker): field report 2026-12-15 of an agent auditing a large PLC.
//! * lint pages: later pages reuse the export set of the first page and the cached findings (no new
//!   project hash, no new lint run); `cache=auto` reuses a recently checked set (ADR-0014 amendment);
//!   any call that may change the project voids that;
//! * export sets and large results are reachable as files (`set.dir`, `export.file_path`);
//! * `NOT_FOUND` suggestions for object paths and symbols; `NOT_CONNECTED` names the next call and the
//!   running TIA Portal; a refused path names the allowed roots.

mod common;

use common::PLC;
use serde_json::{Value, json};

/// Delay of every fake `project.hash` (the real one walks the whole project: 4.3 s for 979 blocks).
const HASH_MS: u64 = 1500;

fn slow_hash_server(revalidate_s: &str) -> common::Server {
    let delay = format!("--fake-arg=--delay-each=project.hash={HASH_MS}");
    let mut s = common::start_with_env(&[&delay], &[("TIA_MCP_REVALIDATE_S", revalidate_s)]);
    s.open_sample();
    s
}

/// The default rules, but every tag must start with `prefix`: each tag of the sample is a finding.
fn rules_with_tag_prefix(prefix: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/lint-rules.toml");
    let text = std::fs::read_to_string(p).unwrap();
    assert!(text.contains("[naming.kinds.tag]"));
    text.replace(
        "[naming.kinds.tag]",
        &format!("[naming.kinds.tag]\nprefix = \"{prefix}\""),
    )
}

fn elapsed(env: &Value) -> u64 {
    env["meta"]["elapsed_ms"].as_u64().unwrap()
}

#[test]
fn later_lint_pages_reuse_the_set_and_the_findings() {
    // Window 0: only the continuation of a paginated result skips the project hash.
    let mut s = slow_hash_server("0");
    let rules = rules_with_tag_prefix("Q_");
    let first = s.ok(
        "tia_code",
        json!({"action":"lint","plc":PLC,"limit":1,"rules":rules}),
    );
    common::assert_envelope(&first);
    let d = &first["data"];
    assert_eq!(d["findings_cached"], false, "{first}");
    assert!(elapsed(&first) >= HASH_MS, "{first}");
    assert!(
        d["total"].as_u64().unwrap() >= 2,
        "every tag of the sample breaks the rule: {first}"
    );
    let set_id = d["set"]["set_id"].as_str().unwrap().to_owned();
    // The export set's files are reachable on disk.
    let dir = std::path::PathBuf::from(d["set"]["dir"].as_str().unwrap());
    assert!(dir.is_dir() && dir.starts_with(&s.data), "{}", dir.display());
    assert!(std::fs::read_dir(&dir).unwrap().next().is_some());

    let cursor = d["next_cursor"].as_str().unwrap().to_owned();
    let second = s.ok(
        "tia_code",
        json!({"action":"lint","plc":PLC,"limit":1,"rules":rules,"cursor":cursor}),
    );
    assert_eq!(second["data"]["findings_cached"], true, "{second}");
    assert_eq!(second["data"]["set"]["set_id"], set_id.as_str());
    assert!(
        elapsed(&second) < HASH_MS,
        "a later page asks no project hash: {second}"
    );
    assert_ne!(second["data"]["findings"], d["findings"]);

    // A new first page revalidates (window 0) but finds the same set and its cached findings.
    let again = s.ok(
        "tia_code",
        json!({"action":"lint","plc":PLC,"limit":1,"rules":rules}),
    );
    assert!(elapsed(&again) >= HASH_MS, "{again}");
    assert_eq!(again["data"]["set"]["set_id"], set_id.as_str());
    assert_eq!(again["data"]["findings_cached"], true, "{again}");
    // Other rules: another result.
    let other = s.ok(
        "tia_code",
        json!({"action":"lint","plc":PLC,"limit":1,"cursor":cursor,
               "rules":rules_with_tag_prefix("R_")}),
    );
    assert_eq!(other["data"]["findings_cached"], false, "{other}");
}

#[test]
fn a_recently_checked_set_is_reused_until_a_call_may_change_the_project() {
    let mut s = slow_hash_server("600");
    let render = json!({"action":"render","plc":PLC,"block":"FB_Motor"});
    let first = s.ok("tia_code", render.clone());
    assert!(elapsed(&first) >= HASH_MS, "{first}");
    let second = s.ok("tia_code", render.clone());
    assert!(
        elapsed(&second) < HASH_MS,
        "checked moments ago: no new project hash: {second}"
    );
    assert!(second["data"]["set"]["hash_checked_s_ago"].is_u64(), "{second}");
    assert_eq!(second["data"]["set"]["set_id"], first["data"]["set"]["set_id"]);
    // A session call (it may open another project) voids the check.
    s.ok("tia_session", json!({"action":"status"}));
    let third = s.ok("tia_code", render);
    assert!(elapsed(&third) >= HASH_MS, "revalidated: {third}");
}

#[test]
fn not_found_suggests_close_paths_and_symbols() {
    let mut s = common::start(&[]);
    s.open_sample();
    s.ok("tia_blocks", json!({"action":"list","plc":PLC}));
    // One space too many (like a group name "-- FC -- X" for "-- FC --X").
    let env = s.err(
        "tia_blocks",
        json!({"action":"get_interface","path":"PLC_1/Program blocks/Mo tors/FB_Motor"}),
        "NOT_FOUND",
    );
    common::assert_envelope(&env);
    assert_eq!(
        env["error"]["details"]["suggestions"][0], "PLC_1/Program blocks/Motors/FB_Motor",
        "{env}"
    );
    assert!(
        env["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("`PLC_1/Program blocks/Motors/FB_Motor`"),
        "{env}"
    );
    // A symbol of the export set, misspelt.
    let env = s.err(
        "tia_code",
        json!({"action":"find_references","plc":PLC,"symbol":"Strat","source":"export"}),
        "NOT_FOUND",
    );
    let sugg: Vec<&str> = env["error"]["details"]["suggestions"]
        .as_array()
        .unwrap_or_else(|| panic!("no suggestions: {env}"))
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(sugg.contains(&"Start"), "{env}");
    assert!(sugg.len() <= 5);
    // Nothing close: no suggestions at all.
    let env = s.err(
        "tia_blocks",
        json!({"action":"get_interface","path":"PLC_1/Program blocks/Completely_Different_Name"}),
        "NOT_FOUND",
    );
    assert!(
        env["error"]
            .get("details")
            .is_none_or(|d| d.get("suggestions").is_none()),
        "{env}"
    );
}

#[test]
fn show_in_editor_suggests_the_path_with_other_spacing() {
    let mut s = common::start(&[]);
    s.ok("tia_session", json!({"action":"launch","ui":true}));
    let p = s.sample_path();
    s.ok("tia_session", json!({"action":"open_project","path":p}));
    s.ok("tia_code", json!({"action":"parse","plc":PLC,"limit":1}));
    let env = s.err(
        "tia_session",
        json!({"action":"show_in_editor","path":"PLC_1/Program blocks/FC_ Scale"}),
        "NOT_FOUND",
    );
    assert_eq!(
        env["error"]["details"]["suggestions"][0], "PLC_1/Program blocks/FC_Scale",
        "{env}"
    );
}

#[test]
fn not_connected_after_a_restart_names_the_running_tia_portal() {
    // A fresh server is not connected; the fake has a TIA Portal with UI running (pid 4242, no project).
    let mut s = common::start(&[]);
    let env = s.err("tia_code", json!({"action":"lint","plc":PLC}), "NOT_CONNECTED");
    common::assert_envelope(&env);
    let hint = env["error"]["hint"].as_str().unwrap();
    assert!(
        hint.contains("tia_session(action=attach, pid=4242)") && hint.contains("action=open_project"),
        "{hint}"
    );
    assert!(hint.contains("never attaches by itself"), "{hint}");
    assert_eq!(env["error"]["details"]["running"][0]["pid"], 4242, "{env}");
    // Not attached: still not connected.
    s.err("tia_blocks", json!({"action":"list","plc":PLC}), "NOT_CONNECTED");
}

#[test]
fn a_path_outside_the_roots_names_them() {
    let mut s = common::start(&[]);
    let outside = s.data.parent().unwrap().join("Downloads").join("Plant.zap21");
    let env = s.err(
        "tia_session",
        json!({"action":"open_project","path":outside.display().to_string()}),
        "VALIDATION_FAILED",
    );
    let roots = env["error"]["details"]["allowed_roots"].as_array().unwrap();
    let fixtures = s.fixtures.display().to_string().to_lowercase();
    assert!(
        roots
            .iter()
            .any(|r| r.as_str().unwrap().to_lowercase() == fixtures),
        "{env}"
    );
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("Allowed roots:"),
        "{env}"
    );
}
