mod common;

use common::{Ctx, inventory, member};
use tia_coverage::inventory::MemberKind::*;
use tia_coverage::ledger::{CoverageClass, Domain};
use tia_coverage::seed::seed;

const FOO: &str = "Siemens.Engineering.Sample.SW.Foo";

#[test]
fn new_members_get_defaults_rules_and_domains() {
    let ctx = Ctx::new(
        r#"
[[pattern]]
prefix = "M:Siemens.Engineering.Sample.SW.Foo.Export("
class = "R"
"#,
    );
    let inv = inventory(
        "V21",
        vec![
            member(Type, FOO, "Foo", ""),
            member(Property, FOO, "Name", ""),
            member(Field, FOO, "Raw", ""),
            member(Method, FOO, "Export", "System.String"),
            member(Method, FOO, "Delete", ""),
            member(Constructor, FOO, "", ""),
            member(Event, FOO, "Changed", ""),
            member(Event, "Siemens.Engineering.Sample.GenericThing", "Changed", ""),
            member(Method, FOO, "GetHashCode", ""),
            member(Property, "Siemens.Engineering.Sample.AddIn.Host", "Name", ""),
            member(Property, "Siemens.Engineering.Sample.SW.Tags.Tag", "Name", ""),
            member(Property, "Other.Vendor.Thing", "Name", ""),
        ],
    );
    let (l, out) = seed(None, &inv, &ctx.seed_ctx()).unwrap();
    assert_eq!(out.added.len(), 12);
    assert!(out.removed.is_empty());
    let c = |id: &str| l.entries[id].class;
    assert_eq!(c("T:Siemens.Engineering.Sample.SW.Foo"), CoverageClass::Generic);
    assert_eq!(
        c("P:Siemens.Engineering.Sample.SW.Foo.Name"),
        CoverageClass::Generic
    );
    assert_eq!(
        c("F:Siemens.Engineering.Sample.SW.Foo.Raw"),
        CoverageClass::Generic
    );
    assert_eq!(
        c("M:Siemens.Engineering.Sample.SW.Foo.Export(System.String)"),
        CoverageClass::Generic
    );
    assert_eq!(
        c("M:Siemens.Engineering.Sample.SW.Foo.Delete()"),
        CoverageClass::Todo
    );
    assert_eq!(
        c("M:Siemens.Engineering.Sample.SW.Foo.#ctor()"),
        CoverageClass::Todo
    );
    assert_eq!(
        c("E:Siemens.Engineering.Sample.SW.Foo.Changed"),
        CoverageClass::Todo
    );
    assert_eq!(
        c("E:Siemens.Engineering.Sample.GenericThing.Changed"),
        CoverageClass::Generic
    );
    let gh = &l.entries["M:Siemens.Engineering.Sample.SW.Foo.GetHashCode()"];
    assert_eq!(gh.class, CoverageClass::Excluded);
    assert_eq!(gh.reason.as_deref(), Some("object infrastructure"));
    assert_eq!(
        c("P:Siemens.Engineering.Sample.AddIn.Host.Name"),
        CoverageClass::Excluded
    );
    assert!(l.entries.values().all(|e| e.auto));
    let d = |id: &str| l.entries[id].domain;
    assert_eq!(d("P:Siemens.Engineering.Sample.SW.Foo.Name"), Domain::PlcSoftware);
    assert_eq!(d("P:Siemens.Engineering.Sample.SW.Tags.Tag.Name"), Domain::Tags);
    assert_eq!(d("P:Siemens.Engineering.Sample.AddIn.Host.Name"), Domain::Project);
    assert_eq!(d("P:Other.Vendor.Thing.Name"), Domain::Other);
    let keys: Vec<_> = l.entries.keys().cloned().collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
    let json = l.to_json();
    assert!(json.contains("\"schema_version\": 1"));
}

#[test]
fn reseed_keeps_manual_removes_vanished_and_reevaluates_auto() {
    let inv1 = inventory(
        "V21",
        vec![
            member(Method, FOO, "Export", ""),
            member(Method, FOO, "Delete", ""),
            member(Property, FOO, "Gone", ""),
            member(Method, FOO, "Compile", ""),
        ],
    );
    let (mut l, _) = seed(None, &inv1, &Ctx::new("").seed_ctx()).unwrap();
    // Manual classification of Export: typed.
    let e = l
        .entries
        .get_mut("M:Siemens.Engineering.Sample.SW.Foo.Export()")
        .unwrap();
    e.class = CoverageClass::Typed;
    e.tool = Some("tia_blocks.export_xml".into());
    e.tests = vec!["t2::export".into()];
    e.auto = false;
    // Manual exclusion of Compile.
    let e = l
        .entries
        .get_mut("M:Siemens.Engineering.Sample.SW.Foo.Compile()")
        .unwrap();
    e.class = CoverageClass::Excluded;
    e.reason = Some("manual".into());
    e.auto = false;

    let mut changed = member(Method, FOO, "Export", "");
    changed.signature = "new signature".into();
    let inv2 = inventory(
        "V21",
        vec![
            changed,
            member(Method, FOO, "Delete", ""),
            member(Method, FOO, "Compile", ""),
            member(Property, FOO, "Fresh", ""),
        ],
    );
    let ctx2 = Ctx::new(
        r#"
[[method]]
id = "M:Siemens.Engineering.Sample.SW.Foo.Delete()"
class = "X"
[[method]]
id = "M:Siemens.Engineering.Sample.SW.Foo.Compile()"
class = "W"
"#,
    );
    let (l2, out) = seed(Some(l), &inv2, &ctx2.seed_ctx()).unwrap();
    assert_eq!(
        out.added,
        vec!["P:Siemens.Engineering.Sample.SW.Foo.Fresh".to_string()]
    );
    assert_eq!(
        out.removed,
        vec!["P:Siemens.Engineering.Sample.SW.Foo.Gone".to_string()]
    );
    assert_eq!(
        out.updated,
        vec!["M:Siemens.Engineering.Sample.SW.Foo.Export()".to_string()]
    );
    assert_eq!(out.kept_manual, 2);
    assert_eq!(
        out.reclassified,
        vec![(
            "M:Siemens.Engineering.Sample.SW.Foo.Delete()".to_string(),
            CoverageClass::Todo,
            CoverageClass::Generic
        )]
    );
    let ex = &l2.entries["M:Siemens.Engineering.Sample.SW.Foo.Export()"];
    assert_eq!(ex.class, CoverageClass::Typed);
    assert_eq!(ex.tool.as_deref(), Some("tia_blocks.export_xml"));
    assert_eq!(ex.tests, vec!["t2::export".to_string()]);
    assert_eq!(ex.signature.as_deref(), Some("new signature"));
    let co = &l2.entries["M:Siemens.Engineering.Sample.SW.Foo.Compile()"];
    assert_eq!(co.class, CoverageClass::Excluded);
    assert_eq!(co.reason.as_deref(), Some("manual"));
    assert!(!co.auto);
}

#[test]
fn rejects_version_mismatch_and_invalid_inventory() {
    let ctx = Ctx::new("");
    let (l, _) = seed(
        None,
        &inventory("V21", vec![member(Type, FOO, "Foo", "")]),
        &ctx.seed_ctx(),
    )
    .unwrap();
    assert!(seed(Some(l), &inventory("V19", vec![]), &ctx.seed_ctx()).is_err());

    let dup = inventory(
        "V21",
        vec![member(Type, FOO, "Foo", ""), member(Type, FOO, "Foo", "")],
    );
    assert!(seed(None, &dup, &ctx.seed_ctx()).is_err());
    let mut bad = member(Property, FOO, "X", "");
    bad.id = "M:Siemens.Engineering.Sample.SW.Foo.X".into();
    assert!(seed(None, &inventory("V21", vec![bad]), &ctx.seed_ctx()).is_err());
}

/// Property: seeding the same inventory twice is idempotent, also on top of manual edits.
/// Hand-rolled generator (deterministic xorshift, 300 cases): `proptest` cannot be built on this
/// host (rand -> getrandom needs dlltool + an assembler); replace with proptest once it can.
#[test]
fn seeding_twice_is_idempotent() {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    };
    let types = [
        "Siemens.Engineering.Sample.SW.Foo",
        "Siemens.Engineering.Sample.SW.Tags.Tag",
        "Siemens.Engineering.Sample.HW.Dev",
        "Siemens.Engineering.Sample.AddIn.Host",
        "Other.Thing",
    ];
    let names = ["A", "B", "GetHashCode", "Export", "Delete"];
    let kinds = tia_coverage::inventory::MemberKind::ALL;
    let ctx = Ctx::new(
        r#"
[[pattern]]
prefix = "M:Siemens.Engineering.Sample.SW."
class = "R"
"#,
    );
    for _ in 0..300 {
        let mut members = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..next(25) {
            let k = kinds[next(kinds.len() as u64) as usize];
            let mut m = member(
                k,
                types[next(5) as usize],
                names[next(5) as usize],
                ["", "System.String"][next(2) as usize],
            );
            m.obsolete = next(4) == 0;
            if seen.insert(m.id.clone()) {
                members.push(m);
            }
        }
        let inv = inventory("V21", members);
        let (mut l1, _) = seed(None, &inv, &ctx.seed_ctx()).unwrap();
        // Random manual edits must survive as well.
        let ids: Vec<String> = l1.entries.keys().cloned().collect();
        for id in ids.iter().filter(|_| next(3) == 0) {
            let e = l1.entries.get_mut(id).unwrap();
            e.class = CoverageClass::Excluded;
            e.reason = Some("manual".into());
            e.auto = false;
        }
        let (l2, out2) = seed(Some(l1.clone()), &inv, &ctx.seed_ctx()).unwrap();
        assert_eq!(l1, l2);
        assert!(out2.is_noop(), "{out2:?}");
        let (l3, out3) = seed(Some(l2.clone()), &inv, &ctx.seed_ctx()).unwrap();
        assert_eq!(l2, l3);
        assert!(out3.is_noop());
        assert_eq!(l2.to_json(), l3.to_json());
    }
}

/// ADR-0026: a method of policy class D is seeded `excluded` (tia_object never invokes it), not `generic`.
#[test]
fn class_d_methods_are_seeded_excluded() {
    let ctx = Ctx::new(
        r#"
[[pattern]]
prefix = "M:Siemens.Engineering.Sample.SW.Foo.GoOnline"
class = "D"
"#,
    );
    let inv = inventory("V21", vec![member(Method, FOO, "GoOnline", "")]);
    let (l, _) = seed(None, &inv, &ctx.seed_ctx()).unwrap();
    let e = &l.entries["M:Siemens.Engineering.Sample.SW.Foo.GoOnline()"];
    assert_eq!(e.class, CoverageClass::Excluded);
    assert!(e.reason.as_deref().unwrap().contains("ADR-0026"), "{e:?}");
}
