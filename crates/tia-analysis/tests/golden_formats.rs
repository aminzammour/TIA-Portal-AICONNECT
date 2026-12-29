//! T1: the SimaticML and SIMATIC SD exports of the same block (real V21 goldens in
//! `tests/golden/lad`, verified pairs) must give the same analysis facts: accesses with their
//! read/write kind, instructions, calls and network fingerprints. This pins the LAD read/write
//! rules of both readers to real export shapes.

use std::path::PathBuf;

use tia_analysis::{AccessKind, Block, Loader, Unit, diff_block, fingerprints, parse_document};

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/lad")
}

fn load(name: &str) -> Block {
    let path = golden_dir().join(name);
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let fmt = tia_analysis::detect_format(name).unwrap();
    match parse_document(fmt, text, name).unwrap().remove(0) {
        Unit::Block(b) => b,
        _ => panic!("{name}: not a block"),
    }
}

fn accesses(b: &Block) -> Vec<(u32, String, AccessKind)> {
    let mut v: Vec<_> = b
        .networks
        .iter()
        .flat_map(|n| {
            n.accesses
                .iter()
                .map(move |a| (n.index, a.operand.text(), a.kind))
        })
        .collect();
    v.sort();
    v
}

fn pairs() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(golden_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter_map(|n| n.strip_suffix(".s7dcl").map(str::to_string))
        .filter(|stem| golden_dir().join(format!("{stem}.xml")).exists())
        .collect();
    v.sort();
    v
}

#[test]
fn every_golden_pair_gives_the_same_facts() {
    let stems = pairs();
    assert!(
        stems.len() >= 60,
        "expected the LAD golden pairs, found {}",
        stems.len()
    );
    let mut failures = Vec::new();
    for stem in &stems {
        let x = load(&format!("{stem}.xml"));
        let s = load(&format!("{stem}.s7dcl"));
        if x.name != s.name || x.kind != s.kind {
            failures.push(format!(
                "{stem}: header {}/{:?} vs {}/{:?}",
                x.name, x.kind, s.name, s.kind
            ));
            continue;
        }
        if accesses(&x) != accesses(&s) {
            failures.push(format!(
                "{stem}: accesses\n  xml {:?}\n  sd  {:?}",
                accesses(&x),
                accesses(&s)
            ));
        }
        if x.networks.len() != s.networks.len() {
            failures.push(format!(
                "{stem}: networks {} vs {}",
                x.networks.len(),
                s.networks.len()
            ));
            continue;
        }
        for (a, b) in x.networks.iter().zip(&s.networks) {
            if fingerprints(a) != fingerprints(b) {
                let mut ia: Vec<_> = a.instrs.iter().map(|i| i.render()).collect();
                let mut ib: Vec<_> = b.instrs.iter().map(|i| i.render()).collect();
                ia.sort();
                ib.sort();
                failures.push(format!(
                    "{stem} network {}: instrs\n  xml {ia:?}\n  sd  {ib:?}",
                    a.index
                ));
            }
        }
        if let Some(d) = diff_block(&x, &s) {
            // SD network titles/comments are text ids into the .s7res resources; only they may differ.
            // OBs: SimaticML carries the system inputs (`Initial_Call`, `Remanence`) and the block title;
            // the SD document does not (golden 66) - a real difference between the two exports.
            let ob = x.kind == tia_analysis::BlockKind::Ob;
            let only_texts = d.interface.iter().all(|m| {
                ob && m.change == tia_analysis::Change::Removed
                    && m.before.as_ref().is_some_and(|s| s.section == "Input")
            }) && d.fields.iter().all(|f| ob && f.field == "title")
                && d.networks.iter().all(|n| {
                    n.instructions_added.is_empty()
                        && n.instructions_removed.is_empty()
                        && n.operands_changed.is_empty()
                        && n.fields
                            .iter()
                            .all(|f| f.field == "title" || f.field == "comment")
                });
            if !only_texts {
                failures.push(format!(
                    "{stem}: semantic diff xml vs sd: {}",
                    serde_json::to_string(&d).unwrap()
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn golden_read_write_rules() {
    // Contacts read, coils write, S/R coils write, RS operand write, edge bits read-write, Inc read-write,
    // box outputs write, call outputs write, instances.
    let cases: &[(&str, &str, AccessKind)] = &[
        ("01_contact_coil", "#a", AccessKind::Read),
        ("01_contact_coil", "#q", AccessKind::Write),
        ("04_s_coil", "#q", AccessKind::Write),
        ("05_r_coil", "#q", AccessKind::Write),
        ("23_s_rs", "#mem", AccessKind::Write),
        ("31_p_trig", "#edge_mem", AccessKind::ReadWrite),
        ("33_p_contact", "#edge_mem", AccessKind::ReadWrite),
        ("46_inc", "#n", AccessKind::ReadWrite),
        ("06_move_1out", "#b", AccessKind::Write),
        ("06_move_1out", "#a", AccessKind::Read),
        ("44_call_fc", "#scaled", AccessKind::Write),
        ("44_call_fc", "#raw", AccessKind::Read),
        ("26_ton_fb", "#T1", AccessKind::Instance),
        ("26_ton_fb", "#elapsed", AccessKind::Write),
        ("51_idb_call", "#q1", AccessKind::Write),
        ("45_fixture_tags", "\"MotorOn\"", AccessKind::Write),
        ("45_fixture_tags", "\"Stop\"", AccessKind::Read),
    ];
    for (stem, op, kind) in cases {
        for ext in ["xml", "s7dcl"] {
            let b = load(&format!("{stem}.{ext}"));
            let found = accesses(&b).iter().any(|(_, o, k)| o == op && k == kind);
            assert!(
                found,
                "{stem}.{ext}: expected {op} {kind:?}, got {:?}",
                accesses(&b)
            );
        }
    }
}

#[test]
fn whole_golden_directory_loads_without_diagnostics_besides_duplicates() {
    let p = Loader::new().load_dir(&golden_dir()).unwrap();
    // verified.json is not a tag list: it is reported, nothing else.
    let other: Vec<_> = p
        .diagnostics
        .iter()
        .filter(|d| !d.message.starts_with("duplicate block") && !d.file.ends_with("verified.json"))
        .collect();
    assert!(other.is_empty(), "{other:?}");
    assert!(p.blocks.len() >= 60);
    // Every pair collapses to one block (the other copy is reported as duplicate).
    assert_eq!(
        p.diagnostics
            .iter()
            .filter(|d| d.message.starts_with("duplicate block"))
            .count(),
        pairs().len()
    );
}
