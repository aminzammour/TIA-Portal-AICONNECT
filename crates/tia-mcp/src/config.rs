//! Resolved server configuration.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use tia_policy::{EditStrategy, Mode, OnlineAllowlist};

/// Everything the server needs after CLI parsing.
#[derive(Debug, Clone)]
pub struct Config {
    pub mode: Mode,
    /// Absolute data directory (`audit.jsonl`, `sessions/`).
    pub data_dir: PathBuf,
    pub session_id: String,
    /// `<data_dir>/sessions/<session_id>/exports`.
    pub export_dir: PathBuf,
    /// `--allowed-root`s plus the data dir (absolute).
    pub allowed_roots: Vec<PathBuf>,
    /// `--tia-version`, if given.
    pub tia_version: Option<String>,
    /// `--allowed-target` / `TIA_MCP_ALLOWED_TARGETS` as given (also part of `online_allowlist`).
    pub allowed_targets: Vec<String>,
    /// Online target allowlist (`--online-allowlist` file + `--allowed-target`); default empty (ADR-0016).
    pub online_allowlist: OnlineAllowlist,
    /// Folder for working copies (`<work_dir>/<project>-wc-<timestamp>/`, ADR-0010); default
    /// `<data_dir>/work`. Always an allowed root.
    pub work_dir: PathBuf,
    /// Automatic snapshots kept per open project (older ones are pruned).
    pub keep_snapshots: usize,
    /// Open the objects of every successful write in the TIA Portal editor when the session has a
    /// user interface (ADR-0018); `--no-auto-show` turns it off (a call can still pass show:true).
    pub auto_show: bool,
    /// Where writes go (ADR-0020): `direct` (default) = the open project, `copy` = a working copy.
    pub edit_strategy: EditStrategy,
    /// `direct`: operations on more than this many objects take a temporary backup first.
    pub backup_threshold: usize,
    /// `direct`: temporary backups kept per session (older ones are deleted).
    pub keep_backups: usize,
    /// ADR-0029: where `mode` and the online targets come from and the configuration file the server
    /// follows while it runs. `None` (a server built in code, tests): `mode` and `online_allowlist` are
    /// fixed, as if given on the command line.
    pub live: Option<LiveStart>,
}

/// The start of the live policy (ADR-0029): what [`crate::cli::Cli::build`] resolved.
#[derive(Debug, Clone)]
pub struct LiveStart {
    pub start: crate::policy_live::Start,
    /// The configuration read at start (`None`: no file, or unreadable).
    pub config: Option<crate::user_config::UserConfig>,
    /// Why the configuration could not be read at start.
    pub config_error: Option<String>,
}

/// Default of [`Config::backup_threshold`].
pub const DEFAULT_BACKUP_THRESHOLD: usize = 10;
/// Default of [`Config::keep_backups`].
pub const DEFAULT_KEEP_BACKUPS: usize = 5;

/// Default of [`Config::keep_snapshots`].
pub const DEFAULT_KEEP_SNAPSHOTS: usize = 20;

impl Config {
    /// Build a config; relative paths are resolved against the current directory.
    pub fn new(
        mode: Mode,
        data_dir: PathBuf,
        extra_roots: Vec<PathBuf>,
        tia_version: Option<String>,
        allowed_targets: Vec<String>,
    ) -> Config {
        let data_dir = absolute(&data_dir);
        let session_id = new_session_id();
        let export_dir = data_dir.join("sessions").join(&session_id).join("exports");
        let mut allowed_roots: Vec<PathBuf> = extra_roots.iter().map(|p| absolute(p)).collect();
        allowed_roots.push(data_dir.clone());
        let work_dir = data_dir.join("work");
        Config {
            mode,
            data_dir,
            session_id,
            export_dir,
            allowed_roots,
            tia_version,
            allowed_targets,
            online_allowlist: OnlineAllowlist::empty(),
            work_dir,
            keep_snapshots: DEFAULT_KEEP_SNAPSHOTS,
            auto_show: true,
            edit_strategy: EditStrategy::default(),
            backup_threshold: DEFAULT_BACKUP_THRESHOLD,
            keep_backups: DEFAULT_KEEP_BACKUPS,
            live: None,
        }
    }

    /// Use another working-copy folder (added to the allowed roots).
    pub fn with_work_dir(mut self, dir: &Path) -> Config {
        self.work_dir = absolute(dir);
        if !self.allowed_roots.contains(&self.work_dir) {
            self.allowed_roots.push(self.work_dir.clone());
        }
        self
    }

    /// Use this online target allowlist.
    pub fn with_online_allowlist(mut self, a: OnlineAllowlist) -> Config {
        self.online_allowlist = a;
        self
    }

    /// Turn the automatic editor opening after writes on or off (ADR-0018).
    pub fn with_auto_show(mut self, on: bool) -> Config {
        self.auto_show = on;
        self
    }

    /// `p` made absolute against the current directory (as [`Config::new`] does with the data dir).
    pub fn absolute_dir(p: &Path) -> PathBuf {
        absolute(p)
    }

    /// Follow a configuration file while running (ADR-0029).
    pub fn with_live(mut self, live: LiveStart) -> Config {
        self.mode = live.start.policy.mode;
        self.online_allowlist = live.start.policy.allowlist.clone();
        self.live = Some(live);
        self
    }

    /// The live policy of a server with this configuration.
    pub fn live_policy(&self) -> crate::policy_live::LivePolicy {
        use crate::policy_live::{LivePolicy, Policy, Source, Start};
        match &self.live {
            Some(l) => LivePolicy::new(l.start.clone(), l.config.clone(), l.config_error.clone()),
            None => LivePolicy::new(
                Start {
                    policy: Policy {
                        mode: self.mode,
                        mode_source: Source::CommandLine,
                        allowlist: self.online_allowlist.clone(),
                        targets_source: Source::CommandLine,
                    },
                    cli_allowlist: Some(self.online_allowlist.clone()),
                    config_file: None,
                    strategy_from_config: None,
                    roots_from_config: None,
                    strategy_follows_config: false,
                    roots_follow_config: false,
                },
                None,
                None,
            ),
        }
    }

    /// Use this edit strategy (ADR-0020).
    pub fn with_edit_strategy(mut self, s: EditStrategy) -> Config {
        self.edit_strategy = s;
        self
    }

    /// `direct`: back up before operations on more than `n` objects; keep at most `keep` (at least 1) backups.
    pub fn with_backups(mut self, n: usize, keep: usize) -> Config {
        self.backup_threshold = n;
        self.keep_backups = keep.max(1);
        self
    }

    /// Keep at most `n` (at least 1) automatic snapshots per project.
    pub fn with_keep_snapshots(mut self, n: usize) -> Config {
        self.keep_snapshots = n.max(1);
        self
    }

    pub fn audit_path(&self) -> PathBuf {
        self.data_dir.join("audit.jsonl")
    }
}

/// `s-<unix seconds hex><millis hex>-<pid hex>`.
pub fn new_session_id() -> String {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!(
        "s-{:x}{:03x}-{:x}",
        t.as_secs(),
        t.subsec_millis(),
        std::process::id()
    )
}

fn absolute(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|c| c.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    }
}

/// `%LOCALAPPDATA%/tia-mcp` on Windows, `$XDG_DATA_HOME/tia-mcp` or `~/.local/share/tia-mcp`
/// elsewhere, the temp dir as a last resort.
pub fn default_data_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("tia-mcp")
}
