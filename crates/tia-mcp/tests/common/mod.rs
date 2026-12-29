//! Shared support for the T2 end-to-end tests: start the real `tia-mcp` binary with `--fake` and
//! talk MCP over stdio.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{Value, json};
use tia_mcp::client::McpClient;

pub const PLC: &str = "PLC_1";
pub const TABLE: &str = "PLC_1/PLC tags/Default tag table";
pub const FB: &str = "PLC_1/Program blocks/Motors/FB_Motor";

pub fn tia_mcp_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tia-mcp"))
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The fake worker binary: `TIA_MCP_FAKE_WORKER`, else next to `tia-mcp`, else built into a
/// separate target dir (a nested build in the main target dir could wait on cargo's lock).
pub fn fake_worker() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        if let Some(p) = std::env::var_os("TIA_MCP_FAKE_WORKER") {
            return PathBuf::from(p);
        }
        let name = format!("tia-fake-worker{}", std::env::consts::EXE_SUFFIX);
        let sibling = tia_mcp_exe().parent().unwrap().join(&name);
        if sibling.is_file() {
            return sibling;
        }
        let target = workspace_root().join("target").join("e2e-fake");
        let cargo = option_env!("CARGO").unwrap_or("cargo");
        let status = tia_mcp::spawn::command(cargo)
            .args(["build", "-p", "tia-fake-worker", "--target-dir"])
            .arg(&target)
            .current_dir(workspace_root())
            .status()
            .expect("running cargo build -p tia-fake-worker");
        assert!(status.success(), "building tia-fake-worker failed");
        let built = target.join("debug").join(&name);
        assert!(built.is_file(), "fake worker not found at {}", built.display());
        built
    })
    .clone()
}

/// A running server with its scratch directories.
pub struct Server {
    pub client: McpClient,
    pub tmp: tempfile::TempDir,
    pub fixtures: PathBuf,
    pub data: PathBuf,
}

/// Start `tia-mcp --fake` with `--data-dir`, `--allowed-root <fixtures>` and `extra` args.
/// `Sample.ap21` (an empty file the fake loads as its sample project) is created in fixtures.
pub fn start(extra: &[&str]) -> Server {
    start_with_env(extra, &[])
}

/// [`start`] with `<data dir>\config.toml` written before the server starts (ADR-0029).
pub fn start_with_config(extra: &[&str], config: &str) -> Server {
    start_full(extra, &[], Some(config))
}

pub fn start_with_env(extra: &[&str], env: &[(&str, &str)]) -> Server {
    start_full(extra, env, None)
}

fn start_full(extra: &[&str], env: &[(&str, &str)], config: Option<&str>) -> Server {
    let tmp = tempfile::tempdir().unwrap();
    let fixtures = tmp.path().join("fixtures");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&fixtures).unwrap();
    if let Some(c) = config {
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("config.toml"), c).unwrap();
    }
    std::fs::write(fixtures.join("Sample.ap21"), b"").unwrap();
    std::fs::write(fixtures.join("Old.ap19"), b"").unwrap();
    let mut args: Vec<String> = vec![
        "--fake".into(),
        "--data-dir".into(),
        data.display().to_string(),
        "--allowed-root".into(),
        fixtures.display().to_string(),
    ];
    // The fake tests were written for the working copy (ADR-0010): they run edit strategy copy
    // unless they ask for another one (e2e_direct.rs runs direct, ADR-0020).
    if !extra.iter().any(|a| a.starts_with("--edit-strategy")) {
        args.push("--edit-strategy=copy".into());
    }
    args.extend(extra.iter().map(|s| (*s).to_owned()));
    let mut envs: Vec<(String, String)> = vec![
        ("TIA_MCP_FAKE_WORKER".into(), fake_worker().display().to_string()),
        ("TIA_MCP_LOG".into(), "debug".into()),
    ];
    envs.extend(env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    let client = McpClient::start(&tia_mcp_exe(), &args, &envs).expect("start tia-mcp");
    Server {
        client,
        tmp,
        fixtures,
        data,
    }
}

impl Server {
    pub fn call(&mut self, tool: &str, args: Value) -> Value {
        match self.client.call(tool, args.clone()) {
            Ok(v) => v,
            Err(e) => panic!(
                "{tool} {}: {}\nserver log:\n{}",
                short(&args),
                short_str(&format!("{e:#}")),
                self.client.stderr()
            ),
        }
    }

    /// Call and assert ok.
    pub fn ok(&mut self, tool: &str, args: Value) -> Value {
        let env = self.call(tool, args.clone());
        assert_eq!(env["ok"], true, "{tool} {} failed: {env}", short(&args));
        env
    }

    /// Call and assert the error code.
    pub fn err(&mut self, tool: &str, args: Value, code: &str) -> Value {
        let env = self.call(tool, args.clone());
        assert_eq!(
            env["ok"],
            false,
            "{tool} {} should fail with {code}: {}",
            short(&args),
            short(&env)
        );
        assert_eq!(
            env["error"]["code"],
            code,
            "{tool} {}: {}",
            short(&args),
            short(&env)
        );
        env
    }

    pub fn sample_path(&self) -> String {
        self.fixtures.join("Sample.ap21").display().to_string()
    }

    /// launch + open the sample project.
    pub fn open_sample(&mut self) {
        self.ok("tia_session", json!({"action":"launch","ui":false}));
        let p = self.sample_path();
        let env = self.ok("tia_session", json!({"action":"open_project","path":p}));
        assert_eq!(env["data"]["project"]["name"], "Sample", "{env}");
    }

    pub fn audit_lines(&self) -> Vec<String> {
        std::fs::read_to_string(self.data.join("audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

/// Every envelope has the uniform shape.
pub fn assert_envelope(env: &Value) {
    let ok = env["ok"].as_bool().expect("ok is bool");
    for k in ["warnings", "diagnostics", "next_hints"] {
        assert!(env[k].is_array(), "{k} missing: {env}");
    }
    assert!(
        env["meta"]["session_id"]
            .as_str()
            .is_some_and(|s| s.starts_with("s-")),
        "{env}"
    );
    assert!(env["meta"]["elapsed_ms"].is_u64());
    assert!(env["meta"]["truncated"].is_boolean());
    if ok {
        assert!(env.get("data").is_some() && env.get("error").is_none(), "{env}");
    } else {
        let e = &env["error"];
        assert!(env.get("data").is_none(), "{env}");
        assert!(
            e["code"].is_string() && e["message"].is_string() && e["retryable"].is_boolean(),
            "{env}"
        );
        let text = e.to_string();
        assert!(
            !text.contains("   at ") && !text.contains("stack backtrace"),
            "stack trace leaked: {env}"
        );
    }
}

/// Bounded rendering of a JSON value for assertion messages (requests can be huge).
pub fn short(v: &Value) -> String {
    short_str(&v.to_string())
}

pub fn short_str(s: &str) -> String {
    const MAX: usize = 4000;
    if s.len() <= MAX {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(MAX).collect();
        t.push_str(&format!("... ({} bytes)", s.len()));
        t
    }
}
