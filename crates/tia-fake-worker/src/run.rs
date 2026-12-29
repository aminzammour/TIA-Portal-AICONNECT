//! Line-delimited JSON-RPC loop over any reader / writer (stdin / stdout in the binary).

use std::collections::{BTreeSet, VecDeque};
use std::io::{self, BufRead, Write};

use serde_json::Value;
use tia_protocol::jsonrpc::{CancelParams, NOTIFY_CANCEL};
use tia_protocol::{
    LineError, PROBE_UI, Request, Response, RpcError, WorkerInbound, classify_supervisor_line, encode_line,
};

use crate::worker::{Action, Worker};

/// One decoded inbound line.
enum Inbound {
    Request(Request),
    /// `$/probe_ui` (answered at once, also while a request hangs).
    Probe(u64),
    Cancel(u64),
    /// Any other notification (ignored).
    Other,
    /// A line that could not be decoded; answer with this error.
    Bad(Response),
    Blank,
    Eof,
}

fn read_inbound<R: BufRead>(input: &mut R) -> io::Result<Inbound> {
    let mut buf = Vec::new();
    if input.read_until(b'\n', &mut buf)? == 0 {
        return Ok(Inbound::Eof);
    }
    let line = String::from_utf8_lossy(&buf);
    if line.trim().is_empty() {
        return Ok(Inbound::Blank);
    }
    Ok(match classify_supervisor_line(&line) {
        Ok(WorkerInbound::Request(r)) if r.method == PROBE_UI => Inbound::Probe(r.id),
        Ok(WorkerInbound::Request(r)) => Inbound::Request(r),
        Ok(WorkerInbound::Notification(n)) if n.method == NOTIFY_CANCEL => {
            match n.params_as::<CancelParams>() {
                Ok(c) => Inbound::Cancel(c.id),
                Err(e) => {
                    eprintln!("[tia-fake-worker] ignoring malformed $/cancel: {e}");
                    Inbound::Other
                }
            }
        }
        Ok(WorkerInbound::Notification(n)) => {
            eprintln!("[tia-fake-worker] ignoring notification `{}`", n.method);
            Inbound::Other
        }
        Err(e) => Inbound::Bad(Response::error(recover_id(&line, &e), e.to_rpc_error())),
    })
}

/// Best-effort id of an invalid request (null when it cannot be determined).
fn recover_id(line: &str, e: &LineError) -> Option<u64> {
    if matches!(e, LineError::Invalid(_)) {
        serde_json::from_str::<Value>(line.trim_end())
            .ok()?
            .get("id")?
            .as_u64()
    } else {
        None
    }
}

fn write_response<W: Write>(out: &mut W, resp: &Response) -> io::Result<()> {
    let line = match encode_line(resp) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[tia-fake-worker] cannot encode response: {e}");
            let fallback = Response::error(resp.id, RpcError::standard(e.rpc_code(), e.to_string()));
            encode_line(&fallback).map_err(io::Error::other)?
        }
    };
    out.write_all(line.as_bytes())?;
    out.flush()
}

/// The answer to `$/probe_ui` (AC-021).
fn probe_response(worker: &Worker, id: u64, hanging: Option<&str>) -> Response {
    match serde_json::to_value(worker.probe_ui(hanging)) {
        Ok(v) => Response::ok(id, v),
        Err(e) => Response::error(
            Some(id),
            RpcError::standard(tia_protocol::jsonrpc::INTERNAL_ERROR, e.to_string()),
        ),
    }
}

/// Serve requests until EOF or `worker.shutdown`. Requests are handled one at a time, in order.
pub fn run<R: BufRead, W: Write>(worker: &mut Worker, mut input: R, out: &mut W) -> io::Result<()> {
    let mut queue: VecDeque<Request> = VecDeque::new();
    let mut cancelled: BTreeSet<u64> = BTreeSet::new();
    loop {
        let req = match queue.pop_front() {
            Some(r) => r,
            None => match read_inbound(&mut input)? {
                Inbound::Eof => return Ok(()),
                Inbound::Request(r) => r,
                Inbound::Bad(resp) => {
                    write_response(out, &resp)?;
                    continue;
                }
                Inbound::Probe(id) => {
                    write_response(out, &probe_response(worker, id, None))?;
                    continue;
                }
                // Nothing is running: a cancel is a no-op.
                Inbound::Cancel(_) | Inbound::Other | Inbound::Blank => continue,
            },
        };
        if cancelled.remove(&req.id) {
            eprintln!("[tia-fake-worker] dropping cancelled queued request {}", req.id);
            continue;
        }
        match worker.handle(&req) {
            Action::Reply(resp) => write_response(out, &resp)?,
            Action::Exit(resp) => {
                write_response(out, &resp)?;
                return Ok(());
            }
            Action::Hang => loop {
                // Keep reading so that `$/cancel` can end the hang; queue everything else.
                match read_inbound(&mut input)? {
                    Inbound::Eof => return Ok(()),
                    Inbound::Cancel(id) if id == req.id => {
                        eprintln!("[tia-fake-worker] request {id} cancelled while hanging");
                        break;
                    }
                    Inbound::Cancel(id) => {
                        cancelled.insert(id);
                    }
                    Inbound::Request(r) => queue.push_back(r),
                    Inbound::Probe(id) => {
                        write_response(out, &probe_response(worker, id, Some(&req.method)))?
                    }
                    Inbound::Bad(resp) => write_response(out, &resp)?,
                    Inbound::Other | Inbound::Blank => {}
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::FaultConfig;
    use serde_json::json;
    use std::io::Cursor;
    use tia_protocol::{Outcome, decode_line};

    fn drive(cfg: FaultConfig, input: &str) -> Vec<Response> {
        let mut w = Worker::new(cfg);
        let mut out = Vec::new();
        run(&mut w, Cursor::new(input.as_bytes().to_vec()), &mut out).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| decode_line::<Response>(l).unwrap())
            .collect()
    }

    const HELLO: &str =
        r#"{"jsonrpc":"2.0","id":1,"method":"worker.hello","params":{"protocol_version":1,"client":"t/0"}}"#;

    #[test]
    fn parse_errors_and_invalid_requests() {
        let input = format!(
            "not json\n{HELLO}\n{}\n\n{}\n",
            r#"{"jsonrpc":"2.0","id":7,"method":"x","bogus":1}"#,
            r#"{"jsonrpc":"2.0","method":"$/cancel","params":{"id":3}}"#
        );
        let r = drive(FaultConfig::default(), &input);
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].id, None);
        assert!(matches!(&r[0].outcome, Outcome::Error(e) if e.code == -32700));
        assert!(r[1].is_ok());
        assert_eq!(r[2].id, Some(7));
        assert!(matches!(&r[2].outcome, Outcome::Error(e) if e.code == -32600));
    }

    #[test]
    fn hang_until_cancel_then_queued_requests_run() {
        let cfg = FaultConfig {
            hang_on: Some("session.status".into()),
            ..FaultConfig::default()
        };
        let lines = [
            HELLO.to_owned(),
            json!({"jsonrpc":"2.0","id":2,"method":"session.status","params":{}}).to_string(),
            json!({"jsonrpc":"2.0","id":3,"method":"session.list_running","params":{}}).to_string(),
            json!({"jsonrpc":"2.0","id":4,"method":"session.list_running","params":{}}).to_string(),
            json!({"jsonrpc":"2.0","method":"$/cancel","params":{"id":4}}).to_string(),
            json!({"jsonrpc":"2.0","method":"$/cancel","params":{"id":2}}).to_string(),
        ];
        let r = drive(cfg, &(lines.join("\n") + "\n"));
        let ids: Vec<_> = r.iter().map(|x| x.id).collect();
        assert_eq!(ids, [Some(1), Some(3)]);
    }

    #[test]
    fn hang_until_eof() {
        let cfg = FaultConfig {
            hang_on: Some("session.status".into()),
            ..FaultConfig::default()
        };
        let input = format!(
            "{HELLO}\n{}\n{}\n",
            json!({"jsonrpc":"2.0","id":2,"method":"session.status","params":{}}),
            json!({"jsonrpc":"2.0","id":3,"method":"session.status","params":{}})
        );
        let r = drive(cfg, &input);
        assert_eq!(r.len(), 1);
    }

    /// AC-021: `$/probe_ui` is answered at once, also while a request hangs, and shows the
    /// simulated blocking window only for the faults that simulate one.
    #[test]
    fn probe_ui_is_answered_out_of_band() {
        let probe = |id: u64| json!({"jsonrpc":"2.0","id":id,"method":"$/probe_ui","params":{}}).to_string();
        let launch =
            json!({"jsonrpc":"2.0","id":3,"method":"session.launch","params":{"ui":true}}).to_string();
        let windows = |r: &Response| match &r.outcome {
            Outcome::Result(v) => v["windows"].as_array().unwrap().clone(),
            other => panic!("{other:?}"),
        };
        // Approval pending: launch hangs, the probe sees a dialog-class window, session unknown.
        let cfg = FaultConfig {
            approval_pending: true,
            ..FaultConfig::default()
        };
        let input = [HELLO.to_owned(), probe(2), launch.clone(), probe(4)].join("\n") + "\n";
        let r = drive(cfg, &input);
        let ids: Vec<_> = r.iter().map(|x| x.id).collect();
        assert_eq!(ids, [Some(1), Some(2), Some(4)]);
        assert!(windows(&r[1]).is_empty());
        let w = windows(&r[2]);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0]["class_name"], "#32770");
        // Modal dialog on a method: owned window with a disabled owner over the main window.
        let cfg = FaultConfig {
            modal_dialog_on: Some("project.tree".into()),
            ..FaultConfig::default()
        };
        let tree = json!({"jsonrpc":"2.0","id":5,"method":"project.tree","params":{}}).to_string();
        let input = [HELLO.to_owned(), launch, tree, probe(6)].join("\n") + "\n";
        let r = drive(cfg, &input);
        assert_eq!(r.len(), 3, "{r:?}");
        let w = windows(&r[2]);
        assert_eq!(w.len(), 2, "{w:?}");
        assert_eq!(w[0]["main_window"], true);
        assert_eq!(w[1]["owner_disabled"], true);
        match &r[2].outcome {
            Outcome::Result(v) => assert_eq!(v["session_pid"], json!(crate::worker::FIRST_LAUNCHED_PID)),
            other => panic!("{other:?}"),
        }
        // A plain hang shows nothing.
        let cfg = FaultConfig {
            hang_on: Some("session.status".into()),
            ..FaultConfig::default()
        };
        let status = json!({"jsonrpc":"2.0","id":2,"method":"session.status","params":{}}).to_string();
        let r = drive(cfg, &([HELLO.to_owned(), status, probe(3)].join("\n") + "\n"));
        assert!(windows(&r[1]).is_empty());
    }

    #[test]
    fn shutdown_stops_processing() {
        let input = format!(
            "{HELLO}\n{}\n{}\n",
            json!({"jsonrpc":"2.0","id":2,"method":"worker.shutdown","params":{}}),
            json!({"jsonrpc":"2.0","id":3,"method":"session.status","params":{}})
        );
        let r = drive(FaultConfig::default(), &input);
        assert_eq!(r.len(), 2);
        assert_eq!(r[1].id, Some(2));
        assert!(r[1].is_ok());
    }
}
