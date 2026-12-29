//! T5 benchmarks (AC-096, SPEC 7.7): hardware plan of a 50-device spec.
//!
//! The spec is generated from `tests/fixtures/spec_basic.json` only: its CPU (`PLC_1`, the type
//! identifier of the real fixture CPU) stays as the IO controller and its `ET200SP_1` station is
//! cloned 49 times with a new name, PROFINET name and IP address. No type identifier is invented:
//! every device and module keeps the fixture's own type strings.

use std::hint::black_box;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use serde_json::Value;
use tia_hw::{HwPlanSpec, HwState, StateExecutor, apply, oracle, plan, validate};

const DEVICES: usize = 50;

fn spec_50() -> HwPlanSpec {
    let path = format!("{}/tests/fixtures/spec_basic.json", env!("CARGO_MANIFEST_DIR"));
    let mut spec: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let devices = spec["devices"].as_array().unwrap().clone();
    let station = devices
        .iter()
        .find(|d| d["name"] == "ET200SP_1")
        .expect("fixture station")
        .clone();
    let mut out: Vec<Value> = devices.into_iter().filter(|d| d["name"] != "ET200SP_1").collect();
    for i in 1..DEVICES {
        let mut d = station.clone();
        d["name"] = format!("ET200SP_{i}").into();
        let itf = &mut d["interfaces"][0];
        itf["ip"] = format!("192.168.0.{}/24", 9 + i).into();
        itf["pn_name"] = format!("et200sp-{i}").into();
        out.push(d);
    }
    spec["devices"] = Value::Array(out);
    HwPlanSpec::from_json(&spec.to_string()).unwrap()
}

fn config() -> Criterion {
    Criterion::default()
        .sample_size(20)
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2))
}

fn bench(c: &mut Criterion) {
    let spec = spec_50();
    assert_eq!(spec.devices.len(), DEVICES);
    assert!(validate(&spec).is_empty(), "{:?}", validate(&spec));
    let p = plan(&HwState::default(), &spec, "h0").expect("plan");
    let mut ex = StateExecutor::new(HwState::default());
    let rep = apply(&p, &mut ex, &mut |_| panic!("no rollback expected"));
    assert!(rep.ok, "{rep:?}");
    let converged = ex.state;
    assert_eq!(oracle(&spec, &converged), vec![]);
    assert!(plan(&converged, &spec, "h1").unwrap().is_empty());

    c.bench_function("hw/validate_and_plan_50_from_empty", |b| {
        b.iter(|| {
            let s = black_box(&spec);
            assert!(validate(s).is_empty());
            black_box(plan(&HwState::default(), s, "h0").unwrap())
        })
    });
    c.bench_function("hw/replan_50_converged", |b| {
        b.iter(|| black_box(plan(black_box(&converged), &spec, "h1").unwrap()))
    });
}

criterion_group! {
    name = benches;
    config = config();
    targets = bench
}
criterion_main!(benches);
