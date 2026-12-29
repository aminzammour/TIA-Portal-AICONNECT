//! T2 (ADR-0024): the app's own model reads what a real `tia-mcp --fake` publishes: server card,
//! tray summary and the notification for the Openness approval prompt. No GUI involved.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;
use tia_mcp::client::McpClient;
use tia_mcp_control::i18n::Lang;
use tia_mcp_control::notify::Notifier;
use tia_mcp_control::paths::Paths;
use tia_mcp_control::servers::{self, Health, Overall, ServerView};

fn workspace_root() -> PathBuf {
    // Without `..` components: the windows-gnu dlltool fails on long paths of a nested build.
    let m = Path::new(env!("CARGO_MANIFEST_DIR"));
    m.parent().and_then(Path::parent).unwrap_or(m).to_path_buf()
}

/// `name` built by cargo: next to the test's `deps` folder (a workspace test run builds it), else
/// built into a separate target dir.
fn binary(package: &str, name: &str) -> PathBuf {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().and_then(Path::parent).map(Path::to_path_buf))
        && dir.join(&file).is_file()
    {
        return dir.join(&file);
    }
    let target = workspace_root().join("target").join("e2e-control");
    let cargo = option_env!("CARGO").unwrap_or("cargo");
    let ok = tia_mcp::spawn::command(cargo)
        .args(["build", "-p", package, "--target-dir"])
        .arg(&target)
        .current_dir(workspace_root())
        .status()
        .expect("cargo build")
        .success();
    assert!(ok, "building {package} failed");
    target.join("debug").join(file)
}

fn start(data: &Path, roots: &Path, extra: &[&str]) -> McpClient {
    let mut args: Vec<String> = vec![
        "--fake".into(),
        "--data-dir".into(),
        data.display().to_string(),
        "--allowed-root".into(),
        roots.display().to_string(),
        "--mode".into(),
        "edit".into(),
    ];
    args.extend(extra.iter().map(|s| (*s).to_owned()));
    let env = vec![(
        "TIA_MCP_FAKE_WORKER".to_owned(),
        binary("tia-fake-worker", "tia-fake-worker").display().to_string(),
    )];
    McpClient::start(&binary("tia-mcp", "tia-mcp"), &args, &env).expect("start tia-mcp")
}

fn wait_views(paths: &Paths, what: &str, pred: impl Fn(&[ServerView]) -> bool) -> Vec<ServerView> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let procs = servers::ProcessTable::snapshot();
        let v = servers::scan(&paths.status_dir(), tia_mcp::status::now_ms(), procs.as_ref());
        if pred(&v) {
            return v;
        }
        assert!(Instant::now() < deadline, "never saw {what}: {v:#?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn the_app_shows_the_running_servers_and_notifies_the_approval_prompt() {
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("data");
    let roots = t.path().join("projects");
    std::fs::create_dir_all(&roots).unwrap();
    std::fs::write(roots.join("Sample.ap21"), b"").unwrap();
    let paths = Paths::new(&data);

    let mut a = start(&data, &roots, &[]);
    let mut b = start(&data, &roots, &["--fake-arg", "--awaiting-approval"]);
    let views = wait_views(&paths, "two servers", |v| v.len() == 2);
    let mut notifier = Notifier::default();
    assert!(notifier.update(&views, Lang::En, false).is_empty());

    // Server A: launch + open project; the card says so.
    let env = a
        .call("tia_session", json!({"action":"launch","ui":true}))
        .unwrap();
    assert_eq!(env["ok"], true, "{env}");
    let p = roots.join("Sample.ap21").display().to_string();
    let env = a
        .call("tia_session", json!({"action":"open_project","path":p}))
        .unwrap();
    assert_eq!(env["ok"], true, "{env}");
    let views = wait_views(&paths, "the project of A", |v| {
        v.iter()
            .any(|s| s.pid == a.pid() && s.status.as_ref().is_ok_and(|st| st.project.is_some()))
    });
    let card = views.iter().find(|v| v.pid == a.pid()).unwrap();
    let text: Vec<String> = card
        .fields(Lang::En, tia_mcp::status::now_ms())
        .into_iter()
        .map(|f| format!("{}: {}", f.label, f.value))
        .collect();
    let text = text.join("\n");
    assert!(text.contains("Mode: edit (edit)"), "{text}");
    assert!(text.contains("TIA Portal: launched by the server, PID"), "{text}");
    assert!(text.contains("with user interface"), "{text}");
    assert!(text.contains("Sample.ap21"), "{text}");
    assert!(text.contains("Worker: ready"), "{text}");
    // The redesigned card: badges, project name, and Italian on request.
    let badges: Vec<String> = card.badges(Lang::En).into_iter().map(|b| b.text).collect();
    assert!(badges.iter().any(|b| b == "Edit"), "{badges:?}");
    assert!(badges.iter().any(|b| b == "Worker ready"), "{badges:?}");
    assert_eq!(card.project().map(|p| p.name), Some("Sample".to_owned()));
    assert_eq!(card.badges(Lang::It)[0].text, "Modifica");
    assert_eq!(card.project_root(), Some(roots.clone()));
    assert!(card.log_file().is_some_and(|l| l.is_file()));

    // Server B: TIA waits for the Openness approval -> attention, tray turns orange, one toast.
    let env = b.call("tia_session", json!({"action":"launch"})).unwrap();
    assert_eq!(env["error"]["code"], "AWAITING_USER_APPROVAL", "{env}");
    let views = wait_views(&paths, "the approval of B", |v| {
        v.iter()
            .any(|s| s.pid == b.pid() && s.health() == Health::Attention)
    });
    let o = Overall::of(&views);
    assert_eq!(o.servers, 2);
    assert_eq!(o.worst, Some(Health::Attention));
    let toasts = notifier.update(&views, Lang::En, false);
    assert_eq!(toasts.len(), 1, "{toasts:?}");
    assert_eq!(toasts[0].pid, b.pid());
    assert!(toasts[0].title.contains("Openness approval"));
    assert!(
        notifier.update(&views, Lang::En, false).is_empty(),
        "not repeated"
    );

    // Both stop: the app sees no server any more.
    a.shutdown();
    b.shutdown();
    wait_views(&paths, "no server", |v| v.is_empty());
    assert_eq!(Overall::of(&[]).worst, None);
}

/// ADR-0027: Stop from the app. The app asks a real server to stop; the server ends its worker,
/// leaves the TIA Portal it launched open because the project has unsaved changes, and the app's
/// notification says so. A server killed without cleanup shows up as an orphan, and its force-stop
/// targets are only tia-mcp and its worker.
#[test]
fn the_app_stops_a_server_and_shows_orphans() {
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("data");
    let roots = t.path().join("projects");
    std::fs::create_dir_all(&roots).unwrap();
    std::fs::write(roots.join("Sample.ap21"), b"").unwrap();
    let paths = Paths::new(&data);

    let mut a = start(&data, &roots, &["--edit-strategy", "direct"]);
    let env = a
        .call("tia_session", json!({"action":"launch","ui":true}))
        .unwrap();
    assert_eq!(env["ok"], true, "{env}");
    let p = roots.join("Sample.ap21").display().to_string();
    let env = a
        .call("tia_session", json!({"action":"open_project","path":p}))
        .unwrap();
    assert_eq!(env["ok"], true, "{env}");
    let env = a
        .call(
            "tia_tags",
            json!({"action":"create_tag","table":"PLC_1/PLC tags/Default tag table","name":"N1","datatype":"Bool"}),
        )
        .unwrap();
    assert_eq!(env["ok"], true, "{env}");
    let views = wait_views(&paths, "unsaved changes and the worker pid", |v| {
        v.iter().any(|s| {
            s.pid == a.pid()
                && s.status.as_ref().is_ok_and(|st| {
                    st.worker.pid.is_some() && st.project.as_ref().is_some_and(|p| p.unsaved_changes)
                })
        })
    });
    let card = views.iter().find(|v| v.pid == a.pid()).unwrap().clone();
    let worker = card.status.as_ref().unwrap().worker.pid.unwrap();
    let (_, body) = servers::stop_confirm_text(Lang::En, &card);
    assert!(body.contains("has unsaved changes"), "{body}");
    // Force stop would end exactly the server and its worker.
    let procs = servers::ProcessTable::snapshot().unwrap();
    let targets: Vec<u32> = servers::force_targets(&card, &procs)
        .iter()
        .map(|t| t.0)
        .collect();
    assert_eq!(targets, [a.pid(), worker]);

    servers::request_stop(&paths.status_dir(), a.pid()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while a.is_running() {
        assert!(
            Instant::now() < deadline,
            "the server did not stop:\n{}",
            a.stderr()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    wait_views(&paths, "no server", |v| v.is_empty());
    let report = tia_mcp::lifetime::read_report(&paths.status_dir(), a.pid()).expect("report");
    let (title, body) = servers::stopped_text(Lang::En, a.pid(), Some(&report));
    assert_eq!(title, "tia-mcp server stopped");
    assert!(body.contains("still OPEN"), "{body}");
    assert!(
        servers::ProcessTable::snapshot().unwrap().image(worker).is_none(),
        "worker gone"
    );

    // An orphan: a status file whose process is gone (here: a pid that does not run).
    let mut st = card.status.clone().unwrap();
    st.pid = 4_000_001;
    st.updated_ms = tia_mcp::status::now_ms();
    tia_mcp::status::write_status(&paths.status_dir(), &st).unwrap();
    let views = wait_views(&paths, "the orphan", |v| {
        v.iter().any(|s| s.pid == 4_000_001 && s.gone)
    });
    assert_eq!(views[0].badges(Lang::En)[0].text, "Ended (orphan)");
    servers::remove_entry(&views[0]);
    wait_views(&paths, "no server", |v| v.is_empty());
}
