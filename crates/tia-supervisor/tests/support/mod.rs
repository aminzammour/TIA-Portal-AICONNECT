//! Stub worker: the test executable re-runs itself with `TIA_SUPERVISOR_STUB=1` and then speaks
//! the worker protocol on stdin/stdout. Test-only methods (`test.*`) trigger specific behaviours.
//!
//! Knobs (environment): `STUB_PROTOCOL_VERSION` (default 1), `STUB_IGNORE_SHUTDOWN=1` (answer
//! `worker.shutdown` but never exit), `STUB_CANCEL_LOG=<file>` (append received `$/cancel` ids).

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

pub const STUB_ENV: &str = "TIA_SUPERVISOR_STUB";

fn send(out: &mut impl Write, msg: &Value) {
    writeln!(out, "{msg}").expect("stub stdout");
    out.flush().expect("stub flush");
}

fn ok(id: u64, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

fn err(id: u64, code: i32, message: &str, data: Option<Value>) -> Value {
    let mut e = json!({"code":code,"message":message});
    if let Some(d) = data {
        e["data"] = d;
    }
    json!({"jsonrpc":"2.0","id":id,"error":e})
}

fn idle_forever() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

pub fn run() -> ! {
    let proto: u64 = std::env::var("STUB_PROTOCOL_VERSION")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let ignore_shutdown = std::env::var_os("STUB_IGNORE_SHUTDOWN").is_some();
    let cancel_log = std::env::var_os("STUB_CANCEL_LOG");

    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(l) = line else { break };
            if tx.send(l).is_err() {
                break;
            }
        }
    });

    let mut out = std::io::stdout().lock();
    let mut backlog: VecDeque<String> = VecDeque::new();
    let mut seq = 0u64;
    let mut export_dir = Value::Null;
    loop {
        let line = match backlog.pop_front() {
            Some(l) => l,
            None => match rx.recv() {
                Ok(l) => l,
                // stdin closed
                Err(_) if ignore_shutdown => idle_forever(),
                Err(_) => std::process::exit(0),
            },
        };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            eprintln!("stub: unparsable line ignored");
            continue;
        };
        let method = msg["method"].as_str().unwrap_or_default().to_owned();
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            eprintln!("stub: notification {method}");
            if method == "$/cancel"
                && let Some(path) = &cancel_log
            {
                let mut f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .expect("cancel log");
                writeln!(f, "{}", params["id"]).expect("cancel log write");
            }
            continue;
        };
        eprintln!("stub: request {id} {method}");
        let reply = match method.as_str() {
            "worker.hello" => ok(
                id,
                json!({"protocol_version":proto,"worker":"stub-worker","worker_version":"0.0.0",
                       "tia_version":"V21","tia_build":null,"pid":std::process::id(),"capabilities":{}}),
            ),
            "session.configure" => {
                export_dir = params["export_dir"].clone();
                ok(id, json!({}))
            }
            "worker.shutdown" => {
                send(&mut out, &ok(id, json!({})));
                if ignore_shutdown {
                    continue;
                }
                std::process::exit(0);
            }
            "test.echo" => ok(id, params),
            "test.config" => ok(id, json!({"export_dir": export_dir})),
            "test.fail" => err(
                id,
                -32000,
                "no such block",
                Some(
                    json!({"tia_code":"NOT_FOUND","hint":"check the path","retryable":false,
                            "details":{"incident_id":"inc-7"}}),
                ),
            ),
            "test.std_error" => err(id, -32603, "internal failure", None),
            "test.invalid_params" => err(
                id,
                -32602,
                "bad params",
                Some(json!({"tia_code":"VALIDATION_FAILED","hint":null,"retryable":false,"details":null})),
            ),
            "test.hang" => continue,
            "test.crash" => std::process::exit(3),
            "test.progress" => {
                send(
                    &mut out,
                    &json!({"jsonrpc":"2.0","method":"$/progress",
                            "params":{"id":id,"message":"half","fraction":0.5}}),
                );
                ok(id, json!({"done": true}))
            }
            "test.garbage" => {
                writeln!(out, "this is not json").unwrap();
                writeln!(out).unwrap();
                writeln!(out, "[1,2,3]").unwrap();
                send(
                    &mut out,
                    &json!({"jsonrpc":"2.0","method":"$/unknown","params":{}}),
                );
                send(&mut out, &ok(999_999, json!({})));
                ok(id, json!({"after_garbage": true}))
            }
            "test.sleep" => {
                let ms = params["ms"].as_u64().unwrap_or(100);
                std::thread::sleep(Duration::from_millis(ms));
                // Anything that arrived while we were busy means the supervisor pipelined.
                while let Ok(l) = rx.try_recv() {
                    backlog.push_back(l);
                }
                seq += 1;
                ok(
                    id,
                    json!({"id":id,"seq":seq,"tag":params["tag"],"overlap":!backlog.is_empty()}),
                )
            }
            other => err(
                id,
                -32601,
                &format!("unknown method `{other}`"),
                Some(json!({"tia_code":"INTERNAL","hint":null,"retryable":false,"details":null})),
            ),
        };
        send(&mut out, &reply);
    }
}
