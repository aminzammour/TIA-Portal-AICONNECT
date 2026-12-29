//! T5 benchmarks (AC-096, SPEC 7.7): SIMATIC SD parse/print and SimaticML IR parse/write.
//!
//! Inputs are only real V21 exports from `tests/golden/{lad,fbd}` and one synthetic large SD block
//! built by repeating the networks of the real golden `67_multi_network.s7dcl` (no new syntax).
//! Run through `scripts/bench.ps1` (compares against `bench/baseline.json`).

use std::hint::black_box;
use std::path::PathBuf;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use tia_ir::sd;
use tia_ir::xml::SimaticDocument;

fn golden_dir(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden")
        .join(sub)
}

/// Every file with extension `ext` in `tests/golden/<sub>`, sorted by name.
fn goldens(sub: &str, ext: &str) -> Vec<String> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(golden_dir(sub))
        .expect("golden dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == ext))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|p| std::fs::read_to_string(p).expect("utf-8 golden"))
        .collect()
}

/// Networks repeated from the multi-network golden.
const LARGE_REPEAT: usize = 100;

/// A large LAD FC: the real `67_multi_network` golden with its five networks repeated
/// [`LARGE_REPEAT`] times (500 networks). Only the network list grows; header, interface and
/// footer are the golden's own text.
fn large_sd_block() -> String {
    let src = std::fs::read_to_string(golden_dir("lad").join("67_multi_network.s7dcl")).expect("golden 67");
    let marker = "    { S7_Language := \"LAD\" }";
    let first = src.find(marker).expect("first network");
    let end = src.rfind("END_FUNCTION").expect("block end");
    let (head, rest) = src.split_at(first);
    let (networks, tail) = rest.split_at(end - first);
    let mut out = String::with_capacity(head.len() + networks.len() * LARGE_REPEAT + tail.len());
    out.push_str(head);
    for _ in 0..LARGE_REPEAT {
        out.push_str(networks);
    }
    out.push_str(tail);
    out
}

fn config() -> Criterion {
    Criterion::default()
        .sample_size(20)
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2))
}

fn bench_sd(c: &mut Criterion) {
    let corpus = goldens("lad", "s7dcl");
    assert!(
        corpus.len() >= 68,
        "expected the 68 LAD SD goldens, found {}",
        corpus.len()
    );
    let docs: Vec<sd::SdDocument> = corpus
        .iter()
        .map(|s| sd::parse(s).expect("golden parses"))
        .collect();
    for (d, s) in docs.iter().zip(&corpus) {
        assert_eq!(&d.print(), s, "golden SD round trip");
    }
    let large = large_sd_block();
    let large_doc = sd::parse(&large).expect("large block parses");
    assert_eq!(large_doc.print(), large, "large SD round trip");

    c.bench_function("ir/sd_parse_goldens", |b| {
        b.iter(|| {
            for s in &corpus {
                black_box(sd::parse(black_box(s)).unwrap());
            }
        })
    });
    c.bench_function("ir/sd_print_goldens", |b| {
        b.iter(|| {
            for d in &docs {
                black_box(black_box(d).print());
            }
        })
    });
    c.bench_function("ir/sd_parse_large_500net", |b| {
        b.iter(|| black_box(sd::parse(black_box(&large)).unwrap()))
    });
    c.bench_function("ir/sd_print_large_500net", |b| {
        b.iter(|| black_box(black_box(&large_doc).print()))
    });
}

fn bench_xml(c: &mut Criterion) {
    let mut corpus = goldens("lad", "xml");
    corpus.extend(goldens("fbd", "xml"));
    assert!(
        corpus.len() >= 80,
        "expected 68 LAD + 12 FBD XML goldens, found {}",
        corpus.len()
    );
    let docs: Vec<SimaticDocument> = corpus
        .iter()
        .map(|s| SimaticDocument::parse(s).expect("golden parses"))
        .collect();
    for (d, s) in docs.iter().zip(&corpus) {
        assert_eq!(&d.write(), s, "golden XML round trip");
    }

    c.bench_function("ir/xml_parse_goldens", |b| {
        b.iter(|| {
            for s in &corpus {
                black_box(SimaticDocument::parse(black_box(s)).unwrap());
            }
        })
    });
    c.bench_function("ir/xml_write_goldens", |b| {
        b.iter(|| {
            for d in &docs {
                black_box(black_box(d).write());
            }
        })
    });
}

criterion_group! {
    name = benches;
    config = config();
    targets = bench_sd, bench_xml
}
criterion_main!(benches);
