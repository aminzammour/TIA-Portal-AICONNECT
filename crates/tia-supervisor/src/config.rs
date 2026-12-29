//! Worker command line and supervisor configuration.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use tia_protocol::{TimeoutClass, method_spec};

/// How long `shutdown` waits for a worker to exit on its own before killing it.
///
/// Raised from 5 s to 60 s (2026-12-08, T3 run 20261208-121419-t3c): on `worker.shutdown` a real
/// worker closes the project of a TIA Portal it launched, disposes it and waits up to 30 s for the
/// process to exit, then terminates exactly that pid (up to ~10 s more). Killing the worker earlier
/// would leave that TIA Portal behind as an orphan. A worker that exits at once is not slowed down.
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(60);

/// Default [`SupervisorConfig::ui_probe_interval`]. A connection request (`session.launch` /
/// `session.attach`) that shows the same blocking window on two consecutive probes fails early with
/// `AWAITING_USER_APPROVAL`; other requests are classified when their watchdog expires.
pub const DEFAULT_UI_PROBE_INTERVAL: Duration = Duration::from_secs(5);

/// Command line of a worker process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Extra environment variables (the rest is inherited).
    pub env: Vec<(OsString, OsString)>,
    pub cwd: Option<PathBuf>,
}

impl WorkerCommand {
    /// A command without arguments, extra environment or working directory.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        WorkerCommand {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

/// Timeouts per class (`docs/worker-protocol.md` §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeoutConfig {
    pub fast: Duration,
    pub normal: Duration,
    pub long: Duration,
}

impl Default for TimeoutConfig {
    fn default() -> Self {
        TimeoutConfig {
            fast: Duration::from_millis(TimeoutClass::Fast.default_ms()),
            normal: Duration::from_millis(TimeoutClass::Normal.default_ms()),
            long: Duration::from_millis(TimeoutClass::Long.default_ms()),
        }
    }
}

impl TimeoutConfig {
    pub fn for_class(&self, class: TimeoutClass) -> Duration {
        match class {
            TimeoutClass::Fast => self.fast,
            TimeoutClass::Normal => self.normal,
            TimeoutClass::Long => self.long,
        }
    }

    /// Timeout of a method by its class; unknown methods use `normal`.
    pub fn for_method(&self, method: &str) -> Duration {
        self.for_class(method_spec(method).map_or(TimeoutClass::Normal, |m| m.timeout))
    }
}

/// Supervisor settings for one worker session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorConfig {
    /// Sent as `worker.hello.client`, e.g. `tia-mcp/0.1.0`.
    pub client_name: String,
    pub timeouts: TimeoutConfig,
    /// Per-session export folder, sent in `session.configure`.
    pub export_dir: PathBuf,
    /// How long `shutdown` waits for a voluntary exit before killing the worker.
    pub shutdown_grace: Duration,
    /// Watchdog probe period (AC-021): while a request is in flight the supervisor asks a worker that
    /// advertises `ui_probe` which TIA Portal windows are open (`$/probe_ui`), to tell an approval
    /// prompt or a modal dialog from a plain hang. `Duration::ZERO` disables probing.
    pub ui_probe_interval: Duration,
    /// ADR-0020: ask the worker to wrap transactional write methods in an Openness transaction
    /// (`session.configure.transactions`; edit strategy `direct`).
    pub transactions: bool,
}

impl SupervisorConfig {
    /// Defaults: client `tia-mcp/<version>`, protocol default timeouts, [`DEFAULT_SHUTDOWN_GRACE`],
    /// [`DEFAULT_UI_PROBE_INTERVAL`].
    pub fn new(export_dir: impl Into<PathBuf>) -> Self {
        SupervisorConfig {
            client_name: concat!("tia-mcp/", env!("CARGO_PKG_VERSION")).to_owned(),
            timeouts: TimeoutConfig::default(),
            export_dir: export_dir.into(),
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
            ui_probe_interval: DEFAULT_UI_PROBE_INTERVAL,
            transactions: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_timeouts_follow_class() {
        let t = TimeoutConfig::default();
        assert_eq!(t.for_method("worker.hello"), Duration::from_secs(10));
        assert_eq!(t.for_method("blocks.export"), Duration::from_secs(120));
        assert_eq!(t.for_method("plc.compile"), Duration::from_secs(1800));
        assert_eq!(t.for_method("no.such_method"), Duration::from_secs(120));
    }

    #[test]
    fn config_defaults() {
        let c = SupervisorConfig::new("x");
        assert!(c.client_name.starts_with("tia-mcp/"));
        assert_eq!(c.shutdown_grace, DEFAULT_SHUTDOWN_GRACE);
    }
}
