//! Round trip and typed views on the real TIA V21 exports written by the IR loop
//! (`tests/golden/ir`: edited blocks re-exported by TIA, `tests/golden/fbd`: FBD networks built
//! through the IR, `tests/golden/views`: fixture DB / instance DB / UDT).

use std::path::PathBuf;

use tia_ir::xml::model::FlgItem;
use tia_ir::xml::{BlockKind, NetworkBody, Severity, SimaticDocument};

fn files(sub: &str) -> Vec<(String, String)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden")
        .join(sub);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut v: Vec<(String, String)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "xml"))
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read_to_string(&p).unwrap(),
            )
        })
        .collect();
    v.sort();
    v
}

fn all() -> Vec<(String, String)> {
    let mut v = Vec::new();
    for sub in ["ir", "fbd", "views"] {
        v.extend(files(sub).into_iter().map(|(n, t)| (format!("{sub}/{n}"), t)));
    }
    v
}

#[test]
fn byte_exact_canonical_and_clean() {
    let v = all();
    assert!(!v.is_empty(), "no IR-loop goldens");
    for (name, src) in v {
        let doc = SimaticDocument::parse(&src).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(doc.write(), src, "{name}: write(parse(x)) != x");
        assert_eq!(
            doc.write_canonical(),
            src,
            "{name}: canonical layout differs from TIA's"
        );
        let m = doc.model();
        assert!(m.unknown.is_empty(), "{name}: unmodelled nodes {:?}", m.unknown);
        let errors: Vec<String> = doc
            .validate()
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .map(ToString::to_string)
            .collect();
        assert!(errors.is_empty(), "{name}: {errors:?}");
    }
}

#[test]
fn fbd_networks_are_flgnet_without_power_rail() {
    for (name, src) in files("fbd") {
        let m = SimaticDocument::parse(&src).unwrap().model();
        assert_eq!(m.programming_language.as_deref(), Some("FBD"), "{name}");
        for n in &m.networks {
            assert_eq!(n.language.as_deref(), Some("FBD"), "{name}");
            let NetworkBody::FlgNet(f) = &n.body else {
                panic!("{name}: FBD network without FlgNet");
            };
            assert!(
                f.parts
                    .iter()
                    .any(|p| matches!(p, FlgItem::Part(_) | FlgItem::Call(_))),
                "{name}"
            );
            assert!(
                !src.contains("<Powerrail"),
                "{name}: FBD re-export has a power rail"
            );
        }
    }
}

#[test]
fn views_of_db_instance_db_and_udt() {
    let v = files("views");
    if v.is_empty() {
        return;
    }
    let kind = |n: &str| {
        let src = &v
            .iter()
            .find(|(f, _)| f == n)
            .unwrap_or_else(|| panic!("{n} missing"))
            .1;
        SimaticDocument::parse(src).unwrap().model()
    };
    let db = kind("DB_Global.xml");
    assert_eq!(db.kind, BlockKind::GlobalDb);
    assert!(db.networks.is_empty());
    assert!(
        db.interface
            .iter()
            .any(|s| s.name == "Static" && !s.members.is_empty())
    );
    let idb = kind("DB_Motor1.xml");
    assert_eq!(idb.kind, BlockKind::InstanceDb);
    let udt = kind("UDT_Motor.xml");
    assert_eq!(udt.kind, BlockKind::Udt);
    assert!(udt.interface.iter().any(|s| !s.members.is_empty()));
}
