//! T1 for the logic lint rules and lint profiles (ADR-0014 amendment 2026-12-15 b). Every fixture is a
//! real V21 export from `tests/golden/lad` (SimaticML or SIMATIC SD) with names, scopes or members
//! changed by text replacement; nothing about SimaticML is invented.

mod common;

use common::{load, read};
use tia_analysis::{Analysis, Finding, LineSpec, LintConfig, LintProfile, rule_category};

fn xml(n: &str) -> String {
    read(&format!("tests/golden/lad/{n}.xml"))
}

fn sd(n: &str) -> String {
    read(&format!("tests/golden/lad/{n}.s7dcl"))
}

/// Only the logic rules, with their defaults.
fn logic(files: &[(String, String)]) -> Vec<Finding> {
    logic_with(files, LintConfig::default())
}

fn logic_with(files: &[(String, String)], cfg: LintConfig) -> Vec<Finding> {
    let p = load(files);
    Analysis::new(&p)
        .lint(&cfg)
        .into_iter()
        .filter(|f| LintProfile::Bugs.includes(&f.rule))
        .collect()
}

fn rules(f: &[Finding]) -> Vec<(&str, &str, Option<u32>)> {
    f.iter()
        .map(|x| (x.rule.as_str(), x.location.unit.as_str(), x.location.network))
        .collect()
}

fn tags(list: &[(&str, &str, &str)]) -> (String, String) {
    let tags: Vec<_> = list
        .iter()
        .map(|(n, t, a)| serde_json::json!({"name": n, "datatype": t, "address": a}))
        .collect();
    (
        "Default tag table.tags.json".into(),
        serde_json::json!({"name": "Default tag table", "tags": tags}).to_string(),
    )
}

/// `<Access Scope="LocalVariable" UId="22">` → global (the form of golden 45).
fn globalize(x: &str, uid: &str) -> String {
    x.replace(
        &format!("<Access Scope=\"LocalVariable\" UId=\"{uid}\">"),
        &format!("<Access Scope=\"GlobalVariable\" UId=\"{uid}\">"),
    )
}

#[test]
fn profiles_split_the_rules() {
    assert_eq!(rule_category("multiple-writers"), "logic");
    assert_eq!(rule_category("foreign-line"), "logic");
    assert_eq!(rule_category("naming"), "style");
    assert_eq!(rule_category("magic-number"), "style");
    assert!(LintProfile::All.includes("naming") && LintProfile::All.includes("instance-reuse"));
    assert!(!LintProfile::Bugs.includes("naming") && LintProfile::Style.includes("naming"));
    assert!(!LintProfile::Style.includes("set-without-reset"));
    // A rules file written before the logic rules existed still parses (they run with their defaults).
    let old = "version = 1\n[naming]\n[comment_coverage]\n[network_size]\n[magic_numbers]\n[unused_locals]\n\
               [complexity]\n[multiple_writers]\n";
    let c = LintConfig::from_toml(old).unwrap();
    assert!(c.constant_condition.enabled && c.duplicate_network.min_instructions == 3);
    assert!(c.foreign_line.lines.is_empty());
    let bad = format!("{old}[foreign_line]\nlines = [{{ name = \"A\", address_ranges = [\"%Z1\"] }}]\n");
    assert!(LintConfig::from_toml(&bad).unwrap_err().contains("foreign_line"));
}

#[test]
fn constant_condition_on_a_self_compare() {
    let same = xml("08_eq_int")
        .replace("<Name>T_LAD_08_eq_int</Name>", "<Name>FC_Same</Name>")
        .replace("<Component Name=\"y\" />", "<Component Name=\"x\" />");
    let f = logic(&[("same.xml".into(), same), ("orig.xml".into(), xml("08_eq_int"))]);
    let cc: Vec<_> = f.iter().filter(|x| x.rule == "constant-condition").collect();
    assert_eq!(cc.len(), 1, "{f:#?}");
    assert_eq!(cc[0].location.unit, "FC_Same");
    assert_eq!(cc[0].location.network, Some(1));
    assert!(cc[0].message.contains("always true"), "{}", cc[0].message);
}

#[test]
fn instance_reuse_across_blocks_and_not_for_one_call() {
    let copy = xml("87_ton_global_db").replace(
        "<Name>T_LAD_87_ton_global_db</Name>",
        "<Name>T_LAD_87_copy</Name>",
    );
    let f = logic(&[
        ("a.xml".into(), xml("87_ton_global_db")),
        ("b.xml".into(), copy),
        ("c.xml".into(), xml("26_ton_fb")),
    ]);
    let ir: Vec<_> = f.iter().filter(|x| x.rule == "instance-reuse").collect();
    assert_eq!(ir.len(), 1, "{f:#?}");
    assert_eq!(ir[0].symbol.as_deref(), Some("\"T_LADDB_87\".T1"));
    assert!(ir[0].message.contains("2 call sites"), "{}", ir[0].message);
    assert!(
        ir[0].message.contains("T_LAD_87_copy network 1"),
        "{}",
        ir[0].message
    );
}

#[test]
fn set_without_reset_until_a_reset_exists() {
    let set =
        globalize(&xml("04_s_coil"), "22").replace("<Component Name=\"q\" />", "<Component Name=\"Lamp\" />");
    let reset =
        globalize(&xml("05_r_coil"), "22").replace("<Component Name=\"q\" />", "<Component Name=\"Lamp\" />");
    let t = tags(&[("Lamp", "Bool", "%M10.0")]);
    let only_set = logic(&[("s.xml".into(), set.clone()), t.clone()]);
    let swr: Vec<_> = only_set
        .iter()
        .filter(|x| x.rule == "set-without-reset")
        .collect();
    assert_eq!(swr.len(), 1, "{only_set:#?}");
    assert_eq!(swr[0].location.unit, "T_LAD_04_s_coil");
    assert_eq!(swr[0].symbol.as_deref(), Some("\"Lamp\""));
    let both = logic(&[("s.xml".into(), set), ("r.xml".into(), reset), t]);
    assert!(!both.iter().any(|x| x.rule == "set-without-reset"), "{both:#?}");
    // An S coil on an Output parameter is not checked (its actual operand is outside the block).
    let out = logic(&[("o.xml".into(), xml("04_s_coil"))]);
    assert!(!out.iter().any(|x| x.rule == "set-without-reset"), "{out:#?}");
}

#[test]
fn write_to_an_input_tag() {
    let f = logic(&[
        ("t45.xml".into(), xml("45_fixture_tags")),
        tags(&[
            ("Start", "Bool", "%I0.0"),
            ("Stop", "Bool", "%I0.1"),
            ("MotorOn", "Bool", "%I0.5"),
        ]),
    ]);
    let w: Vec<_> = f.iter().filter(|x| x.rule == "write-to-input").collect();
    assert_eq!(w.len(), 1, "{f:#?}");
    assert_eq!(w[0].symbol.as_deref(), Some("\"MotorOn\""));
    assert!(w[0].message.contains("%I0.5"), "{}", w[0].message);
    let ok = logic(&[
        ("t45.xml".into(), xml("45_fixture_tags")),
        tags(&[
            ("Start", "Bool", "%I0.0"),
            ("Stop", "Bool", "%I0.1"),
            ("MotorOn", "Bool", "%Q0.0"),
        ]),
    ]);
    assert!(!ok.iter().any(|x| x.rule == "write-to-input"), "{ok:#?}");
}

#[test]
fn temp_read_before_any_write() {
    // Member `x` of golden 08 moved from Input to Temp: read by the comparison, never written.
    let line = "            <Member Name=\"x\" Datatype=\"Int\" Accessibility=\"Public\" />\n";
    let x = xml("08_eq_int").replace("\r\n", "\n");
    assert!(x.contains(line));
    let temp = x.replace(line, "").replace(
        "<Section Name=\"Temp\" />",
        &format!("<Section Name=\"Temp\">\n{line}          </Section>"),
    );
    let f = logic(&[("t.xml".into(), temp)]);
    let t: Vec<_> = f.iter().filter(|x| x.rule == "temp-read-before-write").collect();
    assert_eq!(t.len(), 1, "{f:#?}");
    assert_eq!(t[0].location.network, Some(1));
    assert!(t[0].message.contains("never written"), "{}", t[0].message);
    assert!(
        !logic(&[("o.xml".into(), xml("08_eq_int"))])
            .iter()
            .any(|x| x.rule == "temp-read-before-write")
    );
}

#[test]
fn duplicate_network_in_one_block() {
    let s = sd("45_fixture_tags");
    let start = s.find("    { S7_Language").unwrap();
    let end = s.find("END_NETWORK").unwrap() + "END_NETWORK\n".len();
    let net = s[start..end].to_string();
    let twice = format!("{}{}{}", &s[..end], net, &s[end..]);
    let f = logic(&[("d.s7dcl".into(), twice)]);
    assert_eq!(
        rules(&f)
            .into_iter()
            .filter(|r| r.0 == "duplicate-network")
            .collect::<Vec<_>>(),
        vec![("duplicate-network", "T_LAD_45_fixture_tags", Some(2))],
        "{f:#?}"
    );
    // The copy also drives the same coil twice.
    assert!(f.iter().any(|x| x.rule == "multiple-writers"), "{f:#?}");
}

fn line_block(name: &str, start: &str, stop: &str, motor: &str) -> String {
    sd("45_fixture_tags")
        .replace("\"T_LAD_45_fixture_tags\"", &format!("\"{name}\""))
        .replace("\"Start\"", &format!("\"{start}\""))
        .replace("\"Stop\"", &format!("\"{stop}\""))
        .replace("\"MotorOn\"", &format!("\"{motor}\""))
}

fn line_tags() -> (String, String) {
    tags(&[
        ("LineA_Start", "Bool", "%I40.0"),
        ("LineA_Stop", "Bool", "%I40.1"),
        ("LineA_Motor", "Bool", "%Q40.0"),
        ("LineB_Start", "Bool", "%I42.0"),
        ("LineB_Stop", "Bool", "%I42.1"),
        ("LineB_Motor", "Bool", "%Q42.0"),
        ("Spare_7", "Bool", "%I42.7"),
    ])
}

fn spec(name: &str) -> LineSpec {
    LineSpec {
        name: name.into(),
        token: None,
        block_pattern: None,
        tag_pattern: None,
        address_ranges: Vec::new(),
    }
}

#[test]
fn foreign_line_references_by_token_and_address() {
    let files = vec![
        (
            "a.s7dcl".to_string(),
            line_block("FC_LineA_Alarms", "LineA_Start", "LineA_Stop", "LineA_Motor"),
        ),
        // Line B reads the stop button of line A (the copy-paste bug) and a spare input of line B's range.
        (
            "b.s7dcl".to_string(),
            line_block("FC_LineB_Alarms", "LineB_Start", "LineA_Stop", "LineB_Motor"),
        ),
        (
            "c.s7dcl".to_string(),
            line_block("FC_LineA_Spare", "LineA_Start", "Spare_7", "LineA_Motor"),
        ),
        // A block of no line may reference both.
        (
            "d.s7dcl".to_string(),
            line_block("FC_Common", "LineA_Start", "LineB_Stop", "LineB_Motor"),
        ),
        line_tags(),
    ];
    // Without lines the rule does not run.
    assert!(!logic(&files).iter().any(|f| f.rule == "foreign-line"));
    let mut cfg = LintConfig::default();
    cfg.foreign_line.lines = vec![spec("LineA"), spec("LineB")];
    let f: Vec<Finding> = logic_with(&files, cfg.clone())
        .into_iter()
        .filter(|f| f.rule == "foreign-line")
        .collect();
    assert_eq!(f.len(), 1, "{f:#?}");
    assert_eq!(f[0].location.unit, "FC_LineB_Alarms");
    assert_eq!(f[0].location.network, Some(1));
    assert_eq!(f[0].symbol.as_deref(), Some("\"LineA_Stop\""));
    assert!(
        f[0].message
            .contains("(line LineB) reads \"LineA_Stop\" of line LineA"),
        "{}",
        f[0].message
    );
    // With address ranges, the spare input of line B's range read by line A is found too.
    let mut b = spec("LineB");
    b.address_ranges = vec!["%I42.0..%I43.7".into()];
    cfg.foreign_line.lines = vec![spec("LineA"), b];
    let f: Vec<Finding> = logic_with(&files, cfg)
        .into_iter()
        .filter(|f| f.rule == "foreign-line")
        .collect();
    let mut units: Vec<(&str, Option<&str>)> = f
        .iter()
        .map(|x| (x.location.unit.as_str(), x.symbol.as_deref()))
        .collect();
    units.sort();
    assert_eq!(
        units,
        vec![
            ("FC_LineA_Spare", Some("\"Spare_7\"")),
            ("FC_LineB_Alarms", Some("\"LineA_Stop\"")),
        ]
    );
}

#[test]
fn foreign_line_calls_and_patterns() {
    // Golden 44 calls "FC_Scale": renamed so a block of line A calls a block of line B.
    let caller = sd("44_call_fc")
        .replace("\"T_LAD_44_call_fc\"", "\"A_Main\"")
        .replace("\"FC_Scale\"", "\"B_Scale\"");
    let callee = sd("44_call_fc").replace("\"T_LAD_44_call_fc\"", "\"B_Scale\"");
    let mut a = spec("Line A");
    a.block_pattern = Some("A_*".into());
    let mut b = spec("Line B");
    b.block_pattern = Some("B_*".into());
    let mut cfg = LintConfig::default();
    cfg.foreign_line.lines = vec![a, b];
    let f: Vec<Finding> = logic_with(&[("m.s7dcl".into(), caller), ("s.s7dcl".into(), callee)], cfg)
        .into_iter()
        .filter(|f| f.rule == "foreign-line")
        .collect();
    assert!(
        f.iter()
            .any(|x| x.location.unit == "A_Main" && x.message.contains("calls \"B_Scale\" of line Line B")),
        "{f:#?}"
    );
    assert!(!f.iter().any(|x| x.location.unit == "B_Scale"), "{f:#?}");
}

/// False-positive sweep: the logic rules over every real LAD export of the corpus (each block alone,
/// no tags) find nothing but what each finding below names (reviewed by hand).
#[test]
fn logic_rules_on_the_real_corpus() {
    let dir = common::repo().join("tests/golden/lad");
    let mut files: Vec<(String, String)> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension()? == "xml").then(|| {
                (
                    p.file_name().unwrap().to_string_lossy().into_owned(),
                    std::fs::read_to_string(&p).unwrap(),
                )
            })
        })
        .collect();
    files.sort();
    assert!(files.len() > 60);
    let f = logic(&files);
    let got: Vec<String> = f
        .iter()
        .map(|x| format!("{} {} {:?}", x.rule, x.location.unit, x.location.network))
        .collect();
    assert_eq!(got, EXPECTED_ON_CORPUS, "{f:#?}");
}

const EXPECTED_ON_CORPUS: &[&str] = &[];

/// The fixture program (SCL FB / FC / DBs, a SimaticML and an SD LAD block, the tag table): no logic
/// finding.
#[test]
fn logic_rules_on_the_fixture_program() {
    let f = logic(&common::fixture_with_program());
    assert!(f.is_empty(), "{f:#?}");
}
