//! T2 (ADR-0014 amendment 2026-12-15 b) against the fake worker, for a PLC with two identical machine
//! lines: `tia_code(action=lint)` with `profile` and `lines` (rule foreign-line), `compare_twins` (twin
//! blocks normalized by line token and declared offsets), and `render_many` (many blocks to files).
//! The LAD blocks are the real V21 export `tests/golden/lad/45_fixture_tags.xml` with its block and tag
//! names changed; the SCL twins are sources created through the fake like any SCL block.

mod common;

use common::{PLC, TABLE};
use serde_json::{Value, json};

fn golden(rel: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/golden")
            .join(rel),
    )
    .unwrap()
}

/// Golden 45 (Contact "Start", negated Contact "Stop", Coil "MotorOn") renamed for one line.
fn lad(name: &str, start: &str, stop: &str, motor: &str) -> String {
    golden("lad/45_fixture_tags.xml")
        .replace(
            "<Name>T_LAD_45_fixture_tags</Name>",
            &format!("<Name>{name}</Name>"),
        )
        .replace(
            "<Component Name=\"Start\" />",
            &format!("<Component Name=\"{start}\" />"),
        )
        .replace(
            "<Component Name=\"Stop\" />",
            &format!("<Component Name=\"{stop}\" />"),
        )
        .replace(
            "<Component Name=\"MotorOn\" />",
            &format!("<Component Name=\"{motor}\" />"),
        )
}

fn scl(name: &str, line: &str, input: &str) -> String {
    format!(
        "FUNCTION \"{name}\" : Void\n{{ S7_Optimized_Access := 'TRUE' }}\nVERSION : 0.1\n\nBEGIN\n\t\"{line}_Motor\" := \"{line}_Start\" AND {input};\nEND_FUNCTION\n"
    )
}

/// Two lines: line B's motor block reads line A's stop button (the bug to find).
fn server() -> common::Server {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    let tags: Vec<Value> = [
        ("LineA_Start", "%I40.0"),
        ("LineA_Stop", "%I40.1"),
        ("LineA_Motor", "%Q40.0"),
        ("LineB_Start", "%I42.0"),
        ("LineB_Stop", "%I42.1"),
        ("LineB_Motor", "%Q42.0"),
    ]
    .iter()
    .map(|(n, a)| json!({"name": n, "datatype": "Bool", "address": a}))
    .collect();
    s.ok(
        "tia_tags",
        json!({"action":"create_tags_bulk","table":TABLE,"tags":tags}),
    );
    for doc in [
        lad("FC_LineA_Motor", "LineA_Start", "LineA_Stop", "LineA_Motor"),
        lad("FC_LineB_Motor", "LineB_Start", "LineA_Stop", "LineB_Motor"),
        lad("FC_LineA_Only", "LineA_Start", "LineA_Stop", "LineA_Motor"),
        // Breaks the FC_ prefix of the default naming rule: a style finding.
        golden("lad/01_contact_coil.xml"),
    ] {
        s.ok(
            "tia_blocks",
            json!({"action":"import_xml","plc":PLC,"document":doc}),
        );
    }
    for (name, line, input) in [
        ("FC_LineA_Calc", "LineA", "%I40.2"),
        ("FC_LineB_Calc", "LineB", "%I42.2"),
    ] {
        s.ok(
            "tia_blocks",
            json!({"action":"create_from_source","plc":PLC,"file_name":format!("{name}.scl"),
                   "source":scl(name, line, input)}),
        );
    }
    s
}

fn findings(env: &Value) -> Vec<Value> {
    env["data"]["findings"].as_array().cloned().unwrap_or_default()
}

#[test]
fn lint_profiles_and_foreign_line_references() {
    let mut s = server();
    // Default profile: every rule (style included), each finding with its category.
    let all = s.ok("tia_code", json!({"action":"lint","plc":PLC,"limit":1000}));
    common::assert_envelope(&all);
    assert_eq!(all["data"]["profile"], "all");
    let f = findings(&all);
    assert!(
        f.iter()
            .any(|x| x["rule"] == "naming" && x["category"] == "style"),
        "{all}"
    );
    assert!(all["data"]["by_category"]["style"].as_u64().unwrap() > 0);
    // profile=bugs: only logic rules; lines declared: line B's block reading line A's stop button.
    let lines = json!([{"name":"LineA"},{"name":"LineB"}]);
    let bugs = s.ok(
        "tia_code",
        json!({"action":"lint","plc":PLC,"profile":"bugs","lines":lines,"limit":1000}),
    );
    assert_eq!(bugs["data"]["profile"], "bugs");
    assert_eq!(bugs["data"]["lines"], json!(["LineA", "LineB"]));
    let f = findings(&bugs);
    assert!(f.iter().all(|x| x["category"] == "logic"), "{bugs}");
    let foreign: Vec<&Value> = f.iter().filter(|x| x["rule"] == "foreign-line").collect();
    assert_eq!(foreign.len(), 1, "{bugs}");
    assert_eq!(foreign[0]["location"]["unit"], "FC_LineB_Motor");
    assert_eq!(foreign[0]["location"]["network"], 1);
    assert_eq!(foreign[0]["symbol"], "\"LineA_Stop\"");
    assert_eq!(bugs["data"]["by_rule"]["foreign-line"], 1, "{bugs}");
    // The two blocks of line A drive the same coil: an existing logic rule, also in the profile.
    assert!(f.iter().any(|x| x["rule"] == "multiple-writers"), "{bugs}");
    // profile=style has none of them.
    let style = s.ok(
        "tia_code",
        json!({"action":"lint","plc":PLC,"profile":"style","lines":lines,"limit":1000}),
    );
    assert!(
        findings(&style).iter().all(|x| x["category"] == "style"),
        "{style}"
    );
    // Address ranges instead of tokens: line A's range holds the input line B reads.
    let by_addr = s.ok(
        "tia_code",
        json!({"action":"lint","plc":PLC,"profile":"bugs","limit":1000,
               "lines":[{"name":"A","block_pattern":"*_LineA_*","tag_pattern":"none","address_ranges":["%I40.0..%I41.7"]},
                        {"name":"B","block_pattern":"*_LineB_*","tag_pattern":"none","address_ranges":["%I42.0..%I43.7"]}]}),
    );
    let units: Vec<String> = findings(&by_addr)
        .iter()
        .filter(|x| x["rule"] == "foreign-line")
        .map(|x| x["location"]["unit"].as_str().unwrap_or("").to_owned())
        .collect();
    assert_eq!(units, vec!["FC_LineB_Motor"], "{by_addr}");
    // Invalid lines are rejected before any export.
    s.err(
        "tia_code",
        json!({"action":"lint","plc":PLC,"lines":[{"name":"A","address_ranges":["%Z1"]}]}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn twins_report_only_real_differences() {
    let mut s = server();
    let env = s.ok(
        "tia_code",
        json!({"action":"compare_twins","plc":PLC,"line_map":{"LineA":"LineB"},"address_offsets":{"I":2},
               "include_equal":true}),
    );
    common::assert_envelope(&env);
    let d = &env["data"];
    assert_eq!(d["pairs_total"], 2, "{env}");
    assert_eq!(d["equal"], 1, "{env}");
    assert_eq!(d["different"], 1, "{env}");
    assert_eq!(d["unpaired_a"]["names"], json!(["FC_LineA_Only"]), "{env}");
    let pairs = d["pairs"].as_array().unwrap();
    let calc = pairs.iter().find(|p| p["a"] == "FC_LineA_Calc").unwrap();
    assert_eq!(calc["format"], "source");
    assert_eq!(calc["equal"], true, "{calc}");
    let motor = pairs.iter().find(|p| p["a"] == "FC_LineA_Motor").unwrap();
    assert_eq!(motor["b"], "FC_LineB_Motor");
    assert_eq!(motor["format"], "rendered");
    assert_eq!(motor["networks_different"], json!([1]), "{motor}");
    let diff = &motor["differences"][0];
    assert_eq!(diff["kind"], "name", "{motor}");
    assert_eq!(diff["network"], 1);
    assert!(
        diff["b"].as_str().unwrap().eq_ignore_ascii_case("\"LineA_Stop\""),
        "{diff}"
    );
    // Without the declared address offset the SCL twins differ by their input address.
    let raw = s.ok(
        "tia_code",
        json!({"action":"compare_twins","plc":PLC,"line_map":{"LineA":"LineB"},"report_file":true}),
    );
    let d = &raw["data"];
    assert_eq!(d["different"], 2, "{raw}");
    assert_eq!(d["total"], 2);
    let calc = d["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["a"] == "FC_LineA_Calc")
        .unwrap();
    assert_eq!(calc["differences"][0]["kind"], "literal", "{calc}");
    assert_eq!(calc["differences"][0]["a"], "%i40.2");
    // The whole result as a file in the data dir.
    let path = d["report"]["file_path"].as_str().unwrap();
    let report: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(report["pairs"].as_array().unwrap().len(), 2);
    // Paging over the differing pairs.
    let p1 = s.ok(
        "tia_code",
        json!({"action":"compare_twins","plc":PLC,"line_map":{"LineA":"LineB"},"limit":1}),
    );
    let cur = p1["data"]["next_cursor"].as_str().unwrap().to_owned();
    let p2 = s.ok(
        "tia_code",
        json!({"action":"compare_twins","plc":PLC,"line_map":{"LineA":"LineB"},"limit":1,"cursor":cur}),
    );
    assert_ne!(p1["data"]["pairs"][0]["a"], p2["data"]["pairs"][0]["a"]);
    s.err(
        "tia_code",
        json!({"action":"compare_twins","plc":PLC,"line_map":{"LineA":"linea"}}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn render_many_writes_files_and_an_index() {
    let mut s = server();
    let env = s.ok(
        "tia_code",
        json!({"action":"render_many","plc":PLC,"pattern":"FC_Line*","layout":"both","limit":2}),
    );
    common::assert_envelope(&env);
    let d = &env["data"];
    assert_eq!(d["counts"]["selected"], 5, "{env}");
    assert_eq!(d["counts"]["written"], 5);
    assert_eq!(d["counts"]["rendered"], 3);
    assert_eq!(d["counts"]["source"], 2);
    assert_eq!(d["total"], 5);
    assert_eq!(d["files"].as_array().unwrap().len(), 2);
    assert!(d["next_cursor"].is_string());
    let dir = std::path::PathBuf::from(d["dir"].as_str().unwrap());
    let lad = std::fs::read_to_string(dir.join("FC_LineB_Motor.txt")).unwrap();
    assert!(lad.contains("RUNG wire#powerrail"), "{lad}");
    assert!(lad.contains("\"LineA_Stop\""), "{lad}");
    let src = std::fs::read_to_string(dir.join("FC_LineA_Calc.scl")).unwrap();
    assert!(src.contains("%I40.2"), "{src}");
    let all = std::fs::read_to_string(d["combined"]["file_path"].as_str().unwrap()).unwrap();
    assert!(all.contains("// ===== FC_LineA_Motor (") && all.contains("// ===== FC_LineB_Calc ("));
    let index: Value =
        serde_json::from_str(&std::fs::read_to_string(d["index"]["file_path"].as_str().unwrap()).unwrap())
            .unwrap();
    assert_eq!(index["blocks"].as_array().unwrap().len(), 5);
    // The index is an export of the session like any other.
    let id = d["index"]["export_id"].as_str().unwrap();
    let r = s.ok("tia_exports", json!({"action":"read","export_id":id}));
    assert!(
        r["data"]["content"].as_str().unwrap().contains("FC_LineA_Calc"),
        "{r}"
    );
    // By folder (block group of the sample project), code blocks only.
    let g = s.ok(
        "tia_code",
        json!({"action":"render_many","plc":PLC,"folder":"Program blocks/Motors","code_only":true}),
    );
    let names: Vec<&str> = g["data"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["FB_Motor"], "{g}");
    // Named blocks must exist.
    s.err(
        "tia_code",
        json!({"action":"render_many","plc":PLC,"blocks":["FC_Nope"]}),
        "NOT_FOUND",
    );
}
