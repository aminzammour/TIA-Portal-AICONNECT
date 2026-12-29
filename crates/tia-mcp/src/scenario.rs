//! Scenario runner behind `tia-mcp e2e <file>` / `scripts/mcp-e2e.ps1`.
//!
//! Scenario files are `.yaml` restricted to the JSON-compatible subset of YAML (flow syntax, i.e.
//! plain JSON) plus full-line `#` comments; this keeps the runner free of a YAML dependency.
//!
//! ```text
//! # comment
//! { "name": "smoke",
//!   "mode": "readonly",                 # optional: readonly | edit | online
//!   "edit_strategy": "copy",            # optional: direct (server default) | copy (ADR-0020)
//!   "fake_args": ["--version=V19"],     # optional flags for the fake worker
//!   "allowed_targets": ["plcsim:sim"],  # optional online allowlist entries (--allowed-target)
//!   "fixtures": ["Sample.ap21"],        # empty files created in ${fixtures} (an allowed root);
//!                                       # sub-folders with `/`, e.g. "Sample/Sample.ap21"
//!   "steps": [
//!     { "name": "open", "tool": "tia_session",
//!       "args": { "action": "open_project", "path": "${fixtures}/Sample.ap21" },
//!       "expect": { "ok": true, "data": { "project": { "name": "Sample" } } },
//!       "save": { "id": "/data/export_id" } },
//!     { "name": "read it", "resource": "tia://exports/${id}", "expect_contains": "<" } ] }
//! ```
//! `expect.data` is a subset match (objects: listed keys; arrays: every expected element matches
//! some actual element). `expect.error_code` checks `error.code`; `expect.truncated` checks
//! `meta.truncated`. `expect.warnings` lists warning codes that must be present. `save` stores JSON-pointer values of the envelope as `${name}` variables; a
//! string that is exactly `"${name}"` takes the saved JSON value with its type (e.g. a saved pid
//! stays a number), elsewhere the value is inserted as text. Comparing two saved values, e.g. the
//! sha256 of two exports, is an `expect.data` with `"${first}"` against the second response.
//! Resource steps may check `expect_contains` and `expect_starts_with` (a leading BOM is ignored).
//! A resource step with `"golden": "tests/golden/project/x.xml"` compares the normalized text (no BOM, LF, no
//! `DocumentInfo`, no trailing blanks) with that committed file; `TIA_MCP_GOLDEN_UPDATE=1` writes it instead.
//! A step `{ "name": "..", "concurrent": [<sub-step>, <sub-step>, ...], "delay_ms": 300, "finish_first": 1 }`
//! sends its sub-steps (tool, args, expect, save) without waiting for answers, `delay_ms` apart, then
//! checks each response; `finish_first` requires that sub-step to answer before all others (AC-053).
//! `"args_files": { "document": "tests/golden/lad/45_fixture_tags.xml" }` puts a file's text into an argument
//! (looked up from the current directory upwards; at most 4 MiB).
//!
//! Real worker (T3): `tia-mcp e2e <file> --worker <Worker.Vxx.exe> --project <file.ap21>
//! --allowed-root <dir>` runs the same scenario against a real worker instead of `--fake`.
//! `${project}` is `--project`, else the scenario's `"project"` (default `${fixtures}/Sample.ap21`).
//! Steps with `"fake_only": true` run only with the fake, `"real_only": true` only with `--worker`,
//! `"ui_only": true` only with `--worker` and `--ui` (e.g. a `pause_s` for the UI watcher of t3-ui.ps1);
//! skipped steps are reported as `skip` and are not counted as passed.
//!
//! Sessions: a step with `"session": "<name>"` runs in a further `tia-mcp` server (own worker and
//! data dir, same options), started on first use; without it a step runs in `main`. A step
//! `{ "session": "<name>", "shutdown": true }` stops that server (exit code 0 expected). This lets
//! one scenario launch TIA in one session and attach to it from another (t3-attach.yaml).
//! `--ui` forces `ui:true` on every `tia_session(action=launch)` step (visible TIA, ADR-0008).
//! A step `{ "name": "..", "process_gone": "${tia_pid}", "within_s": 15, "image": "X.exe" }` sends nothing: it waits
//! until no process with that pid runs and fails if one still runs after `within_s` (default 15,
//! at most 120). After `tia_session(action=disconnect)` it proves that the TIA Portal the session
//! launched really exited (T3; mark it `real_only`, fake pids are not processes). With `image`, a
//! process of another image under that pid is a reused pid and counts as gone.
//! ADR-0027: a shutdown step may say `"how": "stop_request"` (writes `<data>/status/<pid>.stop` like the control
//! app and waits for the exit; default `"stdin_eof"`; `"kill_server"` ends the server process at once, without a stop
//! or a report: its worker only sees stdin EOF), check its `<pid>.stopped.json` with `"report": {..}` (subset
//! match) and `"save"` values from it. `{ "process_alive": "${tia_pid}", "for_s": 10, "image": "X.exe" }` requires
//! the process to run during `for_s`; `{ "kill_process": "${tia_pid}", "image": "X.exe" }` ends a TIA Portal that a
//! `tia_session(action=launch)` step of this scenario started (any other pid is refused).
//! `"session_env": {"<session>": {"VAR": "value"}}` (scenario level) sets environment variables of one
//! session's server (e.g. a short `TIA_MCP_EXPORT_WAIT_S`). A tool step with `"repeat_while": {"pointer":
//! "/data/status", "equals": "export_in_progress", "max": 60, "delay_ms": 0}` repeats the call (`delay_ms` apart) while the answer matches and
//! checks `expect` on the last answer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use serde_json::{Value, json};

use crate::client::McpClient;

/// Strip full-line `#` comments, then parse as JSON.
pub fn parse_scenario(text: &str) -> anyhow::Result<Value> {
    let cleaned: String = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|l| if l.trim_start().starts_with('#') { "" } else { l })
        .collect::<Vec<_>>()
        .join("\n");
    serde_json::from_str(&cleaned)
        .context("scenario must be JSON-compatible YAML (flow syntax / plain JSON with full-line # comments)")
}

/// Subset match of `expected` within `actual`; returns the first mismatch with its path.
pub fn subset_match(expected: &Value, actual: &Value, path: &str) -> Result<(), String> {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for (k, ev) in e {
                let av = a.get(k).ok_or_else(|| format!("{path}/{k}: missing"))?;
                subset_match(ev, av, &format!("{path}/{k}"))?;
            }
            Ok(())
        }
        (Value::Array(e), Value::Array(a)) => {
            for (i, ev) in e.iter().enumerate() {
                if !a.iter().any(|av| subset_match(ev, av, path).is_ok()) {
                    // Show the element with the same path/name, if any, to make the diff obvious.
                    let near = ["path", "name"].iter().find_map(|k| {
                        let want = ev.get(*k)?;
                        a.iter().find(|av| av.get(*k) == Some(want))
                    });
                    return Err(match near {
                        Some(n) => {
                            format!("{path}[{i}]: no element matches {ev}; closest actual element: {n}")
                        }
                        None => format!("{path}[{i}]: no element matches {ev}"),
                    });
                }
            }
            Ok(())
        }
        (e, a) if e == a => Ok(()),
        (e, a) => Err(format!("{path}: expected {e}, got {a}")),
    }
}

/// String form of a variable value (strings without quotes, other JSON as text).
fn var_text(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

/// Replace `${name}` in every string of `v`. A string that is exactly one `${name}` whose value is
/// not a string (e.g. a saved pid) becomes that JSON value, so numbers and booleans keep their type.
fn substitute(v: &Value, vars: &BTreeMap<String, Value>) -> Value {
    match v {
        Value::String(s) => {
            if let Some(name) = s.strip_prefix("${").and_then(|r| r.strip_suffix('}'))
                && let Some(val) = vars.get(name)
                && !val.is_string()
            {
                return val.clone();
            }
            let mut out = s.clone();
            for (k, val) in vars {
                out = out.replace(&format!("${{{k}}}"), &var_text(val));
            }
            Value::String(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| substitute(x, vars)).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), substitute(x, vars))).collect()),
        other => other.clone(),
    }
}

/// Unique scratch directory under the system temp dir.
fn scratch_dir() -> anyhow::Result<PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("tia-mcp-e2e-{}-{nanos:x}", std::process::id()));
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

/// How `tia-mcp e2e` runs a scenario (command line options of the `e2e` subcommand).
#[derive(Debug, Clone, Default)]
pub struct E2eOptions {
    /// Print every request and response.
    pub verbose: bool,
    /// Real worker executable instead of `--fake`.
    pub worker: Option<PathBuf>,
    /// Real worker found by the server's own discovery: neither `--worker` nor `--fake` is passed to
    /// the server (ADR-0017, zero-configuration start).
    pub auto_worker: bool,
    /// Value of `${project}` (overrides the scenario's `"project"`).
    pub project: Option<PathBuf>,
    /// Permission mode (overrides the scenario's `"mode"`).
    pub mode: Option<String>,
    /// Edit strategy (overrides the scenario's `"edit_strategy"`; default: the server default, direct).
    pub edit_strategy: Option<String>,
    /// Worker timeout scale passed to the server (overrides the scenario's `"timeout_scale"`).
    pub timeout_scale: Option<f64>,
    /// Extra allowed roots for the server (besides `${fixtures}`).
    pub allowed_roots: Vec<PathBuf>,
    /// Launch TIA Portal with its user interface: forces `ui:true` on every
    /// `tia_session(action=launch)` step (ADR-0008 visible mode; opens windows on the desktop).
    pub ui: bool,
    /// File that receives the stderr log of every server (and so of its worker) when the
    /// scenario ends: incident stack traces of a failing step land there.
    pub server_log: Option<PathBuf>,
}

impl E2eOptions {
    fn is_real(&self) -> bool {
        self.worker.is_some() || self.auto_worker
    }
}

/// Absolute form of `p` without resolving links (no `\\?\` prefix on Windows).
fn absolute(p: &Path) -> anyhow::Result<PathBuf> {
    std::path::absolute(p).with_context(|| format!("cannot make {} absolute", p.display()))
}

/// Run a scenario file against this executable (`--fake`, or the worker in `opts`).
pub fn run_file(path: &Path, opts: &E2eOptions) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let scenario = parse_scenario(&text)?;
    let exe = std::env::current_exe()?;
    let scratch = scratch_dir()?;
    let result = run(&scenario, &exe, &scratch, opts);
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

/// Run a parsed scenario against `exe`; `scratch` holds the data dir and fixtures.
pub fn run(scenario: &Value, exe: &Path, scratch: &Path, opts: &E2eOptions) -> anyhow::Result<()> {
    run_observed(scenario, exe, scratch, opts, &[], &mut |_| {})
}

/// Server command line for a scenario run.
fn server_args(
    scenario: &Value,
    opts: &E2eOptions,
    data: &Path,
    roots: &[PathBuf],
) -> anyhow::Result<Vec<String>> {
    let mut args = Vec::new();
    match &opts.worker {
        Some(w) => {
            args.push("--worker".to_owned());
            args.push(absolute(w)?.display().to_string());
        }
        None if opts.auto_worker => {}
        None => {
            args.push("--fake".to_owned());
            for a in scenario["fake_args"].as_array().into_iter().flatten() {
                args.push(format!(
                    "--fake-arg={}",
                    a.as_str().ok_or_else(|| anyhow!("fake_args must be strings"))?
                ));
            }
        }
    }
    args.push("--data-dir".to_owned());
    args.push(data.display().to_string());
    for r in roots {
        args.push("--allowed-root".to_owned());
        args.push(r.display().to_string());
    }
    args.push("--mode".to_owned());
    args.push(
        opts.mode
            .clone()
            .or_else(|| scenario["mode"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "readonly".to_owned()),
    );
    if let Some(s) = opts
        .edit_strategy
        .clone()
        .or_else(|| scenario["edit_strategy"].as_str().map(str::to_owned))
    {
        args.push(format!("--edit-strategy={s}"));
    }
    for t in scenario["allowed_targets"].as_array().into_iter().flatten() {
        args.push(format!(
            "--allowed-target={}",
            t.as_str()
                .ok_or_else(|| anyhow!("allowed_targets must be strings"))?
        ));
    }
    if let Some(s) = opts.timeout_scale.or_else(|| scenario["timeout_scale"].as_f64()) {
        if !(s.is_finite() && s > 0.0) {
            bail!("timeout scale must be a positive number");
        }
        args.push(format!("--timeout-scale={s}"));
    }
    Ok(args)
}

/// Name of the session a step runs in when it has no `"session"`.
pub const MAIN_SESSION: &str = "main";

/// The MCP server sessions of one scenario run: `main` plus every session a step names; each is a
/// separate `tia-mcp` process (own worker, own data dir), all with the same options and roots.
struct Sessions<'a> {
    scenario: &'a Value,
    exe: &'a Path,
    scratch: &'a Path,
    opts: &'a E2eOptions,
    roots: Vec<PathBuf>,
    env: Vec<(String, String)>,
    clients: BTreeMap<String, McpClient>,
    /// Data dir of every session started so far (its `status/` folder holds the stop files, ADR-0027).
    data_dirs: BTreeMap<String, PathBuf>,
}

impl Sessions<'_> {
    /// The client of `session`, started on first use (the observer sees every new server).
    fn get(
        &mut self,
        session: &str,
        observer: &mut dyn FnMut(&mut McpClient),
    ) -> anyhow::Result<&mut McpClient> {
        if !self.clients.contains_key(session) {
            if session.is_empty()
                || !session
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                bail!("session name `{session}` must be non-empty [A-Za-z0-9_-]");
            }
            let data = if session == MAIN_SESSION {
                self.scratch.join("data")
            } else {
                self.scratch.join(format!("data-{session}"))
            };
            let args = server_args(self.scenario, self.opts, &data, &self.roots)?;
            // `"session_env": {"<session>": {"VAR": "value"}}` adds environment variables to one server.
            let mut env = self.env.clone();
            for (k, v) in self.scenario["session_env"][session]
                .as_object()
                .into_iter()
                .flatten()
            {
                let v = v
                    .as_str()
                    .ok_or_else(|| anyhow!("session_env values must be strings"))?;
                env.push((k.clone(), v.to_owned()));
            }
            let mut client = McpClient::start(self.exe, &args, &env)?;
            client.verbose = self.opts.verbose;
            if self.opts.is_real() {
                // Launching TIA Portal / opening a project can take minutes: wait as long as the
                // server's longest worker timeout (scaled) plus a margin, and give TIA time to close
                // on shutdown.
                let scale = self
                    .opts
                    .timeout_scale
                    .or_else(|| self.scenario["timeout_scale"].as_f64())
                    .unwrap_or(1.0);
                let long = crate::worker::ProcessFactory::scaled_timeouts(scale).long;
                client.timeout = long + std::time::Duration::from_secs(60);
                client.shutdown_timeout = std::time::Duration::from_secs(180);
            }
            observer(&mut client);
            self.data_dirs.insert(session.to_owned(), data.clone());
            self.clients.insert(session.to_owned(), client);
        }
        Ok(self.clients.get_mut(session).expect("just inserted"))
    }

    /// Stop one session's server: by closing its stdin (default, `"how": "stdin_eof"`) or, with `"how":
    /// "stop_request"`, by writing `<data>/status/<pid>.stop` like the control app (stdin stays open; ADR-0027). It
    /// must exit with 0. `"report"` is a subset match of its `<pid>.stopped.json` and `"save"` takes values from it.
    fn shutdown(
        &mut self,
        session: &str,
        step: &Value,
        vars: &mut BTreeMap<String, Value>,
    ) -> anyhow::Result<()> {
        let mut c = self
            .clients
            .remove(session)
            .ok_or_else(|| anyhow!("session `{session}` is not running"))?;
        let pid = c.pid();
        let status = self
            .data_dirs
            .get(session)
            .map(|d| crate::status::status_dir(d))
            .ok_or_else(|| anyhow!("no data dir for session `{session}`"))?;
        let code = match step["how"].as_str().unwrap_or("stdin_eof") {
            "stdin_eof" => c.shutdown(),
            // ADR-0027 amendment 2026-12-10: the server process is ended at once (no stop, no report), like a
            // client that ends its MCP servers hard; its worker only sees stdin EOF.
            "kill_server" => {
                c.kill();
                Some(0)
            }
            "stop_request" => {
                std::fs::write(crate::status::stop_request_file(&status, pid), b"")
                    .with_context(|| format!("writing the stop request of server {pid}"))?;
                let code = c.wait_exit(c.shutdown_timeout);
                if code.is_none() {
                    c.shutdown();
                }
                code
            }
            other => bail!("shutdown how must be stdin_eof, stop_request or kill_server (got {other})"),
        };
        self.save_log(session, &c);
        if code != Some(0) {
            bail!("server of session `{session}` exited with {code:?}");
        }
        if step.get("report").is_some() || step.get("save").is_some() {
            let file = crate::status::stop_report_file(&status, pid);
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("reading the stop report {}", file.display()))?;
            let report: Value = serde_json::from_str(&text).context("stop report is not JSON")?;
            if let Some(want) = step.get("report") {
                subset_match(want, &report, "report")
                    .map_err(|e| anyhow!("stop report mismatch at {e}: {report}"))?;
            }
            for (var, ptr) in step["save"].as_object().into_iter().flatten() {
                let ptr = ptr
                    .as_str()
                    .ok_or_else(|| anyhow!("save values are JSON pointers"))?;
                let v = report
                    .pointer(ptr)
                    .ok_or_else(|| anyhow!("save: {ptr} not found in the stop report {report}"))?;
                vars.insert(var.clone(), v.clone());
            }
        }
        Ok(())
    }

    /// Stop every session: the non-main ones first (in name order), then `main`.
    fn shutdown_all(&mut self) {
        let mut main = self.clients.remove(MAIN_SESSION);
        for (name, mut c) in std::mem::take(&mut self.clients) {
            c.shutdown();
            self.save_log(&name, &c);
        }
        if let Some(c) = main.as_mut() {
            c.shutdown();
            self.save_log(MAIN_SESSION, c);
        }
    }

    /// Append the server log of `session` to `--server-log` (best effort: a log that cannot be
    /// written is reported on stderr and never fails the scenario).
    fn save_log(&self, session: &str, c: &McpClient) {
        let Some(path) = self.opts.server_log.as_ref() else {
            return;
        };
        use std::io::Write as _;
        let r = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut f| {
                write!(
                    f,
                    "===== server log of session `{session}` =====\n{}\n",
                    c.stderr()
                )
            });
        if let Err(e) = r {
            eprintln!("cannot write the server log to {}: {e}", path.display());
        }
    }
}

/// [`run`] with extra environment for the server and an `observer` called once after each
/// server started and after every step (e.g. to watch the server and worker processes).
///
/// Steps run in the session named by `"session"` (default [`MAIN_SESSION`]); a step
/// `{ "session": "b", "shutdown": true }` stops that session's server (it must exit with 0).
pub fn run_observed(
    scenario: &Value,
    exe: &Path,
    scratch: &Path,
    opts: &E2eOptions,
    extra_env: &[(String, String)],
    observer: &mut dyn FnMut(&mut McpClient),
) -> anyhow::Result<()> {
    let name = scenario["name"].as_str().unwrap_or("scenario");
    let fixtures = scratch.join("fixtures");
    std::fs::create_dir_all(&fixtures)?;
    for f in scenario["fixtures"].as_array().into_iter().flatten() {
        let f = f.as_str().ok_or_else(|| anyhow!("fixtures must be file names"))?;
        let parts: Vec<&str> = f.split('/').collect();
        if f.contains(['\\', ':']) || parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..") {
            bail!("fixture `{f}` must be a relative file name (sub-folders separated by `/`)");
        }
        let file = parts.iter().fold(fixtures.clone(), |p, s| p.join(s));
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(file, b"")?;
    }
    let mut vars = BTreeMap::new();
    vars.insert(
        "fixtures".to_owned(),
        Value::String(fixtures.display().to_string()),
    );
    let project = match &opts.project {
        Some(p) => absolute(p)?.display().to_string(),
        None => {
            let default = scenario["project"].as_str().unwrap_or("${fixtures}/Sample.ap21");
            match substitute(&Value::String(default.to_owned()), &vars) {
                Value::String(s) => s,
                _ => unreachable!("substitute keeps strings"),
            }
        }
    };
    vars.insert("project".to_owned(), Value::String(project));
    let mut roots = vec![fixtures.clone()];
    for r in &opts.allowed_roots {
        roots.push(absolute(r)?);
    }
    let mut sessions = Sessions {
        scenario,
        exe,
        scratch,
        opts,
        roots,
        env: extra_env.to_vec(),
        clients: BTreeMap::new(),
        data_dirs: BTreeMap::new(),
    };
    // Pids of TIA Portal instances a `tia_session(action=launch)` step of this scenario started: the only ones a
    // `kill_process` step may end (never a TIA Portal the scenario did not launch).
    let mut launched: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    // The main server starts before the first step (also for scenarios whose steps all name
    // other sessions), as it always did.
    sessions.get(MAIN_SESSION, observer)?;
    let steps = scenario["steps"]
        .as_array()
        .ok_or_else(|| anyhow!("scenario has no steps"))?;
    let mut failures = Vec::new();
    let mut skipped = 0usize;
    for (i, step) in steps.iter().enumerate() {
        let label = step["name"]
            .as_str()
            .map_or_else(|| format!("step {}", i + 1), str::to_owned);
        let fake_only = step["fake_only"].as_bool() == Some(true);
        let real_only = step["real_only"].as_bool() == Some(true);
        if step["ui_only"].as_bool() == Some(true) && !(opts.ui && opts.is_real()) {
            println!("skip {name}: {label} (visible mode only: --ui with a real worker)");
            skipped += 1;
            continue;
        }
        if fake_only && real_only {
            println!("FAIL {name}: {label}: a step cannot be both fake_only and real_only");
            failures.push(label);
            continue;
        }
        if (fake_only && opts.is_real()) || (real_only && !opts.is_real()) {
            let only = if fake_only { "fake" } else { "real worker" };
            println!("skip {name}: {label} ({only} only)");
            skipped += 1;
            continue;
        }
        let session = step["session"].as_str().unwrap_or(MAIN_SESSION);
        let result = if let Some(p) = step.get("pause_s") {
            pause(p)
        } else if step.get("process_gone").is_some() {
            check_process_gone(&substitute(step, &vars))
        } else if step.get("process_alive").is_some() {
            check_process_alive(&substitute(step, &vars))
        } else if step.get("kill_process").is_some() {
            kill_launched(&substitute(step, &vars), &launched)
        } else if step["shutdown"].as_bool() == Some(true) {
            sessions.shutdown(session, step, &mut vars)
        } else {
            sessions.get(session, observer).and_then(|client| {
                let r = run_step(client, step, &mut vars, opts);
                observer(client);
                r
            })
        };
        // A launch step that saved the TIA pid: that pid may be ended by a later `kill_process` step.
        if result.is_ok() && step["tool"] == "tia_session" && step["args"]["action"] == "launch" {
            for (var, ptr) in step["save"].as_object().into_iter().flatten() {
                if ptr == "/data/tia_pid"
                    && let Some(p) = vars
                        .get(var)
                        .and_then(Value::as_u64)
                        .and_then(|p| u32::try_from(p).ok())
                {
                    launched.insert(p);
                }
            }
        }
        match result {
            Ok(()) => println!("ok   {name}: {label}"),
            Err(e) => {
                println!("FAIL {name}: {label}: {e:#}");
                failures.push(label);
            }
        }
    }
    sessions.shutdown_all();
    if failures.is_empty() {
        let passed = steps.len() - skipped;
        if skipped > 0 {
            println!("{name}: {passed} steps passed, {skipped} skipped");
        } else {
            println!("{name}: {passed} steps passed");
        }
        Ok(())
    } else {
        bail!(
            "{} of {} steps failed: {}",
            failures.len(),
            steps.len(),
            failures.join(", ")
        )
    }
}

/// Default wait of a `process_gone` step.
pub const PROCESS_GONE_DEFAULT_WITHIN_S: u64 = 15;
/// Upper bound of `within_s` (a scenario must not hide a hang behind a long wait).
pub const PROCESS_GONE_MAX_WITHIN_S: u64 = 120;

/// The image name of the running process `pid`, or `None` if no such process runs.
/// Windows: `tasklist /FI "PID eq <pid>" /NH /FO CSV` (CSV rows are parsed, so the localized
/// "no tasks" message does not matter); elsewhere: `/proc/<pid>`.
pub fn running_process(pid: u32) -> anyhow::Result<Option<String>> {
    if cfg!(windows) {
        let out = tia_supervisor::spawn::command("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .context("running tasklist")?;
        if !out.status.success() {
            bail!("tasklist failed with {}", out.status);
        }
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(parse_tasklist_csv(&text, pid))
    } else {
        let dir = PathBuf::from(format!("/proc/{pid}"));
        if !dir.exists() {
            return Ok(None);
        }
        let name = std::fs::read_to_string(dir.join("comm")).unwrap_or_default();
        Ok(Some(name.trim().to_owned()))
    }
}

/// The image name of the `tasklist /FO CSV /NH` row whose pid column is `pid`.
fn parse_tasklist_csv(text: &str, pid: u32) -> Option<String> {
    let want = pid.to_string();
    text.lines().find_map(|l| {
        let fields: Vec<&str> = l.trim().split("\",\"").map(|f| f.trim_matches('"')).collect();
        (fields.len() >= 2 && fields[1] == want).then(|| fields[0].to_owned())
    })
}

/// Longest `pause_s` step.
const MAX_PAUSE_S: u64 = 120;

/// Step `{ "pause_s": n }` (1..=[`MAX_PAUSE_S`]): wait, e.g. so that an outside observer (the UI Automation
/// watcher of scripts/t3-ui.ps1) can see what the previous steps opened in the TIA Portal UI.
fn pause(v: &Value) -> anyhow::Result<()> {
    let s = v
        .as_u64()
        .filter(|s| (1..=MAX_PAUSE_S).contains(s))
        .ok_or_else(|| anyhow!("pause_s must be 1..={MAX_PAUSE_S} seconds (got {v})"))?;
    std::thread::sleep(std::time::Duration::from_secs(s));
    Ok(())
}

/// Step `{ "process_gone": <pid>, "within_s": n }`: passes once no process with that pid runs,
/// fails if it still runs after `within_s` seconds (default [`PROCESS_GONE_DEFAULT_WITHIN_S`]).
/// Used after `tia_session(action=disconnect)` to prove that the TIA Portal the session launched
/// really exited (the worker reporting ok is not enough). The pid may be a number or a numeric
/// string (a saved `${tia_pid}`).
fn check_process_gone(step: &Value) -> anyhow::Result<()> {
    let v = &step["process_gone"];
    let pid = v
        .as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .and_then(|p| u32::try_from(p).ok())
        .filter(|p| *p != 0)
        .ok_or_else(|| anyhow!("process_gone must be a pid (got {v})"))?;
    let within = match step.get("within_s") {
        None => PROCESS_GONE_DEFAULT_WITHIN_S,
        Some(w) => w
            .as_u64()
            .filter(|w| *w <= PROCESS_GONE_MAX_WITHIN_S)
            .ok_or_else(|| anyhow!("within_s must be 0..={PROCESS_GONE_MAX_WITHIN_S} (got {w})"))?,
    };
    // Optional `"image"`: a process with that pid but another image is a reused pid, i.e. gone.
    let image_filter = step.get("image").and_then(Value::as_str);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(within);
    loop {
        let running = running_process(pid)?
            .filter(|img| image_filter.is_none_or(|want| img.eq_ignore_ascii_case(want)));
        match running {
            None => return Ok(()),
            Some(image) if std::time::Instant::now() >= deadline => {
                bail!("process {pid} ({image}) is still running {within} s after the step started")
            }
            Some(_) => std::thread::sleep(std::time::Duration::from_millis(500)),
        }
    }
}

/// The pid of a `process_alive` / `kill_process` step value.
fn step_pid(v: &Value, key: &str) -> anyhow::Result<u32> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .and_then(|p| u32::try_from(p).ok())
        .filter(|p| *p != 0)
        .ok_or_else(|| anyhow!("{key} must be a pid (got {v})"))
}

/// Step `{ "process_alive": "${pid}", "for_s": 10, "image": "X.exe" }`: the process must run (with that image)
/// during the whole `for_s` (default 5, at most [`PROCESS_GONE_MAX_WITHIN_S`]); e.g. a TIA Portal the server left
/// open (ADR-0027 `kept_open`).
fn check_process_alive(step: &Value) -> anyhow::Result<()> {
    let pid = step_pid(&step["process_alive"], "process_alive")?;
    let secs = match step.get("for_s") {
        None => 5,
        Some(w) => w
            .as_u64()
            .filter(|w| *w <= PROCESS_GONE_MAX_WITHIN_S)
            .ok_or_else(|| anyhow!("for_s must be 0..={PROCESS_GONE_MAX_WITHIN_S} (got {w})"))?,
    };
    let image = step.get("image").and_then(Value::as_str);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        match running_process(pid)? {
            Some(img) if image.is_none_or(|want| img.eq_ignore_ascii_case(want)) => {}
            Some(img) => bail!("process {pid} is {img}, not {}", image.unwrap_or_default()),
            None => bail!("process {pid} is not running"),
        }
        if std::time::Instant::now() >= deadline {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Step `{ "kill_process": "${tia_pid}", "image": "Siemens.Automation.Portal.exe" }`: end a TIA Portal that a
/// `tia_session(action=launch)` step of THIS scenario started (e.g. one the server left open with unsaved changes,
/// ADR-0027). Any other pid is refused, and so is a pid now running another image (reused pid).
fn kill_launched(step: &Value, launched: &std::collections::BTreeSet<u32>) -> anyhow::Result<()> {
    let pid = step_pid(&step["kill_process"], "kill_process")?;
    if !launched.contains(&pid) {
        bail!(
            "kill_process: pid {pid} was not launched by a tia_session(action=launch) step of this scenario"
        );
    }
    let image = step
        .get("image")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("kill_process needs `image`"))?;
    match running_process(pid)? {
        None => return Ok(()),
        Some(img) if !img.eq_ignore_ascii_case(image) => {
            bail!("kill_process: pid {pid} now runs {img}, not {image} (not killed)")
        }
        Some(_) => {}
    }
    let out = if cfg!(windows) {
        tia_supervisor::spawn::command("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .output()
    } else {
        tia_supervisor::spawn::command("kill")
            .args(["-9", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .output()
    }
    .context("running taskkill")?;
    if !out.status.success() {
        bail!("kill_process: ending {pid} failed with {}", out.status);
    }
    Ok(())
}

/// `--ui`: every `tia_session(action=launch)` step launches TIA Portal with its user interface.
fn apply_ui(tool: &str, args: &mut Value, opts: &E2eOptions) {
    if opts.ui
        && tool == "tia_session"
        && args["action"].as_str() == Some("launch")
        && let Some(m) = args.as_object_mut()
    {
        m.insert("ui".to_owned(), Value::Bool(true));
    }
}

/// `--ui`: Dispose does not end a TIA Portal launched with its user interface (V21, verified 2026-12-08);
/// the worker closes it through its main window and reports `closed: "window_closed"`. A disconnect step
/// expecting `clean` therefore expects `window_closed` under `--ui`; nothing else changes.
fn apply_ui_expect(tool: &str, step: &Value, expect: &mut Value, opts: &E2eOptions) {
    if opts.ui
        && tool == "tia_session"
        && step["args"]["action"].as_str() == Some("disconnect")
        && expect["data"]["closed"].as_str() == Some("clean")
    {
        expect["data"]["closed"] = Value::String("window_closed".to_owned());
    }
}

fn run_step(
    client: &mut McpClient,
    step: &Value,
    vars: &mut BTreeMap<String, Value>,
    opts: &E2eOptions,
) -> anyhow::Result<()> {
    let step = substitute(step, vars);
    if let Some(name) = unset_variable(&step) {
        bail!("variable `${{{name}}}` is not set (the step that saves it failed or did not run)");
    }
    if let Some(uri) = step["resource"].as_str() {
        let r = client.request("resources/read", json!({"uri": uri}))?;
        let text = r["contents"][0]["text"].as_str().unwrap_or("");
        if let Some(needle) = step["expect_contains"].as_str()
            && !text.contains(needle)
        {
            bail!("resource {uri} does not contain {needle:?}");
        }
        if let Some(prefix) = step["expect_starts_with"].as_str()
            && !text.trim_start_matches('\u{feff}').starts_with(prefix)
        {
            let head: String = text.chars().take(80).collect();
            bail!("resource {uri} does not start with {prefix:?} (starts with {head:?})");
        }
        if let Some(rel) = step["golden"].as_str() {
            check_golden(rel, text)?;
        }
        return Ok(());
    }
    if step.get("concurrent").is_some() {
        return run_concurrent(client, &step, vars, opts);
    }
    let tool = step["tool"]
        .as_str()
        .ok_or_else(|| anyhow!("step needs `tool`, `resource`, `concurrent` or `shutdown`"))?;
    let mut args = step.get("args").cloned().unwrap_or_else(|| json!({}));
    args_from_files(&step, &mut args)?;
    apply_ui(tool, &mut args, opts);
    let mut env = client.call(tool, args.clone())?;
    // `"repeat_while": {"pointer": "/data/status", "equals": "export_in_progress", "max": 60}` repeats the
    // same call while the answer matches (a background export, ADR-0021); `expect` checks the last one.
    if let Some(r) = step.get("repeat_while") {
        let pointer = r["pointer"]
            .as_str()
            .ok_or_else(|| anyhow!("repeat_while needs `pointer`"))?;
        let max = r["max"].as_u64().unwrap_or(60).min(600);
        // Optional pause between repeats (calls that answer at once, e.g. status while a retrieve runs).
        let delay = std::time::Duration::from_millis(r["delay_ms"].as_u64().unwrap_or(0).min(10_000));
        let mut n = 0;
        while env.pointer(pointer) == Some(&r["equals"]) {
            n += 1;
            if n > max {
                bail!("still {pointer} = {} after {max} repeats", r["equals"]);
            }
            std::thread::sleep(delay);
            env = client.call(tool, args.clone())?;
        }
    }
    check_envelope(tool, &step, &env, vars, opts)
}

/// The first `${name}` left in a step after substitution (a variable no earlier step saved).
fn unset_variable(step: &Value) -> Option<String> {
    let text = step.get("args").map(Value::to_string).unwrap_or_default()
        + &step.get("concurrent").map(Value::to_string).unwrap_or_default();
    let start = text.find("${")? + 2;
    let end = text[start..].find('}')? + start;
    let name = &text[start..end];
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then(|| name.to_owned())
}

/// Largest file an `args_files` entry may load.
pub const MAX_ARGS_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// `"args_files": { "<arg>": "<relative path>" }` sets `args.<arg>` to the text of the file; the path
/// (`/`-separated, no `..`) is looked up in the current directory and then in its ancestors, so the
/// repository files (e.g. `tests/golden/lad/...`) are found from the repo root and from a crate dir.
fn args_from_files(step: &Value, args: &mut Value) -> anyhow::Result<()> {
    let Some(files) = step.get("args_files").and_then(Value::as_object) else {
        return Ok(());
    };
    let cwd = std::env::current_dir()?;
    for (key, rel) in files {
        let rel = rel
            .as_str()
            .ok_or_else(|| anyhow!("args_files values are relative paths"))?;
        let parts: Vec<&str> = rel.split('/').collect();
        if rel.contains(['\\', ':']) || parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..") {
            bail!("args_files: `{rel}` must be a relative `/`-separated path without `..`");
        }
        let file = cwd
            .ancestors()
            .map(|d| parts.iter().fold(d.to_path_buf(), |p, s| p.join(s)))
            .find(|p| p.is_file())
            .ok_or_else(|| anyhow!("args_files: `{rel}` not found from {}", cwd.display()))?;
        if std::fs::metadata(&file)?.len() > MAX_ARGS_FILE_BYTES {
            bail!("args_files: `{rel}` is larger than {MAX_ARGS_FILE_BYTES} bytes");
        }
        let text = std::fs::read_to_string(&file)?;
        let obj = args
            .as_object_mut()
            .ok_or_else(|| anyhow!("args must be an object to use args_files"))?;
        obj.insert(key.clone(), Value::String(text));
    }
    Ok(())
}

/// Environment variable that turns `golden` checks into golden writes (AC-093: refresh the committed
/// goldens after a reviewed change of the real exports; never set in t3.ps1).
pub const GOLDEN_UPDATE_ENV: &str = "TIA_MCP_GOLDEN_UPDATE";

/// Normal form of an export for golden comparison: no BOM, LF line ends, no `<DocumentInfo>` element
/// (the worker exports with `DocumentInfoOptions.None`, so this only guards older files), no trailing
/// blank space at the end of lines or of the file. Nothing else is touched: block numbers, UIds and
/// every other element stay part of the comparison.
pub fn normalize_export(text: &str) -> String {
    let mut t = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    while let (Some(a), Some(b)) = (t.find("<DocumentInfo>"), t.find("</DocumentInfo>")) {
        if b < a {
            break;
        }
        let mut end = b + "</DocumentInfo>".len();
        if t[end..].starts_with('\n') {
            end += 1;
        }
        let start = t[..a].rfind('\n').map_or(0, |i| i + 1);
        let start = if t[start..a].trim().is_empty() { start } else { a };
        t.replace_range(start..end, "");
    }
    let mut out: String = t.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    while out.ends_with('\n') {
        out.pop();
    }
    out.push('\n');
    out
}

/// `"golden": "<relative path>"` on a resource step: the normalized resource text must equal the
/// normalized golden file (looked up from the current directory upwards, as `args_files`). With
/// `TIA_MCP_GOLDEN_UPDATE=1` the file is written instead (below the first ancestor that has the
/// golden's top folder, e.g. `tests/`).
fn check_golden(rel: &str, text: &str) -> anyhow::Result<()> {
    let parts: Vec<&str> = rel.split('/').collect();
    if rel.contains(['\\', ':']) || parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..") {
        bail!("golden: `{rel}` must be a relative `/`-separated path without `..`");
    }
    let actual = normalize_export(text);
    let cwd = std::env::current_dir()?;
    let join = |d: &Path| parts.iter().fold(d.to_path_buf(), |p, s| p.join(s));
    if std::env::var(GOLDEN_UPDATE_ENV).is_ok_and(|v| v == "1") {
        let base = cwd
            .ancestors()
            .find(|d| d.join(parts[0]).is_dir())
            .unwrap_or(&cwd)
            .to_path_buf();
        let file = join(&base);
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&file, &actual)?;
        return Ok(());
    }
    let file = cwd.ancestors().map(join).find(|p| p.is_file()).ok_or_else(|| {
        anyhow!(
            "golden `{rel}` not found from {} (write it with {GOLDEN_UPDATE_ENV}=1)",
            cwd.display()
        )
    })?;
    let expected = normalize_export(&std::fs::read_to_string(&file)?);
    if expected != actual {
        let (line, (e, a)) = expected
            .lines()
            .zip(actual.lines())
            .enumerate()
            .find(|(_, (e, a))| e != a)
            .unwrap_or_else(|| {
                (
                    expected.lines().count().min(actual.lines().count()),
                    ("<end>", "<end>"),
                )
            });
        bail!(
            "export differs from golden {rel} at line {}: expected {:?}, got {:?}",
            line + 1,
            e.chars().take(160).collect::<String>(),
            a.chars().take(160).collect::<String>()
        );
    }
    Ok(())
}

/// Default pause between the requests of a `concurrent` step.
pub const CONCURRENT_DEFAULT_DELAY_MS: u64 = 300;

/// A `concurrent` step: sends its sub-steps (`tool`, `args`, `expect`, `save`) without waiting,
/// `delay_ms` apart (default 300, at most 10000), then checks every response; `finish_first: i`
/// requires the response of sub-step `i` to arrive before all others (AC-053: an analysis finishes
/// while a compile still holds the worker).
fn run_concurrent(
    client: &mut McpClient,
    step: &Value,
    vars: &mut BTreeMap<String, Value>,
    opts: &E2eOptions,
) -> anyhow::Result<()> {
    let subs = step["concurrent"]
        .as_array()
        .filter(|a| a.len() >= 2)
        .ok_or_else(|| anyhow!("`concurrent` needs at least two sub-steps"))?;
    let delay = step["delay_ms"].as_u64().unwrap_or(CONCURRENT_DEFAULT_DELAY_MS);
    if delay > 10_000 {
        bail!("delay_ms must be at most 10000");
    }
    let mut ids = Vec::new();
    for (i, sub) in subs.iter().enumerate() {
        let tool = sub["tool"]
            .as_str()
            .ok_or_else(|| anyhow!("concurrent sub-step {i} needs `tool`"))?;
        let mut args = sub.get("args").cloned().unwrap_or_else(|| json!({}));
        args_from_files(sub, &mut args)?;
        apply_ui(tool, &mut args, opts);
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
        ids.push(client.start_request("tools/call", json!({"name": tool, "arguments": args}))?);
    }
    let deadline = std::time::Instant::now() + client.timeout;
    let mut arrived: Vec<(u64, Value)> = Vec::new();
    while arrived.len() < ids.len() {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let m = client.next_message(left)?;
        if let Some(id) = m.get("id").and_then(Value::as_u64)
            && ids.contains(&id)
        {
            arrived.push((id, m));
        }
    }
    if let Some(first) = step["finish_first"].as_u64() {
        let want = *ids
            .get(usize::try_from(first).unwrap_or(usize::MAX))
            .ok_or_else(|| anyhow!("finish_first {first} is not a sub-step index"))?;
        if arrived[0].0 != want {
            let order: Vec<usize> = arrived
                .iter()
                .filter_map(|(id, _)| ids.iter().position(|x| x == id))
                .collect();
            bail!("sub-step {first} must finish first; arrival order {order:?}");
        }
    }
    for (i, sub) in subs.iter().enumerate() {
        let (_, m) = arrived
            .iter()
            .find(|(id, _)| *id == ids[i])
            .ok_or_else(|| anyhow!("no response to sub-step {i}"))?;
        if let Some(e) = m.get("error") {
            bail!("sub-step {i} failed with JSON-RPC error {e}");
        }
        let env = m["result"]
            .get("structuredContent")
            .cloned()
            .ok_or_else(|| anyhow!("sub-step {i}: result without structuredContent: {m}"))?;
        let tool = sub["tool"].as_str().unwrap_or_default();
        check_envelope(tool, sub, &env, vars, opts).map_err(|e| anyhow!("sub-step {i}: {e:#}"))?;
    }
    Ok(())
}

/// Check `expect` (ok, error_code, error_contains, truncated, data subset, `warnings` codes, `diagnostics`)
/// and apply `save`.
fn check_envelope(
    tool: &str,
    step: &Value,
    env: &Value,
    vars: &mut BTreeMap<String, Value>,
    opts: &E2eOptions,
) -> anyhow::Result<()> {
    let mut expect = step.get("expect").cloned().unwrap_or_else(|| json!({"ok": true}));
    apply_ui_expect(tool, step, &mut expect, opts);
    if let Some(ok) = expect.get("ok").and_then(Value::as_bool)
        && env["ok"].as_bool() != Some(ok)
    {
        bail!("expected ok={ok}, got envelope {env}");
    }
    if let Some(code) = expect.get("error_code").and_then(Value::as_str)
        && env["error"]["code"].as_str() != Some(code)
    {
        bail!("expected error.code={code}, got envelope {env}");
    }
    // `"error_contains": "<text>"`: the error message holds the text.
    if let Some(t) = expect.get("error_contains").and_then(Value::as_str)
        && !env["error"]["message"].as_str().is_some_and(|m| m.contains(t))
    {
        bail!("expected an error message containing {t:?}, got envelope {env}");
    }
    for code in expect
        .get("warnings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let found = env["warnings"]
            .as_array()
            .is_some_and(|w| w.iter().any(|x| x["code"] == code));
        if !found {
            bail!("expected warning {code}, got {}", env["warnings"]);
        }
    }
    // `"diagnostics": ["<code>", {"code": "<code>", "contains": "<text>"}]`: each must be in env.diagnostics.
    for want in expect
        .get("diagnostics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (code, contains) = match want {
            Value::String(c) => (c.as_str(), None),
            other => (
                other["code"].as_str().unwrap_or_default(),
                other["contains"].as_str(),
            ),
        };
        let found = env["diagnostics"].as_array().is_some_and(|d| {
            d.iter().any(|x| {
                x["code"] == code
                    && contains.is_none_or(|t| x["message"].as_str().is_some_and(|m| m.contains(t)))
            })
        });
        if !found {
            bail!("expected diagnostic {want}, got {}", env["diagnostics"]);
        }
    }
    if let Some(t) = expect.get("truncated").and_then(Value::as_bool)
        && env["meta"]["truncated"].as_bool() != Some(t)
    {
        bail!("expected meta.truncated={t}");
    }
    if let Some(data) = expect.get("data") {
        subset_match(data, &env["data"], "data").map_err(|e| anyhow!("data mismatch at {e}"))?;
    }
    if let Some(save) = step.get("save").and_then(Value::as_object) {
        for (var, ptr) in save {
            let ptr = ptr
                .as_str()
                .ok_or_else(|| anyhow!("save values are JSON pointers"))?;
            let v = env
                .pointer(ptr)
                .ok_or_else(|| anyhow!("save: {ptr} not found in envelope"))?;
            vars.insert(var.clone(), v.clone());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_process_only_for_pids_this_scenario_launched() {
        let launched: std::collections::BTreeSet<u32> = [4242].into_iter().collect();
        let me = std::process::id();
        // Our own process was not launched by a launch step: refused before anything is looked up.
        let e = kill_launched(&json!({"kill_process": me, "image": "x.exe"}), &launched).unwrap_err();
        assert!(e.to_string().contains("not launched"), "{e}");
        assert!(
            kill_launched(&json!({"kill_process": 4242}), &launched).is_err(),
            "image is required"
        );
        assert!(kill_launched(&json!({"kill_process": "x", "image": "a"}), &launched).is_err());
        // A launched pid that now runs another image is a reused pid: never killed.
        let mine: std::collections::BTreeSet<u32> = [me].into_iter().collect();
        let e = kill_launched(
            &json!({"kill_process": me, "image": "Siemens.Automation.Portal.exe"}),
            &mine,
        )
        .unwrap_err();
        assert!(e.to_string().contains("not killed"), "{e}");
    }

    #[test]
    fn process_alive_checks_pid_and_image() {
        let me = std::process::id();
        assert!(check_process_alive(&json!({"process_alive": me, "for_s": 0})).is_ok());
        assert!(check_process_alive(&json!({"process_alive": me, "for_s": 0, "image": "nope.exe"})).is_err());
        assert!(check_process_alive(&json!({"process_alive": me, "for_s": 999})).is_err());
        assert!(check_process_alive(&json!({"process_alive": 0})).is_err());
    }
    #[test]
    fn diagnostics_expectations_match_code_and_text() {
        let env = json!({"ok": false, "diagnostics": [{"code": "d:pw", "message": "typed by a person"}]});
        let check = |want: Value| {
            let step = json!({"expect": {"diagnostics": [want]}});
            check_envelope("t", &step, &env, &mut BTreeMap::new(), &E2eOptions::default())
        };
        assert!(check(json!("d:pw")).is_ok());
        assert!(check(json!({"code": "d:pw", "contains": "by a person"})).is_ok());
        assert!(check(json!({"code": "d:pw", "contains": "cancelled"})).is_err());
        assert!(check(json!("d:other")).is_err());
    }

    #[test]
    fn pause_steps_are_bounded() {
        for bad in [json!(0), json!(MAX_PAUSE_S + 1), json!("5"), json!(-1)] {
            assert!(pause(&bad).is_err(), "{bad}");
        }
        assert!(pause(&json!(1)).is_ok());
    }

    #[test]
    fn normalize_export_strips_only_noise() {
        let raw = "\u{feff}<?xml version=\"1.0\"?>\r\n<Document>\r\n  <DocumentInfo>\r\n    <Created>x</Created>\r\n  </DocumentInfo>\r\n  <A Number=\"1\" />  \r\n</Document>\r\n\r\n";
        assert_eq!(
            normalize_export(raw),
            "<?xml version=\"1.0\"?>\n<Document>\n  <A Number=\"1\" />\n</Document>\n"
        );
        // Content differences survive normalization.
        assert_ne!(
            normalize_export("<A Number=\"1\" />"),
            normalize_export("<A Number=\"2\" />")
        );
        assert_eq!(normalize_export("a"), normalize_export("a\r\n"));
    }

    #[test]
    fn golden_paths_are_checked() {
        assert!(check_golden("../x.xml", "a").is_err());
        assert!(check_golden(r"tests\x.xml", "a").is_err());
        assert!(check_golden("tests/golden/does-not-exist/x.xml", "a").is_err());
    }

    #[test]
    fn parses_json_yaml_with_comments() {
        let v = parse_scenario("# hi\n{\"name\": \"x\",\n  # inner\n \"steps\": []}\n").unwrap();
        assert_eq!(v["name"], "x");
        assert!(parse_scenario("name: x").is_err());
    }

    #[test]
    fn subset_rules() {
        let actual = json!({"a": 1, "b": [{"n": "x", "k": 1}, {"n": "y"}], "c": "z"});
        assert!(subset_match(&json!({"a": 1}), &actual, "").is_ok());
        assert!(subset_match(&json!({"b": [{"n": "y"}]}), &actual, "").is_ok());
        assert!(subset_match(&json!({"b": [{"n": "q"}]}), &actual, "").is_err());
        let near = json!({"nodes": [{"path": "D/P", "kind": "x"}]});
        let e = subset_match(&json!({"nodes": [{"path": "D/P", "kind": "Device"}]}), &near, "").unwrap_err();
        assert!(
            e.contains(r#"closest actual element: {"kind":"x","path":"D/P"}"#),
            "{e}"
        );
        assert!(subset_match(&json!({"d": 1}), &actual, "").is_err());
        assert!(subset_match(&json!({"a": 2}), &actual, "").is_err());
    }

    #[test]
    fn substitutes_variables() {
        let mut vars = BTreeMap::new();
        vars.insert("id".to_owned(), json!("ab-1"));
        vars.insert("pid".to_owned(), json!(4242));
        vars.insert("flag".to_owned(), json!(true));
        let v = substitute(&json!({"u": "tia://exports/${id}", "n": [1, "${id}"]}), &vars);
        assert_eq!(v, json!({"u": "tia://exports/ab-1", "n": [1, "ab-1"]}));
        // A lone `${var}` keeps the saved JSON type; inside text it is rendered as text.
        let v = substitute(
            &json!({"pid": "${pid}", "ui": "${flag}", "s": "pid ${pid}", "x": "${nope}"}),
            &vars,
        );
        assert_eq!(
            v,
            json!({"pid": 4242, "ui": true, "s": "pid 4242", "x": "${nope}"})
        );
    }

    #[test]
    fn ui_option_forces_ui_launch_only() {
        let ui = E2eOptions {
            ui: true,
            ..E2eOptions::default()
        };
        let mut a = json!({"action": "launch", "ui": false});
        apply_ui("tia_session", &mut a, &ui);
        assert_eq!(a, json!({"action": "launch", "ui": true}));
        let mut a = json!({"action": "launch"});
        apply_ui("tia_session", &mut a, &ui);
        assert_eq!(a["ui"], true);
        let mut a = json!({"action": "status"});
        apply_ui("tia_session", &mut a, &ui);
        assert_eq!(a, json!({"action": "status"}));
        let mut a = json!({"action": "launch", "ui": false});
        apply_ui("tia_session", &mut a, &E2eOptions::default());
        assert_eq!(a["ui"], false);
    }

    #[test]
    fn ui_option_expects_window_closed_on_disconnect_only() {
        let ui = E2eOptions {
            ui: true,
            ..E2eOptions::default()
        };
        let step = json!({"tool": "tia_session", "args": {"action": "disconnect"}});
        let mut e = json!({"ok": true, "data": {"closed": "clean", "tia_pid": 1}});
        apply_ui_expect("tia_session", &step, &mut e, &ui);
        assert_eq!(e["data"]["closed"], "window_closed");
        let mut e = json!({"ok": true, "data": {"closed": "clean"}});
        apply_ui_expect("tia_session", &step, &mut e, &E2eOptions::default());
        assert_eq!(e["data"]["closed"], "clean");
        let detach = json!({"tool": "tia_session", "args": {"action": "detach"}});
        let mut e = json!({"ok": true, "data": {"closed": "detached"}});
        apply_ui_expect("tia_session", &detach, &mut e, &ui);
        assert_eq!(e["data"]["closed"], "detached");
    }

    #[test]
    fn tasklist_csv_rows_are_matched_by_pid_column() {
        let text = "\"Siemens.Automation.Portal.exe\",\"1234\",\"Console\",\"1\",\"812.004 K\"\r\n";
        assert_eq!(
            parse_tasklist_csv(text, 1234).as_deref(),
            Some("Siemens.Automation.Portal.exe")
        );
        assert_eq!(parse_tasklist_csv(text, 123), None);
        assert_eq!(parse_tasklist_csv(text, 1), None);
        // Localized "no tasks" message (no CSV row).
        let none =
            "Informazioni: nessuna attivita in esecuzione corrispondente ai\r\ncriteri specificati.\r\n";
        assert_eq!(parse_tasklist_csv(none, 1234), None);
    }

    #[test]
    fn process_gone_passes_for_an_exited_process() {
        let mut child = if cfg!(windows) {
            tia_supervisor::spawn::command("cmd")
                .args(["/d", "/c", "exit 0"])
                .spawn()
        } else {
            tia_supervisor::spawn::command("true").spawn()
        }
        .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        drop(child);
        // Also as a numeric string (a saved pid inside text).
        check_process_gone(&json!({"process_gone": pid, "within_s": 5})).unwrap();
        check_process_gone(&json!({"process_gone": pid.to_string(), "within_s": 5})).unwrap();
    }

    #[test]
    fn process_gone_fails_while_the_process_runs() {
        let me = std::process::id();
        assert!(running_process(me).unwrap().is_some());
        let e = check_process_gone(&json!({"process_gone": me, "within_s": 0})).unwrap_err();
        assert!(e.to_string().contains("still running"), "{e}");
        // Another image under that pid counts as gone (pid reused).
        check_process_gone(
            &json!({"process_gone": me, "within_s": 0, "image": "Siemens.Automation.Portal.exe"}),
        )
        .unwrap();
    }

    #[test]
    fn process_gone_validates_its_arguments() {
        for bad in [
            json!({"process_gone": "${tia_pid}"}),
            json!({"process_gone": 0}),
            json!({"process_gone": -1}),
            json!({"process_gone": 1, "within_s": PROCESS_GONE_MAX_WITHIN_S + 1}),
            json!({"process_gone": 1, "within_s": "5"}),
        ] {
            assert!(check_process_gone(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn process_gone_step_runs_without_a_tool_call() {
        // An unsaved `${tia_pid}` stays text and fails validation: the step is evaluated by the
        // runner itself (no `tool` needed) after variable substitution.
        let mut vars = BTreeMap::new();
        vars.insert("tia_pid".to_owned(), json!(std::process::id()));
        let step = substitute(&json!({"process_gone": "${tia_pid}", "within_s": 0}), &vars);
        assert_eq!(step["process_gone"], json!(std::process::id()));
        assert!(check_process_gone(&step).is_err());
    }

    fn arg_after<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].as_str())
            .collect()
    }

    #[test]
    fn server_args_fake_and_real() {
        let scenario = json!({"mode": "edit", "fake_args": ["--dialog-block"], "timeout_scale": 0.5, "allowed_targets": ["plcsim:s"]});
        let data = Path::new("d");
        let roots = vec![PathBuf::from("r1"), PathBuf::from("r2")];
        let fake = server_args(&scenario, &E2eOptions::default(), data, &roots).unwrap();
        assert!(fake.contains(&"--fake".to_owned()));
        assert!(fake.contains(&"--fake-arg=--dialog-block".to_owned()));
        assert_eq!(arg_after(&fake, "--mode"), ["edit"]);
        assert_eq!(arg_after(&fake, "--allowed-root"), ["r1", "r2"]);
        assert!(fake.contains(&"--timeout-scale=0.5".to_owned()));
        assert!(fake.contains(&"--allowed-target=plcsim:s".to_owned()));

        let opts = E2eOptions {
            worker: Some(PathBuf::from("Worker.V21.exe")),
            mode: Some("readonly".to_owned()),
            timeout_scale: Some(2.0),
            ..E2eOptions::default()
        };
        let real = server_args(&scenario, &opts, data, &roots).unwrap();
        assert!(!real.contains(&"--fake".to_owned()));
        assert!(!real.iter().any(|a| a.starts_with("--fake-arg")));
        assert_eq!(arg_after(&real, "--worker").len(), 1);
        assert!(arg_after(&real, "--worker")[0].ends_with("Worker.V21.exe"));
        assert_eq!(arg_after(&real, "--mode"), ["readonly"]);
        assert!(real.contains(&"--timeout-scale=2".to_owned()));

        // --auto-worker: the server discovers its worker (ADR-0017): neither --worker nor --fake.
        let auto = E2eOptions {
            auto_worker: true,
            ..E2eOptions::default()
        };
        assert!(auto.is_real());
        let a = server_args(&scenario, &auto, data, &roots).unwrap();
        assert!(
            !a.iter()
                .any(|x| x == "--fake" || x == "--worker" || x.starts_with("--fake-arg"))
        );
        assert_eq!(arg_after(&a, "--allowed-root"), ["r1", "r2"]);

        let bad = E2eOptions {
            timeout_scale: Some(0.0),
            ..E2eOptions::default()
        };
        assert!(server_args(&scenario, &bad, data, &roots).is_err());
    }

    #[test]
    fn args_files_load_text_and_refuse_escapes() {
        let mut args = json!({"action": "x"});
        let step = json!({"args_files": {"doc": "Cargo.toml"}});
        args_from_files(&step, &mut args).unwrap();
        assert!(args["doc"].as_str().unwrap().contains("[package]"));
        for bad in ["../Cargo.toml", "/etc/passwd", "a\\b", "C:x", "nope/missing.txt"] {
            let step = json!({"args_files": {"doc": bad}});
            assert!(args_from_files(&step, &mut args).is_err(), "{bad}");
        }
        let step = json!({"concurrent": [{"tool": "x"}]});
        assert!(step.get("concurrent").is_some());
        assert_eq!(
            unset_variable(&json!({"args": {"a": "${snap}"}})).as_deref(),
            Some("snap")
        );
        assert_eq!(unset_variable(&json!({"args": {"a": "plain"}})), None);
    }
}
