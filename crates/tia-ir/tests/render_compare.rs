//! T1 for `compare_blocks` (ADR-0025) on real V21 exports (`tests/golden/lad`): a block compared
//! with a copy whose operand names are changed consistently is structurally equal with the name
//! mapping; changed literals, instructions or inconsistent renames are real differences.

use std::path::Path;

use tia_ir::render::{compare_blocks, render_block};

fn golden(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/golden/lad")
            .join(name),
    )
    .unwrap()
}

/// Renames `<Component Name="from" />` occurrences (operands only).
fn rename(xml: &str, pairs: &[(&str, &str)]) -> String {
    let mut x = xml.to_string();
    for (a, b) in pairs {
        x = x.replace(
            &format!("<Component Name=\"{a}\" />"),
            &format!("<Component Name=\"{b}\" />"),
        );
    }
    x
}

#[test]
fn same_block_is_equal_with_identity_mapping() {
    let a = render_block(&golden("67_multi_network.xml")).unwrap();
    let r = compare_blocks(&a, &a, true);
    assert!(r.equal, "{:?}", r.differences);
    assert!(r.mapping.iter().all(|m| m.a == m.b));
    assert_eq!(r.per_network.len(), 5);
}

#[test]
fn consistent_renames_are_mapped() {
    let xa = golden("67_multi_network.xml");
    let xb = rename(
        &xa,
        &[
            ("a1", "b1"),
            ("a2", "b2"),
            ("q1", "r1"),
            ("m1", "n1"),
            ("v1", "w1"),
        ],
    );
    let (a, b) = (render_block(&xa).unwrap(), render_block(&xb).unwrap());
    let r = compare_blocks(&a, &b, true);
    assert!(r.equal, "{:?}", r.differences);
    let m: Vec<(String, String)> = r.mapping.iter().map(|m| (m.a.clone(), m.b.clone())).collect();
    assert!(m.contains(&("#a1".into(), "#b1".into())), "{m:?}");
    assert!(m.contains(&("#m1".into(), "#n1".into())), "{m:?}");
    // Not equal when names must match.
    let strict = compare_blocks(&a, &b, false);
    assert!(!strict.equal);
    assert!(strict.differences.iter().all(|d| d.kind == "name"));
}

#[test]
fn inconsistent_rename_is_a_conflict() {
    let xa = golden("67_multi_network.xml");
    // a1 occurs in networks 1, 2 and 4: rename only the first occurrence.
    let pos = xa.find("<Component Name=\"a1\" />").unwrap();
    let mut xb = xa.clone();
    xb.replace_range(
        pos..pos + "<Component Name=\"a1\" />".len(),
        "<Component Name=\"zz\" />",
    );
    let r = compare_blocks(&render_block(&xa).unwrap(), &render_block(&xb).unwrap(), true);
    assert!(!r.equal);
    assert!(
        r.differences.iter().any(|d| d.kind == "name_conflict"),
        "{:?}",
        r.differences
    );
}

#[test]
fn literal_and_structure_changes_are_differences() {
    let xa = golden("67_multi_network.xml");
    let xb = xa.replace(
        "<ConstantValue>100</ConstantValue>",
        "<ConstantValue>200</ConstantValue>",
    );
    assert_ne!(xa, xb);
    let r = compare_blocks(&render_block(&xa).unwrap(), &render_block(&xb).unwrap(), true);
    assert!(!r.equal);
    assert!(
        r.differences
            .iter()
            .any(|d| d.kind == "literal" && d.a == "100" && d.b == "200")
    );
    // Different instruction (EQ vs GT contact): structure.
    let s = compare_blocks(
        &render_block(&golden("08_eq_int.xml")).unwrap(),
        &render_block(&golden("10_gt_int.xml")).unwrap(),
        true,
    );
    assert!(!s.equal);
    assert_eq!(s.differences[0].kind, "structure");
    assert_eq!(s.per_network, vec![(1, false)]);
}

// ---- Twin comparison (ADR-0014 amendment 2026-12-15 b) -------------------------------------------

use tia_ir::render::{CompareOptions, compare_blocks_with, compare_texts};

/// Line token of each side → one placeholder (what `tia_code compare_twins` does with a word-boundary
/// matcher; a plain case-insensitive replace is enough for these fixtures).
fn to_placeholder(token: &'static str) -> impl Fn(&str) -> String + Sync {
    move |n: &str| {
        let lower = n.to_ascii_lowercase();
        match lower.find(&token.to_ascii_lowercase()) {
            Some(p) => format!("{}<line>{}", &n[..p], &n[p + token.len()..]),
            None => n.to_string(),
        }
    }
}

/// Golden 67 as the block of one line: its operands carry the line token.
fn line_block(line: &str) -> String {
    rename(
        &golden("67_multi_network.xml"),
        &[
            ("a1", &format!("{line}_a1")),
            ("a2", &format!("{line}_a2")),
            ("q1", &format!("{line}_q1")),
        ],
    )
}

#[test]
fn twins_are_equal_after_line_normalization_and_a_foreign_name_is_found() {
    let (na, nb) = (to_placeholder("LineA"), to_placeholder("LineB"));
    let opts = CompareOptions {
        ignore_names: false,
        name_a: Some(&na),
        name_b: Some(&nb),
        literals_equal: None,
        align: true,
    };
    let a = render_block(&line_block("LineA")).unwrap();
    let b = render_block(&line_block("LineB")).unwrap();
    let r = compare_blocks_with(&a, &b, &opts);
    assert!(r.equal, "{:?}", r.differences);
    // Line B's twin reads line A's input everywhere: consistent, so a 1:1 name mapping would accept it;
    // after normalization it is a difference in every network that reads it, shown with the real names.
    let bad = render_block(&line_block("LineB").replace(
        "<Component Name=\"LineB_a1\" />",
        "<Component Name=\"LineA_a1\" />",
    ))
    .unwrap();
    assert!(compare_blocks(&a, &bad, true).equal, "1:1 mapping hides it");
    let r = compare_blocks_with(&a, &bad, &opts);
    assert!(!r.equal);
    let nets: Vec<usize> = r
        .differences
        .iter()
        .filter(|d| d.kind == "name")
        .map(|d| d.network)
        .collect();
    assert_eq!(nets, vec![1, 2, 4], "{:?}", r.differences);
    assert!(
        r.differences
            .iter()
            .all(|d| d.a.eq_ignore_ascii_case("#LineA_a1") && d.b.eq_ignore_ascii_case("#LineA_a1")),
        "{:?}",
        r.differences
    );
}

#[test]
fn declared_literal_offsets_and_network_alignment() {
    let xa = golden("67_multi_network.xml");
    let xb = xa.replace(
        "<ConstantValue>100</ConstantValue>",
        "<ConstantValue>2100</ConstantValue>",
    );
    let off =
        |x: &str, y: &str| matches!((x.parse::<i64>(), y.parse::<i64>()), (Ok(p), Ok(q)) if q - p == 2000);
    let opts = CompareOptions {
        literals_equal: Some(&off),
        ..CompareOptions::default()
    };
    let (a, b) = (render_block(&xa).unwrap(), render_block(&xb).unwrap());
    assert!(compare_blocks_with(&a, &b, &opts).equal);
    assert!(!compare_blocks(&a, &b, true).equal);
    // Network 3 removed from b: aligned, only that network is reported.
    let start = nth(&xa, "<SW.Blocks.CompileUnit ", 3);
    let end =
        xa[start..].find("</SW.Blocks.CompileUnit>").unwrap() + start + "</SW.Blocks.CompileUnit>".len();
    let mut xc = xa.clone();
    xc.replace_range(start..end, "");
    let c = render_block(&xc).unwrap();
    assert_eq!(c.networks.len(), 4);
    let r = compare_blocks_with(
        &a,
        &c,
        &CompareOptions {
            align: true,
            ..CompareOptions::default()
        },
    );
    let kinds: Vec<(&str, usize)> = r.differences.iter().map(|d| (d.kind, d.network)).collect();
    assert_eq!(
        kinds,
        vec![("network_count", 0), ("network_only_in_a", 3)],
        "{:?}",
        r.differences
    );
    assert_eq!(
        r.per_network,
        vec![(1, true), (2, true), (3, false), (4, true), (5, true)]
    );
    // Without alignment every network after the gap differs.
    assert!(
        compare_blocks(&a, &c, true)
            .per_network
            .iter()
            .filter(|p| !p.1)
            .count()
            >= 2
    );
}

fn nth(s: &str, pat: &str, n: usize) -> usize {
    let mut at = 0;
    for _ in 0..n {
        at = s[at..].find(pat).unwrap() + at + 1;
    }
    at - 1
}

#[test]
fn sources_compare_line_by_line() {
    let src = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/scl/FB_Motor.scl"),
    )
    .unwrap();
    let a = src.replace("\"FB_Motor\"", "\"LineA_Motor\"");
    let b = src
        .replace("\"FB_Motor\"", "\"LineB_Motor\"")
        .replace("VERSION : 0.1", "VERSION : 0.2");
    let (na, nb) = (to_placeholder("LineA"), to_placeholder("LineB"));
    let opts = CompareOptions {
        ignore_names: false,
        name_a: Some(&na),
        name_b: Some(&nb),
        literals_equal: None,
        align: false,
    };
    let r = compare_texts(&a, &b, &opts);
    assert!(r.equal, "{:?}", r.differences);
    // A changed constant and an extra line are found and located by line of a.
    let c = b
        .replace("#state := 1;", "#state := 2;")
        .replace("END_IF;", "END_IF;\n\t#state := 3;");
    let r = compare_texts(&a, &c, &opts);
    let kinds: Vec<(&str, usize)> = r.differences.iter().map(|d| (d.kind, d.network)).collect();
    assert_eq!(
        kinds,
        vec![("network_only_in_b", 0), ("literal", 21)],
        "{:?}",
        r.differences
    );
}

#[test]
fn absolute_addresses_are_literals() {
    let x = golden("45_fixture_tags.xml");
    let a = render_block(&x).unwrap();
    let r = compare_blocks(&a, &a, true);
    assert!(r.equal);
    let src_a = "BEGIN\n\t%Q40.0 := %I40.0 AND #x;\n";
    let src_b = "BEGIN\n\t%Q42.0 := %I42.0 AND #x;\n";
    let r = compare_texts(src_a, src_b, &CompareOptions::default());
    let lits: Vec<(&str, &str)> = r
        .differences
        .iter()
        .map(|d| (d.a.as_str(), d.b.as_str()))
        .collect();
    assert_eq!(lits, vec![("%q40.0", "%q42.0"), ("%i40.0", "%i42.0")]);
    assert!(r.differences.iter().all(|d| d.kind == "literal"));
}
