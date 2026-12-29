//! T2 (ADR-0025) against the fake worker: `tia_code(action=render)` of a real V21 LAD export
//! (paged by network, `rendered_by`), `tia_code(action=compare_blocks)` with a renamed copy,
//! `instance_of` in `tia_blocks list` (read_interface: T3 only, the fake exports no SimaticML DBs), DB members in
//! `tia_code(action=find_references)` with reads and writes, the dotted-name hint of
//! `tia_tags(action=find_usages)`, and text reads of an SD zip in `tia_exports(action=read)`.

mod common;

use common::PLC;
use serde_json::{Value, json};

fn golden(rel: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/golden")
            .join(rel),
    )
    .unwrap()
}

const LAD: &str = "T_LAD_67_multi_network";
const COPY: &str = "T_LAD_67_copy";

/// Edit server with golden 67 and a copy whose operands are renamed consistently.
fn server() -> common::Server {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    let xa = golden("lad/67_multi_network.xml");
    let mut xb = xa.replace(&format!("<Name>{LAD}</Name>"), &format!("<Name>{COPY}</Name>"));
    for (a, b) in [
        ("a1", "b1"),
        ("a2", "b2"),
        ("q1", "r1"),
        ("m1", "n1"),
        ("v1", "w1"),
    ] {
        xb = xb.replace(
            &format!("<Component Name=\"{a}\" />"),
            &format!("<Component Name=\"{b}\" />"),
        );
    }
    for doc in [xa, xb] {
        s.ok(
            "tia_blocks",
            json!({"action":"import_xml","plc":PLC,"document":doc}),
        );
    }
    s
}

#[test]
fn render_is_paged_by_network_and_declares_its_origin() {
    let mut s = server();
    let env = s.ok(
        "tia_code",
        json!({"action":"render","plc":PLC,"block":LAD,"limit":2}),
    );
    common::assert_envelope(&env);
    let d = &env["data"];
    assert_eq!(d["rendered_by"], "tia-mcp from SimaticML", "{env}");
    assert_eq!(d["block"]["name"], LAD);
    assert_eq!(d["total"], 5, "{env}");
    let nets = d["networks"].as_array().unwrap();
    assert_eq!(nets.len(), 2);
    assert_eq!(nets[0]["number"], 1);
    assert_eq!(nets[0]["language"], "LAD");
    assert_eq!(nets[0]["format"], "simatic_sd");
    let t = nets[0]["text"].as_str().unwrap();
    assert!(t.contains("// Network 1 [LAD]"), "{t}");
    assert!(t.contains("RUNG wire#powerrail"), "{t}");
    let cursor = d["next_cursor"].as_str().unwrap().to_owned();
    let p2 = s.ok(
        "tia_code",
        json!({"action":"render","plc":PLC,"block":LAD,"limit":2,"cursor":cursor}),
    );
    assert_eq!(p2["data"]["networks"][0]["number"], 3, "{p2}");
    // One network.
    let one = s.ok(
        "tia_code",
        json!({"action":"render","plc":PLC,"block":LAD,"network":5}),
    );
    assert_eq!(one["data"]["networks"].as_array().unwrap().len(), 1);
    assert_eq!(one["data"]["networks"][0]["number"], 5);
    s.err(
        "tia_code",
        json!({"action":"render","plc":PLC,"block":LAD,"network":9}),
        "NOT_FOUND",
    );
    // By path: the block is exported directly.
    let byp = s.ok(
        "tia_code",
        json!({"action":"render","plc":PLC,"path":format!("{PLC}/Program blocks/{LAD}")}),
    );
    assert_eq!(byp["data"]["total"], 5, "{byp}");
    assert_eq!(byp["data"]["source"]["from"], "export");
}

#[test]
fn compare_blocks_maps_names() {
    let mut s = server();
    let env = s.ok(
        "tia_code",
        json!({"action":"compare_blocks","plc":PLC,"a":LAD,"b":COPY}),
    );
    let d = &env["data"];
    assert_eq!(d["equal"], true, "{env}");
    assert_eq!(d["networks_equal"], 5);
    let map: Vec<(String, String)> = d["mapping"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["a"].as_str().unwrap().into(), m["b"].as_str().unwrap().into()))
        .collect();
    assert!(map.contains(&("#a1".into(), "#b1".into())), "{map:?}");
    let strict = s.ok(
        "tia_code",
        json!({"action":"compare_blocks","plc":PLC,"a":LAD,"b":COPY,"ignore_names":false}),
    );
    assert_eq!(strict["data"]["equal"], false, "{strict}");
    assert_eq!(strict["data"]["differences"][0]["kind"], "name");
}

#[test]
fn instance_of_and_db_member_references() {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    let list = s.ok("tia_blocks", json!({"action":"list","plc":PLC}));
    let blocks = list["data"]["blocks"].as_array().unwrap();
    let idb = blocks
        .iter()
        .find(|b| b["name"] == "DB_Motor1")
        .expect("DB_Motor1");
    assert_eq!(idb["instance_of"], "FB_Motor", "{idb}");
    assert!(
        blocks
            .iter()
            .filter(|b| b["name"] != "DB_Motor1")
            .all(|b| b.get("instance_of").is_none())
    );
    // A Main that reads and writes a global DB member and reads an instance DB member.
    let main = "ORGANIZATION_BLOCK \"Main\"\n{ S7_Optimized_Access := 'TRUE' }\nVERSION : 0.1\n   VAR_TEMP\n      r : Bool;\n   END_VAR\n\nBEGIN\n\t\"DB_Global\".Cycles := \"DB_Global\".Cycles + 1;\n\t#r := \"DB_Motor1\".Running;\nEND_ORGANIZATION_BLOCK\n";
    s.ok(
        "tia_blocks",
        json!({"action":"create_from_source","plc":PLC,"file_name":"Main.scl","source":main,"overwrite":true,"confirm":true}),
    );
    for q in ["\"DB_Global\".Cycles", "DB_Global.Cycles"] {
        let env = s.ok(
            "tia_code",
            json!({"action":"find_references","plc":PLC,"symbol":q}),
        );
        assert_eq!(env["data"]["symbol"], "member:block:DB_Global/Cycles", "{env}");
        let kinds: Vec<&str> = env["data"]["references"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["kind"].as_str().unwrap())
            .collect();
        assert!(kinds.iter().any(|k| k.contains("read")), "{kinds:?}");
        assert!(kinds.iter().any(|k| k.contains("write")), "{kinds:?}");
    }
    let env = s.ok(
        "tia_code",
        json!({"action":"find_references","plc":PLC,"symbol":"\"DB_Motor1\".Running"}),
    );
    assert_eq!(env["data"]["symbol"], "member:block:FB_Motor/Running", "{env}");
    assert_eq!(env["data"]["through_db"], "DB_Motor1");
    // find_usages with a dotted name points at find_references.
    let e = s.call(
        "tia_tags",
        json!({"action":"find_usages","plc":PLC,"name":"DB_Global.Cycles"}),
    );
    assert!(
        e.to_string().contains("find_references"),
        "find_usages of a dotted name should point at find_references: {e}"
    );
}

#[test]
fn sd_zip_export_is_read_as_text() {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    // A real V21 SD export with its .s7res (tests/golden/sd): exported again as `.s7dcl.zip`.
    s.ok(
        "tia_blocks",
        json!({"action":"import_sd","plc":PLC,"name":"T3P_Texts","document":golden("sd/T3P_Texts.s7dcl"),
               "resources":golden("sd/T3P_Texts.s7res")}),
    );
    let env = s.ok(
        "tia_blocks",
        json!({"action":"export_simatic_sd","path":format!("{PLC}/Program blocks/T3P_Texts")}),
    );
    let id = find_export_id(&env).unwrap_or_else(|| panic!("no export id: {env}"));
    let r = s.ok("tia_exports", json!({"action":"read","export_id":id}));
    let d = &r["data"];
    assert_eq!(d["encoding"], "utf-8", "{r}");
    assert!(d["entry"].as_str().unwrap().ends_with(".s7dcl"), "{r}");
    assert!(d["content"].as_str().unwrap().contains("T3P_Texts"), "{r}");
    assert_eq!(d["entries"].as_array().unwrap().len(), 2, "{r}");
    let res = s.ok(
        "tia_exports",
        json!({"action":"read","export_id":id,"entry":".s7res"}),
    );
    assert!(
        res["data"]["entry"].as_str().unwrap().ends_with(".s7res"),
        "{res}"
    );
    assert!(
        res["data"].get("base64").is_none() && res["data"]["encoding"] == "utf-8",
        "{res}"
    );
    let page = s.ok(
        "tia_exports",
        json!({"action":"read","export_id":id,"line_offset":0,"line_limit":3}),
    );
    assert_eq!(page["data"]["lines"], 3, "{page}");
    assert_eq!(page["data"]["next_line_offset"], 3, "{page}");
}

fn find_export_id(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => {
            if let Some(Value::String(s)) = m.get("export_id") {
                return Some(s.clone());
            }
            m.values().find_map(find_export_id)
        }
        Value::Array(a) => a.iter().find_map(find_export_id),
        _ => None,
    }
}
