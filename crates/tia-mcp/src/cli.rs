//! Command line (`docs/mcp-design.md` "CLI of tia-mcp") and process entry.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use rmcp::ServiceExt;
use tia_policy::Mode;
use tia_supervisor::{BoxFuture, CallError, WorkerCommand, WorkerConnection, WorkerRegistry};

use crate::config::{Config, default_data_dir};
use crate::core::Core;
use crate::server::TiaMcpServer;
use crate::worker::{ProcessFactory, WorkerFactory};

/// MCP server for Siemens TIA Portal (Openness) over stdio.
#[derive(Debug, Parser)]
#[command(name = "tia-mcp", version, about)]
pub struct Cli {
    /// Permission mode: readonly, edit, online. Default: `mode` of <data dir>\config.toml, else readonly
    /// (ADR-0029). Given here (or in TIA_MCP_MODE) it fixes the mode of this server: changes of config.toml
    /// then do not apply to it (a person can still change it alone from tia-mcp-control or with
    /// `tia-mcp config set mode <m> --pid <pid>`). The agent cannot change it.
    #[arg(long, env = "TIA_MCP_MODE", value_parser = parse_mode)]
    pub mode: Option<Mode>,
    /// Worker executable for the installed TIA version. Default: discovered (ADR-0017) in
    /// %LOCALAPPDATA%\tia-mcp\workers\<Ver>\, then in workers\<Ver>\ next to this executable, for the
    /// highest installed TIA version that has a worker.
    #[arg(long, env = "TIA_MCP_WORKER", value_name = "EXE")]
    pub worker: Option<PathBuf>,
    /// Use the fake worker (tests / demos); located next to this executable or via TIA_MCP_FAKE_WORKER.
    #[arg(long)]
    pub fake: bool,
    /// Extra flag for the fake worker (repeatable), e.g. --fake-arg --dialog-block.
    #[arg(long = "fake-arg", value_name = "FLAG", allow_hyphen_values = true)]
    pub fake_args: Vec<String>,
    /// TIA Portal version of the worker (e.g. V21); default: the highest installed one that has a worker.
    #[arg(long, env = "TIA_MCP_TIA_VERSION")]
    pub tia_version: Option<String>,
    /// Data directory (audit log, session exports). Default %LOCALAPPDATA%/tia-mcp.
    #[arg(long, env = "TIA_MCP_DATA_DIR")]
    pub data_dir: Option<PathBuf>,
    /// Directory under which project files may be opened/created (repeatable). Default (ADR-0017): the
    /// TIA projects folder %USERPROFILE%\Documents\Automation; the data and working-copy folders are
    /// always allowed.
    #[arg(long = "allowed-root", value_name = "DIR")]
    pub allowed_roots: Vec<PathBuf>,
    /// Online target allowlist entries (comma separated): plcsim:<instance> or device:<ip>/<pn_name>.
    #[arg(
        long = "allowed-target",
        env = "TIA_MCP_ALLOWED_TARGETS",
        value_delimiter = ','
    )]
    pub allowed_targets: Vec<String>,
    /// Online target allowlist file (format: policy/online-allowlist.toml); default: none = empty allowlist,
    /// nothing may be compared with or downloaded to. `--allowed-target` entries are added to it.
    #[arg(long, env = "TIA_MCP_ONLINE_ALLOWLIST", value_name = "FILE")]
    pub online_allowlist: Option<PathBuf>,
    /// Folder for working copies (default <data dir>/work); always an allowed root.
    #[arg(long, env = "TIA_MCP_WORK_DIR", value_name = "DIR")]
    pub work_dir: Option<PathBuf>,
    /// Automatic snapshots kept per open project (older ones are pruned).
    #[arg(long, env = "TIA_MCP_KEEP_SNAPSHOTS", default_value_t = crate::config::DEFAULT_KEEP_SNAPSHOTS)]
    pub keep_snapshots: usize,
    /// Do not open the objects of successful writes in the TIA Portal editor (default: they are opened
    /// when the session has a user interface; a call can still pass show:true).
    #[arg(long, env = "TIA_MCP_NO_AUTO_SHOW")]
    pub no_auto_show: bool,
    /// Where writes go (ADR-0020): direct (default) = the project open in TIA Portal (each write is one
    /// undo step in TIA, nothing is saved automatically, large operations take a temporary backup first);
    /// copy = a working copy (snapshot per write, promote / discard). Default: `edit_strategy` of config.toml,
    /// else direct (read at start).
    #[arg(long, env = "TIA_MCP_EDIT_STRATEGY", value_parser = parse_strategy)]
    pub edit_strategy: Option<tia_policy::EditStrategy>,
    /// direct: an operation on more than this many objects (bulk import / delete, hardware plan, multi-block
    /// refactor) takes a temporary backup of the project first.
    #[arg(long, env = "TIA_MCP_BACKUP_THRESHOLD", default_value_t = crate::config::DEFAULT_BACKUP_THRESHOLD)]
    pub backup_threshold: usize,
    /// direct: temporary backups kept (older ones are deleted).
    #[arg(long, env = "TIA_MCP_KEEP_BACKUPS", default_value_t = crate::config::DEFAULT_KEEP_BACKUPS)]
    pub keep_backups: usize,
    /// Multiply all worker timeouts (tests).
    #[arg(long, env = "TIA_MCP_TIMEOUT_SCALE", default_value_t = 1.0, hide = true)]
    pub timeout_scale: f64,
    /// Do not write the log file <data dir>\logs\tia-mcp-*.log (level info, shown by tia-mcp-control;
    /// ADR-0024). The stderr log (TIA_MCP_LOG) is not affected.
    #[arg(long, env = "TIA_MCP_NO_LOG_FILE", value_parser = clap::builder::FalseyValueParser::new())]
    pub no_log_file: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Render docs/tools.md from the action catalog.
    #[command(hide = true)]
    GenDocs {
        /// Write to this file instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Run a scenario file against `tia-mcp --fake` (scripts/mcp-e2e.ps1) or a real worker (T3).
    #[command(hide = true)]
    E2e(E2eArgs),
    /// Check this machine, install the worker and connect a coding agent (--client).
    Setup(crate::setup::SetupArgs),
    /// The person's configuration (config.toml) and the mode / online targets of running servers (ADR-0029):
    /// show, set mode online [--pid N], add-target plcsim:NAME [--pid N], remove-target, follow --pid N.
    Config(crate::config_cmd::ConfigArgs),
}

/// Options of `tia-mcp e2e`.
#[derive(Debug, clap::Args)]
pub struct E2eArgs {
    /// Scenario file (JSON-compatible YAML).
    pub scenario: PathBuf,
    /// Print every request and response.
    #[arg(long)]
    pub verbose: bool,
    /// Real worker executable (e.g. Worker.V21.exe) instead of the fake (default: --fake).
    #[arg(long, value_name = "EXE", conflicts_with = "auto_worker")]
    pub worker: Option<PathBuf>,
    /// Real worker found by the server's own discovery (no --worker / --fake passed to the server,
    /// ADR-0017): tests the zero-configuration start of a portable folder.
    #[arg(long)]
    pub auto_worker: bool,
    /// Project file substituted for ${project} in the scenario steps.
    #[arg(long, value_name = "FILE")]
    pub project: Option<PathBuf>,
    /// Permission mode of the server (overrides the scenario's "mode").
    #[arg(long, value_parser = parse_mode)]
    pub mode: Option<Mode>,
    /// Edit strategy of the server (overrides the scenario's "edit_strategy"): direct or copy.
    #[arg(long, value_parser = parse_strategy)]
    pub edit_strategy: Option<tia_policy::EditStrategy>,
    /// Worker timeout scale passed to the server (overrides the scenario's "timeout_scale").
    #[arg(long, value_name = "SCALE")]
    pub timeout_scale: Option<f64>,
    /// Extra allowed root for the server (repeatable), e.g. the folder of the copied project.
    #[arg(long = "allowed-root", value_name = "DIR")]
    pub allowed_roots: Vec<PathBuf>,
    /// Launch TIA Portal with its user interface (forces ui:true on every tia_session launch step;
    /// the visible working copy of ADR-0008). Opens TIA windows on the desktop.
    #[arg(long)]
    pub ui: bool,
    /// Append the stderr log of every server (and its worker) to FILE when the scenario ends.
    #[arg(long, value_name = "FILE")]
    pub server_log: Option<PathBuf>,
}

impl E2eArgs {
    pub fn options(&self) -> crate::scenario::E2eOptions {
        crate::scenario::E2eOptions {
            verbose: self.verbose,
            worker: self.worker.clone(),
            auto_worker: self.auto_worker,
            project: self.project.clone(),
            mode: self.mode.map(|m| m.as_str().to_owned()),
            edit_strategy: self.edit_strategy.map(|s| s.as_str().to_owned()),
            timeout_scale: self.timeout_scale,
            allowed_roots: self.allowed_roots.clone(),
            ui: self.ui,
            server_log: self.server_log.clone(),
        }
    }
}

fn parse_mode(s: &str) -> Result<Mode, String> {
    s.parse::<Mode>().map_err(|e| e.to_string())
}

fn parse_strategy(s: &str) -> Result<tia_policy::EditStrategy, String> {
    s.parse::<tia_policy::EditStrategy>().map_err(|e| e.to_string())
}

/// Where the fake worker binary is.
pub fn fake_worker_path() -> PathBuf {
    if let Some(p) = std::env::var_os("TIA_MCP_FAKE_WORKER") {
        return PathBuf::from(p);
    }
    let name = format!("tia-fake-worker{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(&name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

/// No worker configured or discovered: every worker action fails with an actionable error.
struct NoWorker {
    /// Why discovery found nothing (ADR-0017).
    reason: Option<crate::discover::DiscoveryError>,
}

impl WorkerFactory for NoWorker {
    fn spawn(&self) -> BoxFuture<'_, Result<Arc<dyn WorkerConnection>, CallError>> {
        Box::pin(async {
            let e = match WorkerRegistry::new().select(None) {
                Ok(_) => CallError::internal("no worker"),
                Err(e) => e,
            };
            Err(match &self.reason {
                Some(r) => {
                    let mut e = e.with_hint(r.hint.clone());
                    e.message = r.message.clone();
                    e
                }
                None => e.with_hint(crate::discover::NO_WORKER_HINT),
            })
        })
    }

    fn describe(&self) -> serde_json::Value {
        serde_json::json!({
            "program": null,
            "discovery_error": self.reason.as_ref().map(|r| serde_json::json!({"message": r.message, "hint": r.hint})),
        })
    }
}

impl Cli {
    /// Resolve the configuration and the worker factory.
    pub fn build(&self) -> anyhow::Result<(Config, Box<dyn WorkerFactory>)> {
        let portable = crate::discover::portable_workers_dir();
        self.build_with(&Discovery {
            probe: &crate::discover::RealProbe,
            installed_dir: crate::discover::installed_workers_dir(),
            portable_dir: portable,
            home: crate::discover::home_dir(),
        })
    }

    /// [`Cli::build`] with the discovery inputs injected (tests).
    pub fn build_with(&self, d: &Discovery<'_>) -> anyhow::Result<(Config, Box<dyn WorkerFactory>)> {
        let data_dir = self.data_dir.clone().unwrap_or_else(default_data_dir);
        // ADR-0029: the person's configuration (<data dir>\config.toml). A file that cannot be read never
        // stops the server: it starts with the defaults (readonly, no online target) and says why.
        let config_file = crate::user_config::config_path(&crate::config::Config::absolute_dir(&data_dir));
        let (file_cfg, config_error) = match crate::user_config::load(&config_file) {
            Ok(c) => (c, None),
            Err(e) => {
                tracing::warn!("configuration not used (defaults apply: readonly, no online target): {e}");
                (None, Some(e))
            }
        };
        let fc = file_cfg.clone().unwrap_or_default();
        // ADR-0017: without --allowed-root (or allowed_roots in config.toml), the TIA projects folder (plus
        // the data and work dirs).
        let roots = if !self.allowed_roots.is_empty() {
            self.allowed_roots.clone()
        } else if let Some(r) = fc.allowed_roots.as_ref().filter(|r| !r.is_empty()) {
            r.iter().map(PathBuf::from).collect()
        } else {
            crate::discover::default_project_roots(d.home.as_deref())
        };
        let strategy = self.edit_strategy.or(fc.edit_strategy).unwrap_or_default();
        // Targets given on the command line / in the environment fix the list of this server.
        let cli_allowlist = if self.online_allowlist.is_some() || !self.allowed_targets.is_empty() {
            Some(
                match &self.online_allowlist {
                    Some(p) => tia_policy::OnlineAllowlist::load(p)?,
                    None => tia_policy::OnlineAllowlist::empty(),
                }
                .with_specs(&self.allowed_targets)?,
            )
        } else {
            None
        };
        use crate::policy_live::{Policy, Source, Start};
        let base = Start {
            policy: Policy {
                mode: self.mode.unwrap_or_default(),
                mode_source: if self.mode.is_some() {
                    Source::CommandLine
                } else {
                    Source::Default
                },
                allowlist: tia_policy::OnlineAllowlist::empty(),
                targets_source: Source::Default,
            },
            cli_allowlist,
            config_file: Some(config_file),
            strategy_from_config: fc.edit_strategy.map(|s| s.as_str().to_owned()),
            roots_from_config: fc.allowed_roots.clone(),
            strategy_follows_config: self.edit_strategy.is_none(),
            roots_follow_config: self.allowed_roots.is_empty(),
        };
        let policy = crate::policy_live::resolve(&base, file_cfg.as_ref(), None, None);
        let cfg = Config::new(
            policy.mode,
            data_dir,
            roots,
            self.tia_version.clone(),
            policy.targets(),
        )
        .with_keep_snapshots(self.keep_snapshots)
        .with_auto_show(!self.no_auto_show)
        .with_edit_strategy(strategy)
        .with_backups(self.backup_threshold, self.keep_backups)
        .with_live(crate::config::LiveStart {
            start: Start { policy, ..base },
            config: file_cfg,
            config_error,
        });
        let cfg = match &self.work_dir {
            Some(d) => cfg.with_work_dir(d),
            None => cfg,
        };
        if !(self.timeout_scale.is_finite() && self.timeout_scale > 0.0) {
            anyhow::bail!("--timeout-scale must be a positive number");
        }
        let timeouts = ProcessFactory::scaled_timeouts(self.timeout_scale);
        let mut discovered = None;
        let mut reason = None;
        let command = if self.fake {
            let mut c = WorkerCommand::new(fake_worker_path());
            for a in &self.fake_args {
                c = c.arg(a);
            }
            Some(c)
        } else if let Some(w) = &self.worker {
            if let Some(v) = &self.tia_version {
                // Validates the version string (V19 / V20 / V21).
                let version = v.parse().map_err(|e: CallError| anyhow::anyhow!(e.message))?;
                let mut reg = WorkerRegistry::new();
                reg.insert(version, WorkerCommand::new(w));
                Some(
                    reg.select(Some(v))
                        .map_err(|e| anyhow::anyhow!(e.message))?
                        .1
                        .clone(),
                )
            } else {
                Some(WorkerCommand::new(w))
            }
        } else {
            // ADR-0017: no --worker / --fake: discover the worker. Never fails the start: without a
            // worker the server runs and every worker action explains what is missing.
            match crate::discover::discover(
                d.probe,
                self.tia_version.as_deref(),
                &d.installed_dir,
                d.portable_dir.as_deref(),
            ) {
                Ok(sel) => {
                    for n in &sel.notes {
                        tracing::warn!("{n}");
                    }
                    tracing::info!(
                        worker = %sel.chosen.exe.display(),
                        source = sel.chosen.source.as_str(),
                        "worker discovered"
                    );
                    discovered = Some(crate::discover::selection_json(&sel));
                    Some(WorkerCommand::new(&sel.chosen.exe))
                }
                Err(e) => {
                    tracing::warn!("no worker: {} ({})", e.message, e.hint);
                    reason = Some(e);
                    None
                }
            }
        };
        let factory: Box<dyn WorkerFactory> = match command {
            Some(command) => Box::new(ProcessFactory {
                command: with_status_dir(command, &cfg.data_dir),
                export_dir: cfg.export_dir.clone(),
                timeouts,
                discovery: discovered,
                transactions: cfg.edit_strategy.is_direct(),
            }),
            None => Box::new(NoWorker { reason }),
        };
        Ok((cfg, factory))
    }
}

/// The worker learns the status folder: its password window looks there for the focus requests of the
/// control app (ADR-0023, amendment 2026-12-10).
fn with_status_dir(command: WorkerCommand, data_dir: &std::path::Path) -> WorkerCommand {
    command.env(crate::status::STATUS_DIR_ENV, crate::status::status_dir(data_dir))
}

/// Inputs of the worker discovery in [`Cli::build_with`].
pub struct Discovery<'a> {
    pub probe: &'a dyn crate::discover::SystemProbe,
    /// `%LOCALAPPDATA%\tia-mcp\workers`.
    pub installed_dir: PathBuf,
    /// `workers\` next to the executable.
    pub portable_dir: Option<PathBuf>,
    /// The user's profile (default allowed root).
    pub home: Option<PathBuf>,
}

/// stderr log (filter `TIA_MCP_LOG`, default info) plus, unless disabled, the log file of ADR-0024
/// (always level info). Returns the log file path.
fn init_logging(cli: &Cli) -> Option<PathBuf> {
    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let filter = tracing_subscriber::EnvFilter::try_from_env("TIA_MCP_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_filter(filter);
    let mut file_error = None;
    let file = if cli.no_log_file {
        None
    } else {
        let data_dir = cli.data_dir.clone().unwrap_or_else(default_data_dir);
        match crate::logfile::open_for_process(&data_dir) {
            Ok(f) => Some(f),
            Err(e) => {
                file_error = Some(format!("{}: {e}", crate::logfile::logs_dir(&data_dir).display()));
                None
            }
        }
    };
    let path = file.as_ref().map(|f| f.path().to_path_buf());
    let file_layer = file.map(|f| {
        tracing_subscriber::fmt::layer()
            .with_writer(std::sync::Mutex::new(f))
            .with_ansi(false)
            .with_filter(tracing_subscriber::filter::LevelFilter::INFO)
    });
    let _ = tracing_subscriber::registry()
        .with(stderr)
        .with(file_layer)
        .try_init();
    if let Some(e) = file_error {
        tracing::warn!("no log file (continuing with stderr only): {e}");
    }
    path
}

/// Process entry.
pub async fn run() -> ExitCode {
    let cli = Cli::parse();
    match &cli.command {
        Some(Command::GenDocs { out }) => return gen_docs(out.as_deref()),
        Some(Command::Setup(args)) => return run_setup(args.clone(), cli.data_dir.clone()).await,
        Some(Command::Config(args)) => {
            let data_dir =
                crate::config::Config::absolute_dir(&cli.data_dir.clone().unwrap_or_else(default_data_dir));
            let mut out = String::new();
            let r = crate::config_cmd::run(args, &data_dir, &mut out);
            print!("{out}");
            return match r {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("tia-mcp config: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        Some(Command::E2e(e2e)) => {
            let s = e2e.scenario.clone();
            let opts = e2e.options();
            return match tokio::task::spawn_blocking(move || crate::scenario::run_file(&s, &opts)).await {
                Ok(Ok(())) => ExitCode::SUCCESS,
                Ok(Err(e)) => {
                    eprintln!("scenario FAILED: {e:#}");
                    ExitCode::FAILURE
                }
                Err(e) => {
                    eprintln!("scenario runner crashed: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        None => {}
    }
    let log_file = init_logging(&cli);
    match serve(&cli, log_file).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("tia-mcp failed: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(cli: &Cli, log_file: Option<PathBuf>) -> anyhow::Result<()> {
    let (cfg, factory) = cli.build()?;
    tracing::info!(
        mode = cfg.mode.as_str(),
        session = %cfg.session_id,
        data_dir = %cfg.data_dir.display(),
        "tia-mcp starting"
    );
    let core = Arc::new(Core::new(cfg, factory)?);
    // Status file for tia-mcp-control (ADR-0024); removed again when the server stops. It also
    // carries the stop requests of the app (ADR-0027).
    let status = crate::status::Publisher::start(core.clone(), log_file);
    // ADR-0027: the server also ends when its client process is gone.
    crate::lifetime::watch_parent(core.clone());
    let r = serve_mcp(&core).await;
    let dir = status.path().parent().map(std::path::Path::to_path_buf);
    status.stop().await;
    if let (Ok(report), Some(dir)) = (&r, dir)
        && let Err(e) = crate::lifetime::write_report(&dir, report)
    {
        tracing::warn!("cannot write the stop report in {}: {e}", dir.display());
    }
    r.map(|_| ())
}

async fn serve_mcp(core: &Arc<Core>) -> anyhow::Result<crate::lifetime::StopReport> {
    use crate::lifetime::StopReason;
    let server = TiaMcpServer::new(core.clone());
    // rmcp drops lines above its default 16 MiB with a bare JSON-RPC `Invalid request`. Allow
    // larger lines on the transport so that oversized *tool arguments* reach the core and get a
    // proper VALIDATION_FAILED envelope (core::MAX_ARGS_BYTES); beyond MAX_LINE_BYTES the line
    // is discarded by rmcp without buffering and the connection stays open.
    let transport =
        rmcp::transport::async_rw::AsyncRwTransport::new_server(tokio::io::stdin(), tokio::io::stdout())
            .with_max_line_length(crate::core::MAX_LINE_BYTES);
    let running = server
        .serve(transport)
        .await
        .map_err(|e| anyhow::anyhow!("MCP initialization failed: {e}"))?;
    // ADR-0027: every way out (stdin EOF, stop request of the app, parent gone, Ctrl+C) runs the
    // same stop; a watchdog ends the process if that stop hangs.
    let reason = tokio::select! {
        r = running.waiting() => {
            if let Err(e) = r {
                tracing::error!("MCP service task failed: {e}");
            }
            StopReason::StdinClosed
        }
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("interrupted");
            StopReason::Interrupted
        }
        r = core.lifetime().requested() => r,
    };
    crate::lifetime::arm_watchdog();
    let report = core.stop(reason).await;
    tracing::info!("tia-mcp stopped");
    Ok(report)
}

/// `tia-mcp setup`: text (or JSON) report on stdout; exit 0 unless a check failed.
async fn run_setup(args: crate::setup::SetupArgs, data_dir: Option<PathBuf>) -> ExitCode {
    let r = tokio::task::spawn_blocking(move || {
        let probe = crate::discover::RealProbe;
        let picker = crate::setup::NativePicker;
        let picker: Option<&dyn crate::setup::FolderPicker> =
            crate::setup::interactive(&args).then_some(&picker as &dyn crate::setup::FolderPicker);
        let mut env = crate::setup::SetupEnv::real(&probe, picker)?;
        if let Some(d) = data_dir {
            env.data_dir = d;
        }
        let report = crate::setup::run(&args, &env);
        let text = if args.json {
            serde_json::to_string_pretty(&report.to_json())? + "\n"
        } else {
            report.to_text()
        };
        anyhow::Ok((report.ok(), text))
    })
    .await;
    match r {
        Ok(Ok((ok, text))) => {
            print!("{text}");
            if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Ok(Err(e)) => {
            eprintln!("setup failed: {e:#}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("setup crashed: {e}");
            ExitCode::FAILURE
        }
    }
}

fn gen_docs(out: Option<&std::path::Path>) -> ExitCode {
    let md = crate::catalog::render_markdown();
    match out {
        None => {
            print!("{md}");
            ExitCode::SUCCESS
        }
        Some(p) => match std::fs::write(p, md) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("cannot write {}: {e}", p.display());
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worker_gets_the_status_folder() {
        let c = with_status_dir(WorkerCommand::new("w.exe"), std::path::Path::new("data"));
        assert_eq!(
            c.env,
            [(
                std::ffi::OsString::from("TIA_MCP_STATUS_DIR"),
                std::path::Path::new("data").join("status").into_os_string()
            )]
        );
    }

    #[test]
    fn cli_defaults_and_fake_args() {
        let cli = Cli::try_parse_from([
            "tia-mcp",
            "--fake",
            "--fake-arg",
            "--dialog-block",
            "--fake-arg=--hang-on=project.tree",
            "--allowed-root",
            "C:/x",
        ])
        .unwrap();
        assert!(cli.fake);
        assert_eq!(cli.fake_args, ["--dialog-block", "--hang-on=project.tree"]);
        assert_eq!(cli.allowed_roots.len(), 1);
        assert!(Cli::try_parse_from(["tia-mcp", "--mode", "bogus"]).is_err());
        let cli = Cli::try_parse_from(["tia-mcp", "--mode", "edit"]).unwrap();
        assert_eq!(cli.mode, Some(Mode::Edit));
        let cli = Cli::try_parse_from(["tia-mcp", "gen-docs"]).unwrap();
        assert!(matches!(cli.command, Some(Command::GenDocs { .. })));
    }

    struct Reg(&'static str);
    impl crate::discover::SystemProbe for Reg {
        fn openness_registry(&self) -> Result<Option<String>, String> {
            Ok(Some(self.0.to_owned()))
        }
        fn allowlist_registry(&self) -> Option<String> {
            None
        }
        fn group_outputs(&self) -> (Option<String>, Option<String>, Option<String>) {
            (None, None, None)
        }
        fn plcsim_advanced(&self) -> Option<PathBuf> {
            None
        }
    }
    const REG_V21: &str = "HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\21.0\r\n    PortalVersion    REG_SZ    V21\r\n";

    /// ADR-0017: `tia-mcp` without arguments discovers the worker and allows the TIA projects folder.
    #[test]
    fn zero_config_build() {
        let t = tempfile::tempdir().unwrap();
        let pkg = t.path().join("pkg").join("workers");
        let exe = pkg.join("V21").join("Worker.V21.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"x").unwrap();
        let home = t.path().join("home");
        let d = Discovery {
            probe: &Reg(REG_V21),
            installed_dir: t.path().join("local").join("workers"),
            portable_dir: Some(pkg.clone()),
            home: Some(home.clone()),
        };
        let data = t.path().join("data");
        let cli = Cli::try_parse_from(["tia-mcp", "--data-dir", data.to_str().unwrap()]).unwrap();
        let (cfg, f) = cli.build_with(&d).unwrap();
        assert_eq!(cfg.mode, Mode::Readonly);
        let desc = f.describe();
        assert_eq!(desc["program"], exe.display().to_string());
        assert_eq!(desc["discovery"]["source"], "portable");
        assert_eq!(desc["discovery"]["tia_version"], "V21");
        let automation = home.join("Documents").join("Automation");
        assert_eq!(cfg.allowed_roots.contains(&automation), cfg!(windows));
        assert!(
            cfg.allowed_roots.contains(&cfg.data_dir),
            "data dir (holding the work dir) is always allowed"
        );
        // An explicit --allowed-root replaces the default; --worker / --fake skip discovery.
        let cli = Cli::try_parse_from(["tia-mcp", "--allowed-root", "C:/p", "--worker", "W.exe"]).unwrap();
        let (cfg, f) = cli.build_with(&d).unwrap();
        assert!(!cfg.allowed_roots.contains(&automation));
        assert_eq!(f.describe()["program"], "W.exe");
        assert!(f.describe()["discovery"].is_null());
        // Nothing found: the server still builds; the reason is reported.
        let d = Discovery {
            portable_dir: None,
            ..d
        };
        let cli = Cli::try_parse_from(["tia-mcp"]).unwrap();
        let (_, f) = cli.build_with(&d).unwrap();
        let desc = f.describe();
        assert!(desc["program"].is_null());
        assert!(
            desc["discovery_error"]["message"]
                .as_str()
                .unwrap()
                .contains("no worker for the installed TIA Portal version(s) V21")
        );
        assert!(
            desc["discovery_error"]["hint"]
                .as_str()
                .unwrap()
                .contains("tia-mcp setup")
        );
    }

    #[test]
    fn setup_args() {
        let cli = Cli::try_parse_from([
            "tia-mcp",
            "setup",
            "--client",
            "claude-code",
            "--scope",
            "user",
            "--mode",
            "edit",
            "--json",
        ])
        .unwrap();
        let Some(Command::Setup(a)) = cli.command else {
            panic!("expected setup")
        };
        assert_eq!(a.client, Some(crate::client_config::Client::ClaudeCode));
        assert_eq!(a.scope, Some(crate::client_config::Scope::User));
        assert_eq!(a.mode, Some(Mode::Edit));
        assert!(a.json && !a.no_install);
        assert!(Cli::try_parse_from(["tia-mcp", "setup", "--client", "emacs"]).is_err());
        let cli = Cli::try_parse_from(["tia-mcp", "e2e", "s.yaml", "--auto-worker"]).unwrap();
        let Some(Command::E2e(a)) = cli.command else {
            panic!("expected e2e")
        };
        assert!(a.options().auto_worker);
        assert!(Cli::try_parse_from(["tia-mcp", "e2e", "s.yaml", "--auto-worker", "--worker", "W"]).is_err());
    }

    #[test]
    fn e2e_options() {
        let cli = Cli::try_parse_from(["tia-mcp", "e2e", "s.yaml"]).unwrap();
        let Some(Command::E2e(a)) = cli.command else {
            panic!("expected e2e")
        };
        let o = a.options();
        assert!(o.worker.is_none() && o.project.is_none() && o.mode.is_none());
        assert!(o.allowed_roots.is_empty() && o.timeout_scale.is_none());
        assert!(!o.ui);

        let cli = Cli::try_parse_from([
            "tia-mcp",
            "e2e",
            "s.yaml",
            "--worker",
            "W.exe",
            "--project",
            "C:/p/Sample.ap21",
            "--mode",
            "edit",
            "--timeout-scale",
            "2.5",
            "--allowed-root",
            "C:/p",
            "--allowed-root",
            "C:/q",
            "--verbose",
            "--ui",
        ])
        .unwrap();
        let Some(Command::E2e(a)) = cli.command else {
            panic!("expected e2e")
        };
        let o = a.options();
        assert_eq!(o.worker.as_deref(), Some(std::path::Path::new("W.exe")));
        assert_eq!(
            o.project.as_deref(),
            Some(std::path::Path::new("C:/p/Sample.ap21"))
        );
        assert_eq!(o.mode.as_deref(), Some("edit"));
        assert_eq!(o.timeout_scale, Some(2.5));
        assert_eq!(o.allowed_roots.len(), 2);
        assert!(o.verbose);
        assert!(o.ui);
        assert!(Cli::try_parse_from(["tia-mcp", "e2e", "s.yaml", "--mode", "bogus"]).is_err());
    }
}
