//! T1 ground truth (AC-050, AC-052): call graph, read/write map, unused detection, find_references,
//! lint and explain on the fixture project, as built and with a program.

mod common;

use std::collections::BTreeSet;

use common::*;
use tia_analysis::{AccessKind, Analysis, BlockKind, LintConfig, Loader, RefKind, Symbol, explain_schema};

fn sym(s: &str) -> Symbol {
    Symbol::parse(s).unwrap()
}

fn names(v: &[tia_analysis::UnusedItem]) -> Vec<&str> {
    v.iter().map(|u| u.name.as_str()).collect()
}

#[test]
fn fixture_as_built_ground_truth() {
    let p = load(&fixture_as_built());
    let kinds: Vec<(&str, BlockKind)> = p.blocks.iter().map(|b| (b.name.as_str(), b.kind)).collect();
    assert_eq!(
        kinds,
        vec![
            ("DB_Global", BlockKind::GlobalDb),
            ("DB_Motor1", BlockKind::InstanceDb),
            ("FB_Motor", BlockKind::Fb),
            ("FC_Scale", BlockKind::Fc),
            ("Main", BlockKind::Ob),
        ]
    );
    assert_eq!(p.block("DB_Motor1").unwrap().db_type.as_deref(), Some("FB_Motor"));
    assert_eq!(p.udts.len(), 1);
    assert_eq!(p.tag_tables[0].name, "Default tag table");
    let a = Analysis::new(&p);
    let cg = a.call_graph();
    assert!(cg.edges.is_empty());
    assert_eq!(cg.roots, vec!["Main"]);
    assert_eq!(cg.max_depth, 0);
    let u = a.unused();
    assert_eq!(names(&u.blocks), vec!["DB_Global", "FC_Scale"]);
    assert_eq!(names(&u.instance_dbs), vec!["DB_Motor1"]);
    assert_eq!(names(&u.tags), vec!["MotorOn", "Start", "Stop"]);
    assert_eq!(names(&u.udts), vec!["UDT_Motor"]);
    assert_eq!(
        names(&u.unreachable_blocks),
        vec!["DB_Global", "DB_Motor1", "FB_Motor", "FC_Scale"]
    );
    let rw = a.rw_map();
    let fb = &rw.blocks["FB_Motor"];
    assert_eq!(
        fb.reads.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["#Running", "#Start", "#Stop"]
    );
    assert_eq!(
        fb.writes.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["#Running", "#state"]
    );
    let fc = &rw.blocks["FC_Scale"];
    assert_eq!(
        fc.reads.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["#Factor", "#Raw"]
    );
    assert_eq!(
        fc.writes.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["#Scaled"]
    );
    assert!(rw.globals.is_empty());
    // The as-built fixture passes the default lint rules.
    let findings = a.lint(&LintConfig::default());
    assert!(findings.is_empty(), "{findings:#?}");
    // Metrics of the FB body.
    let m = a.metrics().into_iter().find(|m| m.name == "FB_Motor").unwrap();
    assert_eq!(
        (m.cyclomatic, m.max_nesting, m.statements, m.instructions),
        (Some(2), Some(1), Some(4), 3)
    );
}

#[test]
fn call_graph_and_depth() {
    let p = load(&fixture_with_program());
    let a = Analysis::new(&p);
    let cg = a.call_graph();
    let edges: Vec<(&str, &str, usize)> = cg
        .edges
        .iter()
        .map(|e| (e.caller.as_str(), e.callee.as_str(), e.count))
        .collect();
    assert_eq!(
        edges,
        vec![
            ("Main", "FB_Motor", 1),
            ("Main", "FC_Scale", 1),
            ("Main", "T_LAD_44_call_fc", 1),
            ("Main", "T_LAD_45_fixture_tags", 1),
            ("T_LAD_44_call_fc", "FC_Scale", 1),
        ]
    );
    assert_eq!(cg.edges[0].instances, vec!["\"DB_Motor1\""]);
    assert_eq!(cg.roots, vec!["Main"]);
    assert_eq!(cg.max_depth, 2);
    assert!(cg.cycles.is_empty());
    let fc = cg.nodes.iter().find(|n| n.name == "FC_Scale").unwrap();
    assert_eq!(fc.callers, vec!["Main", "T_LAD_44_call_fc"]);
    assert_eq!(fc.depth, 0);
}

#[test]
fn recursion_is_reported_as_cycle() {
    let mut files = fixture_with_program();
    // FC_Scale calls Main's callee T_LAD_44_call_fc, which calls FC_Scale: a cycle.
    let fc = files.iter_mut().find(|(n, _)| n == "FC_Scale.scl").unwrap();
    fc.1 = fc.1.replace("#Scaled := #Raw * #Factor;", "#Scaled := #Raw * #Factor;\r\n\t\"T_LAD_44_call_fc\"(raw := #Raw, factor := #Factor, scaled => #Scaled);");
    let p = load(&files);
    let cg = Analysis::new(&p).call_graph();
    assert_eq!(
        cg.cycles,
        vec![vec!["FC_Scale".to_string(), "T_LAD_44_call_fc".to_string()]]
    );
    assert_eq!(cg.max_depth, 1, "cycle members share one depth level below Main");
}

#[test]
fn read_write_map_ground_truth() {
    let p = load(&fixture_with_program());
    let a = Analysis::new(&p);
    let rw = a.rw_map();
    let blocks = |v: &[tia_analysis::RwSite]| v.iter().map(|s| s.block.clone()).collect::<BTreeSet<_>>();
    let g = &rw.globals;
    assert_eq!(
        blocks(&g["\"MotorOn\""].writers),
        ["Main", "T_LAD_45_fixture_tags"].map(String::from).into()
    );
    assert!(g["\"MotorOn\""].readers.is_empty());
    assert_eq!(
        blocks(&g["\"Start\""].readers),
        ["Main", "T_LAD_45_fixture_tags"].map(String::from).into()
    );
    assert!(g["\"Start\""].writers.is_empty());
    assert_eq!(
        blocks(&g["\"DB_Global\".Cycles"].readers),
        ["Main".to_string()].into()
    );
    assert_eq!(
        blocks(&g["\"DB_Global\".Cycles"].writers),
        ["Main".to_string()].into()
    );
    assert_eq!(
        g["\"DB_Global\".Cycles"].symbol,
        Some(sym("member:block:DB_Global/Cycles"))
    );
    assert_eq!(
        g["\"DB_Motor1\".Running"].symbol,
        Some(sym("member:block:FB_Motor/Running"))
    );
    assert_eq!(
        blocks(&g["\"DB_Motor1\""].writers),
        ["Main".to_string()].into(),
        "instance use"
    );
    // Main: parameter outputs are writes, inputs reads; the temp is read and written.
    let main = &rw.blocks["Main"];
    assert!(
        main.writes.contains("\"MotorOn\"")
            && main.writes.contains("#speed")
            && main.writes.contains("#m.Running")
    );
    assert!(
        main.reads.contains("#m.Speed") && main.reads.contains("#speed") && main.reads.contains("\"Stop\"")
    );
    // LAD (SimaticML): contacts read, coil writes.
    let lad = &rw.blocks["T_LAD_45_fixture_tags"];
    assert_eq!(
        lad.reads.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["\"Start\"", "\"Stop\""]
    );
    assert_eq!(
        lad.writes.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["\"MotorOn\""]
    );
}

#[test]
fn unused_ground_truth_with_program() {
    let p = load(&fixture_with_program());
    let a = Analysis::new(&p);
    let u = a.unused();
    assert!(u.blocks.is_empty(), "{:?}", u.blocks);
    assert!(u.instance_dbs.is_empty());
    assert!(u.tags.is_empty());
    assert!(u.udts.is_empty(), "UDT_Motor is the type of Main's temp");
    assert!(u.unreachable_blocks.is_empty(), "{:?}", u.unreachable_blocks);
    // Orphaned instance DB: a second DB of FB_Motor nobody calls.
    let mut files = fixture_with_program();
    files.push((
        "DB_Motor2.scl".into(),
        read("tests/fixtures/scl/DB_Motor1.scl").replace("DB_Motor1", "DB_Motor2"),
    ));
    files.push((
        "DB_Ghost.scl".into(),
        "DATA_BLOCK \"DB_Ghost\"\nVERSION : 0.1\n\"FB_Missing\"\nBEGIN\nEND_DATA_BLOCK\n".into(),
    ));
    let p = load(&files);
    let a = Analysis::new(&p);
    let u = a.unused();
    assert_eq!(names(&u.instance_dbs), vec!["DB_Motor2"]);
    // A DB naming an FB that is not in the set stays a (global) DB and is unused.
    assert_eq!(names(&u.blocks), vec!["DB_Ghost"]);
}

#[test]
fn find_references_ground_truth() {
    let p = load(&fixture_with_program());
    let a = Analysis::new(&p);
    let refs = |s: &str| {
        a.find_references(&sym(s))
            .into_iter()
            .map(|r| {
                (
                    r.location.unit.clone(),
                    r.kind,
                    r.location.line,
                    r.location.network,
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        refs("tag:Start"),
        vec![
            ("Default tag table".into(), RefKind::Declaration, None, None),
            ("Main".into(), RefKind::Read, Some(10), Some(1)),
            ("T_LAD_45_fixture_tags".into(), RefKind::Read, Some(49), Some(1)),
        ]
    );
    let xml_ref = a
        .find_references(&sym("tag:Start"))
        .into_iter()
        .find(|r| r.location.unit == "T_LAD_45_fixture_tags")
        .unwrap();
    assert_eq!(xml_ref.location.part.as_deref(), Some("21"));
    assert_eq!(
        refs("member:block:FB_Motor/Running"),
        vec![
            ("FB_Motor".into(), RefKind::Declaration, Some(10), None),
            ("FB_Motor".into(), RefKind::Write, Some(19), Some(1)),
            ("FB_Motor".into(), RefKind::Read, Some(20), Some(1)),
            ("Main".into(), RefKind::Parameter, Some(10), Some(1)),
            ("Main".into(), RefKind::Read, Some(15), Some(1)),
        ]
    );
    // UDT member reached through a typed temp; the FB member of the same name is a different symbol.
    assert_eq!(
        refs("member:udt:UDT_Motor/Running"),
        vec![
            ("Main".into(), RefKind::Write, Some(15), Some(1)),
            ("UDT_Motor".into(), RefKind::Declaration, Some(5), None)
        ]
    );
    assert_eq!(
        refs("member:udt:UDT_Motor/Speed")
            .iter()
            .map(|r| r.1)
            .collect::<Vec<_>>(),
        vec![RefKind::Read, RefKind::Declaration]
    );
    // Blocks: call sites, instance uses, type uses.
    let fc: Vec<_> = refs("block:FC_Scale").into_iter().map(|r| (r.0, r.1)).collect();
    assert_eq!(
        fc,
        vec![
            ("FC_Scale".into(), RefKind::Declaration),
            ("Main".into(), RefKind::Call),
            ("T_LAD_44_call_fc".into(), RefKind::Call),
        ]
    );
    let fb: Vec<_> = refs("block:FB_Motor").into_iter().map(|r| (r.0, r.1)).collect();
    assert_eq!(
        fb,
        vec![
            ("DB_Motor1".into(), RefKind::InstanceOf),
            ("FB_Motor".into(), RefKind::Declaration),
            ("Main".into(), RefKind::Call)
        ]
    );
    let idb: Vec<_> = refs("block:DB_Motor1").into_iter().map(|r| (r.0, r.1)).collect();
    assert_eq!(
        idb,
        vec![
            ("DB_Motor1".into(), RefKind::Declaration),
            ("Main".into(), RefKind::Instance),
            ("Main".into(), RefKind::Read)
        ]
    );
    let udt: Vec<_> = refs("udt:UDT_Motor").into_iter().map(|r| (r.0, r.1)).collect();
    assert_eq!(
        udt,
        vec![
            ("Main".into(), RefKind::TypeUse),
            ("UDT_Motor".into(), RefKind::Declaration)
        ]
    );
    // Symbol lookup by plain name.
    assert_eq!(a.symbol("Start"), Some(sym("tag:Start")));
    assert_eq!(a.symbol("\"FC_Scale\""), Some(sym("block:FC_Scale")));
    assert_eq!(a.symbol("UDT_Motor"), Some(sym("udt:UDT_Motor")));
    assert!(
        a.symbols()
            .iter()
            .any(|s| s.symbol == sym("member:block:DB_Global/Cycles"))
    );
}

#[test]
fn inout_parameters_are_read_write() {
    let mut files = fixture_with_program();
    files.push((
        "FC_Acc.scl".into(),
        "FUNCTION \"FC_Acc\" : Void\nVERSION : 0.1\n   VAR_IN_OUT\n      acc : Int;\n   END_VAR\n\nBEGIN\n\t#acc := #acc + 1;\nEND_FUNCTION\n".into(),
    ));
    let main = files.iter_mut().find(|(n, _)| n == "Main.scl").unwrap();
    main.1 = main.1.replace(
        "END_ORGANIZATION_BLOCK",
        "\t\"FC_Acc\"(acc := \"DB_Global\".Cycles);\nEND_ORGANIZATION_BLOCK",
    );
    let p = load(&files);
    let a = Analysis::new(&p);
    let u = a
        .index
        .uses
        .iter()
        .find(|u| u.instr.as_deref() == Some("call:FC_Acc"))
        .unwrap();
    assert_eq!(u.kind, AccessKind::ReadWrite);
}

#[test]
fn explain_is_schema_valid_and_informative() {
    let p = load(&fixture_with_program());
    let a = Analysis::new(&p);
    let schema = explain_schema();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for b in &p.blocks {
        let d = a.explain(&b.name).unwrap();
        let v = serde_json::to_value(&d).unwrap();
        let errs: Vec<String> = validator.iter_errors(&v).map(|e| e.to_string()).collect();
        assert!(errs.is_empty(), "{}: {errs:?}", b.name);
    }
    let d = a.explain("FB_Motor").unwrap();
    assert_eq!(
        d.interface
            .inputs
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Start", "Stop"]
    );
    assert_eq!(d.interface.outputs[0].name, "Running");
    assert_eq!(d.interface.statics[0].name, "state");
    assert_eq!(d.called_by, vec!["Main"]);
    assert_eq!(d.instance_dbs, vec!["DB_Motor1"]);
    assert!(d.purpose_hints.iter().any(|h| h.contains("branching")));
    let m = a.explain("Main").unwrap();
    let tags: Vec<(&str, &str)> = m
        .tags_touched
        .iter()
        .map(|t| (t.name.as_str(), t.access.as_str()))
        .collect();
    assert_eq!(
        tags,
        vec![("MotorOn", "write"), ("Start", "read"), ("Stop", "read")]
    );
    assert_eq!(
        m.calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        vec![
            "FB_Motor",
            "FC_Scale",
            "T_LAD_44_call_fc",
            "T_LAD_45_fixture_tags"
        ]
    );
    assert!(
        m.purpose_hints
            .iter()
            .any(|h| h == "drives outputs: MotorOn (%Q0.0)"),
        "{:?}",
        m.purpose_hints
    );
    assert!(m.globals_written.contains(&"\"DB_Global\".Cycles".to_string()));
    let lad = a.explain("T_LAD_45_fixture_tags").unwrap();
    assert_eq!(lad.networks[0].instructions.len(), 3);
    assert_eq!(
        lad.networks[0].summary,
        "reads \"Start\", \"Stop\"; writes \"MotorOn\""
    );
    assert!(a.explain("nope").is_none());
    // An invalid digest is rejected by the schema (the test would catch a schema that accepts anything).
    let mut bad = serde_json::to_value(&d).unwrap();
    bad["kind"] = serde_json::json!("XB");
    assert!(!validator.is_valid(&bad));
}

#[test]
fn default_lint_on_program() {
    let p = load(&fixture_with_program());
    let a = Analysis::new(&p);
    let f: Vec<(String, String, String)> = a
        .lint(&LintConfig::default())
        .into_iter()
        .map(|f| (f.rule, f.location.unit, f.symbol.unwrap_or_default()))
        .collect();
    assert_eq!(
        f,
        vec![
            ("magic-number".into(), "Main".into(), "".into()),
            (
                "naming".into(),
                "T_LAD_44_call_fc".into(),
                "block:T_LAD_44_call_fc".into()
            ),
            (
                "naming".into(),
                "T_LAD_45_fixture_tags".into(),
                "block:T_LAD_45_fixture_tags".into()
            ),
        ]
    );
}

#[test]
fn directory_loading_and_cache() {
    let dir = write_dir(&fixture_with_program());
    let loader = Loader::new();
    let p1 = loader.load_dir(dir.path()).unwrap();
    assert!(p1.diagnostics.is_empty(), "{:?}", p1.diagnostics);
    assert_eq!(p1.files.len(), 9);
    assert_eq!(loader.cached(), 9);
    let p2 = loader.load_dir(dir.path()).unwrap();
    assert_eq!(p1, p2);
    assert_eq!(loader.cached(), 9, "unchanged files are not parsed again");
    std::fs::write(
        dir.path().join("Main.scl"),
        MAIN_WITH_PROGRAM.replace("2.5", "3.5"),
    )
    .unwrap();
    let p3 = loader.load_dir(dir.path()).unwrap();
    assert_ne!(p3.hash, p1.hash);
    assert_eq!(loader.cached(), 10, "only the changed file is parsed");
    assert!(loader.load_dir(&dir.path().join("missing")).is_err());
}
