//! AC-094 "no outbound network" at runtime (T2, SPEC §9.9): run the smoke scenario
//! (tests/scenarios/smoke.yaml) through `tia-mcp --fake` while polling the OS connection table;
//! no socket may be owned by the tia-mcp process or by its worker.
//!
//! Windows: `netstat -ano` (TCP, UDP, v4 and v6 with owning PID). Linux: not implemented yet;
//! the test reports SKIPPED explicitly (the T0 source/dependency check `no-network-src` still
//! applies on every platform).

mod common;

#[cfg(windows)]
mod windows_impl {
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use serde_json::json;

    /// One row of `netstat -ano`.
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    pub struct Socket {
        pub pid: u32,
        pub line: String,
    }

    /// Parse `netstat -ano`: rows start with TCP or UDP; the owning PID is the last column.
    pub fn parse_netstat(text: &str) -> Vec<Socket> {
        text.lines()
            .filter_map(|l| {
                let cols: Vec<&str> = l.split_whitespace().collect();
                let proto = cols.first()?.to_ascii_uppercase();
                if proto != "TCP" && proto != "UDP" {
                    return None;
                }
                let pid = cols.last()?.parse::<u32>().ok()?;
                Some(Socket {
                    pid,
                    line: cols.join(" "),
                })
            })
            .collect()
    }

    pub fn snapshot() -> Vec<Socket> {
        let out = tia_mcp::spawn::command("netstat")
            .arg("-ano")
            .output()
            .expect("running netstat -ano");
        assert!(out.status.success(), "netstat -ano failed");
        parse_netstat(&String::from_utf8_lossy(&out.stdout))
    }

    #[test]
    fn parse_netstat_rows() {
        let text = "\nActive Connections\n\n  Proto  Local Address          Foreign Address        State           PID\n  \
                    TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1234\n  \
                    TCP    [::1]:49700            [::1]:49701            ESTABLISHED     42\n  \
                    UDP    0.0.0.0:5353           *:*                                    999\n  \
                    UDP    [fe80::1%7]:1900       *:*                                    7\n";
        let s = parse_netstat(text);
        let pids: Vec<u32> = s.iter().map(|x| x.pid).collect();
        assert_eq!(pids, [1234, 42, 999, 7]);
        assert!(s[0].line.starts_with("TCP 0.0.0.0:135"));
    }

    #[test]
    fn smoke_scenario_opens_no_socket() {
        let scenario_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/scenarios/smoke.yaml");
        let text = std::fs::read_to_string(&scenario_path).expect("tests/scenarios/smoke.yaml");
        let scenario = tia_mcp::scenario::parse_scenario(&text).unwrap();

        // PIDs to watch: the server and every worker it reports.
        let watched: Arc<Mutex<BTreeSet<u32>>> = Arc::default();
        let seen: Arc<Mutex<BTreeSet<Socket>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let polls = Arc::new(Mutex::new((0usize, 0usize))); // (snapshots, rows with a PID != 0)
        let poller = {
            let (seen, stop, polls) = (seen.clone(), stop.clone(), polls.clone());
            thread::spawn(move || {
                loop {
                    let snap = snapshot();
                    {
                        let mut p = polls.lock().unwrap();
                        p.0 += 1;
                        p.1 += snap.iter().filter(|s| s.pid != 0).count();
                    }
                    seen.lock().unwrap().extend(snap);
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            })
        };

        let tmp = tempfile::tempdir().unwrap();
        let env = vec![(
            "TIA_MCP_FAKE_WORKER".to_owned(),
            super::common::fake_worker().display().to_string(),
        )];
        let w = watched.clone();
        let mut observer = move |c: &mut tia_mcp::client::McpClient| {
            w.lock().unwrap().insert(c.pid());
            if let Ok(info) = c.call("tia_server", json!({"action":"info"}))
                && let Some(pid) = info["data"]["worker"]["pid"].as_u64()
            {
                w.lock().unwrap().insert(pid as u32);
            }
        };
        let result = tia_mcp::scenario::run_observed(
            &scenario,
            &super::common::tia_mcp_exe(),
            tmp.path(),
            &tia_mcp::scenario::E2eOptions::default(),
            &env,
            &mut observer,
        );
        // One more snapshot after the run, then stop.
        thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::SeqCst);
        poller.join().unwrap();
        result.expect("smoke scenario");

        let watched = watched.lock().unwrap().clone();
        let (snapshots, rows) = *polls.lock().unwrap();
        assert!(
            watched.len() >= 2,
            "expected the server and worker PIDs, got {watched:?}"
        );
        // The poller must have really seen the connection table (no vacuous pass).
        assert!(snapshots >= 2, "only {snapshots} netstat snapshot(s)");
        assert!(rows > 0, "netstat showed no socket with an owning PID at all");
        let offending: Vec<Socket> = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| watched.contains(&s.pid))
            .cloned()
            .collect();
        assert!(
            offending.is_empty(),
            "tia-mcp / worker (PIDs {watched:?}) owned sockets: {offending:#?}"
        );
        eprintln!("no-network: {snapshots} netstat snapshots, PIDs {watched:?}, no socket owned by them");
    }
}

#[cfg(not(windows))]
#[test]
fn smoke_scenario_opens_no_socket() {
    // Linux: owning-PID lookup (/proc/<pid>/fd -> socket inodes -> /proc/net/{tcp,udp}*) is not
    // implemented yet. Reported explicitly; this is not a pass for AC-094 on Linux.
    eprintln!("SKIPPED: e2e_no_network runtime socket check is implemented for Windows only");
}
