//! Local-only: round trip on real SimaticML exports kept outside the repository.
//!
//! Run with `TIA_IR_EXT_XML_SAMPLES=<dir> cargo test -p tia-ir --test xml_ext_samples -- --ignored`.
//! Without the variable the test fails loudly (never a silent pass). The files and their
//! names must never be committed or quoted: failures print paths only.

use std::path::{Path, PathBuf};

use std::collections::BTreeMap;

use tia_ir::xml::{NetworkBody, RoundTrip, Severity, SimaticDocument, roundtrip};

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("xml")) {
            out.push(p);
        }
    }
}

#[test]
#[ignore = "local-only: needs TIA_IR_EXT_XML_SAMPLES=<dir with SimaticML .xml exports>; run with --ignored"]
fn ext_xml_samples_round_trip() {
    let dir = std::env::var_os("TIA_IR_EXT_XML_SAMPLES")
        .expect("TIA_IR_EXT_XML_SAMPLES is not set: this run cannot test real samples (not a pass)");
    let mut files = Vec::new();
    collect(Path::new(&dir), &mut files);
    files.sort();
    let mut failures = Vec::new();
    let (mut exact, mut semantic, mut blocks) = (0usize, 0usize, 0usize);
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut bodies: BTreeMap<String, usize> = BTreeMap::new();
    for f in &files {
        let Ok(src) = std::fs::read_to_string(f) else {
            failures.push(format!("{}: not UTF-8", f.display()));
            continue;
        };
        if !src.contains("<Document") || !src.contains("<SW.") {
            continue;
        }
        blocks += 1;
        match roundtrip(&src) {
            (RoundTrip::ByteExact, _) => exact += 1,
            (RoundTrip::Semantic, _) => semantic += 1,
            (RoundTrip::Fail, why) => failures.push(format!("{}: {}", f.display(), why.unwrap_or_default())),
        }
        if let Ok(d) = SimaticDocument::parse(&src) {
            let n = d
                .validate()
                .iter()
                .filter(|i| i.severity == Severity::Error)
                .count();
            if n > 0 {
                failures.push(format!("{}: {n} validation error(s)", f.display()));
            }
            let m = d.model();
            if !m.unknown.is_empty() {
                failures.push(format!("{}: {} unmodelled node(s)", f.display(), m.unknown.len()));
            }
            *kinds.entry(format!("{:?}", m.kind)).or_default() += 1;
            for net in &m.networks {
                let k = match &net.body {
                    NetworkBody::FlgNet(_) => "flgnet".to_string(),
                    NetworkBody::Scl(s) => {
                        if s.source_text().trim().is_empty() {
                            failures.push(format!("{}: SCL network renders empty", f.display()));
                        }
                        "scl".to_string()
                    }
                    NetworkBody::Empty => "empty".to_string(),
                    NetworkBody::Other { element } => format!("other:{element}"),
                };
                *bodies
                    .entry(format!("{}/{k}", net.language.clone().unwrap_or_default()))
                    .or_default() += 1;
            }
        }
    }
    eprintln!(
        "blocks={blocks} byte_exact={exact} semantic={semantic} failures={}",
        failures.len()
    );
    eprintln!("block kinds: {kinds:?}");
    eprintln!("network bodies: {bodies:?}");
    assert!(blocks > 0, "no SimaticML block documents under {dir:?}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
