//! Golden round trip on every real TIA V21 SimaticML export in `tests/golden/lad/*.xml`.

use std::path::PathBuf;

use tia_ir::xml::model::FlgItem;
use tia_ir::xml::{BlockKind, NetworkBody, RoundTrip, Severity, SimaticDocument, roundtrip};

fn goldens() -> Vec<(String, String)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/lad");
    let mut v: Vec<(String, String)> = std::fs::read_dir(&dir)
        .expect("golden dir")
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
    assert!(v.len() >= 68, "expected the 68 LAD goldens, found {}", v.len());
    v
}

#[test]
fn byte_exact_round_trip() {
    for (name, src) in goldens() {
        let doc = SimaticDocument::parse(&src).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(doc.write(), src, "{name}: write(parse(x)) != x");
        assert_eq!(roundtrip(&src).0, RoundTrip::ByteExact, "{name}");
    }
}

/// The canonical writer (used to lay out new nodes) reproduces TIA's own layout exactly.
#[test]
fn canonical_writer_matches_tia_layout() {
    for (name, src) in goldens() {
        let doc = SimaticDocument::parse(&src).unwrap();
        assert_eq!(
            doc.write_canonical(),
            src,
            "{name}: canonical layout differs from TIA's"
        );
    }
}

/// Semantic round trip: the IR of the re-parsed canonical output equals the original IR.
#[test]
fn semantic_round_trip() {
    for (name, src) in goldens() {
        let doc = SimaticDocument::parse(&src).unwrap();
        let again = SimaticDocument::parse(&doc.write_canonical()).unwrap();
        assert_eq!(again.model(), doc.model(), "{name}");
        assert_eq!(again, SimaticDocument::parse(&doc.write()).unwrap(), "{name}");
    }
}

#[test]
fn typed_view_covers_goldens() {
    for (name, src) in goldens() {
        let doc = SimaticDocument::parse(&src).unwrap();
        let m = doc.model();
        assert_eq!(m.engineering_version.as_deref(), Some("V21"), "{name}");
        assert_eq!(doc.tia_version().as_deref(), Some("V21"));
        assert!(m.unknown.is_empty(), "{name}: unmodelled nodes {:?}", m.unknown);
        assert!(m.kind.is_code_block(), "{name}");
        assert!(
            m.schemas
                .iter()
                .any(|s| s.kind == "Interface" && s.version == "v5"),
            "{name}"
        );
        assert!(
            m.schemas.iter().any(|s| s.kind == "FlgNet" && s.version == "v5"),
            "{name}"
        );
        assert!(
            m.name.as_deref().is_some_and(|n| n.starts_with("T_LAD")),
            "{name}"
        );
        assert_eq!(m.programming_language.as_deref(), Some("LAD"));
        assert!(!m.networks.is_empty());
        for n in &m.networks {
            assert_eq!(n.language.as_deref(), Some("LAD"));
            let NetworkBody::FlgNet(f) = &n.body else {
                panic!("{name}: not FlgNet")
            };
            assert!(
                f.parts.iter().all(|p| !matches!(p, FlgItem::Other { .. })),
                "{name}"
            );
        }
        let errors: Vec<_> = doc
            .validate()
            .into_iter()
            .filter(|i| i.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{name}: {errors:?}");
        // The typed view serialises (MCP responses).
        serde_json::to_string(&m).unwrap();
    }
}

#[test]
fn specific_facts() {
    let g: std::collections::HashMap<_, _> = goldens().into_iter().collect();
    let m = SimaticDocument::parse(&g["66_ob_cycle.xml"]).unwrap().model();
    assert_eq!(m.kind, BlockKind::Ob);
    let ic = &m.interface[0].members[0];
    assert_eq!(ic.name, "Initial_Call");
    assert!(ic.informative);
    assert_eq!(ic.comment[0].culture, "en-US");
    let m = SimaticDocument::parse(&g["68_titles_comments.xml"])
        .unwrap()
        .model();
    assert!(
        m.networks
            .iter()
            .any(|n| n.title.iter().any(|t| t.text == "Start condition"))
    );
    let m = SimaticDocument::parse(&g["26_ton_fb.xml"]).unwrap().model();
    assert_eq!(m.kind, BlockKind::Fb);
    let t1 = m
        .interface
        .iter()
        .find(|s| s.name == "Static")
        .unwrap()
        .members
        .iter()
        .find(|x| x.name == "T1")
        .unwrap();
    assert_eq!(t1.version.as_deref(), Some("1.0"));
    assert_eq!(t1.sections[0].members.len(), 4);
    assert!(
        t1.attributes
            .iter()
            .any(|a| a.name == "SetPoint" && a.value == "true" && a.system_defined)
    );
    let NetworkBody::FlgNet(f) = &m.networks[0].body else {
        panic!()
    };
    let ton = f
        .parts
        .iter()
        .find_map(|p| {
            if let FlgItem::Part(p) = p {
                (p.name == "TON").then_some(p)
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(ton.instance.as_ref().unwrap().components[0].name, "T1");
    assert_eq!(ton.template_values[0].name, "time_type");
}
