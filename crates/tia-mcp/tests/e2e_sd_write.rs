//! T2 (ADR-0030) against the fake worker: SD writes for agents. Input files inside the allowed
//! roots, inline network titles / comments (ids and `.s7res` generated), TIA's messages per network
//! (the fake compiler names `<block>/Network N` like TIA), `lad_check_tia` with a temporary block
//! that is deleted again, `patch_network` (replace / insert / delete, rollback), `sd_reference`.

mod common;

use common::PLC;
use serde_json::{Value, json};

/// Two LAD networks on the sample project's global tags `"Start"` / `"MotorOn"`.
const BASE: &str = "{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}\nFUNCTION \"T_Sd\" : Void\n    VAR_INPUT\n        a : Bool;\n    END_VAR\n\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( \"Start\" )\n            Coil( \"MotorOn\" )\n        END_RUNG\n    END_NETWORK\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( #a )\n            Coil( \"MotorOn\" )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";

const BLOCK: &str = "PLC_1/Program blocks/T_Sd";

fn server() -> common::Server {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    s
}

fn sd_of(s: &mut common::Server, path: &str) -> (String, Option<String>) {
    let env = s.ok("tia_blocks", json!({"action":"export_simatic_sd","path":path}));
    let id = find(&env, "export_id").unwrap_or_else(|| panic!("no export id: {env}"));
    let doc = s.ok("tia_exports", json!({"action":"read","export_id":id}));
    let text = doc["data"]["content"].as_str().unwrap().to_owned();
    let res = s
        .call(
            "tia_exports",
            json!({"action":"read","export_id":id,"entry":".s7res"}),
        )
        .get("data")
        .and_then(|d| d["content"].as_str().map(str::to_owned));
    (text, res)
}

fn find(v: &Value, key: &str) -> Option<String> {
    match v {
        Value::Object(m) => {
            if let Some(Value::String(s)) = m.get(key) {
                return Some(s.clone());
            }
            m.values().find_map(|x| find(x, key))
        }
        Value::Array(a) => a.iter().find_map(|x| find(x, key)),
        _ => None,
    }
}

fn block_names(s: &mut common::Server) -> Vec<String> {
    let env = s.ok("tia_blocks", json!({"action":"list","plc":PLC,"limit":500}));
    env["data"]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["name"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn import_sd_from_a_file_with_inline_network_texts() {
    let mut s = server();
    let file = s.fixtures.join("T_Sd.s7dcl");
    std::fs::write(&file, format!("\u{feff}{BASE}")).unwrap();
    let env = s.ok(
        "tia_blocks",
        json!({"action":"import_sd","plc":PLC,"name":"T_Sd","file":file.display().to_string(),
               "block_title":"Motor block",
               "network_texts":[{"network":1,"title":"Start motor","comment":{"en-US":"from the start tag","it-IT":"dal tag start"}},
                                {"network":2,"title":"Hold"}]}),
    );
    common::assert_envelope(&env);
    assert_eq!(env["data"]["texts_written"], true, "{env}");
    let (doc, res) = sd_of(&mut s, BLOCK);
    assert!(doc.contains("S7_BlockTitle := \"MLC_tm"), "{doc}");
    assert_eq!(doc.matches("S7_NetworkTitle := \"MLC_tm").count(), 2, "{doc}");
    let res = res.expect("the export carries the generated .s7res");
    for t in ["Motor block", "Start motor", "dal tag start", "Hold"] {
        assert!(res.contains(t), "{t} missing in {res}");
    }
    // Outside the allowed roots, and document + file together.
    let outside = std::env::temp_dir().join("tia-mcp-outside.s7dcl");
    std::fs::write(&outside, BASE).unwrap();
    let e = s.call(
        "tia_blocks",
        json!({"action":"import_sd","plc":PLC,"name":"T_Sd","file":outside.display().to_string(),"overwrite":true,"confirm":true}),
    );
    assert_eq!(e["ok"], false, "{e}");
    assert_eq!(e["error"]["code"], "VALIDATION_FAILED", "{e}");
    assert!(e["error"]["message"].as_str().unwrap().contains("allowed"), "{e}");
    let _ = std::fs::remove_file(outside);
    s.err(
        "tia_blocks",
        json!({"action":"import_sd","plc":PLC,"name":"T_Sd2","document":BASE,"file":file.display().to_string()}),
        "VALIDATION_FAILED",
    );
    // lad_check reads files too.
    let c = s.ok(
        "tia_blocks",
        json!({"action":"lad_check","file":file.display().to_string()}),
    );
    assert_eq!(c["data"]["valid"], true, "{c}");
    assert_eq!(c["data"]["errors"], 0, "{c}");
}

#[test]
fn compile_errors_name_the_network_and_its_line() {
    let mut s = server();
    let bad = BASE.replace("Contact( #a )", "Contact( \"NoSuchTag\" )");
    let env = s.err(
        "tia_blocks",
        json!({"action":"import_sd","plc":PLC,"name":"T_Sd","document":bad}),
        "COMPILE_FAILED",
    );
    let diags = env["diagnostics"]
        .as_array()
        .unwrap_or_else(|| panic!("no diagnostics: {env}"));
    let d = diags
        .iter()
        .find(|d| d["message"].as_str().unwrap_or("").contains("NoSuchTag"))
        .unwrap_or_else(|| panic!("{env}"));
    assert!(d["message"].as_str().unwrap().starts_with("network 2:"), "{d}");
    assert_eq!(d["line"], 19, "line of the second NETWORK keyword: {d}");
    assert!(
        env["error"]["message"].as_str().unwrap().contains("network(s) 2"),
        "{env}"
    );
}

#[test]
fn lad_check_tia_uses_a_temporary_block_and_reports_per_network() {
    let mut s = server();
    let before = block_names(&mut s);
    let ok = s.ok(
        "tia_blocks",
        json!({"action":"lad_check_tia","plc":PLC,"document":BASE}),
    );
    common::assert_envelope(&ok);
    let tia = &ok["data"]["tia"];
    assert_eq!(tia["ok"], true, "{ok}");
    assert_eq!(tia["cleanup"], json!(["deleted"]), "{ok}");
    assert!(tia["temp_block"].as_str().unwrap().starts_with("TiaMcpCheck_"));

    let bad = BASE.replace("Contact( #a )", "Contact( \"NoSuchTag\" )");
    let env = s.ok(
        "tia_blocks",
        json!({"action":"lad_check_tia","plc":PLC,"document":bad}),
    );
    let tia = &env["data"]["tia"];
    assert_eq!(tia["ok"], false, "{env}");
    assert_eq!(tia["stage"], "compile", "{env}");
    assert_eq!(tia["networks_with_errors"], json!([2]), "{env}");
    assert!(
        env["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["line"] == 19),
        "{env}"
    );
    // The block named in the document was never created and no temporary block is left.
    assert_eq!(block_names(&mut s), before);
}

#[test]
fn patch_network_replace_insert_delete_and_rollback() {
    let mut s = server();
    s.ok(
        "tia_blocks",
        json!({"action":"import_sd","plc":PLC,"name":"T_Sd","document":BASE,
               "network_texts":[{"network":2,"title":"Hold"}]}),
    );
    let rung = "RUNG wire#powerrail\n    Contact( #a )\n    Contact( \"Start\" )\n    Coil( \"MotorOn\" )\nEND_RUNG\n";
    // dry run: the patched network, nothing imported.
    let dry = s.ok(
        "tia_blocks",
        json!({"action":"patch_network","path":BLOCK,"network":2,"text":rung,"dry_run":true}),
    );
    common::assert_envelope(&dry);
    let changed = &dry["data"]["changed_networks"][0];
    assert_eq!(changed["network"], 2, "{dry}");
    assert!(
        changed["text"].as_str().unwrap().contains("Contact( \"Start\" )"),
        "{dry}"
    );
    assert!(sd_of(&mut s, BLOCK).0.matches("Contact(").count() == 2);
    // replace by title: the title stays.
    let env = s.ok(
        "tia_blocks",
        json!({"action":"patch_network","path":BLOCK,"network_title":"Hold","text":rung}),
    );
    assert_eq!(env["data"]["networks_after"], 2, "{env}");
    let (doc, res) = sd_of(&mut s, BLOCK);
    assert_eq!(doc.matches("Contact(").count(), 3, "{doc}");
    assert!(doc.contains("S7_NetworkTitle"), "{doc}");
    assert!(res.unwrap_or_default().contains("Hold"));
    // insert after the last network, with a new title.
    let env = s.ok(
        "tia_blocks",
        json!({"action":"patch_network","path":BLOCK,"network":2,"op":"insert_after","text":rung,"title":"Third"}),
    );
    assert_eq!(env["data"]["networks_after"], 3, "{env}");
    assert!(sd_of(&mut s, BLOCK).1.unwrap_or_default().contains("Third"));
    // delete network 1.
    let env = s.ok(
        "tia_blocks",
        json!({"action":"patch_network","path":BLOCK,"network":1,"op":"delete"}),
    );
    assert_eq!(env["data"]["networks_after"], 2, "{env}");
    // Deleting a titled network drops its text from the .s7res (TIA refuses unused ids).
    let env = s.ok(
        "tia_blocks",
        json!({"action":"patch_network","path":BLOCK,"network_title":"Third","op":"delete"}),
    );
    assert_eq!(env["data"]["networks_after"], 1, "{env}");
    assert!(!sd_of(&mut s, BLOCK).1.unwrap_or_default().contains("Third"));
    let kept = sd_of(&mut s, BLOCK).0;
    // A patch TIA does not compile: error per network, the block is as before.
    let bad = rung.replace("\"Start\"", "\"NoSuchTag\"");
    let e = s.err(
        "tia_blocks",
        json!({"action":"patch_network","path":BLOCK,"network":1,"text":bad}),
        "COMPILE_FAILED",
    );
    assert!(
        e["error"]["message"].as_str().unwrap().contains("network(s) 1"),
        "{e}"
    );
    assert_eq!(sd_of(&mut s, BLOCK).0, kept, "rolled back");
    // delete takes no title.
    s.err(
        "tia_blocks",
        json!({"action":"patch_network","path":BLOCK,"network":1,"op":"delete","title":"x"}),
        "VALIDATION_FAILED",
    );
    // Wrong network numbers.
    s.err(
        "tia_blocks",
        json!({"action":"patch_network","path":BLOCK,"network":9,"text":rung}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn sd_reference_answers_topics_and_instructions() {
    let mut s = common::start(&[]);
    let idx = s.ok("tia_blocks", json!({"action":"sd_reference"}));
    assert!(
        idx["data"]["markdown"].as_str().unwrap().contains("## Topics"),
        "{idx}"
    );
    let t = s.ok("tia_blocks", json!({"action":"sd_reference","topic":"timers"}));
    assert!(t["data"]["markdown"].as_str().unwrap().contains("TON"), "{t}");
    s.err(
        "tia_blocks",
        json!({"action":"sd_reference","topic":"nope"}),
        "NOT_FOUND",
    );
}

#[test]
fn patch_network_in_direct_mode_reimports_the_original_on_failure() {
    let mut s = common::start(&["--mode", "edit", "--edit-strategy=direct"]);
    s.open_sample();
    s.ok(
        "tia_blocks",
        json!({"action":"import_sd","plc":PLC,"name":"T_Sd","document":BASE,
               "network_texts":[{"network":1,"title":"First"}]}),
    );
    let (kept, res) = sd_of(&mut s, BLOCK);
    let bad = "RUNG wire#powerrail\n    Contact( \"NoSuchTag\" )\n    Coil( \"MotorOn\" )\nEND_RUNG\n";
    let e = s.err(
        "tia_blocks",
        json!({"action":"patch_network","path":BLOCK,"network":2,"text":bad}),
        "COMPILE_FAILED",
    );
    let msg = e["error"]["message"].as_str().unwrap();
    assert!(msg.contains("network(s) 2") && msg.contains("rolled back"), "{e}");
    let (now, res_now) = sd_of(&mut s, BLOCK);
    assert_eq!(now, kept, "the original document is back");
    assert_eq!(res_now, res, "with its texts");
    // A good patch in direct mode is marked unsaved.
    let ok = s.ok(
        "tia_blocks",
        json!({"action":"patch_network","path":BLOCK,"network":2,"text":bad.replace("NoSuchTag", "Start")}),
    );
    assert_eq!(ok["data"]["changed_networks"][0]["network"], 2, "{ok}");
}

/// A construct real TIA refused in a recorded run (an error finding, here no editor in the block pragma)
/// is not sent to TIA again: no temporary block, `tia.run` false.
#[test]
fn lad_check_tia_does_not_import_documents_with_error_findings() {
    let mut s = server();
    let before = block_names(&mut s);
    let start = BASE.find("FUNCTION").unwrap();
    let bare = &BASE[start..];
    let env = s.ok(
        "tia_blocks",
        json!({"action":"lad_check_tia","plc":PLC,"document":bare}),
    );
    assert_eq!(env["data"]["tia"]["run"], false, "{env}");
    assert!(
        env["data"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "SD_BLOCK_PRAGMA"),
        "{env}"
    );
    assert_eq!(block_names(&mut s), before);
}
