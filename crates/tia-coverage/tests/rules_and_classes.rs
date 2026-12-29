mod common;

use tia_coverage::domains::{DomainRules, prefix_matches};
use tia_coverage::ledger::Domain;
use tia_coverage::method_classes::{Class, ClassSource, MethodClasses};
use tia_coverage::rules::ClassRules;

#[test]
fn domain_longest_prefix_wins_at_namespace_boundary() {
    let r = DomainRules::from_toml_str(common::DOMAINS).unwrap();
    assert_eq!(
        r.domain_of("Siemens.Engineering.Sample.SW.Tags.PlcTag"),
        Domain::Tags
    );
    assert_eq!(
        r.domain_of("Siemens.Engineering.Sample.SW.Blocks.Block"),
        Domain::PlcSoftware
    );
    assert_eq!(r.domain_of("Siemens.Engineering.Sample.SW"), Domain::PlcSoftware);
    assert_eq!(
        r.domain_of("Siemens.Engineering.Sample.SW.Foo+Nested"),
        Domain::PlcSoftware
    );
    // "SWX" is not inside the "SW" namespace.
    assert_eq!(r.domain_of("Siemens.Engineering.Sample.SWX.Foo"), Domain::Project);
    assert_eq!(
        r.domain_of("Siemens.Engineering.Sample.HW.Device"),
        Domain::Hardware
    );
    assert_eq!(r.domain_of("Unrelated.Namespace.Type"), Domain::Other);
    assert!(prefix_matches("A.B", "A.B"));
    assert!(!prefix_matches("A.B", "A.Bc"));
}

#[test]
fn domain_rules_reject_duplicates_and_unknown_domains() {
    let dup = "[[rule]]\nprefix=\"A\"\ndomain=\"hmi\"\n[[rule]]\nprefix=\"A\"\ndomain=\"tags\"\n";
    assert!(DomainRules::from_toml_str(dup).is_err());
    assert!(DomainRules::from_toml_str("[[rule]]\nprefix=\"A\"\ndomain=\"nope\"\n").is_err());
}

#[test]
fn class_rules_require_reason_for_excluded() {
    assert!(ClassRules::from_toml_str("[[rule]]\npattern=\"M:*\"\nclass=\"excluded\"\n").is_err());
    assert!(ClassRules::from_toml_str("[[rule]]\npattern=\"M:*\"\nclass=\"todo\"\n").is_err());
    assert!(ClassRules::from_toml_str("[[rule]]\npattern=\"M:*\"\nclass=\"generic\"\n").is_ok());
}

#[test]
fn method_class_precedence_explicit_then_longest_pattern_then_default_x() {
    let mc = MethodClasses::from_toml_str(
        r#"
[[method]]
id = "M:Siemens.Engineering.Sample.Foo.Export(System.String)"
class = "W"

[[pattern]]
prefix = "M:Siemens.Engineering.Sample.Foo."
class = "R"

[[pattern]]
prefix = "M:Siemens.Engineering.Sample.Foo.Export("
class = "D"
"#,
    )
    .unwrap();
    assert_eq!(
        mc.class_of("M:Siemens.Engineering.Sample.Foo.Export(System.String)"),
        (Class::W, ClassSource::Explicit)
    );
    assert_eq!(
        mc.class_of("M:Siemens.Engineering.Sample.Foo.Export()"),
        (Class::D, ClassSource::Pattern)
    );
    assert_eq!(
        mc.class_of("M:Siemens.Engineering.Sample.Foo.Read()"),
        (Class::R, ClassSource::Pattern)
    );
    assert_eq!(
        mc.class_of("M:Siemens.Engineering.Sample.Bar.Read()"),
        (Class::X, ClassSource::Default)
    );
    assert!(mc.is_classified("M:Siemens.Engineering.Sample.Foo.Read()"));
    assert!(!mc.is_classified("M:Siemens.Engineering.Sample.Bar.Read()"));
    assert_eq!(
        MethodClasses::default().class_of("M:A.B()"),
        (Class::X, ClassSource::Default)
    );
}

#[test]
fn method_classes_reject_bad_input() {
    let dup = "[[method]]\nid=\"M:A.B()\"\nclass=\"R\"\n[[method]]\nid=\"M:A.B()\"\nclass=\"W\"\n";
    assert!(MethodClasses::from_toml_str(dup).is_err());
    assert!(MethodClasses::from_toml_str("[[method]]\nid=\"M:A.B()\"\nclass=\"Q\"\n").is_err());
    assert!(MethodClasses::from_toml_str("[[method]]\nid=\"M:A.B()\"\nclass=\"r\"\n").is_err());
    let dup_p = "[[pattern]]\nprefix=\"M:A\"\nclass=\"R\"\n[[pattern]]\nprefix=\"M:A\"\nclass=\"W\"\n";
    assert!(MethodClasses::from_toml_str(dup_p).is_err());
}

#[test]
fn repo_rule_files_load() {
    let root = common::repo_root();
    let d = DomainRules::load(&root.join("coverage/domains.toml")).unwrap();
    assert_eq!(d.domain_of("Siemens.Engineering.SW.Tags.Anything"), Domain::Tags);
    assert_eq!(
        d.domain_of("Siemens.Engineering.SW.Anything"),
        Domain::PlcSoftware
    );
    assert_eq!(d.domain_of("Siemens.Engineering.Anything"), Domain::Project);
    ClassRules::load(&root.join("coverage/rules.toml")).unwrap();
    MethodClasses::load(&root.join("policy/method-classes.toml")).unwrap();
}
