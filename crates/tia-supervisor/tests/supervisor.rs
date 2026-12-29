//! Integration tests for `ProcessWorker` against a stub worker.
//!
//! This target uses `harness = false`: `main` first checks `TIA_SUPERVISOR_STUB`; when set, the
//! executable acts as the stub worker (see `support/mod.rs`), otherwise it runs the tests below.
//! The tests spawn `std::env::current_exe()` with that variable, so no extra binary target, no
//! feature flag and no dependency on `tia-fake-worker` is needed.

mod support;

use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;
use tia_protocol::methods::rpc;
use tia_protocol::{ErrorCode, HelloParams, PROTOCOL_VERSION};
use tia_supervisor::{
    ProcessWorker, SessionHealth, ShutdownOutcome, SupervisorConfig, TimeoutConfig, WorkerCommand,
    WorkerConnection, WorkerConnectionExt,
};

fn stub(env: &[(&str, &str)]) -> WorkerCommand {
    let mut c = WorkerCommand::new(std::env::current_exe().expect("current exe")).env(support::STUB_ENV, "1");
    for (k, v) in env {
        c = c.env(*k, *v);
    }
    c
}

fn config(dir: &Path) -> SupervisorConfig {
    let mut c = SupervisorConfig::new(dir.join("exports"));
    c.timeouts = TimeoutConfig {
        fast: Duration::from_secs(10),
        normal: Duration::from_secs(10),
        long: Duration::from_secs(10),
    };
    c.shutdown_grace = Duration::from_secs(3);
    c
}

async fn spawn(env: &[(&str, &str)], dir: &Path) -> ProcessWorker {
    ProcessWorker::spawn(stub(env), config(dir))
        .await
        .expect("spawn stub")
}

// ---------------------------------------------------------------------------------------------

async fn handshake_ok() {
    let dir = tempfile::tempdir().unwrap();
    let w = spawn(&[], dir.path()).await;
    assert_eq!(w.state(), SessionHealth::Ready);
    let hello = w.hello().expect("hello");
    assert_eq!(hello.protocol_version, PROTOCOL_VERSION);
    assert_eq!(hello.worker, "stub-worker");
    assert_eq!(hello.tia_version, "V21");
    assert_eq!(Some(hello.pid), w.pid());
    // session.configure delivered the export dir.
    let cfg = w.call("test.config", json!({})).await.unwrap();
    assert_eq!(
        cfg["export_dir"],
        json!(dir.path().join("exports").to_string_lossy())
    );
    w.shutdown().await;
}

async fn protocol_mismatch_is_fatal() {
    let dir = tempfile::tempdir().unwrap();
    let e = ProcessWorker::spawn(stub(&[("STUB_PROTOCOL_VERSION", "2")]), config(dir.path()))
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    assert!(e.message.contains("protocol version 2"), "{}", e.message);
    assert_eq!(e.details.unwrap()["worker_protocol_version"], json!(2));
}

async fn spawn_missing_program() {
    let dir = tempfile::tempdir().unwrap();
    let e = ProcessWorker::spawn(
        WorkerCommand::new(dir.path().join("no-such-worker.exe")),
        config(dir.path()),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    assert!(e.message.contains("failed to start worker"), "{}", e.message);
}

async fn normal_and_typed_calls() {
    let dir = tempfile::tempdir().unwrap();
    let w = spawn(&[], dir.path()).await;
    let v = w
        .call("test.echo", json!({"a": [1, 2], "b": "x\ny"}))
        .await
        .unwrap();
    assert_eq!(v, json!({"a": [1, 2], "b": "x\ny"}));
    let hello = w
        .call_typed::<rpc::WorkerHello>(&HelloParams {
            protocol_version: PROTOCOL_VERSION,
            client: "test".into(),
        })
        .await
        .unwrap();
    assert_eq!(hello.worker, "stub-worker");
    // Through a trait object as the MCP layer will use it.
    let dyn_w: &dyn WorkerConnection = &w;
    assert_eq!(dyn_w.call("test.echo", json!(7)).await.unwrap(), json!(7));
    w.shutdown().await;
}

async fn error_mapping() {
    let dir = tempfile::tempdir().unwrap();
    let w = spawn(&[], dir.path()).await;
    let e = w.call("test.fail", json!({})).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
    assert_eq!(e.message, "no such block");
    assert_eq!(e.hint.as_deref(), Some("check the path"));
    assert!(!e.retryable);
    assert_eq!(e.details, Some(json!({"incident_id": "inc-7"})));
    let e = w.call("test.std_error", json!({})).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    let e = w.call("test.invalid_params", json!({})).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ValidationFailed);
    let e = w.call("test.nope", json!({})).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    assert!(e.message.contains("unknown method"));
    // Errors do not change the session state.
    assert_eq!(w.state(), SessionHealth::Ready);
    w.shutdown().await;
}

/// Wait until the worker state satisfies `f` (or panic after `limit`).
async fn wait_state(w: &ProcessWorker, limit: Duration, f: impl Fn(&SessionHealth) -> bool) {
    let deadline = Instant::now() + limit;
    while !f(&w.state()) {
        assert!(Instant::now() < deadline, "state stayed {:?}", w.state());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// ADR-0019: a call past its timeout is a soft timeout. The caller gets a retryable TIMEOUT, the
/// worker is NOT restarted or cancelled, it is `busy` until the late answer arrives, then `ready`.
async fn soft_timeout_keeps_the_worker_and_returns_to_ready() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("cancels.txt");
    let mut cfg = config(dir.path());
    cfg.timeouts.normal = Duration::from_millis(300);
    let w = ProcessWorker::spawn(stub(&[("STUB_CANCEL_LOG", log.to_str().unwrap())]), cfg)
        .await
        .unwrap();
    let pid = w.pid();

    let t = Instant::now();
    let e = w.call("test.sleep", json!({"ms": 1500})).await.unwrap_err();
    assert!(t.elapsed() >= Duration::from_millis(300));
    assert!(
        t.elapsed() < Duration::from_millis(1400),
        "the caller must not wait for the late answer"
    );
    assert_eq!(e.code, ErrorCode::Timeout);
    assert!(e.retryable);
    assert!(e.message.contains("still running in TIA Portal"), "{}", e.message);
    assert_eq!(e.hint.as_deref(), Some(tia_supervisor::SOFT_TIMEOUT_HINT));
    assert_eq!(e.details.as_ref().unwrap()["still_running"], true);
    assert!(matches!(w.state(), SessionHealth::Busy { ref method, .. } if method == "test.sleep"));

    // A call while busy waits up to its own timeout, then fails retryable without being sent.
    let e = w.call("test.echo", json!(0)).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Timeout);
    assert!(e.retryable);
    assert_eq!(e.hint.as_deref(), Some(tia_supervisor::BUSY_HINT));
    let d = e.details.unwrap();
    assert_eq!(d["busy"], true);
    assert_eq!(d["running"], "test.sleep");

    // The late answer arrives: ready again, same process, the next call works.
    wait_state(&w, Duration::from_secs(5), SessionHealth::is_ready).await;
    assert_eq!(w.pid(), pid, "the worker must not be restarted");
    assert_eq!(w.call("test.echo", json!(1)).await.unwrap(), json!(1));
    assert!(!log.exists(), "a soft timeout must not cancel the call");
    w.shutdown().await;
}

/// A call made while an earlier one runs past its timeout is served as soon as that one ends.
async fn busy_call_waits_for_the_running_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.timeouts.normal = Duration::from_millis(700);
    let w = ProcessWorker::spawn(stub(&[]), cfg).await.unwrap();
    let e = w.call("test.sleep", json!({"ms": 1000})).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Timeout);
    // ~300 ms left of the running call, 700 ms of patience: served without an error.
    assert_eq!(w.call("test.echo", json!(7)).await.unwrap(), json!(7));
    assert_eq!(w.state(), SessionHealth::Ready);
    w.shutdown().await;
}

/// Even past the watchdog, a late answer brings the same worker back to `ready`.
async fn late_answer_after_watchdog_returns_to_ready() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.timeouts.normal = Duration::from_millis(200);
    cfg.timeouts.long = Duration::from_millis(500);
    let w = ProcessWorker::spawn(stub(&[]), cfg).await.unwrap();
    let pid = w.pid();
    let e = w.call("test.sleep", json!({"ms": 1500})).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Timeout);
    wait_state(&w, Duration::from_secs(3), |s| {
        matches!(s, SessionHealth::Degraded { .. })
    })
    .await;
    wait_state(&w, Duration::from_secs(5), SessionHealth::is_ready).await;
    assert_eq!(w.pid(), pid);
    assert_eq!(w.call("test.echo", json!(3)).await.unwrap(), json!(3));
    w.shutdown().await;
}

/// Past the long watchdog the session is degraded and the call cancelled; calls fail fast; only
/// an explicit recover replaces the worker.
async fn watchdog_degrades_then_recover() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("cancels.txt");
    let mut cfg = config(dir.path());
    cfg.timeouts.normal = Duration::from_millis(300);
    cfg.timeouts.long = Duration::from_millis(800);
    let mut w = ProcessWorker::spawn(stub(&[("STUB_CANCEL_LOG", log.to_str().unwrap())]), cfg)
        .await
        .unwrap();
    let old_pid = w.pid();

    let t = Instant::now();
    let e = w.call("test.hang", json!({})).await.unwrap_err();
    assert!(t.elapsed() >= Duration::from_millis(300));
    assert_eq!(e.code, ErrorCode::Timeout);
    assert!(e.retryable);
    assert!(matches!(w.state(), SessionHealth::Busy { .. }));
    wait_state(&w, Duration::from_secs(5), |s| {
        matches!(s, SessionHealth::Degraded { .. })
    })
    .await;
    assert_eq!(
        w.state(),
        SessionHealth::Degraded {
            reason: "timeout in test.hang".into()
        }
    );

    // Fast fail while degraded.
    let t = Instant::now();
    let e = w.call("test.echo", json!({})).await.unwrap_err();
    assert!(t.elapsed() < Duration::from_millis(200));
    assert_eq!(e.code, ErrorCode::Timeout);
    assert_eq!(e.hint.as_deref(), Some(tia_supervisor::DEGRADED_HINT));

    // `$/cancel {id}` reached the worker (ids: 1 hello, 2 configure, 3 hang).
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if std::fs::read_to_string(&log).is_ok_and(|s| s.trim() == "3") {
            break;
        }
        assert!(Instant::now() < deadline, "no $/cancel for id 3 received");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    w.recover().await.unwrap();
    assert_eq!(w.state(), SessionHealth::Ready);
    assert_ne!(w.pid(), old_pid);
    assert_eq!(w.call("test.echo", json!(1)).await.unwrap(), json!(1));
    w.shutdown().await;
}

async fn crash_marks_dead_and_fails_pending() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = spawn(&[], dir.path()).await;
    let e = w.call("test.crash", json!({})).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    assert!(e.message.contains("worker exited (code 3)"), "{}", e.message);
    assert!(matches!(w.state(), SessionHealth::Dead { ref reason } if reason == "worker exited (code 3)"));
    let e = w.call("test.echo", json!({})).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
    assert_eq!(
        w.shutdown_with_outcome().await,
        ShutdownOutcome::AlreadyExited { code: Some(3) }
    );
    w.recover().await.unwrap();
    assert_eq!(w.call("test.echo", json!(2)).await.unwrap(), json!(2));
    w.shutdown().await;
}

async fn progress_is_delivered() {
    let dir = tempfile::tempdir().unwrap();
    let w = spawn(&[], dir.path()).await;
    let mut rx = w.subscribe_progress();
    let v = w.call("test.progress", json!({})).await.unwrap();
    assert_eq!(v, json!({"done": true}));
    let p = rx.try_recv().expect("progress before the response");
    assert_eq!(p.id, 3);
    assert_eq!(p.message, "half");
    assert_eq!(p.fraction, Some(0.5));
    w.shutdown().await;
}

async fn garbage_lines_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let w = spawn(&[], dir.path()).await;
    let v = w.call("test.garbage", json!({})).await.unwrap();
    assert_eq!(v, json!({"after_garbage": true}));
    assert_eq!(w.state(), SessionHealth::Ready);
    assert_eq!(w.call("test.echo", json!("ok")).await.unwrap(), json!("ok"));
    w.shutdown().await;
}

async fn concurrent_calls_are_serialized() {
    let dir = tempfile::tempdir().unwrap();
    let w = spawn(&[], dir.path()).await;
    let (a, b) = tokio::join!(
        w.call("test.sleep", json!({"ms": 200, "tag": "a"})),
        w.call("test.sleep", json!({"ms": 200, "tag": "b"})),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a["overlap"], json!(false), "{a}");
    assert_eq!(b["overlap"], json!(false), "{b}");
    let mut seqs = [a["seq"].as_u64().unwrap(), b["seq"].as_u64().unwrap()];
    seqs.sort_unstable();
    assert_eq!(seqs, [1, 2]);
    // Ids increase in the order the worker processed the requests.
    let (first, second) = if a["seq"] == json!(1) { (&a, &b) } else { (&b, &a) };
    assert!(first["id"].as_u64() < second["id"].as_u64());
    w.shutdown().await;
}

async fn shutdown_clean_exit() {
    let dir = tempfile::tempdir().unwrap();
    let w = spawn(&[], dir.path()).await;
    assert_eq!(
        w.shutdown_with_outcome().await,
        ShutdownOutcome::Exited { code: Some(0) }
    );
    assert_eq!(
        w.state(),
        SessionHealth::Dead {
            reason: "worker shut down".into()
        }
    );
    let e = w.call("test.echo", json!({})).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Internal);
}

async fn shutdown_kills_stubborn_worker() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.shutdown_grace = Duration::from_millis(400);
    let w = ProcessWorker::spawn(stub(&[("STUB_IGNORE_SHUTDOWN", "1")]), cfg)
        .await
        .unwrap();
    let t = Instant::now();
    assert_eq!(w.shutdown_with_outcome().await, ShutdownOutcome::Killed);
    let elapsed = t.elapsed();
    assert!(elapsed >= Duration::from_millis(400), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert!(matches!(w.state(), SessionHealth::Dead { .. }));
}

// ---------------------------------------------------------------------------------------------
// Minimal test runner (harness = false).

type TestFn = fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

macro_rules! tests {
    ($($name:ident),* $(,)?) => {
        &[$((stringify!($name), (|| Box::pin($name())) as TestFn)),*]
    };
}

fn main() {
    if std::env::var_os(support::STUB_ENV).is_some() {
        support::run();
    }
    let all: &[(&str, TestFn)] = tests![
        handshake_ok,
        protocol_mismatch_is_fatal,
        spawn_missing_program,
        normal_and_typed_calls,
        error_mapping,
        soft_timeout_keeps_the_worker_and_returns_to_ready,
        busy_call_waits_for_the_running_one,
        late_answer_after_watchdog_returns_to_ready,
        watchdog_degrades_then_recover,
        crash_marks_dead_and_fails_pending,
        progress_is_delivered,
        garbage_lines_are_ignored,
        concurrent_calls_are_serialized,
        shutdown_clean_exit,
        shutdown_kills_stubborn_worker,
    ];
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        for (name, _) in all {
            println!("{name}: test");
        }
        return;
    }
    let exact = args.iter().any(|a| a == "--exact");
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let selected: Vec<_> = all
        .iter()
        .filter(|(name, _)| {
            filters.is_empty()
                || filters.iter().any(|f| {
                    if exact {
                        name == f
                    } else {
                        name.contains(f.as_str())
                    }
                })
        })
        .collect();

    println!("\nrunning {} tests", selected.len());
    let handles: Vec<_> = selected
        .iter()
        .map(|(name, f)| {
            let (name, f) = (*name, *f);
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("runtime");
                let r = std::panic::catch_unwind(AssertUnwindSafe(|| rt.block_on(f())));
                (name, r.is_ok())
            })
        })
        .collect();
    let mut failed = Vec::new();
    for h in handles {
        let (name, ok) = h.join().expect("test thread");
        println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
        if !ok {
            failed.push(name);
        }
    }
    let passed = selected.len() - failed.len();
    if failed.is_empty() {
        println!("\ntest result: ok. {passed} passed; 0 failed\n");
    } else {
        println!(
            "\nfailures: {failed:?}\ntest result: FAILED. {passed} passed; {} failed\n",
            failed.len()
        );
        std::process::exit(101);
    }
}
