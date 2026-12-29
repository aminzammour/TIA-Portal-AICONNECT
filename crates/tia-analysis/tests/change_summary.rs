//! T1: "where it changed" summaries (ADR-0018) against goldens in `tests/golden/changes/`.
//!
//! LAD cases: before = the real V21 export a `tests/ir/cases/*.toml` case starts from, after = the
//! real V21 re-export of that case (`tests/golden/ir/<case>.xml`, verified on TIA). SCL / DB / UDT
//! cases: the fixture sources and real exports with a small edit made here.
//! `UPDATE_GOLDEN=1 cargo test -p tia-analysis --test change_summary` rewrites the goldens.

mod common;

use common::*;
use tia_analysis::summary::{ItemChange, ObjectChange, SummaryLimits, Version, summarize};

fn golden_check(name: &str, value: &serde_json::Value) {
    let rel = format!("tests/golden/changes/{name}.json");
    let path = repo().join(&rel);
    let text = format!("{}\n", serde_json::to_string_pretty(value).unwrap());
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &text).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{rel}: {e} (run with UPDATE_GOLDEN=1 to create it)"));
    assert_eq!(
        want.replace("\r\n", "\n"),
        text,
        "{rel} differs (UPDATE_GOLDEN=1 rewrites it after review)"
    );
}

/// `start = { golden = "lad/xx" }` of an IR case.
fn start_of(case: &str) -> Option<String> {
    let t = read(&format!("tests/ir/cases/{case}.toml"));
    let line = t.lines().find(|l| l.starts_with("start"))?;
    let g = line.split("golden = \"").nth(1)?.split('"').next()?;
    Some(format!("tests/golden/{g}.xml"))
}

const LAD_CASES: &[&str] = &[
    "01_add_network_lad",
    "02_replace_network",
    "03_delete_network",
    "04_move_network",
    "05_titles_comments",
    "06_add_instruction_branch",
    "07_replace_instruction",
    "08_set_operand",
    "09_add_members",
    "10_change_type",
    "11_rename_symbol",
    "12_modify_member",
    "13_set_attribute",
];

#[test]
fn lad_ir_cases_match_goldens() {
    let limits = SummaryLimits::default();
    for case in LAD_CASES {
        let before = read(&start_of(case).unwrap_or_else(|| panic!("{case}: no start golden")));
        let after = read(&format!("tests/golden/ir/{case}.xml"));
        let s = summarize(
            &format!("PLC_1/Program blocks/{case}"),
            Some(Version::xml(&before)),
            Version::xml(&after),
            &limits,
        )
        .unwrap_or_else(|e| panic!("{case}: {e}"));
        golden_check(case, &serde_json::to_value(&s).unwrap());
    }
}

#[test]
fn lad_network_numbers_and_kinds() {
    let l = SummaryLimits::default();
    let sum = |case: &str| {
        let before = read(&start_of(case).unwrap());
        let after = read(&format!("tests/golden/ir/{case}.xml"));
        summarize(case, Some(Version::xml(&before)), Version::xml(&after), &l).unwrap()
    };
    // 01: one network appended to a one-network block -> network 2 added, titled.
    let s = sum("01_add_network_lad");
    assert_eq!(s.change, ObjectChange::Modified);
    let n = &s.networks[0];
    assert_eq!((n.number, n.kind), (Some(2), ItemChange::Added));
    assert!(n.title.is_some());
    // 03: two networks deleted from the five-network block.
    let s = sum("03_delete_network");
    assert!(
        s.networks
            .iter()
            .all(|n| n.kind == ItemChange::Removed && n.number.is_none())
    );
    assert_eq!(s.network_count, Some(3));
    // 04: networks moved: reported as moved with old and new numbers.
    let s = sum("04_move_network");
    assert!(
        s.networks
            .iter()
            .any(|n| n.kind == ItemChange::Moved && n.old_number.is_some() && n.number.is_some()),
        "{s:#?}"
    );
    // 07: S coil -> R coil on the same operand: a replacement in network 1.
    let s = sum("07_replace_instruction");
    let n = &s.networks[0];
    assert_eq!((n.number, n.kind), (Some(1), ItemChange::Modified));
    assert!(
        n.details.iter().any(|d| d.starts_with("replaced set coil")),
        "{n:#?}"
    );
    // 09: interface members added.
    let s = sum("09_add_members");
    assert!(s.interface.iter().any(|m| m.kind == ItemChange::Added));
    // A write that changes nothing.
    let x = read("tests/golden/lad/01_contact_coil.xml");
    let s = summarize("B", Some(Version::xml(&x)), Version::xml(&x), &l).unwrap();
    assert_eq!(s.change, ObjectChange::Unchanged);
    assert!(s.networks.is_empty());
    // A created block lists its networks as added.
    let s = summarize("B", None, Version::xml(&x), &l).unwrap();
    assert_eq!(s.change, ObjectChange::Created);
    assert_eq!(s.networks[0].number, Some(1));
}

#[test]
fn scl_block_reports_body_lines_and_interface() {
    let before = read("tests/fixtures/scl/FB_Motor.scl");
    let body_start = before.lines().position(|l| l.trim() == "BEGIN").unwrap();
    // Insert one statement as the second line of the code section and add an input.
    let mut lines: Vec<String> = before.lines().map(str::to_owned).collect();
    lines.insert(body_start + 2, "    #Extra := TRUE;".into());
    let var_input = lines.iter().position(|l| l.trim() == "VAR_INPUT").unwrap();
    lines.insert(var_input + 1, "      Extra : Bool;".into());
    let after = lines.join("\n");
    let s = summarize(
        "PLC_1/Program blocks/FB_Motor",
        Some(Version::scl(&before)),
        Version::scl(&after),
        &SummaryLimits::default(),
    )
    .unwrap();
    assert_eq!(s.change, ObjectChange::Modified);
    assert!(s.networks.is_empty(), "SCL sources report lines, not networks");
    assert_eq!(s.lines.len(), 1, "{:#?}", s.lines);
    assert_eq!(
        (s.lines[0].kind, s.lines[0].line, s.lines[0].lines),
        (ItemChange::Added, 2, 1)
    );
    assert!(
        s.interface
            .iter()
            .any(|m| m.name == "Extra" && m.kind == ItemChange::Added)
    );
    golden_check("scl_fb_motor", &serde_json::to_value(&s).unwrap());
}

#[test]
fn db_and_udt_member_changes() {
    let l = SummaryLimits::default();
    // Global DB: a start value changed (real V21 export, edited here).
    let before = read("tests/golden/views/DB_Global.xml");
    let sv = before
        .find("<StartValue>")
        .expect("the DB export has a start value");
    let end = sv + before[sv..].find("</StartValue>").unwrap();
    let after = format!("{}<StartValue>4711{}", &before[..sv], &before[end..]);
    let s = summarize(
        "PLC_1/Program blocks/DB_Global",
        Some(Version::xml(&before)),
        Version::xml(&after),
        &l,
    )
    .unwrap();
    assert_eq!(s.change, ObjectChange::Modified);
    assert!(s.interface.is_empty());
    assert_eq!(s.members.len(), 1, "{:#?}", s.members);
    assert!(s.members[0].fields.iter().any(|f| f.starts_with("start value:")));
    golden_check("db_global_start_value", &serde_json::to_value(&s).unwrap());
    // UDT: a member added (fixture source).
    let before = read("tests/fixtures/scl/UDT_Motor.scl");
    let at = before.find("STRUCT").unwrap() + "STRUCT".len();
    let after = format!("{}\n      Fault : Bool;{}", &before[..at], &before[at..]);
    let s = summarize(
        "PLC_1/PLC data types/UDT_Motor",
        Some(Version::scl(&before)),
        Version::scl(&after),
        &l,
    )
    .unwrap();
    assert_eq!(s.block_type.as_deref(), Some("UDT"));
    assert!(
        s.members
            .iter()
            .any(|m| m.name == "Fault" && m.kind == ItemChange::Added),
        "{s:#?}"
    );
    golden_check("udt_motor_member_added", &serde_json::to_value(&s).unwrap());
}

#[test]
fn output_is_bounded() {
    let l = SummaryLimits {
        networks: 1,
        items: 1,
        members: 1,
        lines: 1,
        text: 10,
    };
    let x = read("tests/golden/lad/67_multi_network.xml");
    let s = summarize("B", None, Version::xml(&x), &l).unwrap();
    assert_eq!(s.networks.len(), 1);
    assert!(s.networks_omitted > 0);
    assert!(s.truncated);
}
