//! ADR-0029 (T2, fake worker): the person changes the mode and the online targets of a RUNNING server
//! (config.toml or a per-server request `<status dir>\<pid>.mode`), without restarting it; lowering
//! revokes tokens; the agent is told once (POLICY_CHANGED) and cannot write those files through MCP.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tia_mcp::status::ServerStatus;
use tia_mcp::user_config::{self, ModeRequest};
use tia_policy::Mode;

const SIM: &str = "tia-mcp-sim";

fn pid(s: &mut common::Server) -> u32 {
    let env = s.ok("tia_server", json!({"action":"info"}));
    u32::try_from(env["data"]["pid"].as_u64().expect("pid in info")).unwrap()
}

fn status(data: &Path, pid: u32) -> Option<ServerStatus> {
    let dir = tia_mcp::status::status_dir(data);
    tia_mcp::status::read_all(&dir, tia_mcp::status::now_ms())
        .into_iter()
        .find(|e| e.pid == pid)
        .and_then(|e| e.status.ok())
}

/// Wait until the status file of `pid` satisfies `f` (the publisher polls every second).
fn wait_for(data: &Path, pid: u32, what: &str, f: impl Fn(&ServerStatus) -> bool) -> ServerStatus {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(s) = status(data, pid)
            && f(&s)
        {
            return s;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for: {what}; last: {:?}",
            status(data, pid)
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn write_config(data: &Path, text: &str) {
    // Write through a temp file + rename like an editor would (and so the size/mtime change).
    let p = user_config::config_path(data);
    let tmp = data.join("config.toml.new");
    std::fs::write(&tmp, text).unwrap();
    std::fs::rename(&tmp, &p).unwrap();
}

fn create_tag(name: &str) -> Value {
    json!({"action":"create_tag","table":common::TABLE,"name":name,"datatype":"Bool"})
}

fn download_args() -> Value {
    json!({"action":"download","plc":"PLC_1","target":{"kind":"plcsim","instance":SIM},"stop_cpu":false})
}

fn warnings(env: &Value) -> Vec<String> {
    env["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["code"] == "POLICY_CHANGED")
        .map(|w| w["message"].as_str().unwrap_or("").to_owned())
        .collect()
}

#[test]
fn config_toml_changes_the_mode_of_a_running_server() {
    let mut s = common::start_with_config(&[], "mode = \"edit\"\n");
    let pid = pid(&mut s);
    let st = wait_for(&s.data, pid, "status", |_| true);
    assert_eq!((st.mode.as_str(), st.mode_source.as_str()), ("edit", "config"));
    s.open_sample();
    s.ok("tia_tags", create_tag("A"));
    // The person lowers the mode in config.toml: no restart, the TIA session stays.
    write_config(&s.data, "mode = \"readonly\"\n");
    wait_for(&s.data, pid, "readonly", |st| st.mode == "readonly");
    let env = s.err("tia_tags", create_tag("B"), "PERMISSION_MODE");
    let hint = env["error"]["hint"].as_str().unwrap();
    assert!(
        hint.contains(&format!("config set mode edit --pid {pid}"))
            && hint.contains("--data-dir")
            && hint.contains("tia-mcp-control"),
        "{hint}"
    );
    assert!(
        warnings(&env)
            .iter()
            .any(|w| w.contains("edit -> readonly") && w.contains("config.toml")),
        "the agent is told once: {env}"
    );
    // Told once only.
    let env = s.ok("tia_session", json!({"action":"status"}));
    assert!(warnings(&env).is_empty(), "{env}");
    assert_eq!(
        env["data"]["project"]["name"], "Sample",
        "the session survived: {env}"
    );
    // Raising again (person) works without restart.
    write_config(&s.data, "mode = \"edit\"\n# raised again\n");
    wait_for(&s.data, pid, "edit", |st| st.mode == "edit");
    s.ok("tia_tags", create_tag("B"));
    // A broken file keeps the last good mode and is reported.
    write_config(&s.data, "mode = \"superuser\"\n");
    let st = wait_for(&s.data, pid, "config_error", |st| st.config_error.is_some());
    assert_eq!(st.mode, "edit");
    // Audit: one policy line per change.
    let changes = s
        .audit_lines()
        .iter()
        .filter(|l| l.contains("\"tool\":\"policy\""))
        .count();
    assert_eq!(changes, 2, "{:?}", s.audit_lines());
}

#[test]
fn per_server_request_wins_over_the_command_line_and_lowering_revokes_tokens() {
    let mut s = common::start_with_config(&["--mode", "online"], "mode = \"readonly\"\n");
    let pid = pid(&mut s);
    let st = wait_for(&s.data, pid, "status", |_| true);
    assert_eq!(
        (st.mode.as_str(), st.mode_source.as_str()),
        ("online", "command_line")
    );
    assert!(st.allowed_targets.is_empty());
    // No target allowed yet: the hint tells the person how to allow one, live.
    let env = s.err(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_online","arguments":download_args()}),
        "PERMISSION_MODE",
    );
    let hint = env["error"]["hint"].as_str().unwrap();
    assert!(
        hint.contains("add-target") && hint.contains(&format!("--pid {pid}")),
        "{hint}"
    );
    let dir = tia_mcp::status::status_dir(&s.data);
    user_config::write_request(
        &dir,
        pid,
        &ModeRequest {
            allowed_targets: Some(vec![format!("plcsim:{SIM}")]),
            by: "test".into(),
            ..ModeRequest::default()
        },
    )
    .unwrap();
    let st = wait_for(&s.data, pid, "targets", |st| !st.allowed_targets.is_empty());
    assert_eq!(st.targets_source, "person");
    s.open_sample();
    let env = s.ok(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_online","arguments":download_args()}),
    );
    let token = env["data"]["token"].as_str().unwrap().to_owned();
    // The person lowers this server to edit, then raises it again: the old token is gone.
    user_config::write_request(
        &dir,
        pid,
        &ModeRequest {
            mode: Some(Mode::Edit),
            by: "test".into(),
            ..ModeRequest::default()
        },
    )
    .unwrap();
    wait_for(&s.data, pid, "edit", |st| {
        st.mode == "edit" && st.mode_source == "person"
    });
    let mut a = download_args();
    a["token"] = json!(token);
    let env = s.err("tia_online", a.clone(), "PERMISSION_MODE");
    assert!(
        warnings(&env).iter().any(|w| w.contains("no longer valid")),
        "{env}"
    );
    user_config::write_request(
        &dir,
        pid,
        &ModeRequest {
            mode: Some(Mode::Online),
            by: "test".into(),
            ..ModeRequest::default()
        },
    )
    .unwrap();
    wait_for(&s.data, pid, "online", |st| st.mode == "online");
    s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    // config.toml does not touch a server whose mode a person set; follow_config goes back to the
    // command line (online).
    write_config(&s.data, "mode = \"edit\"\n");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(status(&s.data, pid).unwrap().mode, "online");
    user_config::write_request(
        &dir,
        pid,
        &ModeRequest {
            follow_config: true,
            by: "test".into(),
            ..ModeRequest::default()
        },
    )
    .unwrap();
    let st = wait_for(&s.data, pid, "follow", |st| st.mode_source == "command_line");
    assert_eq!(st.mode, "online");
    assert!(
        st.allowed_targets.is_empty(),
        "targets back to the (empty) default"
    );
}

/// The agent cannot raise its own mode: no MCP action may name config.toml or the status folder.
#[test]
fn mcp_cannot_write_the_persons_files() {
    let mut s = common::start_with_config(&[], "mode = \"edit\"\n");
    let pid = pid(&mut s);
    wait_for(&s.data, pid, "status", |_| true);
    s.ok("tia_session", json!({"action":"launch","ui":false}));
    let data = s.data.display().to_string();
    let status_dir = tia_mcp::status::status_dir(&s.data).display().to_string();
    for (tool, args) in [
        (
            "tia_session",
            json!({"action":"create_project","dir":status_dir,"name":format!("{pid}.mode")}),
        ),
        (
            "tia_session",
            json!({"action":"open_project","path":format!("{data}/config.toml")}),
        ),
        (
            "tia_session",
            json!({"action":"create_project","dir":format!("{data}/control"),"name":"x"}),
        ),
        (
            "tia_session",
            json!({"action":"create_project","dir":data,"name":"config.toml"}),
        ),
    ] {
        let env = s.err(tool, args.clone(), "VALIDATION_FAILED");
        assert!(
            env["error"]["message"]
                .as_str()
                .unwrap()
                .contains("only the person changes"),
            "{args}: {env}"
        );
    }
    assert_eq!(status(&s.data, pid).unwrap().mode, "edit");
    assert!(!user_config::request_file(&tia_mcp::status::status_dir(&s.data), pid).exists());
}

/// The command every hint prescribes, as a real process: `tia-mcp --data-dir X config set mode ... --pid N`
/// switches the running server and waits for its confirmation.
#[test]
fn the_cli_switches_a_running_server() {
    let mut s = common::start_with_config(&[], "mode = \"readonly\"\n");
    let pid = pid(&mut s);
    wait_for(&s.data, pid, "status", |_| true);
    let env = s.err("tia_tags", create_tag("A"), "PERMISSION_MODE");
    let hint = env["error"]["hint"].as_str().unwrap().to_owned();
    assert!(
        hint.contains(&format!("--data-dir \"{}\"", s.data.display())),
        "{hint}"
    );
    let data = s.data.clone();
    let run = |args: &[&str]| {
        let out = tia_mcp::spawn::command(common::tia_mcp_exe())
            .arg("--data-dir")
            .arg(&data)
            .arg("config")
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        (out.status.success(), text)
    };
    let p = pid.to_string();
    let (ok, text) = run(&["set", "mode", "edit", "--pid", &p]);
    assert!(ok, "{text}");
    assert_eq!(status(&s.data, pid).unwrap().mode, "edit");
    s.open_sample();
    s.ok("tia_tags", create_tag("A"));
    let (ok, text) = run(&["add-target", &format!("plcsim:{SIM}"), "--pid", &p]);
    assert!(ok, "{text}");
    assert_eq!(
        status(&s.data, pid).unwrap().allowed_targets,
        [format!("plcsim:{SIM}")]
    );
    // Without --pid: config.toml (diff printed); this server's mode is the person's now, so it stays.
    let (ok, text) = run(&["set", "mode", "online"]);
    assert!(ok && text.contains("+ mode = \"online\""), "{text}");
    let (ok, text) = run(&["show"]);
    assert!(ok && text.contains(&p), "{text}");
    let (ok, text) = run(&["follow", "--pid", &p]);
    assert!(ok, "{text}");
    wait_for(&s.data, pid, "online from config.toml", |st| {
        st.mode == "online" && st.mode_source == "config"
    });
}
