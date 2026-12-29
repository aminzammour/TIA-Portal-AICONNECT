//! The committed SD writing guide (`docs/sd-lad-guide.md` / `.json`, ADR-0030) is what the cases,
//! the real-TIA ledger and the goldens give today; only verified cases give examples.

use std::path::PathBuf;

use tia_verify::lad::guide::{GuideSource, render};
use tia_verify::lad::{FixtureNames, LadCase, Ledger};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn committed_guide_is_current() {
    let r = repo();
    let fixture = FixtureNames::load(&r.join("tests/fixtures/sample.v21.json")).unwrap();
    let cases = LadCase::load_dir(&r.join("tests/lad/cases")).unwrap();
    for c in &cases {
        c.build(&fixture).unwrap();
    }
    let ledger = Ledger::load(&r.join("tests/golden/lad/verified.json")).unwrap();
    let src = GuideSource::load(&r.join("tests/lad/guide.toml")).unwrap();
    let (md, g) = render(&src, &cases, &ledger, &r.join("tests/golden/lad")).unwrap();
    let norm = |s: String| s.replace("\r\n", "\n");
    assert_eq!(
        norm(std::fs::read_to_string(r.join("docs/sd-lad-guide.md")).unwrap()),
        md,
        "docs/sd-lad-guide.md is stale: cargo run -p tia-verify --bin lad-loop -- --doc-only"
    );
    let json: tia_verify::lad::guide::Guide =
        serde_json::from_str(&std::fs::read_to_string(r.join("docs/sd-lad-guide.json")).unwrap()).unwrap();
    assert_eq!(json, g, "docs/sd-lad-guide.json is stale: lad-loop --doc-only");
    // Every example is a verified case; every verified case of a topic has a golden.
    for t in &g.topics {
        for id in &t.verified_cases {
            assert_eq!(ledger.cases[id].status, "pass", "{id}");
            assert!(
                t.markdown.contains(&ledger.cases[id].run_id),
                "{id}: run id shown"
            );
        }
    }
    assert!(g.topics.iter().any(|t| t.id == "refused"));
}
