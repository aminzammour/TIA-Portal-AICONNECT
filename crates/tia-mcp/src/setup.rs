//! `tia-mcp setup` (ADR-0017): checks the machine, installs the worker shipped in the portable folder
//! into the stable per-user path, and connects a coding agent by writing (or printing) its MCP
//! configuration.
//!
//! The system is only read (registry, group membership, files). The only writes are tia-mcp's own
//! worker folder (`%LOCALAPPDATA%\tia-mcp\workers\<Ver>\`, unless `--no-install`) and the client
//! configuration file chosen with `--client`. Fixes that need an administrator (Openness group,
//! AllowList) are printed as commands for the user to run; setup never elevates.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tia_policy::Mode;
use tia_supervisor::TiaVersion;

use crate::client_config::{self, Client, Outcome, Scope, ServerCommand};
use crate::discover::{
    self, AllowState, SystemProbe, WorkerFound, WorkerSource, installed_workers_dir, worker_exe_name,
};
use crate::local::OPENNESS_GROUP;

/// Options of `tia-mcp setup`.
#[derive(Debug, Clone, clap::Args)]
pub struct SetupArgs {
    /// Coding agent to configure: writes its MCP configuration (print = only show it).
    #[arg(long, value_enum)]
    pub client: Option<Client>,
    /// project = configuration in the project folder (--dir), user = in your profile.
    /// Default: project (codex: user).
    #[arg(long, value_enum)]
    pub scope: Option<Scope>,
    /// Permission mode written into YOUR configuration %LOCALAPPDATA%\tia-mcp\config.toml (ADR-0029; every
    /// server that follows it, running ones included, within a second). Without it the configured mode stays.
    #[arg(long, value_parser = parse_mode)]
    pub mode: Option<Mode>,
    /// Edit strategy written into config.toml (ADR-0020; read at server start): direct = writes change the
    /// open project (TIA undo, no auto-save); copy = writes go to a working copy.
    #[arg(long, value_parser = parse_strategy)]
    pub edit_strategy: Option<tia_policy::EditStrategy>,
    /// Online target added to config.toml (repeatable or comma separated): plcsim:<instance> or
    /// device:<ip>/<pn_name>. Targets already configured are kept (remove one with `tia-mcp config
    /// remove-target`).
    #[arg(long = "allowed-target", value_name = "TARGET", value_delimiter = ',')]
    pub allowed_targets: Vec<String>,
    /// Keep --mode / --edit-strategy / --allowed-target already in the client entry there instead of moving
    /// them into config.toml (they then fix that client's servers against config.toml).
    #[arg(long)]
    pub keep_args: bool,
    /// Allowed project root written into the client configuration (repeatable; default: the TIA
    /// projects folder Documents\Automation and the working-copy folder).
    #[arg(long = "allowed-root", value_name = "DIR")]
    pub allowed_roots: Vec<PathBuf>,
    /// TIA version to set up (default: the highest installed one that has a worker).
    #[arg(long)]
    pub tia_version: Option<String>,
    /// Project folder for --scope project (default: the current directory).
    #[arg(long, value_name = "DIR")]
    pub dir: Option<PathBuf>,
    /// Do not install/update the worker into %LOCALAPPDATA%\tia-mcp\workers.
    #[arg(long)]
    pub no_install: bool,
    /// Replace an installed worker host exe that differs from the shipped one (TIA then asks for
    /// Openness approval again, or the AllowList entry must be renewed).
    #[arg(long)]
    pub update_host: bool,
    /// Machine-readable output (JSON on stdout); never opens the folder dialog.
    #[arg(long)]
    pub json: bool,
    /// Do not open the folder selection dialog: keep the configured project folders (or the default).
    #[arg(long)]
    pub no_gui: bool,
    /// Only change the project folder(s) of an already configured client: opens the folder dialog and
    /// updates the client configuration (needs --client; skips the worker install).
    #[arg(long, requires = "client")]
    pub change_folder: bool,
    /// Only show what setup would do: run the checks, install nothing, write no client configuration
    /// (used for the preview of tia-mcp-control, ADR-0024).
    #[arg(long)]
    pub dry_run: bool,
}

/// Title of the folder dialog.
pub const PICKER_TITLE: &str =
    "tia-mcp: choose the TIA projects folder(s) the agent may open (Ctrl+click for several)";

/// Native folder selection dialog (only in interactive `tia-mcp setup`, ADR-0017; never in the server).
pub trait FolderPicker {
    /// The chosen folders; `None` when the dialog was cancelled or could not be shown.
    fn pick(&self, title: &str, initial: &Path) -> Option<Vec<PathBuf>>;
}

/// The Windows folder dialog (IFileOpenDialog with FOS_PICKFOLDERS, through `rfd`).
#[derive(Debug, Default, Clone, Copy)]
pub struct NativePicker;

impl FolderPicker for NativePicker {
    #[cfg(windows)]
    fn pick(&self, title: &str, initial: &Path) -> Option<Vec<PathBuf>> {
        let mut d = rfd::FileDialog::new().set_title(title);
        if initial.is_dir() {
            d = d.set_directory(initial);
        }
        d.pick_folders()
    }
    #[cfg(not(windows))]
    fn pick(&self, _title: &str, _initial: &Path) -> Option<Vec<PathBuf>> {
        None
    }
}

/// Whether setup may open a dialog: Windows, a terminal on stdin and stdout, not CI, no --json / --no-gui.
pub fn interactive(args: &SetupArgs) -> bool {
    use std::io::IsTerminal;
    cfg!(windows)
        && !args.no_gui
        && !args.json
        && std::env::var_os("CI").is_none()
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
}

fn parse_mode(s: &str) -> Result<Mode, String> {
    s.parse::<Mode>().map_err(|e| e.to_string())
}

fn parse_strategy(s: &str) -> Result<tia_policy::EditStrategy, String> {
    s.parse::<tia_policy::EditStrategy>().map_err(|e| e.to_string())
}

/// Everything setup reads from its environment (injected in tests).
pub struct SetupEnv<'a> {
    pub probe: &'a dyn SystemProbe,
    /// Path of this executable (written into client configurations).
    pub exe: PathBuf,
    /// `workers\` next to the executable.
    pub portable_dir: Option<PathBuf>,
    /// `%LOCALAPPDATA%\tia-mcp\workers`.
    pub installed_dir: PathBuf,
    /// Current directory (default project folder).
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
    /// `scripts\openness-allowlist.ps1` if shipped (portable folder or checkout).
    pub allowlist_script: Option<PathBuf>,
    /// Folder dialog; `None` = not interactive (or --no-gui / --json).
    pub picker: Option<&'a dyn FolderPicker>,
    /// tia-mcp's data dir: `config.toml` lives there (ADR-0029).
    pub data_dir: PathBuf,
}

/// The data dir setup and the control app use: `TIA_MCP_DATA_DIR`, else `%LOCALAPPDATA%\tia-mcp`.
pub fn default_data_dir_from_env() -> PathBuf {
    std::env::var_os("TIA_MCP_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(crate::config::default_data_dir)
}

impl<'a> SetupEnv<'a> {
    /// The real environment.
    pub fn real(
        probe: &'a dyn SystemProbe,
        picker: Option<&'a dyn FolderPicker>,
    ) -> anyhow::Result<SetupEnv<'a>> {
        let exe = std::env::current_exe()?;
        let exe = std::path::absolute(&exe).unwrap_or(exe);
        let script = exe.parent().and_then(|d| {
            d.ancestors()
                .map(|a| a.join("scripts").join("openness-allowlist.ps1"))
                .find(|p| p.is_file())
        });
        Ok(SetupEnv {
            probe,
            portable_dir: exe.parent().map(|d| d.join(discover::WORKERS_DIR)),
            exe,
            installed_dir: installed_workers_dir(),
            cwd: std::env::current_dir()?,
            home: discover::home_dir(),
            codex_home: std::env::var_os("CODEX_HOME").map(PathBuf::from),
            allowlist_script: script,
            picker,
            data_dir: default_data_dir_from_env(),
        })
    }
}

/// Status of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// Works, but with a caveat (e.g. TIA will show the approval prompt once).
    Warn,
    /// Blocks using TIA through tia-mcp.
    Fail,
    /// Optional component.
    Info,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Fail => "fail",
            Status::Info => "info",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Check {
    pub id: &'static str,
    pub status: Status,
    pub message: String,
    pub fix: Option<String>,
}

impl Check {
    fn new(id: &'static str, status: Status, message: impl Into<String>) -> Check {
        Check {
            id,
            status,
            message: message.into(),
            fix: None,
        }
    }
    fn fix(mut self, f: impl Into<String>) -> Check {
        self.fix = Some(f.into());
        self
    }
    fn to_json(&self) -> Value {
        json!({"id": self.id, "status": self.status.as_str(), "message": self.message, "fix": self.fix})
    }
}

/// The whole result (rendered as text or JSON).
#[derive(Debug, Clone)]
pub struct Report {
    pub checks: Vec<Check>,
    pub install: Vec<String>,
    pub worker: Option<WorkerFound>,
    pub command: ServerCommand,
    pub client: Option<Value>,
    /// config.toml (ADR-0029): file, action, diff, migrated arguments.
    pub config: Option<Value>,
    pub next_steps: Vec<String>,
}

impl Report {
    /// Exit code: 0 unless a check failed.
    pub fn ok(&self) -> bool {
        self.checks.iter().all(|c| c.status != Status::Fail)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "ok": self.ok(),
            "exe": self.command.command,
            "checks": self.checks.iter().map(Check::to_json).collect::<Vec<_>>(),
            "install": self.install,
            "worker": self.worker.as_ref().map(|w| json!({
                "tia_version": w.version.as_str(),
                "exe": w.exe.display().to_string(),
                "source": w.source.as_str(),
            })),
            "server_command": {"command": self.command.command, "args": self.command.args},
            "client": self.client,
            "config": self.config,
            "next_steps": self.next_steps,
        })
    }

    pub fn to_text(&self) -> String {
        let mut s = String::from("tia-mcp setup\n\nChecks:\n");
        for c in &self.checks {
            s.push_str(&format!("  [{:<4}] {}\n", c.status.as_str(), c.message));
            if let Some(f) = &c.fix {
                s.push_str(&format!("         fix: {f}\n"));
            }
        }
        if !self.install.is_empty() {
            s.push_str("\nWorker install:\n");
            for l in &self.install {
                s.push_str(&format!("  {l}\n"));
            }
        }
        if let Some(c) = &self.config {
            s.push_str(&format!(
                "\nYour settings ({} {}):\n",
                c["action"].as_str().unwrap_or(""),
                c["file"].as_str().unwrap_or("")
            ));
            for l in c["diff"].as_array().into_iter().flatten() {
                s.push_str(&format!("  {}\n", l.as_str().unwrap_or("")));
            }
            if c["action"] != "unchanged" {
                s.push_str(
                    "  running servers that follow config.toml apply mode and online targets within a second\n",
                );
            }
        }
        s.push_str(&format!("\nServer command:\n  {}\n", self.command.display_line()));
        if let Some(c) = &self.client {
            s.push_str(&format!("\nClient {}:\n", c["client"].as_str().unwrap_or("?")));
            if let Some(f) = c["file"].as_str() {
                s.push_str(&format!("  {} {}\n", c["action"].as_str().unwrap_or(""), f));
            }
            for l in c["diff"].as_array().into_iter().flatten() {
                s.push_str(&format!("  {}\n", l.as_str().unwrap_or("")));
            }
            if let Some(b) = c["backup"].as_str() {
                s.push_str(&format!("  backup: {b}\n"));
            }
            if let Some(e) = c["error"].as_str() {
                s.push_str(&format!("  ERROR: {e}\n  add this entry by hand:\n"));
            }
            for cmd in c["commands"].as_array().into_iter().flatten() {
                s.push_str(&format!("  run: {}\n", cmd.as_str().unwrap_or("")));
            }
            if let Some(sn) = c["snippets"].as_object() {
                for (name, text) in sn {
                    s.push_str(&format!("\n  --- {name} ---\n"));
                    for l in text.as_str().unwrap_or("").lines() {
                        s.push_str(&format!("  {l}\n"));
                    }
                }
            } else if let Some(sn) = c["snippet"].as_str()
                && (c["file"].is_null() || c["error"].is_string())
            {
                for l in sn.lines() {
                    s.push_str(&format!("  {l}\n"));
                }
            }
            if let Some(t) = c["timeout_hint"].as_str() {
                s.push_str(&format!("  timeout: {t}\n"));
            }
        }
        if !self.next_steps.is_empty() {
            s.push_str("\nNext steps:\n");
            for (i, n) in self.next_steps.iter().enumerate() {
                s.push_str(&format!("  {}. {n}\n", i + 1));
            }
        }
        s
    }
}

/// Copy the shipped worker of one version into the installed folder: the host exe only when missing
/// (or with `update_host`), every other file when its content differs. Never a `Siemens.*` file.
pub fn install_worker(
    portable: &Path,
    installed: &Path,
    version: TiaVersion,
    update_host: bool,
) -> Result<Vec<String>, String> {
    let host = worker_exe_name(version);
    let mut log = Vec::new();
    let mut names: Vec<String> = std::fs::read_dir(portable)
        .map_err(|e| format!("cannot read {}: {e}", portable.display()))?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    if let Some(s) = names
        .iter()
        .find(|n| n.to_ascii_lowercase().starts_with("siemens."))
    {
        return Err(format!(
            "refusing to install {s}: Siemens assemblies are resolved from the TIA installation, never shipped"
        ));
    }
    std::fs::create_dir_all(installed).map_err(|e| format!("cannot create {}: {e}", installed.display()))?;
    // Host config (Worker.V21.exe.config) follows the host.
    let host_cfg = format!("{host}.config");
    let src_host = portable.join(&host);
    let dst_host = installed.join(&host);
    let src_sha = discover::sha256_file(&src_host);
    let dst_sha = discover::sha256_file(&dst_host);
    let host_changed = src_sha != dst_sha;
    let mut copy_host = false;
    match (&dst_sha, host_changed) {
        (None, _) => {
            copy_host = true;
            log.push(format!("{host}: installed (first install; TIA will ask for Openness approval once, see the AllowList check)"));
        }
        (Some(_), false) => log.push(format!("{host}: unchanged (approval / AllowList entry stays valid)")),
        (Some(_), true) if update_host => {
            copy_host = true;
            log.push(format!(
                "{host}: REPLACED (--update-host): the next TIA connection asks for Openness approval again unless the AllowList entry is renewed"
            ));
        }
        (Some(_), true) => log.push(format!(
            "{host}: the shipped host differs from the installed one; keeping the installed host so the Openness approval stays valid (pass --update-host to replace it)"
        )),
    }
    for n in &names {
        let is_host = n.eq_ignore_ascii_case(&host) || n.eq_ignore_ascii_case(&host_cfg);
        if is_host && !copy_host {
            continue;
        }
        let src = portable.join(n);
        let dst = installed.join(n);
        if !is_host && discover::sha256_file(&src) == discover::sha256_file(&dst) {
            continue;
        }
        std::fs::copy(&src, &dst).map_err(|e| {
            format!(
                "cannot copy {} to {}: {e} (close the coding agents that use tia-mcp, then run setup again)",
                src.display(),
                dst.display()
            )
        })?;
        if !is_host {
            log.push(format!("{n}: updated"));
        }
    }
    Ok(log)
}

fn group_check(group: &Value, user: Option<&str>) -> Check {
    let user = user.unwrap_or("<DOMAIN\\user>");
    let add = format!(
        "as administrator: net localgroup \"{OPENNESS_GROUP}\" \"{user}\" /add  - then sign out and sign in again"
    );
    match (group["in_token"].as_bool(), group["in_local_group"].as_bool()) {
        (Some(true), _) => Check::new(
            "openness_group",
            Status::Ok,
            format!("user is in \"{OPENNESS_GROUP}\" (active in this logon)"),
        ),
        (_, Some(true)) => Check::new(
            "openness_group",
            Status::Fail,
            format!("user is a member of \"{OPENNESS_GROUP}\" but this logon does not have it yet"),
        )
        .fix("sign out and sign in again (or restart Windows)"),
        (Some(false), _) => Check::new(
            "openness_group",
            Status::Fail,
            format!("user is not in the local group \"{OPENNESS_GROUP}\" (Openness refuses access)"),
        )
        .fix(add),
        _ => Check::new(
            "openness_group",
            if cfg!(windows) { Status::Warn } else { Status::Info },
            format!("membership of \"{OPENNESS_GROUP}\" could not be checked"),
        )
        .fix(add),
    }
}

/// Run setup against `env`. Writes only the installed worker folder and the client file.
pub fn run(args: &SetupArgs, env: &SetupEnv<'_>) -> Report {
    let mut checks = Vec::new();
    let mut next = Vec::new();

    // 1. TIA installations.
    let installed = discover::installed_versions(env.probe);
    let installed_versions: Option<Vec<TiaVersion>> = installed
        .as_ref()
        .ok()
        .map(|v| v.iter().map(|i| i.version).collect());
    checks.push(match &installed {
        Ok(v) if v.is_empty() => Check::new(
            "tia_installed",
            Status::Fail,
            "no TIA Portal Openness installation found",
        )
        .fix("install TIA Portal V21 with the \"TIA Openness\" option (Siemens setup)"),
        Ok(v) => Check::new(
            "tia_installed",
            Status::Ok,
            format!(
                "TIA Portal installed: {}",
                v.iter()
                    .map(|i| i.version.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        Err(e) => Check::new(
            "tia_installed",
            Status::Fail,
            format!("TIA Portal installations not readable: {e}"),
        ),
    });

    // 2. Openness group.
    let group = discover::group_status(env.probe);
    let (user, _, _) = env.probe.group_outputs();
    checks.push(group_check(&group, user.as_deref()));

    // 3. Install the shipped worker(s) into the stable folder.
    let mut install = Vec::new();
    let requested = match args.tia_version.as_deref().map(str::parse::<TiaVersion>) {
        Some(Ok(v)) => Some(v),
        Some(Err(e)) => {
            checks.push(Check::new("worker", Status::Fail, e.message.clone()).fix("use --tia-version V21"));
            None
        }
        None => None,
    };
    let portable_found = env
        .portable_dir
        .as_deref()
        .map(|p| discover::find_workers(&[(WorkerSource::Portable, p.to_path_buf())]))
        .unwrap_or_default();
    if !args.no_install && !args.change_folder {
        if portable_found.is_empty() {
            install.push(format!(
                "no worker shipped next to this tia-mcp.exe ({}): nothing to install",
                env.portable_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ));
        }
        for w in &portable_found {
            if requested.is_some_and(|r| r != w.version) {
                continue;
            }
            if let Some(inst) = &installed_versions
                && !inst.contains(&w.version)
            {
                install.push(format!(
                    "{}: TIA {} not installed, worker not installed",
                    w.version, w.version
                ));
                continue;
            }
            let src = w.exe.parent().unwrap_or(Path::new("."));
            let dst = env.installed_dir.join(w.version.as_str());
            if args.dry_run {
                let host = worker_exe_name(w.version);
                let files = discover::differing_files(src, &dst, &host);
                install.push(format!(
                    "{} -> {} (dry run, nothing copied): {}",
                    w.version,
                    dst.display(),
                    if !dst.join(&host).is_file() {
                        "would install the worker".to_owned()
                    } else if files.is_empty() {
                        "up to date".to_owned()
                    } else {
                        format!("would update {}", files.join(", "))
                    }
                ));
                continue;
            }
            match install_worker(src, &dst, w.version, args.update_host) {
                Ok(lines) => {
                    install.push(format!("{} -> {}", w.version, dst.display()));
                    install.extend(lines.into_iter().map(|l| format!("  {l}")));
                }
                Err(e) => checks.push(Check::new("worker_install", Status::Fail, e)),
            }
        }
    }

    // 4. Worker selection (same rule as the server at start-up).
    let dirs = discover::search_dirs(&env.installed_dir, env.portable_dir.as_deref());
    let found = discover::find_workers(&dirs);
    let worker = match discover::select_worker(&found, installed_versions.as_deref(), requested, &dirs) {
        Ok(sel) => {
            let mut c = Check::new(
                "worker",
                Status::Ok,
                format!(
                    "worker {} ({}): {}",
                    sel.chosen.version,
                    sel.chosen.source.as_str(),
                    sel.chosen.exe.display()
                ),
            );
            if sel.chosen.source == WorkerSource::Portable && !args.no_install {
                c.status = Status::Warn;
                c.fix =
                    Some("run setup without --no-install so the worker runs from the stable folder".into());
            }
            checks.push(c);
            for n in &sel.notes {
                checks.push(Check::new("worker_note", Status::Warn, n.clone()));
            }
            Some(sel.chosen)
        }
        Err(e) => {
            checks.push(Check::new("worker", Status::Fail, e.message).fix(e.hint));
            None
        }
    };

    // 5. Openness AllowList (read only).
    if let Some(w) = &worker {
        match discover::expected_entry(&w.exe) {
            None => checks.push(Check::new(
                "allowlist",
                Status::Warn,
                format!("cannot read {}", w.exe.display()),
            )),
            Some(exp) => {
                let state = discover::allow_state(&exp, env.probe.allowlist_registry().as_deref());
                let script_fix = match &env.allowlist_script {
                    Some(s) => format!(
                        "either answer \"Yes to all\" in the TIA Openness prompt at the first connection, or run once as \
                         administrator: powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\" -Exe \"{}\"",
                        s.display(),
                        exp.path
                    ),
                    None => "answer \"Yes to all\" in the TIA Openness prompt at the first connection (it creates the \
                             AllowList entry for this exe)"
                        .to_owned(),
                };
                checks.push(match state {
                    AllowState::Allowed => Check::new(
                        "allowlist",
                        Status::Ok,
                        "worker is in the Openness AllowList (no approval prompt)",
                    ),
                    AllowState::Outdated => Check::new(
                        "allowlist",
                        Status::Warn,
                        "the Openness AllowList has entries for this path but for another build: TIA will ask for approval once",
                    )
                    .fix(script_fix),
                    AllowState::Missing => Check::new(
                        "allowlist",
                        Status::Warn,
                        "worker is not in the Openness AllowList: TIA will ask for approval at the first connection",
                    )
                    .fix(script_fix),
                    AllowState::Unknown => Check::new(
                        "allowlist",
                        if cfg!(windows) { Status::Warn } else { Status::Info },
                        "the Openness AllowList could not be read (no entries yet, or no access)",
                    )
                    .fix(script_fix),
                });
            }
        }
    }

    // 6. PLCSIM Advanced (optional).
    checks.push(match env.probe.plcsim_advanced() {
        Some(p) => Check::new(
            "plcsim_advanced",
            Status::Ok,
            format!("S7-PLCSIM Advanced runtime API found ({})", p.display()),
        ),
        None => Check::new(
            "plcsim_advanced",
            Status::Info,
            "S7-PLCSIM Advanced not found (optional: only for tia_plcsim / online tests)",
        ),
    });

    // 7. Settings (ADR-0029). Mode, edit strategy and online targets are the person's settings in
    // config.toml (shared by every server of this user); the client entry keeps only what belongs to that
    // client (TIA version, project folders) and every argument tia-mcp does not manage, verbatim. Explicit
    // flags change config.toml; settings found in an existing client entry are moved there (unless
    // --keep-args, or config.toml already says something else: then they stay and setup says why).
    let existing = args
        .client
        .and_then(|c| client_target(c, args, env).2)
        .and_then(|t| client_config::existing_args(&t))
        .map(|a| client_config::parse_server_args(&a))
        .unwrap_or_default();
    let plan = plan_config(args, env, &existing, &mut checks);
    let mut cmd_args = plan.client_args.clone();
    let version = requested
        .map(|v| v.as_str().to_owned())
        .or(existing.tia_version.clone());
    if let Some(v) = version {
        cmd_args.push("--tia-version".to_owned());
        cmd_args.push(v);
    }
    let default_roots = discover::default_project_roots(env.home.as_deref());
    let (roots, how) = project_roots(args, env, &existing.allowed_roots, &default_roots);
    let shown: Vec<String> = if roots.is_empty() {
        default_roots
            .iter()
            .map(|r| format!("{} (default)", r.display()))
            .collect()
    } else {
        roots.clone()
    };
    checks.push(Check::new(
        "projects_folder",
        if how == "cancelled" {
            Status::Warn
        } else {
            Status::Ok
        },
        format!(
            "project folder(s) the agent may open ({how}): {}; the working-copy folder is always allowed",
            if shown.is_empty() {
                "none besides the working copies".to_owned()
            } else {
                shown.join("; ")
            }
        ),
    ));
    if args.change_folder && env.picker.is_none() && args.allowed_roots.is_empty() {
        checks.push(
            Check::new(
                "projects_folder",
                Status::Fail,
                "--change-folder needs the folder dialog (interactive terminal)",
            )
            .fix("run it from a terminal without --no-gui / --json, or pass --allowed-root <DIR>"),
        );
    }
    for r in &roots {
        cmd_args.push("--allowed-root".to_owned());
        cmd_args.push(r.clone());
    }
    cmd_args.extend(existing.other.iter().cloned());
    let command = ServerCommand {
        command: env.exe.display().to_string(),
        args: cmd_args,
    };
    // config.toml first: a server started from the new client entry must find it.
    let config = apply_config(&plan, args, &mut checks);
    let client = args
        .client
        .map(|c| configure_client(c, args, env, &command, &mut checks));

    if checks.iter().any(|c| c.status == Status::Fail) {
        next.push("fix the [fail] items above, then run this setup again".to_owned());
    }
    match args.client {
        None => next.push(
            "connect your coding agent: tia-mcp setup --client claude-code|cursor|vscode|codex|gemini|opencode (or print)".to_owned(),
        ),
        Some(Client::Print) => next.push("add the server command above to your MCP client".to_owned()),
        Some(Client::OpenCode) => next.push(
            "restart OpenCode; check the connection with `opencode mcp list` (it must show tia connected) or, in the \
             TUI, /mcps"
                .to_owned(),
        ),
        Some(_) => next.push("restart (or reload MCP servers in) your coding agent; the server is called \"tia\"".to_owned()),
    }
    next.push(
        "ask the agent e.g. \"list the TIA Portal installations\" (tia_server action=list_installations). Writes need mode \
         edit, online actions mode online: change it at any time, also for running servers and without restarting, in \
         tia-mcp-control or with `tia-mcp config set mode edit|online` (`tia-mcp config add-target plcsim:<instance>` \
         for online targets)"
            .to_owned(),
    );
    Report {
        checks,
        install,
        worker,
        command,
        client,
        config,
        next_steps: next,
    }
}

/// What setup does with config.toml and which policy arguments stay in the client entry (ADR-0029).
#[derive(Debug, Clone, Default)]
pub struct ConfigPlan {
    pub path: PathBuf,
    /// The configuration before (`None`: no file).
    pub before: Option<String>,
    /// The configuration to write (`None`: nothing to write, e.g. a file that cannot be read).
    pub after: Option<crate::user_config::UserConfig>,
    /// Policy arguments that stay in the client entry.
    pub client_args: Vec<String>,
    /// Arguments moved from the client entry into config.toml.
    pub migrated: Vec<String>,
}

fn plan_config(
    args: &SetupArgs,
    env: &SetupEnv<'_>,
    existing: &client_config::ServerSettings,
    checks: &mut Vec<Check>,
) -> ConfigPlan {
    use crate::user_config::{self as uc, UserConfig};
    let path = uc::config_path(&env.data_dir);
    let before = std::fs::read_to_string(&path).ok();
    let mut plan = ConfigPlan {
        path: path.clone(),
        before: before.clone(),
        ..ConfigPlan::default()
    };
    // Explicit targets must be valid.
    let mut explicit_targets = Vec::new();
    for t in &args.allowed_targets {
        match uc::normalize_target(t) {
            Ok(n) => explicit_targets.push(n),
            Err(e) => checks.push(
                Check::new("config", Status::Fail, format!("--allowed-target {t}: {e}"))
                    .fix("use plcsim:<instance> or device:<ip>/<pn_name>"),
            ),
        }
    }
    if explicit_targets.len() != args.allowed_targets.len() {
        // A wrong target: change nothing (config.toml untouched, the client entry keeps its arguments).
        if let Some(m) = &existing.mode {
            plan.client_args.extend(["--mode".to_owned(), m.clone()]);
        }
        if let Some(s) = &existing.edit_strategy {
            plan.client_args.extend(["--edit-strategy".to_owned(), s.clone()]);
        }
        for t in &existing.allowed_targets {
            plan.client_args
                .extend(["--allowed-target".to_owned(), t.clone()]);
        }
        return plan;
    }
    let current = match uc::load(&path) {
        Ok(c) => c.unwrap_or_default(),
        Err(e) => {
            // Never rewrite a file the person must fix; keep everything in the client entry instead.
            checks.push(
                Check::new("config", Status::Fail, format!("cannot read {e}")).fix(format!(
                    "fix or delete {} by hand, then run setup again",
                    path.display()
                )),
            );
            let mode = args.mode.map(|m| m.as_str().to_owned()).or(existing.mode.clone());
            if let Some(m) = mode {
                plan.client_args.extend(["--mode".to_owned(), m]);
            }
            let s = args
                .edit_strategy
                .map(|s| s.as_str().to_owned())
                .or(existing.edit_strategy.clone());
            if let Some(s) = s {
                plan.client_args.extend(["--edit-strategy".to_owned(), s]);
            }
            for t in existing.allowed_targets.iter().chain(&explicit_targets) {
                plan.client_args
                    .extend(["--allowed-target".to_owned(), t.clone()]);
            }
            return plan;
        }
    };
    let mut next: UserConfig = current.clone();
    let migrate = args.client.is_some() && !args.keep_args;
    let mut keep = |flag: &str, value: &str, why: Option<String>, plan: &mut ConfigPlan| {
        plan.client_args.extend([flag.to_owned(), value.to_owned()]);
        if let Some(why) = why {
            checks.push(Check::new("config", Status::Warn, why).fix(format!(
                "to follow config.toml, run setup again with {flag} <value> (the value goes into config.toml and the \
                 argument is removed), or remove {flag} from the client entry"
            )));
        }
    };
    // Mode.
    match (args.mode, existing.mode.as_deref()) {
        (Some(m), old) => {
            next.mode = Some(m);
            if let Some(old) = old {
                plan.migrated
                    .push(format!("--mode {old} replaced by mode = \"{m}\" in config.toml"));
            }
        }
        (None, Some(old)) => match old.parse::<Mode>() {
            Ok(m) if migrate && current.mode.is_none_or(|c| c == m) => {
                next.mode = Some(m);
                plan.migrated.push(format!("--mode {old}"));
            }
            Ok(m) if migrate => keep(
                "--mode",
                old,
                Some(format!(
                    "the client entry fixes --mode {m} while config.toml says mode = \"{}\": the argument is kept \
                     (it wins for this client)",
                    current.mode.unwrap_or_default()
                )),
                &mut plan,
            ),
            _ => keep("--mode", old, None, &mut plan),
        },
        (None, None) => {}
    }
    // Edit strategy.
    match (args.edit_strategy, existing.edit_strategy.as_deref()) {
        (Some(s), old) => {
            next.edit_strategy = Some(s);
            if let Some(old) = old {
                plan.migrated.push(format!(
                    "--edit-strategy {old} replaced by edit_strategy = \"{s}\" in config.toml"
                ));
            }
        }
        (None, Some(old)) => match old.parse::<tia_policy::EditStrategy>() {
            Ok(s) if migrate && current.edit_strategy.is_none_or(|c| c == s) => {
                next.edit_strategy = Some(s);
                plan.migrated.push(format!("--edit-strategy {old}"));
            }
            Ok(s) if migrate => keep(
                "--edit-strategy",
                old,
                Some(format!(
                    "the client entry fixes --edit-strategy {s} while config.toml says edit_strategy = \"{}\": the \
                     argument is kept",
                    current.edit_strategy.unwrap_or_default()
                )),
                &mut plan,
            ),
            _ => keep("--edit-strategy", old, None, &mut plan),
        },
        (None, None) => {}
    }
    // Online targets: never dropped. Explicit ones are added; those of the client entry are moved (added to
    // the list of config.toml) unless --keep-args.
    let mut targets = current.allowed_targets.clone().unwrap_or_default();
    let add = |t: &str, targets: &mut Vec<String>| {
        if let Ok(n) = uc::normalize_target(t)
            && !targets.contains(&n)
        {
            targets.push(n);
        }
    };
    for t in &explicit_targets {
        add(t, &mut targets);
    }
    for t in &existing.allowed_targets {
        if migrate && uc::normalize_target(t).is_ok() {
            add(t, &mut targets);
            plan.migrated.push(format!("--allowed-target {t}"));
        } else {
            plan.client_args
                .extend(["--allowed-target".to_owned(), t.clone()]);
        }
    }
    if !targets.is_empty() || current.allowed_targets.is_some() {
        next.allowed_targets = Some(targets);
    }
    if existing
        .other
        .iter()
        .any(|a| a == "--online-allowlist" || a.starts_with("--online-allowlist="))
    {
        checks.push(Check::new(
            "config",
            Status::Info,
            "the client entry has --online-allowlist: that server's online targets come from that file, not from \
             config.toml",
        ));
    }
    if !plan.migrated.is_empty() {
        checks.push(Check::new(
            "config",
            Status::Info,
            format!(
                "moved from the client entry into {} (your settings, changeable while servers run; they are now the default of EVERY server that follows config.toml, running ones of other projects included): {}",
                path.display(),
                plan.migrated.join("; ")
            ),
        ));
    }
    let explicit = args.mode.is_some() || args.edit_strategy.is_some() || !explicit_targets.is_empty();
    if next != current || explicit {
        plan.after = Some(next);
    }
    plan
}

/// Write (or, with --dry-run, preview) config.toml; returns the report entry.
fn apply_config(plan: &ConfigPlan, args: &SetupArgs, checks: &mut Vec<Check>) -> Option<Value> {
    use crate::user_config as uc;
    let next = plan.after.as_ref()?;
    let after_text = uc::render(plan.before.as_deref(), next);
    let diff = uc::diff_lines(plan.before.as_deref().unwrap_or(""), &after_text);
    let unchanged = plan.before.as_deref().is_some_and(|b| {
        let b = if b.ends_with('\n') {
            b.to_owned()
        } else {
            format!("{b}\n")
        };
        b == after_text
    });
    let mut out = json!({
        "file": plan.path.display().to_string(),
        "diff": diff,
        "migrated": plan.migrated,
    });
    let action = if unchanged {
        "unchanged"
    } else if args.dry_run {
        if plan.before.is_some() {
            "would update"
        } else {
            "would create"
        }
    } else {
        let n = next.clone();
        match uc::update(&plan.path, move |c| *c = n) {
            Ok(_) => {
                if plan.before.is_some() {
                    "updated"
                } else {
                    "created"
                }
            }
            Err(e) => {
                checks.push(Check::new("config", Status::Fail, e.clone()).fix("fix the file by hand"));
                out["error"] = json!(e);
                "failed"
            }
        }
    };
    out["action"] = json!(action);
    if action != "failed" {
        checks.push(Check::new(
            "config",
            Status::Ok,
            format!(
                "your settings (mode {}, edit strategy {}, online targets [{}]) in {} ({action})",
                next.mode.unwrap_or_default(),
                next.edit_strategy.unwrap_or_default(),
                next.allowed_targets.clone().unwrap_or_default().join(", "),
                plan.path.display()
            ),
        ));
    }
    Some(out)
}

/// Scope, project folder and configuration file of a client.
fn client_target(
    client: Client,
    args: &SetupArgs,
    env: &SetupEnv<'_>,
) -> (Scope, PathBuf, Option<client_config::Target>) {
    let scope = args.scope.unwrap_or(client.default_scope());
    let project = args
        .dir
        .as_ref()
        .map(|d| {
            if d.is_absolute() {
                d.clone()
            } else {
                env.cwd.join(d)
            }
        })
        .unwrap_or_else(|| env.cwd.clone());
    let t = client_config::target(
        client,
        scope,
        &project,
        env.home.as_deref(),
        env.codex_home.as_deref(),
    );
    (scope, project, t)
}

/// The `--allowed-root` values to write and how they were chosen: `--allowed-root` flags; else the
/// folder dialog (interactive, with a client to configure); else the roots already configured; else
/// none (= the server's default `Documents\Automation`). Choosing exactly the default folder writes no
/// argument. A cancelled dialog keeps the configured roots or the default.
pub fn project_roots(
    args: &SetupArgs,
    env: &SetupEnv<'_>,
    configured: &[String],
    default_roots: &[PathBuf],
) -> (Vec<String>, &'static str) {
    let abs = |p: &Path| {
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            env.cwd.join(p)
        };
        p.display().to_string()
    };
    if !args.allowed_roots.is_empty() {
        return (
            args.allowed_roots.iter().map(|r| abs(r)).collect(),
            "from --allowed-root",
        );
    }
    let keep = || {
        if configured.is_empty() {
            (Vec::new(), "default")
        } else {
            (configured.to_vec(), "already configured")
        }
    };
    let wants_dialog = args.client.is_some() || args.change_folder;
    let Some(picker) = env.picker.filter(|_| wants_dialog) else {
        return keep();
    };
    let initial = configured
        .first()
        .map(PathBuf::from)
        .or_else(|| default_roots.first().cloned())
        .unwrap_or_else(|| env.cwd.clone());
    match picker.pick(PICKER_TITLE, &initial) {
        Some(v) if !v.is_empty() => {
            let mut chosen: Vec<String> = Vec::new();
            for p in &v {
                let s = abs(p);
                if !chosen.contains(&s) {
                    chosen.push(s);
                }
            }
            let defaults: Vec<String> = default_roots.iter().map(|p| p.display().to_string()).collect();
            if chosen.len() == defaults.len()
                && chosen
                    .iter()
                    .all(|c| defaults.iter().any(|d| d.eq_ignore_ascii_case(c)))
            {
                (Vec::new(), "chosen in the dialog (the default)")
            } else {
                (chosen, "chosen in the dialog")
            }
        }
        _ => {
            let (r, _) = keep();
            (r, "cancelled")
        }
    }
}

/// OpenCode: other configuration files that also define `tia`. A project file replaces the user entry
/// of the same name entirely (no key-by-key merge), and `.opencode/` wins over the folder's own file, so
/// the person must know which entry applies.
fn opencode_precedence(written: &Path, project: &Path, home: Option<&Path>) -> Vec<String> {
    let user = client_config::opencode_candidates(Scope::User, project, home).unwrap_or_default();
    let proj = client_config::opencode_candidates(Scope::Project, project, home).unwrap_or_default();
    let written_is_user = user.iter().any(|p| p == written);
    proj.iter()
        .chain(&user)
        .filter(|p| p.as_path() != written && client_config::opencode_defines_tia(p))
        .map(|p| {
            let o = p.display();
            let w = written.display();
            if user.contains(p) {
                format!(
                    "{o} (your user configuration) also defines \"tia\": in this project the entry of {w} replaces it \
                     entirely (none of its keys, e.g. environment, apply here)"
                )
            } else if written_is_user {
                format!(
                    "{o} (project) also defines \"tia\": in that project it replaces the entry of {w} entirely; \
                     update it with `tia-mcp setup --client opencode --scope project` or remove it"
                )
            } else {
                format!(
                    "{o} also defines \"tia\" in the same project: OpenCode applies .opencode/ over the folder's own \
                     file, so one entry hides the other; keep only one"
                )
            }
        })
        .collect()
}

fn configure_client(
    client: Client,
    args: &SetupArgs,
    env: &SetupEnv<'_>,
    cmd: &ServerCommand,
    checks: &mut Vec<Check>,
) -> Value {
    let (scope, project, target) = client_target(client, args, env);
    let mut out = json!({
        "client": client.as_str(),
        "scope": match scope { Scope::Project => "project", Scope::User => "user" },
        "file": null,
        "action": "printed",
        "backup": null,
        "snippet": client_config::snippet(client, cmd),
        "commands": client_config::cli_commands(client, scope, cmd),
        "timeout_hint": client.timeout_hint(),
    });
    if client == Client::Codex && scope == Scope::Project {
        out["note"] = json!("Codex reads ~/.codex/config.toml (user scope); written there");
    }
    if client == Client::Print {
        let mut sn = serde_json::Map::new();
        for c in [
            Client::ClaudeCode,
            Client::Cursor,
            Client::Vscode,
            Client::Codex,
            Client::Gemini,
            Client::OpenCode,
        ] {
            sn.insert(c.as_str().to_owned(), json!(client_config::snippet(c, cmd)));
        }
        out["snippets"] = Value::Object(sn);
        out["commands"] = json!(client_config::cli_commands(Client::ClaudeCode, Scope::User, cmd));
        return out;
    }
    let Some(t) = target else {
        return out;
    };
    out["file"] = json!(t.path.display().to_string());
    if client == Client::OpenCode {
        let notes = opencode_precedence(&t.path, &project, env.home.as_deref());
        for n in &notes {
            checks.push(Check::new("client_precedence", Status::Warn, n.clone()));
        }
        out["precedence"] = json!(notes);
    }
    // ADR-0029: say exactly what changes in the client file.
    if let Ok((old, Some(new))) = client_config::merged_target(&t, client, cmd) {
        out["diff"] = json!(crate::user_config::diff_lines(old.as_deref().unwrap_or(""), &new));
    }
    if args.dry_run {
        match client_config::preview_target(&t, client, cmd) {
            Ok(o) => {
                let action = match o {
                    Outcome::Unchanged => "unchanged",
                    Outcome::Created => "would create",
                    Outcome::Updated => "would update",
                };
                out["action"] = json!(action);
                checks.push(Check::new(
                    "client_config",
                    Status::Ok,
                    format!(
                        "{} configuration ({action}, dry run): {}",
                        client.as_str(),
                        t.path.display()
                    ),
                ));
            }
            Err(e) => {
                out["action"] = json!("failed");
                out["error"] = json!(e);
                checks.push(
                    Check::new(
                        "client_config",
                        Status::Fail,
                        format!("cannot update {}", t.path.display()),
                    )
                    .fix("add the snippet shown below by hand"),
                );
            }
        }
        return out;
    }
    match client_config::write_target(&t, client, cmd) {
        Ok((o, b)) => {
            out["action"] = json!(o.as_str());
            out["backup"] = json!(b.map(|b| b.display().to_string()));
            let msg = match o {
                Outcome::Unchanged => format!("{} already configured: {}", client.as_str(), t.path.display()),
                _ => format!(
                    "{} configuration {}: {}",
                    client.as_str(),
                    o.as_str(),
                    t.path.display()
                ),
            };
            checks.push(Check::new("client_config", Status::Ok, msg));
        }
        Err(e) => {
            out["action"] = json!("failed");
            out["error"] = json!(e);
            checks.push(
                Check::new(
                    "client_config",
                    Status::Fail,
                    format!("cannot update {}", t.path.display()),
                )
                .fix("add the snippet shown below by hand"),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    const REG_V21: &str = "HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\21.0\r\n    PortalVersion    REG_SZ    V21\r\n";
    const GROUPS_IN: &str = "\"PC\\Siemens TIA Openness\",\"Alias\",\"S-1\",\"x\"\r\n";
    const MEMBERS: &str = "Members\r\n\r\n-------------------------------------------------------------------------------\r\nalice\r\n";

    struct Sim {
        reg: Result<Option<String>, String>,
        allow: Option<String>,
        groups: &'static str,
        plcsim: bool,
    }
    impl SystemProbe for Sim {
        fn openness_registry(&self) -> Result<Option<String>, String> {
            self.reg.clone()
        }
        fn allowlist_registry(&self) -> Option<String> {
            self.allow.clone()
        }
        fn group_outputs(&self) -> (Option<String>, Option<String>, Option<String>) {
            (
                Some("pc\\alice".into()),
                Some(self.groups.into()),
                Some(MEMBERS.into()),
            )
        }
        fn plcsim_advanced(&self) -> Option<PathBuf> {
            self.plcsim
                .then(|| PathBuf::from("C:/x/Siemens.Simatic.Simulation.Runtime.Api.x64.dll"))
        }
    }

    fn good() -> Sim {
        Sim {
            reg: Ok(Some(REG_V21.into())),
            allow: None,
            groups: GROUPS_IN,
            plcsim: true,
        }
    }

    fn args(extra: &[&str]) -> SetupArgs {
        #[derive(Parser)]
        struct P {
            #[command(flatten)]
            a: SetupArgs,
        }
        let mut v = vec!["setup"];
        v.extend_from_slice(extra);
        P::try_parse_from(v).unwrap().a
    }

    struct Fx {
        _t: tempfile::TempDir,
        root: PathBuf,
    }

    fn fixture() -> Fx {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_path_buf();
        let pkg = root.join("pkg").join("workers").join("V21");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("Worker.V21.exe"), b"host-1").unwrap();
        std::fs::write(pkg.join("Worker.V21.exe.config"), b"cfg").unwrap();
        std::fs::write(pkg.join("Tia.Worker.V21.Handlers.dll"), b"handlers-1").unwrap();
        std::fs::create_dir_all(root.join("proj")).unwrap();
        Fx { _t: t, root }
    }

    fn env<'a>(fx: &Fx, probe: &'a dyn SystemProbe) -> SetupEnv<'a> {
        SetupEnv {
            probe,
            exe: fx.root.join("pkg").join("tia-mcp.exe"),
            portable_dir: Some(fx.root.join("pkg").join("workers")),
            installed_dir: fx.root.join("local").join("workers"),
            cwd: fx.root.join("proj"),
            home: Some(fx.root.join("home")),
            codex_home: None,
            allowlist_script: Some(fx.root.join("pkg").join("scripts").join("openness-allowlist.ps1")),
            picker: None,
            data_dir: fx.root.join("data"),
        }
    }

    fn status(r: &Report, id: &str) -> Status {
        r.checks
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("no check {id}"))
            .status
    }

    #[test]
    fn healthy_machine_installs_worker_and_writes_claude_config() {
        let fx = fixture();
        let probe = good();
        let e = env(&fx, &probe);
        let r = run(&args(&["--client", "claude-code"]), &e);
        assert!(r.ok(), "{}", r.to_text());
        assert_eq!(status(&r, "tia_installed"), Status::Ok);
        assert_eq!(status(&r, "openness_group"), Status::Ok);
        assert_eq!(status(&r, "worker"), Status::Ok);
        assert_eq!(status(&r, "plcsim_advanced"), Status::Ok);
        // Not in the AllowList yet: warning with the script fix.
        assert_eq!(status(&r, "allowlist"), Status::Warn);
        let fix = r
            .checks
            .iter()
            .find(|c| c.id == "allowlist")
            .unwrap()
            .fix
            .clone()
            .unwrap();
        assert!(
            fix.contains("openness-allowlist.ps1") && fix.contains("Yes to all"),
            "{fix}"
        );
        // Worker installed in the stable folder and chosen from there.
        let w = r.worker.as_ref().unwrap();
        assert_eq!(w.source, WorkerSource::Installed);
        assert!(fx.root.join("local/workers/V21/Worker.V21.exe").is_file());
        assert!(fx.root.join("local/workers/V21/Worker.V21.exe.config").is_file());
        // .mcp.json in the project folder with the absolute exe path and no arguments.
        let text = std::fs::read_to_string(fx.root.join("proj").join(".mcp.json")).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["mcpServers"]["tia"]["command"], e.exe.display().to_string());
        assert_eq!(v["mcpServers"]["tia"]["args"], json!([]));
        let j = r.to_json();
        assert_eq!(j["ok"], true);
        assert_eq!(j["client"]["action"], "created");
        assert!(
            j["client"]["timeout_hint"]
                .as_str()
                .unwrap()
                .contains("MCP_TOOL_TIMEOUT")
        );
        assert!(r.to_text().contains("claude mcp add tia --scope project"));
        // Second run: nothing to do.
        let r = run(&args(&["--client", "claude-code", "--json"]), &e);
        assert_eq!(r.to_json()["client"]["action"], "unchanged");
        assert!(
            r.install.iter().any(|l| l.contains("unchanged")),
            "{:?}",
            r.install
        );
    }

    /// ADR-0024: the control app's preview runs setup with --dry-run: checks run, nothing is written.
    #[test]
    fn dry_run_writes_nothing() {
        let fx = fixture();
        let probe = good();
        let e = env(&fx, &probe);
        let cfg = crate::user_config::config_path(&e.data_dir);
        let r = run(&args(&["--client", "cursor", "--mode", "edit", "--dry-run"]), &e);
        assert!(r.ok(), "{}", r.to_text());
        assert!(!fx.root.join("local").exists(), "no worker installed");
        assert!(!fx.root.join("proj").join(".cursor").exists(), "no client file");
        assert!(!cfg.exists(), "no config.toml");
        let j = r.to_json();
        assert_eq!(j["client"]["action"], "would create");
        // ADR-0029: the mode goes into config.toml, not into the client entry.
        assert!(!j["client"]["snippet"].as_str().unwrap().contains("--mode"));
        assert_eq!(j["config"]["action"], "would create");
        assert!(r.to_text().contains("+ mode = \"edit\""), "{}", r.to_text());
        assert!(
            r.install.iter().any(|l| l.contains("would install")),
            "{:?}",
            r.install
        );
        // After the real run, the preview says unchanged / up to date.
        run(&args(&["--client", "cursor", "--mode", "edit"]), &e);
        assert_eq!(
            crate::user_config::load(&cfg).unwrap().unwrap().mode,
            Some(Mode::Edit)
        );
        let r = run(&args(&["--client", "cursor", "--mode", "edit", "--dry-run"]), &e);
        assert_eq!(r.to_json()["client"]["action"], "unchanged");
        assert_eq!(r.to_json()["config"]["action"], "unchanged");
        assert!(
            r.install.iter().any(|l| l.contains("up to date")),
            "{:?}",
            r.install
        );
        let r = run(&args(&["--client", "cursor", "--dry-run"]), &e);
        assert_eq!(r.to_json()["client"]["action"], "unchanged");
        assert!(r.to_json()["config"].is_null(), "nothing to change");
        let r = run(
            &args(&["--client", "cursor", "--mode", "readonly", "--dry-run"]),
            &e,
        );
        assert_eq!(r.to_json()["config"]["action"], "would update");
        assert_eq!(r.to_json()["client"]["action"], "unchanged");
        assert_eq!(
            crate::user_config::load(&cfg).unwrap().unwrap().mode,
            Some(Mode::Edit),
            "the file is not touched"
        );
    }

    /// ADR-0029, field report: setup rerun with --mode edit on a client entry with `--mode online
    /// --allowed-target plcsim:Line1_cpu1` lost the target. Now nothing is lost: the settings move
    /// into config.toml, unknown arguments stay, the diff says what changes, a rerun changes nothing.
    #[test]
    fn rerun_never_drops_the_persons_arguments() {
        let fx = fixture();
        let probe = good();
        let e = env(&fx, &probe);
        let mcp = fx.root.join("proj").join(".mcp.json");
        let exe = e.exe.display().to_string();
        let old = json!({"mcpServers": {"tia": {"type": "stdio", "command": exe, "args": [
            "--mode", "online", "--allowed-target", "plcsim:Line1_cpu1", "--no-auto-show"
        ], "env": {"X": "1"}}, "other": {"command": "o"}}});
        std::fs::write(&mcp, serde_json::to_string_pretty(&old).unwrap()).unwrap();
        let cfg = crate::user_config::config_path(&e.data_dir);
        // Without --mode: everything is moved, the online mode is kept.
        let r = run(&args(&["--client", "claude-code", "--no-install"]), &e);
        assert!(r.ok(), "{}", r.to_text());
        let c = crate::user_config::load(&cfg).unwrap().unwrap();
        assert_eq!(c.mode, Some(Mode::Online));
        assert_eq!(c.allowed_targets.unwrap(), ["plcsim:Line1_cpu1"]);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&mcp).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["tia"]["args"], json!(["--no-auto-show"]));
        assert_eq!(v["mcpServers"]["tia"]["env"]["X"], "1", "other keys kept");
        assert_eq!(v["mcpServers"]["other"]["command"], "o", "other servers kept");
        let text = r.to_text();
        assert!(text.contains("+ mode = \"online\""), "{text}");
        assert!(
            text.contains("moved from the client entry") && text.contains("EVERY server"),
            "{text}"
        );
        let diff = r.to_json()["client"]["diff"].clone();
        assert!(
            diff.as_array()
                .unwrap()
                .iter()
                .any(|l| l.as_str().unwrap().starts_with("- ") && l.as_str().unwrap().contains("--mode")),
            "client diff: {diff}"
        );
        // Rerun: unchanged.
        let r = run(&args(&["--client", "claude-code", "--no-install"]), &e);
        assert_eq!(r.to_json()["client"]["action"], "unchanged");
        assert!(r.to_json()["config"].is_null());
        // The reported command: --mode edit changes the mode (shown in the diff), the target survives.
        let r = run(
            &args(&["--client", "claude-code", "--no-install", "--mode", "edit"]),
            &e,
        );
        assert!(r.to_text().contains("- mode = \"online\"") && r.to_text().contains("+ mode = \"edit\""));
        let c = crate::user_config::load(&cfg).unwrap().unwrap();
        assert_eq!(c.mode, Some(Mode::Edit));
        assert_eq!(c.allowed_targets.unwrap(), ["plcsim:Line1_cpu1"]);
        // --allowed-target adds; an invalid one fails without writing.
        run(
            &args(&["--no-install", "--allowed-target", "device:192.168.0.10/plc1"]),
            &e,
        );
        let c = crate::user_config::load(&cfg).unwrap().unwrap();
        assert_eq!(
            c.allowed_targets.unwrap(),
            ["plcsim:Line1_cpu1", "device:192.168.0.10/plc1"]
        );
        let before = std::fs::read_to_string(&cfg).unwrap();
        let r = run(
            &args(&["--no-install", "--mode", "online", "--allowed-target", "plc:1"]),
            &e,
        );
        assert!(!r.ok());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), before, "nothing written");
    }

    /// OpenCode (JSONC with comments): the policy arguments in `command` move into config.toml, the other
    /// arguments, keys and comments stay, a rerun changes nothing; the precedence between the project and
    /// the user file is reported; the next step says how to check the connection.
    #[test]
    fn opencode_jsonc_rerun_keeps_comments_and_moves_policy_arguments() {
        let fx = fixture();
        let probe = good();
        let e = env(&fx, &probe);
        let file = fx.root.join("proj").join("opencode.jsonc");
        let old = "{\n  // mine\n  \"mcp\": {\n    \"servers\": {\n      \"tia\": {\n        \"type\": \"local\",\n        \"command\": [\"old.exe\", \"--mode\", \"online\", \"--allowed-target\", \"plcsim:Line1_cpu1\", \"--no-auto-show\"],\n        \"environment\": {\"X\": \"1\"}, // env\n      },\n    },\n  },\n}\n";
        std::fs::write(&file, old).unwrap();
        let cfg = crate::user_config::config_path(&e.data_dir);
        let r = run(&args(&["--client", "opencode", "--no-install"]), &e);
        assert!(r.ok(), "{}", r.to_text());
        let c = crate::user_config::load(&cfg).unwrap().unwrap();
        assert_eq!(c.mode, Some(Mode::Online));
        assert_eq!(c.allowed_targets.unwrap(), ["plcsim:Line1_cpu1"]);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("// mine") && text.contains("// env"), "{text}");
        let v = crate::jsonc::parse(&text).unwrap().root.to_ojson();
        let v: Value = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        let tia = &v["mcp"]["servers"]["tia"];
        assert_eq!(
            tia["command"],
            json!([e.exe.display().to_string(), "--no-auto-show"])
        );
        assert_eq!(tia["environment"]["X"], "1");
        assert_eq!(tia["timeout"]["execution"], 1_800_000);
        assert!(fx.root.join("proj").join("opencode.jsonc.bak").is_file());
        assert!(!fx.root.join("proj").join("opencode.json").exists());
        let j = r.to_json();
        assert_eq!(j["client"]["action"], "updated");
        assert!(
            j["client"]["timeout_hint"]
                .as_str()
                .unwrap()
                .contains("execution")
        );
        assert!(r.to_text().contains("opencode mcp list"), "{}", r.to_text());
        // Rerun: unchanged.
        let r = run(&args(&["--client", "opencode", "--no-install"]), &e);
        assert_eq!(r.to_json()["client"]["action"], "unchanged");
        assert!(r.to_json()["client"]["precedence"].as_array().unwrap().is_empty());
        // A user entry as well: both directions are reported (dry run included), nothing fails.
        let r = run(
            &args(&["--client", "opencode", "--scope", "user", "--no-install"]),
            &e,
        );
        assert!(r.ok(), "{}", r.to_text());
        let user = fx.root.join("home/.config/opencode/opencode.json");
        assert!(user.is_file());
        assert_eq!(status(&r, "client_precedence"), Status::Warn);
        assert!(
            r.to_text().contains("(project) also defines \"tia\""),
            "{}",
            r.to_text()
        );
        let r = run(&args(&["--client", "opencode", "--no-install", "--dry-run"]), &e);
        let p = r.to_json()["client"]["precedence"].clone();
        assert!(
            p[0].as_str().unwrap().contains("your user configuration")
                && p[0].as_str().unwrap().contains("replaces it"),
            "{p}"
        );
    }

    /// A client argument that config.toml contradicts stays (it wins for that client) and setup says so;
    /// --keep-args keeps the arguments in the client entry.
    #[test]
    fn conflicting_or_kept_arguments_stay_in_the_client_entry() {
        let fx = fixture();
        let probe = good();
        let e = env(&fx, &probe);
        let cfg = crate::user_config::config_path(&e.data_dir);
        crate::user_config::update(&cfg, |c| c.mode = Some(Mode::Edit)).unwrap();
        let mcp = fx.root.join("proj").join(".mcp.json");
        let a = json!({"mcpServers": {"tia": {"command": "x", "args": ["--mode", "online", "--allowed-target", "plcsim:A"]}}});
        std::fs::write(&mcp, a.to_string()).unwrap();
        let r = run(&args(&["--client", "claude-code", "--no-install"]), &e);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&mcp).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["tia"]["args"], json!(["--mode", "online"]));
        assert!(r.to_text().contains("fixes --mode online"), "{}", r.to_text());
        assert_eq!(
            crate::user_config::load(&cfg)
                .unwrap()
                .unwrap()
                .allowed_targets
                .unwrap(),
            ["plcsim:A"]
        );
        std::fs::write(&mcp, a.to_string()).unwrap();
        run(
            &args(&["--client", "claude-code", "--no-install", "--keep-args"]),
            &e,
        );
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&mcp).unwrap()).unwrap();
        assert_eq!(
            v["mcpServers"]["tia"]["args"],
            json!(["--mode", "online", "--allowed-target", "plcsim:A"])
        );
        // A config.toml that does not parse is never rewritten; the settings stay in the client entry.
        std::fs::write(&cfg, "mode = \"bogus\"\n").unwrap();
        let r = run(
            &args(&["--client", "claude-code", "--no-install", "--mode", "edit"]),
            &e,
        );
        assert!(!r.ok());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "mode = \"bogus\"\n");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&mcp).unwrap()).unwrap();
        assert_eq!(
            v["mcpServers"]["tia"]["args"],
            json!(["--mode", "edit", "--allowed-target", "plcsim:A"])
        );
    }

    #[test]
    fn host_is_kept_unless_update_host() {
        let fx = fixture();
        let probe = good();
        let e = env(&fx, &probe);
        run(&args(&[]), &e);
        let pkg = fx.root.join("pkg/workers/V21");
        std::fs::write(pkg.join("Worker.V21.exe"), b"host-2").unwrap();
        std::fs::write(pkg.join("Tia.Worker.V21.Handlers.dll"), b"handlers-2").unwrap();
        let r = run(&args(&[]), &e);
        let inst = fx.root.join("local/workers/V21");
        assert_eq!(std::fs::read(inst.join("Worker.V21.exe")).unwrap(), b"host-1");
        assert_eq!(
            std::fs::read(inst.join("Tia.Worker.V21.Handlers.dll")).unwrap(),
            b"handlers-2"
        );
        assert!(
            r.install.iter().any(|l| l.contains("--update-host")),
            "{:?}",
            r.install
        );
        run(&args(&["--update-host"]), &e);
        assert_eq!(std::fs::read(inst.join("Worker.V21.exe")).unwrap(), b"host-2");
        // A Siemens file in the package is refused.
        std::fs::write(pkg.join("Siemens.Engineering.Base.dll"), b"x").unwrap();
        let r = run(&args(&[]), &e);
        assert_eq!(status(&r, "worker_install"), Status::Fail);
        assert!(!inst.join("Siemens.Engineering.Base.dll").exists());
    }

    #[test]
    fn problems_have_fixes() {
        let fx = fixture();
        let probe = Sim {
            reg: Ok(None),
            allow: None,
            groups: "\"Everyone\",\"x\"\r\n",
            plcsim: false,
        };
        let e = env(&fx, &probe);
        let r = run(&args(&["--no-install"]), &e);
        assert!(!r.ok());
        assert_eq!(status(&r, "tia_installed"), Status::Fail);
        assert_eq!(status(&r, "worker"), Status::Fail);
        assert_eq!(status(&r, "plcsim_advanced"), Status::Info);
        // Member of the local group but not in the token: re-logon.
        let g = r.checks.iter().find(|c| c.id == "openness_group").unwrap();
        assert_eq!(g.status, Status::Fail);
        assert!(g.fix.as_deref().unwrap().contains("sign out"));
        assert!(!fx.root.join("local").exists(), "--no-install writes nothing");
        assert!(r.to_text().contains("[fail]"));
    }

    #[test]
    fn allowlisted_worker_and_client_flags() {
        let fx = fixture();
        let probe0 = good();
        run(&args(&[]), &env(&fx, &probe0));
        let exe = fx.root.join("local/workers/V21/Worker.V21.exe");
        let exp = discover::expected_entry(&exe).unwrap();
        let allow = format!(
            "HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\AllowList\\Worker.V21.exe\\Entry\r\n    Path    REG_SZ    {}\r\n    DateModified    REG_SZ    {}\r\n    FileHash    REG_SZ    {}\r\n",
            exp.path, exp.date_modified, exp.file_hash
        );
        let probe = Sim {
            allow: Some(allow),
            ..good()
        };
        let e = env(&fx, &probe);
        let r = run(
            &args(&[
                "--client",
                "codex",
                "--mode",
                "edit",
                "--allowed-root",
                "D:/TIA",
                "--tia-version",
                "V21",
            ]),
            &e,
        );
        assert_eq!(status(&r, "allowlist"), Status::Ok, "{}", r.to_text());
        // "D:/TIA" is absolute on Windows only; relative roots are resolved against the current directory.
        let root = PathBuf::from("D:/TIA");
        let root = if root.is_absolute() {
            root
        } else {
            e.cwd.join(root)
        };
        let root = root.display().to_string();
        // ADR-0029: the mode goes into config.toml; the client keeps version and folders.
        assert_eq!(
            r.command.args,
            ["--tia-version", "V21", "--allowed-root", root.as_str()]
        );
        let toml = std::fs::read_to_string(fx.root.join("home/.codex/config.toml")).unwrap();
        assert!(
            toml.contains("[mcp_servers.tia]") && !toml.contains("\"edit\""),
            "{toml}"
        );
        assert_eq!(
            crate::user_config::load(&crate::user_config::config_path(&e.data_dir))
                .unwrap()
                .unwrap()
                .mode,
            Some(Mode::Edit)
        );
        // print: no file, every snippet.
        let r = run(&args(&["--client", "print"]), &e);
        let j = r.to_json();
        assert!(j["client"]["file"].is_null());
        assert_eq!(j["client"]["snippets"].as_object().unwrap().len(), 6);
        assert!(r.to_text().contains("--- gemini ---"));
        assert!(r.to_text().contains("--- opencode ---"));
        // Unknown version.
        let r = run(&args(&["--tia-version", "V7", "--no-install"]), &e);
        assert!(!r.ok());
    }

    /// Folder dialog double: returns `answer` and records the initial folder.
    struct FakePicker {
        answer: Option<Vec<PathBuf>>,
        seen: std::cell::RefCell<Vec<PathBuf>>,
    }
    impl FolderPicker for FakePicker {
        fn pick(&self, title: &str, initial: &Path) -> Option<Vec<PathBuf>> {
            assert!(title.contains("TIA projects folder"));
            self.seen.borrow_mut().push(initial.to_path_buf());
            self.answer.clone()
        }
    }

    fn cursor_args(fx: &Fx) -> Vec<String> {
        let t = fx.root.join("proj").join(".cursor").join("mcp.json");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(t).unwrap()).unwrap();
        v["mcpServers"]["tia"]["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn edit_strategy_copy_is_written_and_kept_direct_is_the_default() {
        let fx = fixture();
        let probe = good();
        let e = env(&fx, &probe);
        let root = fx.root.join("TIA");
        let sr = root.display().to_string();
        let r = run(
            &args(&[
                "--client",
                "cursor",
                "--allowed-root",
                &sr,
                "--edit-strategy",
                "copy",
            ]),
            &e,
        );
        assert!(r.ok(), "{}", r.to_text());
        // ADR-0029: the strategy goes into config.toml.
        let strategy = || {
            crate::user_config::load(&crate::user_config::config_path(&e.data_dir))
                .unwrap()
                .unwrap()
                .edit_strategy
        };
        assert_eq!(cursor_args(&fx), ["--allowed-root", sr.as_str()]);
        assert_eq!(strategy(), Some(tia_policy::EditStrategy::Copy));
        // Re-running without the flag keeps it; --edit-strategy direct sets the default.
        run(&args(&["--client", "cursor", "--allowed-root", &sr]), &e);
        assert_eq!(cursor_args(&fx), ["--allowed-root", sr.as_str()]);
        assert_eq!(strategy(), Some(tia_policy::EditStrategy::Copy));
        run(
            &args(&[
                "--client",
                "cursor",
                "--allowed-root",
                &sr,
                "--edit-strategy",
                "direct",
            ]),
            &e,
        );
        assert_eq!(cursor_args(&fx), ["--allowed-root", sr.as_str()]);
        assert_eq!(strategy(), Some(tia_policy::EditStrategy::Direct));
    }

    #[test]
    fn folder_dialog_chooses_roots_and_change_folder_keeps_mode() {
        let fx = fixture();
        let probe = good();
        let a = fx.root.join("TIA-A");
        let b = fx.root.join("TIA-B");
        let picker = FakePicker {
            answer: Some(vec![a.clone(), b.clone(), a.clone()]),
            seen: Default::default(),
        };
        let mut e = env(&fx, &probe);
        e.picker = Some(&picker);
        // No client: nothing to persist, no dialog.
        run(&args(&[]), &e);
        assert!(picker.seen.borrow().is_empty());
        let r = run(&args(&["--client", "cursor", "--mode", "edit"]), &e);
        assert!(r.ok(), "{}", r.to_text());
        let default = fx.root.join("home").join("Documents").join("Automation");
        assert_eq!(
            picker.seen.borrow()[0],
            if cfg!(windows) {
                default.clone()
            } else {
                e.cwd.clone()
            }
        );
        let (sa, sb) = (a.display().to_string(), b.display().to_string());
        assert_eq!(
            cursor_args(&fx),
            ["--allowed-root", sa.as_str(), "--allowed-root", sb.as_str()]
        );
        let msg = &r
            .checks
            .iter()
            .find(|c| c.id == "projects_folder")
            .unwrap()
            .message;
        assert!(msg.contains("chosen in the dialog"), "{msg}");

        // --change-folder: dialog starts at the configured folder; mode is kept; no install.
        let picker2 = FakePicker {
            answer: Some(vec![b.clone()]),
            seen: Default::default(),
        };
        e.picker = Some(&picker2);
        let r = run(&args(&["--client", "cursor", "--change-folder"]), &e);
        assert!(r.install.is_empty(), "{:?}", r.install);
        assert_eq!(picker2.seen.borrow()[0], a);
        assert_eq!(cursor_args(&fx), ["--allowed-root", sb.as_str()]);

        // Cancelled: the configured folders stay, with a warning.
        let cancel = FakePicker {
            answer: None,
            seen: Default::default(),
        };
        e.picker = Some(&cancel);
        let r = run(&args(&["--client", "cursor"]), &e);
        assert_eq!(status(&r, "projects_folder"), Status::Warn);
        assert_eq!(cursor_args(&fx), ["--allowed-root", sb.as_str()]);
        // Explicit --allowed-root wins without a dialog; --mode readonly drops the mode.
        let r = run(
            &args(&["--client", "cursor", "--allowed-root", "x", "--mode", "readonly"]),
            &e,
        );
        assert_eq!(cancel.seen.borrow().len(), 1);
        let x = e.cwd.join("x").display().to_string();
        assert_eq!(cursor_args(&fx), ["--allowed-root", x.as_str()]);
        assert!(r.ok());
        // Choosing exactly the default folder writes no argument (Windows default only).
        let def = FakePicker {
            answer: Some(vec![default.clone()]),
            seen: Default::default(),
        };
        if cfg!(windows) {
            e.picker = Some(&def);
            run(&args(&["--client", "cursor", "--change-folder"]), &e);
            assert!(cursor_args(&fx).is_empty());
        }
        // --change-folder without a dialog (not interactive) fails with a fix.
        e.picker = None;
        let r = run(&args(&["--client", "cursor", "--change-folder"]), &e);
        assert!(!r.ok());
        // --change-folder needs --client.
        #[derive(Parser)]
        struct P {
            #[command(flatten)]
            a: SetupArgs,
        }
        assert!(P::try_parse_from(["setup", "--change-folder"]).is_err());
    }
}
