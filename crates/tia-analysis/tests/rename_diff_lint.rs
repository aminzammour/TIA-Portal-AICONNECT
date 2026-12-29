//! T1: rename planner (SPEC §6.4), semantic diff (AC-051), duplicates, configurable lint (AC-052).

mod common;

use common::*;
use tia_analysis::{
    Analysis, Change, LintConfig, Project, RefKind, RenamePlan, Severity, Symbol, apply_edits, diff_projects,
};

fn sym(s: &str) -> Symbol {
    Symbol::parse(s).unwrap()
}

/// Applies a plan to the in-memory files and returns the new file list.
fn applied(files: &[(String, String)], plan: &RenamePlan) -> Vec<(String, String)> {
    files
        .iter()
        .map(|(n, t)| (n.clone(), apply_edits(plan, n, t).unwrap()))
        .collect()
}

fn edits(plan: &RenamePlan) -> Vec<(String, u32, String, String, RefKind)> {
    plan.edits
        .iter()
        .map(|e| (e.file.clone(), e.line, e.old.clone(), e.new.clone(), e.kind))
        .collect()
}

fn reference_count(p: &Project, s: &str) -> usize {
    Analysis::new(p).find_references(&sym(s)).len()
}

#[test]
fn rename_tag() {
    let files = fixture_with_program();
    let p = load(&files);
    let a = Analysis::new(&p);
    let plan = a.plan_rename(&sym("tag:Start"), "StartCmd");
    assert!(plan.conflicts.is_empty(), "{:?}", plan.conflicts);
    assert!(plan.complete);
    assert_eq!(
        edits(&plan),
        vec![
            (
                "Main.scl".into(),
                10,
                "\"Start\"".into(),
                "\"StartCmd\"".into(),
                RefKind::Read
            ),
            (
                "lad/T_LAD_45_fixture_tags.xml".into(),
                51,
                "Start".into(),
                "StartCmd".into(),
                RefKind::Read
            ),
        ]
    );
    assert_eq!(plan.worker_ops.len(), 1);
    assert_eq!(plan.worker_ops[0].method, "tags.rename_tag");
    assert_eq!(plan.worker_ops[0].params["table"], "Default tag table");
    assert!(plan.unreachable.iter().any(|u| u.category == "hmi"));
    // After the edits (and the worker rename of the declaration) every reference follows.
    let mut new_files = applied(&files, &plan);
    for f in new_files.iter_mut().filter(|f| f.0.ends_with(".tags.json")) {
        f.1 = f.1.replace("\"Start\"", "\"StartCmd\"");
    }
    let p2 = load(&new_files);
    assert_eq!(reference_count(&p2, "tag:StartCmd"), 3);
    assert_eq!(reference_count(&p2, "tag:Start"), 0);
    // The FB parameter named Start is a different symbol and was not touched.
    assert_eq!(
        reference_count(&p2, "member:block:FB_Motor/Start"),
        reference_count(&p, "member:block:FB_Motor/Start")
    );
}

#[test]
fn rename_fb_member_updates_declaration_uses_parameters_and_idb_paths() {
    let files = fixture_with_program();
    let p = load(&files);
    let plan = Analysis::new(&p).plan_rename(&sym("member:block:FB_Motor/Running"), "IsRunning");
    assert!(plan.complete, "{plan:#?}");
    assert_eq!(
        edits(&plan),
        vec![
            (
                "FB_Motor.scl".into(),
                10,
                "Running".into(),
                "IsRunning".into(),
                RefKind::Declaration
            ),
            (
                "FB_Motor.scl".into(),
                19,
                "Running".into(),
                "IsRunning".into(),
                RefKind::Write
            ),
            (
                "FB_Motor.scl".into(),
                20,
                "Running".into(),
                "IsRunning".into(),
                RefKind::Read
            ),
            (
                "Main.scl".into(),
                12,
                "Running".into(),
                "IsRunning".into(),
                RefKind::Parameter
            ),
            (
                "Main.scl".into(),
                15,
                "Running".into(),
                "IsRunning".into(),
                RefKind::Read
            ),
        ]
    );
    assert!(plan.worker_ops.is_empty());
    let p2 = load(&applied(&files, &plan));
    assert_eq!(reference_count(&p2, "member:block:FB_Motor/IsRunning"), 5);
    // The UDT member of the same name on the same line is untouched.
    assert_eq!(reference_count(&p2, "member:udt:UDT_Motor/Running"), 2);
}

#[test]
fn rename_blocks_and_udt() {
    let files = fixture_with_program();
    let p = load(&files);
    let a = Analysis::new(&p);
    let fc = a.plan_rename(&sym("block:FC_Scale"), "FC_Scaling");
    assert!(fc.complete, "{fc:#?}");
    let e: Vec<(String, String)> = fc.edits.iter().map(|e| (e.file.clone(), e.old.clone())).collect();
    assert_eq!(
        e,
        vec![
            ("FC_Scale.scl".into(), "\"FC_Scale\"".into()),
            ("Main.scl".into(), "\"FC_Scale\"".into()),
            ("lad/T_LAD_44_call_fc.s7dcl".into(), "\"FC_Scale\"".into()),
        ]
    );
    assert_eq!(fc.worker_ops[0].method, "blocks.rename");
    let p2 = load(&applied(&files, &fc));
    let cg = Analysis::new(&p2).call_graph();
    assert!(
        cg.edges
            .iter()
            .any(|x| x.caller == "T_LAD_44_call_fc" && x.callee == "FC_Scaling")
    );

    let idb = a.plan_rename(&sym("block:DB_Motor1"), "DB_Motor2");
    assert_eq!(
        idb.edits
            .iter()
            .map(|e| (e.file.as_str(), e.line))
            .collect::<Vec<_>>(),
        vec![("DB_Motor1.scl", 1), ("Main.scl", 10), ("Main.scl", 15)]
    );
    let fb = a.plan_rename(&sym("block:FB_Motor"), "FB_Drive");
    assert_eq!(
        fb.edits
            .iter()
            .map(|e| (e.file.as_str(), e.kind))
            .collect::<Vec<_>>(),
        vec![
            ("DB_Motor1.scl", RefKind::InstanceOf),
            ("FB_Motor.scl", RefKind::Declaration)
        ]
    );
    let udt = a.plan_rename(&sym("udt:UDT_Motor"), "UDT_Drive");
    assert_eq!(
        udt.edits
            .iter()
            .map(|e| (e.file.as_str(), e.old.as_str(), e.kind))
            .collect::<Vec<_>>(),
        vec![
            ("Main.scl", "\"UDT_Motor\"", RefKind::TypeUse),
            ("UDT_Motor.scl", "\"UDT_Motor\"", RefKind::Declaration)
        ]
    );
    let p3 = load(&applied(&files, &udt));
    assert!(Analysis::new(&p3).unused().udts.is_empty());
}

#[test]
fn rename_in_simaticml_call_and_multi_instance() {
    // Golden 53: an FB with a multi-instance of T_LADSUB_53; add the sub FB as SCL so it resolves.
    let files: Vec<(String, String)> = vec![
        ("fb53.xml".into(), read("tests/golden/lad/53_multi_instance_call.xml")),
        (
            "sub.scl".into(),
            "FUNCTION_BLOCK \"T_LADSUB_53\"\nVERSION : 0.1\n   VAR_INPUT\n      inA : Bool;\n      inN : Int;\n   END_VAR\n   VAR_OUTPUT\n      outQ : Bool;\n   END_VAR\n\nBEGIN\n\t#outQ := #inA;\nEND_FUNCTION_BLOCK\n".into(),
        ),
    ];
    let p = load(&files);
    let a = Analysis::new(&p);
    let cg = a.call_graph();
    assert_eq!(cg.edges.len(), 1);
    assert_eq!(cg.edges[0].callee, "T_LADSUB_53");
    let plan = a.plan_rename(&sym("member:block:T_LADSUB_53/inA"), "inEnable");
    // Declaration (SCL), use (SCL), the expanded copy in the caller's interface, CallInfo/Parameter and
    // the wire's NameCon (SimaticML).
    let kinds: Vec<(String, RefKind, String)> = plan
        .edits
        .iter()
        .map(|e| (e.file.clone(), e.kind, e.old.clone()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("fb53.xml".into(), RefKind::DeclarationCopy, "inA".into()),
            ("fb53.xml".into(), RefKind::Parameter, "inA".into()),
            ("fb53.xml".into(), RefKind::Parameter, "inA".into()),
            ("sub.scl".into(), RefKind::Declaration, "inA".into()),
            ("sub.scl".into(), RefKind::Read, "inA".into()),
        ]
    );
    let new_files = applied(&files, &plan);
    roxmltree::Document::parse(&new_files[0].1).expect("edited SimaticML stays well-formed");
    let p2 = load(&new_files);
    assert_eq!(reference_count(&p2, "member:block:T_LADSUB_53/inEnable"), 5);
    // Block rename in SimaticML: CallInfo/@Name and the member Datatype (&quot;...&quot;).
    let plan = a.plan_rename(&sym("block:T_LADSUB_53"), "T_SUB");
    let olds: Vec<&str> = plan
        .edits
        .iter()
        .filter(|e| e.file == "fb53.xml")
        .map(|e| e.old.as_str())
        .collect();
    assert_eq!(olds, vec!["&quot;T_LADSUB_53&quot;", "T_LADSUB_53"]);
    let new_files = applied(&files, &plan);
    let p3 = load(&new_files);
    assert_eq!(Analysis::new(&p3).call_graph().edges[0].callee, "T_SUB");
}

#[test]
fn rename_conflicts_and_unreachable() {
    let files = fixture_with_program();
    let p = load(&files);
    let a = Analysis::new(&p);
    let plan = a.plan_rename(&sym("tag:Start"), "Stop");
    assert!(!plan.complete);
    assert!(plan.conflicts.iter().any(|c| c.contains("already exists")));
    let plan = a.plan_rename(&sym("member:block:FB_Motor/Running"), "state");
    assert!(plan.conflicts.iter().any(|c| c.contains("already exists")));
    let plan = a.plan_rename(&sym("member:block:FB_Motor/Running"), "a b");
    assert!(
        plan.conflicts.iter().any(|c| c.contains("plain identifier")),
        "{:?}",
        plan.conflicts
    );
    let plan = a.plan_rename(&sym("tag:Nope"), "X");
    assert!(plan.conflicts.iter().any(|c| c.contains("not in the export set")));
    // A comment mentioning the symbol is reported, not edited, and does not block.
    let mut files2 = files.clone();
    files2[0].1 = files2[0]
        .1
        .replace("TYPE \"UDT_Motor\"", "TYPE \"UDT_Motor\" // used with Start");
    let p2 = load(&files2);
    let plan = Analysis::new(&p2).plan_rename(&sym("tag:Start"), "StartCmd");
    assert!(plan.unreachable.iter().any(|u| u.category == "comment_mention"));
    assert!(plan.complete);
}

#[test]
fn semantic_diff_of_two_export_sets() {
    let old_files = fixture_as_built();
    let mut new_files: Vec<(String, String)> = old_files
        .iter()
        .filter(|(n, _)| n != "DB_Global.scl")
        .cloned()
        .collect();
    for f in new_files.iter_mut() {
        if f.0 == "FB_Motor.scl" {
            f.1 =
                f.1.replace("#state := 1;", "#state := 2;")
                    .replace("Running : Bool;", "Running : Bool;\r\n      Fault : Bool;");
        }
        if f.0.ends_with(".tags.json") {
            f.1 = f.1.replace("%Q0.0", "%Q0.1").replace(
                "]}",
                ",{\"name\":\"Reset\",\"datatype\":\"Bool\",\"address\":\"%I0.2\"}]}",
            );
        }
    }
    let (a, b) = (load(&old_files), load(&new_files));
    let d = diff_projects(&a, &b);
    assert_eq!((d.summary.added, d.summary.removed, d.summary.changed), (1, 1, 2));
    let blocks: Vec<(&str, Change)> = d.blocks.iter().map(|c| (c.name.as_str(), c.change)).collect();
    assert_eq!(
        blocks,
        vec![("DB_Global", Change::Removed), ("FB_Motor", Change::Changed)]
    );
    let fb = &d.blocks[1];
    assert_eq!(fb.interface.len(), 1);
    assert_eq!(
        (fb.interface[0].path.as_str(), fb.interface[0].change),
        ("Fault", Change::Added)
    );
    assert_eq!(fb.interface[0].after.as_ref().unwrap().section, "Output");
    assert_eq!(fb.networks.len(), 1);
    let oc = &fb.networks[0].operands_changed;
    assert_eq!(oc.len(), 1);
    assert_eq!(
        (
            oc[0].pin.as_str(),
            oc[0].before.as_deref(),
            oc[0].after.as_deref()
        ),
        ("rhs", Some("1"), Some("2"))
    );
    let tags: Vec<(&str, Change)> = d.tags.iter().map(|t| (t.name.as_str(), t.change)).collect();
    assert_eq!(tags, vec![("MotorOn", Change::Changed), ("Reset", Change::Added)]);
    assert_eq!(d.tags[0].fields[0].field, "address");
    // Same content = no change (snapshot comparison); formatting changes are not changes.
    let mut reformatted = old_files.clone();
    for f in reformatted.iter_mut().filter(|f| f.0 == "FB_Motor.scl") {
        f.1 = f.1.replace(
            "#Running := #Start AND NOT #Stop;",
            "#Running   :=  #Start AND   NOT #Stop ; // same",
        );
    }
    let d = diff_projects(&a, &load(&reformatted));
    assert!(
        d.blocks.is_empty() && d.tags.is_empty() && d.udts.is_empty(),
        "{d:#?}"
    );
    assert_eq!(d.summary.changed, 0);
}

#[test]
fn semantic_diff_of_lad_networks() {
    let sd = read("tests/golden/lad/67_multi_network.s7dcl");
    let edited = sd.replace("in2 := 100", "in2 := 200");
    // Drop network 4 (I_Contact / R_Coil).
    let start = edited
        .find("            I_Contact( #\"a1\" )\n            R_Coil( #m1 )")
        .unwrap();
    let net_start = edited[..start].rfind("    { S7_Language := \"LAD\" }").unwrap();
    let net_end = edited[start..].find("END_NETWORK\n").unwrap() + start + "END_NETWORK\n".len();
    let edited = format!("{}{}", &edited[..net_start], &edited[net_end..]);
    let a = load(&[("b.s7dcl".to_string(), sd)]);
    let b = load(&[("b.s7dcl".to_string(), edited)]);
    let d = diff_projects(&a, &b);
    assert_eq!(d.blocks.len(), 1);
    let n: Vec<(Change, Option<u32>, Option<u32>)> = d.blocks[0]
        .networks
        .iter()
        .map(|n| (n.change, n.old_index, n.new_index))
        .collect();
    assert_eq!(
        n,
        vec![
            (Change::Changed, Some(3), Some(3)),
            (Change::Removed, Some(4), None)
        ]
    );
    let oc = &d.blocks[0].networks[0].operands_changed[0];
    assert_eq!(
        (
            oc.instruction.as_str(),
            oc.pin.as_str(),
            oc.before.as_deref(),
            oc.after.as_deref()
        ),
        ("Gt", "in2", Some("100"), Some("200"))
    );
    assert_eq!(
        d.blocks[0].networks[1].instructions_removed,
        vec!["not Contact(operand=#a1)", "RCoil(operand=#m1)"]
    );
    // Cross-format: the SimaticML export of the same block is semantically equal apart from SD text ids.
    let x = load(&[("b.xml".to_string(), read("tests/golden/lad/67_multi_network.xml"))]);
    let d = diff_projects(&x, &a);
    assert!(d.blocks.is_empty(), "{:#?}", d.blocks);
}

#[test]
fn duplicate_networks() {
    let base = read("tests/golden/lad/01_contact_coil.s7dcl");
    let copy = base.replace("T_LAD_01_contact_coil", "T_LAD_01_copy");
    let renamed = base
        .replace("T_LAD_01_contact_coil", "T_LAD_01_renamed")
        .replace("\"a\"", "x")
        .replace("q", "y");
    let p = load(&[
        ("a.s7dcl".into(), base),
        ("b.s7dcl".into(), copy),
        ("c.s7dcl".into(), renamed),
    ]);
    let a = Analysis::new(&p);
    let d = a.duplicates(2);
    let groups: Vec<(&str, Vec<&str>)> = d
        .iter()
        .map(|g| {
            (
                g.kind.as_str(),
                g.networks.iter().map(|l| l.unit.as_str()).collect(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        vec![
            ("exact", vec!["T_LAD_01_contact_coil", "T_LAD_01_copy"]),
            (
                "structural",
                vec!["T_LAD_01_contact_coil", "T_LAD_01_copy", "T_LAD_01_renamed"]
            ),
        ]
    );
    assert!(
        a.duplicates(3).is_empty(),
        "two-instruction networks are below the threshold"
    );
}

#[test]
fn lint_rules_are_configurable() {
    let files: Vec<(String, String)> = [
        "67_multi_network",
        "68_titles_comments",
        "48_ctu_fb",
        "45_fixture_tags",
        "46_inc",
    ]
    .iter()
    .map(|s| (format!("{s}.s7dcl"), read(&format!("tests/golden/lad/{s}.s7dcl"))))
    .chain([("t.tags.json".to_string(), fixture_tags_json())])
    .collect();
    let p = load(&files);
    let a = Analysis::new(&p);
    let toml = r#"
version = 1
[naming]
severity = "error"
[naming.kinds.fc]
prefix = "T_LAD_"
style = "any"
[naming.kinds.tag]
style = "camel"
[comment_coverage]
min_ratio = 1.0
min_networks = 1
[network_size]
severity = "error"
max_instructions = 2
[magic_numbers]
allowed = []
[unused_locals]
sections = ["Input"]
[complexity]
enabled = false
[multiple_writers]
enabled = false
"#;
    let cfg = LintConfig::from_toml(toml).unwrap();
    let f = a.lint(&cfg);
    let ids = |rule: &str| {
        f.iter()
            .filter(|x| x.rule == rule)
            .map(|x| (x.location.unit.clone(), x.location.network))
            .collect::<Vec<_>>()
    };
    // Tags must be camelCase now: all three fixture tags are PascalCase.
    let naming: Vec<&str> = f
        .iter()
        .filter(|x| x.rule == "naming")
        .map(|x| x.message.as_str())
        .collect();
    assert_eq!(
        naming,
        vec![
            "tag name \"MotorOn\" \"MotorOn\" is not camel style",
            "tag name \"Start\" \"Start\" is not camel style",
            "tag name \"Stop\" \"Stop\" is not camel style",
        ]
    );
    assert!(
        f.iter()
            .filter(|x| x.rule == "naming")
            .all(|x| x.severity == Severity::Error)
    );
    assert_eq!(
        ids("network-size"),
        vec![
            ("T_LAD_45_fixture_tags".into(), Some(1)),
            ("T_LADFB_48_ctu_fb".into(), Some(1)),
            ("T_LAD_67_multi_network".into(), Some(1)),
            ("T_LAD_67_multi_network".into(), Some(2)),
        ]
    );
    // 67 has 5 networks without titles; 68 has titles on both; 45 and 46 one untitled network each.
    let cc: Vec<String> = f
        .iter()
        .filter(|x| x.rule == "comment-coverage")
        .map(|x| x.location.unit.clone())
        .collect();
    assert_eq!(
        cc,
        vec![
            "T_LAD_45_fixture_tags",
            "T_LAD_46_inc",
            "T_LADFB_48_ctu_fb",
            "T_LAD_67_multi_network"
        ]
    );
    // pv := 10 (48) and in2 := 100 (67) are magic numbers once nothing is allowed.
    let mn: Vec<String> = f
        .iter()
        .filter(|x| x.rule == "magic-number")
        .map(|x| x.message.clone())
        .collect();
    assert_eq!(
        mn,
        vec![
            "literal 10 in code; use a named constant",
            "literal 100 in code; use a named constant"
        ]
    );
    assert!(
        f.iter()
            .all(|x| x.rule != "complexity" && x.rule != "multiple-writers")
    );
    // Default rules: unknown keys are refused, and a double coil is found.
    assert!(LintConfig::from_toml("version = 1\n[naming]\nbogus = 1\n").is_err());
    assert!(LintConfig::from_toml("version = 2").is_err());
    let dbl = read("tests/golden/lad/68_titles_comments.s7dcl").replace("Coil( #q2 )", "Coil( #q1 )");
    let p = load(&[("d.s7dcl".to_string(), dbl)]);
    let f = Analysis::new(&p).lint(&LintConfig::default());
    let mw: Vec<_> = f.iter().filter(|x| x.rule == "multiple-writers").collect();
    assert_eq!(mw.len(), 1);
    assert_eq!(mw[0].symbol.as_deref(), Some("#q1"));
    // q2 is no longer written anywhere: an unused output is not reported by default (Output is not checked).
    assert!(!f.iter().any(|x| x.rule == "unused-local"));
}
