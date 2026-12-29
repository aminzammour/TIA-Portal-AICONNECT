mod common;

use std::collections::BTreeSet;

use tia_coverage::check::{CheckOptions, check_file, check_ledger};
use tia_coverage::diff::diff;
use tia_coverage::inventory::MemberKind;
use tia_coverage::ledger::{CoverageClass, Domain, Entry, Ledger};
use tia_coverage::method_classes::MethodClasses;
use tia_coverage::report::{LedgerStats, render_md, splice_md};

fn entry(class: CoverageClass) -> Entry {
    Entry {
        class,
        tool: None,
        reason: None,
        tests: vec![],
        domain: Domain::PlcSoftware,
        kind: Some(MemberKind::Property),
        signature: None,
        obsolete: false,
        auto: false,
    }
}

fn ledger(entries: Vec<(&str, Entry)>) -> Ledger {
    let mut l = Ledger::new("V21");
    for (k, e) in entries {
        l.entries.insert(k.to_string(), e);
    }
    l
}

fn messages(l: &Ledger, opts: &CheckOptions) -> Vec<String> {
    check_ledger(l, opts).iter().map(|i| i.to_string()).collect()
}

fn typed_ok() -> Entry {
    Entry {
        tool: Some("tia_blocks.export_xml".into()),
        tests: vec!["t1".into()],
        ..entry(CoverageClass::Typed)
    }
}

#[test]
fn valid_ledger_passes() {
    let l = ledger(vec![
        (
            "P:Siemens.Engineering.Sample.Foo.A",
            entry(CoverageClass::Generic),
        ),
        ("M:Siemens.Engineering.Sample.Foo.B()", typed_ok()),
        (
            "M:Siemens.Engineering.Sample.Foo.C()",
            Entry {
                reason: Some("ui only".into()),
                ..entry(CoverageClass::Excluded)
            },
        ),
    ]);
    let idx: BTreeSet<String> = ["t1".to_string()].into();
    assert!(
        messages(
            &l,
            &CheckOptions {
                tests_index: Some(idx),
                method_classes: None
            }
        )
        .is_empty()
    );
}

#[test]
fn each_rule_fails() {
    let o = CheckOptions::default();
    let one = |id: &str, e: Entry| messages(&ledger(vec![(id, e)]), &o);
    let p = "P:Siemens.Engineering.Sample.Foo.A";
    assert!(one(p, entry(CoverageClass::Todo))[0].contains("todo"));
    assert!(one("Foo.A", entry(CoverageClass::Generic))[0].contains("not a member id"));
    assert!(
        one(
            p,
            Entry {
                tool: None,
                ..typed_ok()
            }
        )[0]
        .contains("no tool")
    );
    assert!(
        one(
            p,
            Entry {
                tool: Some("blocks.export".into()),
                ..typed_ok()
            }
        )[0]
        .contains("tia_<x>.<action>")
    );
    assert!(
        one(
            p,
            Entry {
                tests: vec![],
                ..typed_ok()
            }
        )[0]
        .contains("no tests")
    );
    assert!(
        one(
            p,
            Entry {
                auto: true,
                ..typed_ok()
            }
        )[0]
        .contains("auto")
    );
    assert!(one(p, entry(CoverageClass::Excluded))[0].contains("no reason"));
    assert!(
        one(
            p,
            Entry {
                reason: Some("  ".into()),
                ..entry(CoverageClass::Excluded)
            }
        )[0]
        .contains("no reason")
    );
    assert!(
        one(
            p,
            Entry {
                tool: Some("tia_a.b".into()),
                ..entry(CoverageClass::Generic)
            }
        )[0]
        .contains("only allowed")
    );

    let mut l = ledger(vec![(p, typed_ok())]);
    let idx: BTreeSet<String> = ["other".to_string()].into();
    let m = messages(
        &l,
        &CheckOptions {
            tests_index: Some(idx),
            method_classes: None,
        },
    );
    assert!(m[0].contains("not found in tests index"), "{m:?}");

    l.schema_version = 2;
    assert!(messages(&l, &o)[0].contains("schema_version"));
}

#[test]
fn generic_method_needs_method_class_when_policy_given() {
    let id = "M:Siemens.Engineering.Sample.Foo.Run()";
    let l = ledger(vec![(
        id,
        Entry {
            kind: Some(MemberKind::Method),
            ..entry(CoverageClass::Generic)
        },
    )]);
    let empty = CheckOptions {
        tests_index: None,
        method_classes: Some(MethodClasses::default()),
    };
    assert!(messages(&l, &empty)[0].contains("method-classes"));
    let mc = MethodClasses::from_toml_str(&format!("[[method]]\nid=\"{id}\"\nclass=\"R\"\n")).unwrap();
    assert!(
        messages(
            &l,
            &CheckOptions {
                tests_index: None,
                method_classes: Some(mc)
            }
        )
        .is_empty()
    );
    assert!(messages(&l, &CheckOptions::default()).is_empty());
}

#[test]
fn invalid_shape_is_reported() {
    let dir = common::TempDir::new();
    let cases = [
        r#"{"tia_version":"V21","schema_version":1,"entries":{"P:A.B":{"class":"maybe","domain":"tags"}}}"#,
        r#"{"tia_version":"V21","schema_version":1,"entries":{"P:A.B":{"class":"generic"}}}"#,
        r#"{"tia_version":"V21","schema_version":1,"entries":{"P:A.B":{"class":"generic","domain":"tags","extra":1}}}"#,
        r#"{"tia_version":"V21","entries":{}}"#,
        "not json",
    ];
    for (i, c) in cases.iter().enumerate() {
        let p = dir.path().join(format!("{i}.json"));
        std::fs::write(&p, c).unwrap();
        let r = check_file(&p, &CheckOptions::default());
        assert!(!r.passed(), "case {i}");
        assert!(r.issues[0].message.contains("invalid shape"), "case {i}");
    }
}

#[test]
fn stats_and_md_report() {
    let l = ledger(vec![
        ("P:A.A", entry(CoverageClass::Generic)),
        ("P:A.B", typed_ok()),
        (
            "P:A.C",
            Entry {
                reason: Some("r".into()),
                ..entry(CoverageClass::Excluded)
            },
        ),
        ("P:A.D", entry(CoverageClass::Todo)),
        (
            "P:A.E",
            Entry {
                domain: Domain::Hardware,
                ..entry(CoverageClass::Excluded)
            },
        ),
    ]);
    let s = LedgerStats::compute(&l);
    let sw = s.domains[&Domain::PlcSoftware];
    assert_eq!(
        (sw.total, sw.typed, sw.generic, sw.excluded, sw.todo),
        (4, 1, 1, 1, 1)
    );
    assert!((sw.percent_covered().unwrap() - 200.0 / 3.0).abs() < 1e-9);
    assert_eq!(s.domains[&Domain::Hardware].percent_covered(), None);
    assert_eq!(s.total.total, 5);
    let md = render_md(&[s]);
    assert!(
        md.contains("| plc_software | 4 | 1 | 1 | 1 | 1 | 66.7% |"),
        "{md}"
    );
    let doc = "head\n<!-- tia-coverage:report:begin -->\nold\n<!-- tia-coverage:report:end -->\ntail\n";
    let out = splice_md(doc, "NEW\n").unwrap();
    assert_eq!(
        out,
        "head\n<!-- tia-coverage:report:begin -->\nNEW\n<!-- tia-coverage:report:end -->\ntail\n"
    );
    assert!(splice_md("no markers", "x").is_none());
}

#[test]
fn diff_lists_added_removed_changed() {
    let sig = |s: &str| Entry {
        signature: Some(s.into()),
        ..entry(CoverageClass::Generic)
    };
    let a = ledger(vec![
        ("P:A.Keep", sig("x")),
        ("P:A.Old", sig("x")),
        ("P:A.Sig", sig("int")),
    ]);
    let mut b = ledger(vec![
        ("P:A.Keep", sig("x")),
        ("P:A.New", sig("x")),
        ("P:A.Sig", sig("long")),
    ]);
    b.tia_version = "V19".into();
    let d = diff(&a, &b);
    assert_eq!((d.from.as_str(), d.to.as_str()), ("V21", "V19"));
    assert_eq!(
        d.added.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["P:A.New"]
    );
    assert_eq!(
        d.removed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["P:A.Old"]
    );
    assert_eq!(d.changed.len(), 1);
    assert_eq!(
        (d.changed[0].id.as_str(), d.changed[0].field),
        ("P:A.Sig", "signature")
    );
    assert_eq!(
        (d.changed[0].from.as_str(), d.changed[0].to.as_str()),
        ("int", "long")
    );
    assert!(diff(&a, &a).is_empty());
}

/// ADR-0026: tia_object never invokes class-D members, so a class-D method cannot be `generic`.
#[test]
fn class_d_method_cannot_be_generic() {
    let id = "M:Siemens.Engineering.Online.OnlineProvider.GoOnline";
    let l = ledger(vec![(
        id,
        Entry {
            kind: Some(MemberKind::Method),
            ..entry(CoverageClass::Generic)
        },
    )]);
    let mc = MethodClasses::from_toml_str(&format!("[[method]]\nid=\"{id}\"\nclass=\"D\"\n")).unwrap();
    let o = CheckOptions {
        tests_index: None,
        method_classes: Some(mc),
    };
    let m = messages(&l, &o);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(m[0].contains("class-D method cannot be generic"), "{m:?}");
    let excluded = ledger(vec![(
        id,
        Entry {
            kind: Some(MemberKind::Method),
            reason: Some("class D".into()),
            ..entry(CoverageClass::Excluded)
        },
    )]);
    assert!(messages(&excluded, &o).is_empty());
}
