//! AC-082: in-scope entries need a test; generic entries are proven by a generic-layer test for
//! their domain and member kind (coverage/generic-tests.toml).

use std::collections::BTreeSet;

use tia_coverage::check::check_tested;
use tia_coverage::generic_tests::GenericTests;
use tia_coverage::inventory::MemberKind;
use tia_coverage::ledger::{CoverageClass, Domain, Entry, Ledger};
use tia_coverage::report::{LedgerStats, render_md};

fn entry(class: CoverageClass, domain: Domain, kind: MemberKind) -> Entry {
    Entry {
        class,
        tool: None,
        reason: (class == CoverageClass::Excluded).then(|| "r".to_string()),
        tests: vec![],
        domain,
        kind: Some(kind),
        signature: None,
        obsolete: false,
        auto: false,
    }
}

fn sample() -> Ledger {
    let mut l = Ledger::new("V21");
    let mut add = |id: &str, e: Entry| {
        l.entries.insert(id.to_string(), e);
    };
    add(
        "P:A.Tags.T.Name",
        entry(CoverageClass::Generic, Domain::Tags, MemberKind::Property),
    );
    add(
        "M:A.Tags.T.Find(System.String)",
        entry(CoverageClass::Generic, Domain::Tags, MemberKind::Method),
    );
    add(
        "F:A.Tags.E.X",
        entry(CoverageClass::Generic, Domain::Tags, MemberKind::Field),
    );
    add(
        "M:A.Tags.T.Run",
        entry(CoverageClass::Excluded, Domain::Tags, MemberKind::Method),
    );
    add(
        "P:A.Hmi.T.Name",
        entry(CoverageClass::Generic, Domain::Hmi, MemberKind::Property),
    );
    let mut typed = entry(CoverageClass::Typed, Domain::Tags, MemberKind::Method);
    typed.tool = Some("tia_tags.list_tags".into());
    typed.tests = vec!["t2::tags".into()];
    add("M:A.Tags.T.List", typed);
    l
}

const TOML: &str = r#"
in_scope = ["tags"]

[[test]]
domain = "tags"
kinds = ["property", "method"]
tests = ["t3::object::t3-object"]
"#;

#[test]
fn untested_in_scope_entries_fail_grouped_by_domain_class_kind() {
    let g = GenericTests::from_toml_str(TOML).unwrap();
    let l = sample();
    let issues = check_tested(&l, &g, None);
    // Only the tags field is untested; excluded, typed-with-tests and out-of-scope hmi are fine.
    assert_eq!(issues.len(), 1, "{issues:?}");
    let m = issues[0].to_string();
    assert!(
        m.contains("1 in-scope generic field entry of domain tags without a test"),
        "{m}"
    );
    assert!(m.contains("F:A.Tags.E.X"), "{m}");

    // Adding the field kind makes it pass.
    let g = GenericTests::from_toml_str(
        &TOML.replace(r#"["property", "method"]"#, r#"["property", "method", "field"]"#),
    )
    .unwrap();
    assert!(check_tested(&l, &g, None).is_empty());
    // Test ids are checked against the tests index when given.
    let idx: BTreeSet<String> = ["other".to_string()].into();
    let issues = check_tested(&l, &g, Some(&idx));
    assert!(
        issues[0].to_string().contains("not found in tests index"),
        "{issues:?}"
    );
}

#[test]
fn report_counts_tested_entries() {
    let l = sample();
    let before = LedgerStats::compute(&l);
    assert_eq!(before.domains[&Domain::Tags].tested, 1); // the typed entry
    let g = GenericTests::from_toml_str(TOML).unwrap();
    let after = LedgerStats::compute_with(&l, Some(&g));
    let t = after.domains[&Domain::Tags];
    assert_eq!((t.total, t.excluded, t.tested), (5, 1, 3));
    assert!((t.percent_tested().unwrap() - 75.0).abs() < 1e-9);
    assert_eq!(after.domains[&Domain::Hmi].tested, 0);
    let md = render_md(&[after]);
    assert!(
        md.contains("| tags | 5 | 1 | 3 | 1 | 0 | 100.0% | 3 | 75.0% |"),
        "{md}"
    );
}

#[test]
fn malformed_generic_tests_are_rejected() {
    assert!(
        GenericTests::from_toml_str("[[test]]\ndomain = \"tags\"\nkinds = []\ntests = [\"x\"]\n").is_err()
    );
    assert!(
        GenericTests::from_toml_str("[[test]]\ndomain = \"tags\"\nkinds = [\"type\"]\ntests = []\n").is_err()
    );
    assert!(GenericTests::from_toml_str("nope = 1\n").is_err());
}
