//! T5 benchmarks (AC-096, SPEC 7.7): MCP request round trip over stdio against the fake worker.
//!
//! Starts the real `tia-mcp` binary (bench profile) with `--fake`, exactly like the T2 tests in
//! `tests/common`, and measures `tools/call` from the client's write to the parsed response:
//!
//! - `mcp/roundtrip_server_info`: `tia_server(info)`, answered locally (never reaches TIA or the
//!   worker): the MCP overhead of SPEC 7.7 (target p95 < 5 ms).
//! - `mcp/roundtrip_session_status`: `tia_session(status)` with an open project, which goes
//!   through the supervisor to the fake worker process and back.
//!
//! Besides criterion's mean/median, a plain sample of [`LATENCY_CALLS`] calls per operation gives
//! p50/p95/p99, written as JSON to `TIA_BENCH_LATENCY_OUT` (default
//! `target/criterion/mcp-latency.json`) for `scripts/bench.ps1`.
//!
//! The fake worker binary: `TIA_MCP_FAKE_WORKER`, else `tia-fake-worker` next to `tia-mcp`
//! (`scripts/bench.ps1` builds it with `cargo build --release -p tia-fake-worker`).

use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use serde_json::{Value, json};
use tia_mcp::client::McpClient;

const LATENCY_CALLS: usize = 500;

fn tia_mcp_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tia-mcp"))
}

fn fake_worker() -> PathBuf {
    if let Some(p) = std::env::var_os("TIA_MCP_FAKE_WORKER") {
        return PathBuf::from(p);
    }
    let name = format!("tia-fake-worker{}", std::env::consts::EXE_SUFFIX);
    let sibling = tia_mcp_exe().parent().unwrap().join(name);
    assert!(
        sibling.is_file(),
        "fake worker not found at {} (set TIA_MCP_FAKE_WORKER or run `cargo build --release -p tia-fake-worker`)",
        sibling.display()
    );
    sibling
}

struct Server {
    client: McpClient,
    _tmp: tempfile::TempDir,
}

fn start() -> Server {
    let tmp = tempfile::tempdir().unwrap();
    let fixtures = tmp.path().join("fixtures");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&fixtures).unwrap();
    std::fs::write(fixtures.join("Sample.ap21"), b"").unwrap();
    let args: Vec<String> = vec![
        "--fake".into(),
        "--data-dir".into(),
        data.display().to_string(),
        "--allowed-root".into(),
        fixtures.display().to_string(),
    ];
    let env = vec![
        (
            "TIA_MCP_FAKE_WORKER".to_owned(),
            fake_worker().display().to_string(),
        ),
        ("TIA_MCP_LOG".to_owned(), "warn".to_owned()),
    ];
    let mut client = McpClient::start(&tia_mcp_exe(), &args, &env).expect("start tia-mcp");
    let ok = |env: Value| assert_eq!(env["ok"], true, "{env}");
    ok(client
        .call("tia_session", json!({"action":"launch","ui":false}))
        .unwrap());
    let sample = fixtures.join("Sample.ap21").display().to_string();
    ok(client
        .call("tia_session", json!({"action":"open_project","path":sample}))
        .unwrap());
    Server { client, _tmp: tmp }
}

fn call(c: &mut McpClient, tool: &str, args: &Value) -> Value {
    let r = c.call_tool_raw(tool, args.clone()).expect("tools/call");
    assert_eq!(r["isError"], false, "{r}");
    r
}

/// Percentiles in microseconds over `LATENCY_CALLS` sequential calls (after 50 warm-up calls).
fn latency(c: &mut McpClient, tool: &str, args: &Value) -> Value {
    for _ in 0..50 {
        call(c, tool, args);
    }
    let mut us: Vec<f64> = (0..LATENCY_CALLS)
        .map(|_| {
            let t = Instant::now();
            black_box(call(c, tool, args));
            t.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    us.sort_by(f64::total_cmp);
    let pct = |p: f64| us[((us.len() as f64 * p).ceil() as usize).clamp(1, us.len()) - 1];
    json!({
        "calls": us.len(),
        "p50_us": pct(0.50),
        "p95_us": pct(0.95),
        "p99_us": pct(0.99),
        "max_us": us[us.len() - 1],
    })
}

fn latency_out() -> PathBuf {
    if let Some(p) = std::env::var_os("TIA_BENCH_LATENCY_OUT") {
        return PathBuf::from(p);
    }
    // target/<profile>/tia-mcp(.exe) -> target/criterion/mcp-latency.json
    let target = tia_mcp_exe().parent().unwrap().parent().unwrap().to_path_buf();
    target.join("criterion").join("mcp-latency.json")
}

fn config() -> Criterion {
    Criterion::default()
        .sample_size(30)
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2))
}

fn bench(c: &mut Criterion) {
    let mut s = start();
    let info = json!({"action":"info"});
    let status = json!({"action":"status"});

    let report = json!({
        "mcp/roundtrip_server_info": latency(&mut s.client, "tia_server", &info),
        "mcp/roundtrip_session_status": latency(&mut s.client, "tia_session", &status),
    });
    let out = latency_out();
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(&out, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    println!("latency percentiles -> {}\n{report:#}", out.display());

    c.bench_function("mcp/roundtrip_server_info", |b| {
        b.iter(|| black_box(call(&mut s.client, "tia_server", &info)))
    });
    c.bench_function("mcp/roundtrip_session_status", |b| {
        b.iter(|| black_box(call(&mut s.client, "tia_session", &status)))
    });
    s.client.shutdown();
}

criterion_group! {
    name = benches;
    config = config();
    targets = bench
}
criterion_main!(benches);
