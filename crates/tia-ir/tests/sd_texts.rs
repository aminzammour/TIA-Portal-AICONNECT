//! T1: texts of a real SIMATIC SD export (V21 build 2100.0.121.1, 2026-12-09): block `T3P_Texts`
//! imported into a copy of the fixture project Sample from `tests/golden/sd/T3P_Texts.xml` (the
//! real export `tests/golden/lad/68_titles_comments.xml` with a block title and a two-line block
//! comment added), exported with `tia_blocks(action=export_simatic_sd)`: the worker's
//! `.s7dcl.zip` and its two entries, unchanged (BOM, CRLF).

use tia_ir::sd::texts::{NetworkTextRefs, parse_s7res, text_refs};
use tia_ir::zip::read_zip;

fn golden(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../tests/golden/sd/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

#[test]
fn real_s7res_resolves_every_text_id_of_the_s7dcl() {
    let res = String::from_utf8(golden("T3P_Texts.s7res")).unwrap();
    let texts = parse_s7res(&res).unwrap();
    let ids: Vec<&str> = texts.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["MLC_3GR", "MLC_3P4", "MLC_4a4", "MLC_zL", "MLC_4GV"]);
    let en = |id: &str| texts.iter().find(|t| t.id == id).unwrap().texts["en-US"].clone();
    assert_eq!(en("MLC_3GR"), "Block title: with colon");
    assert_eq!(en("MLC_3P4"), "line one\nline two \"quoted\" - key: value & more");
    assert_eq!(en("MLC_4a4"), "Start condition");
    assert_eq!(en("MLC_zL"), "Synthetic comment one");
    assert_eq!(en("MLC_4GV"), "Second network");

    let doc = String::from_utf8(golden("T3P_Texts.s7dcl")).unwrap();
    let r = text_refs(&doc);
    assert_eq!(r.block_title.as_deref(), Some("MLC_3GR"));
    assert_eq!(r.block_comment.as_deref(), Some("MLC_3P4"));
    assert_eq!(
        r.networks,
        vec![
            NetworkTextRefs {
                number: 1,
                title: Some("MLC_4a4".into()),
                comment: Some("MLC_zL".into())
            },
            NetworkTextRefs {
                number: 2,
                title: Some("MLC_4GV".into()),
                comment: None
            },
        ]
    );
}

#[test]
fn real_zip_holds_the_document_and_its_resources() {
    let entries = read_zip(&golden("T3P_Texts.s7dcl.zip")).unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "PLC_1_Program_blocks_T3P_Texts.s7dcl",
            "PLC_1_Program_blocks_T3P_Texts.s7res"
        ]
    );
    assert_eq!(entries[0].data, golden("T3P_Texts.s7dcl"));
    assert_eq!(entries[1].data, golden("T3P_Texts.s7res"));
}

/// Field report (2026-12-09): a client script matched `.s7res` ids case-insensitively and took the
/// title of `MLC_37u` for `MLC_37U`. TIA text ids are case-sensitive: two ids that differ only in
/// case are two texts, and each resolves to its own.
#[test]
fn text_ids_are_case_sensitive() {
    let res = "\u{feff}MultiLingualTexts:\r\n  - id: MLC_37u\r\n    en-US: VALVE V045 CONTROL\r\n  - id: MLC_37U\r\n    en-US: VALVE SV005 CONTROL\r\n";
    let texts = parse_s7res(res).unwrap();
    assert_eq!(texts.len(), 2);
    let en = |id: &str| {
        texts
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.texts.get("en-US"))
            .cloned()
    };
    assert_eq!(en("MLC_37u").as_deref(), Some("VALVE V045 CONTROL"));
    assert_eq!(en("MLC_37U").as_deref(), Some("VALVE SV005 CONTROL"));
}
