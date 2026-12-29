//! T2: persistent incremental export cache of `tia_code` (ADR-0021) against the fake worker, whose
//! change tokens are content fingerprints: a rebuild exports only new / changed blocks and the blocks
//! that reference a changed symbol; the cache survives a server restart (same data dir and project).

mod common;

use common::{PLC, TABLE};
use serde_json::{Value, json};
use tia_mcp::client::McpClient;

fn golden_45() -> String {
    let p =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/lad/45_fixture_tags.xml");
    std::fs::read_to_string(p).unwrap()
}

/// `set.cache` of a `parse` (forces a set build when the project hash changed).
fn parse_cache(s: &mut common::Server) -> Value {
    let env = s.ok("tia_code", json!({"action":"parse","plc":PLC,"limit":1}));
    env["data"]["set"]["cache"].clone()
}

fn n(v: &Value, k: &str) -> u64 {
    v[k].as_u64().unwrap_or_else(|| panic!("{k} missing in {v}"))
}

#[test]
fn rebuild_exports_only_changed_and_referencing_blocks() {
    let mut s = common::start(&["--mode", "edit", "--edit-strategy=direct"]);
    s.open_sample();
    let c1 = parse_cache(&mut s);
    assert_eq!(c1["persistent"], true, "{c1}");
    assert_eq!(c1["method"], "blocks.export_many", "{c1}");
    let blocks = n(&c1, "blocks");
    assert!(blocks >= 3, "{c1}");
    assert_eq!(n(&c1, "reused"), 0, "{c1}");
    assert_eq!(n(&c1, "exported") + n(&c1, "failed"), blocks, "{c1}");
    // One batched worker call for all blocks (plus one udt.export per UDT).
    assert!(n(&c1, "worker_calls") <= 1 + n(&c1, "udts_exported") * 2, "{c1}");

    // A new tag nobody references: the hash changes, nothing needs an export.
    s.ok(
        "tia_tags",
        json!({"action":"create_tag","table":TABLE,"name":"CacheProbe","datatype":"Bool"}),
    );
    let c2 = parse_cache(&mut s);
    assert_eq!(n(&c2, "exported"), 0, "{c2}");
    assert_eq!(n(&c2, "reused"), n(&c2, "blocks"), "{c2}");
    assert_eq!(n(&c2, "worker_calls"), 0, "{c2}");

    // One new block: exactly one export.
    s.ok(
        "tia_blocks",
        json!({"action":"import_xml","plc":PLC,"document":golden_45()}),
    );
    s.ok(
        "tia_blocks",
        json!({"action":"compile","path":"PLC_1/Program blocks/T_LAD_45_fixture_tags"}),
    );
    let c3 = parse_cache(&mut s);
    assert_eq!(n(&c3, "blocks"), blocks + 1, "{c3}");
    assert_eq!(n(&c3, "exported"), 1, "{c3}");
    assert_eq!(n(&c3, "cascaded"), 0, "{c3}");
    assert_eq!(n(&c3, "reused"), blocks, "{c3}");

    // Changing FB_Motor's interface: FB_Motor is exported (changed); its instance DB keeps its own
    // token but references the FB, whose interface changed (cascade), so it is exported again too.
    let fb = "FUNCTION_BLOCK \"FB_Motor\"\nVERSION : 0.1\nVAR_INPUT\n  Start : Bool;\n  Stop : Bool;\n  Extra : Bool;\nEND_VAR\nVAR_OUTPUT\n  Running : Bool;\nEND_VAR\nVAR\n  state : Int;\nEND_VAR\nBEGIN\n#Running := #Start AND NOT #Stop AND NOT #Extra;\nEND_FUNCTION_BLOCK\n";
    s.ok(
        "tia_blocks",
        json!({"action":"create_from_source","plc":PLC,"group":"PLC_1/Program blocks/Motors","file_name":"FB_Motor.scl","source":fb,"overwrite":true,"confirm":true}),
    );
    let c4 = parse_cache(&mut s);
    assert_eq!(c4["reasons"]["changed"], 1, "{c4}");
    assert!(n(&c4, "cascaded") >= 1, "{c4}");
    assert_eq!(n(&c4, "exported"), 1 + n(&c4, "cascaded"), "{c4}");
    assert_eq!(n(&c4, "reused"), n(&c4, "blocks") - n(&c4, "exported"), "{c4}");

    // refresh exports everything again.
    let env = s.ok(
        "tia_code",
        json!({"action":"parse","plc":PLC,"limit":1,"cache":"refresh"}),
    );
    let c6 = &env["data"]["set"]["cache"];
    assert_eq!(n(c6, "reused"), 0, "{c6}");
}

#[test]
fn cache_survives_a_server_restart() {
    let mut a = common::start(&[]);
    a.open_sample();
    let c1 = parse_cache(&mut a);
    let blocks = n(&c1, "blocks");
    assert!(n(&c1, "exported") > 0, "{c1}");
    let caches = a.data.join("export-cache");
    assert!(caches.is_dir());
    // Restart: a new server process on the same data dir and project file.
    let data = a.data.clone();
    let fixtures = a.fixtures.clone();
    let tmp = std::mem::replace(&mut a.tmp, tempfile::tempdir().unwrap());
    drop(a);
    let args: Vec<String> = vec![
        "--fake".into(),
        "--data-dir".into(),
        data.display().to_string(),
        "--allowed-root".into(),
        fixtures.display().to_string(),
        "--edit-strategy=copy".into(),
    ];
    let envs = vec![(
        "TIA_MCP_FAKE_WORKER".to_owned(),
        common::fake_worker().display().to_string(),
    )];
    let client = McpClient::start(&common::tia_mcp_exe(), &args, &envs).expect("start tia-mcp");
    let mut b = common::Server {
        client,
        tmp,
        fixtures,
        data,
    };
    b.open_sample();
    let c2 = parse_cache(&mut b);
    assert_eq!(c2["persistent"], true, "{c2}");
    assert_eq!(n(&c2, "blocks"), blocks, "{c2}");
    assert_eq!(n(&c2, "exported"), 0, "{c2}");
    assert_eq!(n(&c2, "reused"), blocks - n(&c1, "failed"), "{c2}");
    assert_eq!(n(&c2, "udts_exported"), 0, "{c2}");
    // The analysis still sees everything (files linked from the cache).
    let env = b.ok(
        "tia_code",
        json!({"action":"explain","plc":PLC,"block":"FC_Scale"}),
    );
    assert_eq!(env["data"]["digest"]["name"], "FC_Scale", "{env}");
}

/// A build longer than the bounded wait: the first call answers `export_in_progress` with progress,
/// the build goes on in the background, and a later call gets the set without exporting again.
#[test]
fn slow_build_answers_in_progress_and_finishes_in_the_background() {
    let mut s = common::start_with_env(
        &["--fake-arg=--export-delay-ms=400"],
        &[("TIA_MCP_EXPORT_WAIT_S", "1")],
    );
    s.open_sample();
    let env = s.ok("tia_code", json!({"action":"parse","plc":PLC,"limit":1}));
    let d = &env["data"];
    assert_eq!(d["status"], "export_in_progress", "{env}");
    assert_eq!(d["plc"], PLC, "{env}");
    assert!(d["progress"]["phase"].is_string(), "{env}");
    assert!(
        env["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "EXPORT_IN_PROGRESS"),
        "{env}"
    );
    // Repeat the same call until the set is there (each call waits up to 1 s).
    let mut done = None;
    for _ in 0..60 {
        let env = s.ok("tia_code", json!({"action":"parse","plc":PLC,"limit":1}));
        if env["data"]["status"] == "export_in_progress" {
            continue;
        }
        done = Some(env);
        break;
    }
    let env = done.expect("the background build finished");
    let c = &env["data"]["set"]["cache"];
    assert_eq!(n(c, "exported") + n(c, "failed"), n(c, "blocks"), "{c}");
    let set_id = env["data"]["set"]["set_id"].clone();
    // The next call uses the ready set at once.
    let env = s.ok("tia_code", json!({"action":"metrics","plc":PLC}));
    assert_eq!(env["data"]["set"]["set_id"], set_id, "{env}");
    // Exactly one set folder exists in the session (no orphans).
    let sets: Vec<_> = std::fs::read_dir(s.data.join("sessions"))
        .unwrap()
        .flatten()
        .flat_map(|x| {
            std::fs::read_dir(x.path().join("code"))
                .into_iter()
                .flatten()
                .flatten()
        })
        .filter(|e| e.file_name().to_string_lossy().starts_with("set-"))
        .collect();
    assert_eq!(sets.len(), 1, "{sets:?}");
}

/// ADR-0026: TIA exports no block while the project is online with the PLC (field, V21: 979 blocks tried in
/// ~39 minutes, none exported). A single export answers PLC_ONLINE with the go-offline hint (not
/// OPENNESS_EXCEPTION), and a set build stops at the first batch with PLC_ONLINE instead of trying every block.
#[test]
fn plc_online_fails_fast_with_plc_online() {
    // Each attempted block export would take 2 s: a build that tried the blocks would last far longer.
    let mut s = common::start_with_env(
        &["--fake-arg=--plc-online", "--fake-arg=--export-delay-ms=2000"],
        &[("TIA_MCP_EXPORT_WAIT_S", "60")],
    );
    s.open_sample();
    let env = s.err(
        "tia_blocks",
        json!({"action":"export_xml","path":"PLC_1/Program blocks/Motors/FB_Motor"}),
        "PLC_ONLINE",
    );
    let e = &env["error"];
    assert_eq!(e["retryable"], true, "{env}");
    assert!(e["message"].as_str().unwrap().contains("online mode"), "{env}");
    assert!(e["hint"].as_str().unwrap().contains("Go offline"), "{env}");
    // The SD export does not fall back to SimaticML (refused online as well).
    s.err(
        "tia_blocks",
        json!({"action":"export_simatic_sd","path":"PLC_1/Program blocks/Motors/FB_Motor"}),
        "PLC_ONLINE",
    );
    let t0 = std::time::Instant::now();
    let env = s.err(
        "tia_code",
        json!({"action":"parse","plc":PLC,"limit":1}),
        "PLC_ONLINE",
    );
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        t0.elapsed()
    );
    let msg = env["error"]["message"].as_str().unwrap();
    assert!(msg.contains("stopped"), "{env}");
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("Go offline"),
        "{env}"
    );
    // The session is not degraded by it.
    let st = s.ok("tia_session", json!({"action":"status"}));
    assert_ne!(st["data"]["worker"]["state"], "degraded", "{st}");
}
