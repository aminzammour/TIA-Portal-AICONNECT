//! T5 benchmarks (AC-096, SPEC 7.7): MCP tool-result envelope serialisation.
//!
//! Two payload sizes: a small `tia_server(info)`-like answer and a bounded page of 500 list
//! entries. Field values are synthetic; only the envelope shape matters here.

use std::hint::black_box;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use serde_json::json;
use tia_protocol::{Diagnostic, Envelope, Meta, Severity};

fn meta() -> Meta {
    Meta {
        tia_version: Some("V21".into()),
        session_id: Some("s-0123456789ab".into()),
        elapsed_ms: 3,
        truncated: false,
    }
}

fn small() -> Envelope {
    Envelope::success(json!({
        "server": "tia-mcp",
        "version": "0.1.0",
        "permission_mode": "readonly",
        "worker": {"state": "idle", "pid": null},
    }))
    .with_meta(meta())
    .with_hint("tia_session(action=\"launch\")")
}

fn large() -> Envelope {
    let items: Vec<_> = (0..500)
        .map(|i| {
            json!({
                "path": format!("PLC_1/Program blocks/Group_{}/Block_{i:04}", i % 10),
                "kind": "FB",
                "number": i + 1,
                "language": "LAD",
                "consistent": i % 7 != 0,
            })
        })
        .collect();
    let mut e = Envelope::success(json!({"items": items, "next_cursor": "c-500"}))
        .with_meta(meta())
        .with_warning("PAGE_TRUNCATED", "500 of 1200 items");
    for i in 0..20 {
        e = e.with_diagnostic(Diagnostic {
            severity: Severity::Warning,
            path: Some(format!("PLC_1/Program blocks/Block_{i:04}")),
            line: Some(i),
            code: Some("W001".into()),
            message: "synthetic diagnostic".into(),
        });
    }
    e
}

fn config() -> Criterion {
    Criterion::default()
        .sample_size(30)
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(1))
}

fn bench(c: &mut Criterion) {
    let s = small();
    let l = large();
    let s_json = serde_json::to_string(&s).unwrap();
    let l_json = serde_json::to_string(&l).unwrap();
    assert_eq!(serde_json::from_str::<Envelope>(&l_json).unwrap(), l);

    c.bench_function("protocol/envelope_serialize_small", |b| {
        b.iter(|| black_box(serde_json::to_string(black_box(&s)).unwrap()))
    });
    c.bench_function("protocol/envelope_serialize_500_items", |b| {
        b.iter(|| black_box(serde_json::to_string(black_box(&l)).unwrap()))
    });
    c.bench_function("protocol/envelope_deserialize_small", |b| {
        b.iter(|| black_box(serde_json::from_str::<Envelope>(black_box(&s_json)).unwrap()))
    });
    c.bench_function("protocol/envelope_deserialize_500_items", |b| {
        b.iter(|| black_box(serde_json::from_str::<Envelope>(black_box(&l_json)).unwrap()))
    });
}

criterion_group! {
    name = benches;
    config = config();
    targets = bench
}
criterion_main!(benches);
