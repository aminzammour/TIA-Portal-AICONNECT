//! Permission mode and online targets of a RUNNING server (ADR-0029).
//!
//! The mode and the online target allowlist can change while the server runs, but only by a person:
//! through `<data dir>\config.toml` (followed when the server's command line does not fix the value)
//! or a per-server request `<data dir>\status\<pid>.mode` (the control app, `tia-mcp config ... --pid`).
//! No MCP action writes either file (protected paths). Every change is logged, audited, published in the
//! status file and told to the agent once (warning `POLICY_CHANGED`). Lowering the mode or removing a
//! target revokes every confirmation token issued before.
//!
//! A call sees one policy from start to end ([`CALL_POLICY`]), so its pre-gate and its decision never
//! read two different modes.

use std::path::PathBuf;

use serde::Serialize;
use serde_json::json;
use tia_policy::{Mode, OnlineAllowlist};

use crate::user_config::{self, ModeRequest, UserConfig};

/// Where a setting comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Command-line argument or `TIA_MCP_*` environment variable (fixed for this server unless a person
    /// changes this server alone).
    #[default]
    CommandLine,
    /// `config.toml`.
    Config,
    /// Built-in default.
    Default,
    /// A person changed this running server (control app / `tia-mcp config --pid`).
    Person,
}

impl Source {
    pub const fn as_str(self) -> &'static str {
        match self {
            Source::CommandLine => "command_line",
            Source::Config => "config",
            Source::Default => "default",
            Source::Person => "person",
        }
    }

    /// Follows `config.toml` when it changes.
    pub const fn follows_config(self) -> bool {
        matches!(self, Source::Config | Source::Default)
    }
}

/// Mode and targets in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub mode: Mode,
    pub mode_source: Source,
    pub allowlist: OnlineAllowlist,
    pub targets_source: Source,
}

impl Policy {
    pub fn targets(&self) -> Vec<String> {
        self.allowlist.entries().iter().map(ToString::to_string).collect()
    }
}

tokio::task_local! {
    /// The policy of the running call (set by `Core::call`).
    pub static CALL_POLICY: Policy;
}

/// What the server was started with (command line / environment) and the configuration values it used.
#[derive(Debug, Clone)]
pub struct Start {
    /// The policy at start.
    pub policy: Policy,
    /// The allowlist given on the command line (`--online-allowlist` file + `--allowed-target`), when the
    /// targets come from there.
    pub cli_allowlist: Option<OnlineAllowlist>,
    /// The configuration file followed (`None`: none, e.g. a test server built in code).
    pub config_file: Option<PathBuf>,
    /// `edit_strategy` / `allowed_roots` at start and whether `config.toml` provided them (a change in the
    /// file then needs a restart).
    pub strategy_from_config: Option<String>,
    pub roots_from_config: Option<Vec<String>>,
    pub strategy_follows_config: bool,
    pub roots_follow_config: bool,
}

/// A change of the policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub before: Policy,
    pub after: Policy,
    /// Who / what: `config.toml`, `control app`, `tia-mcp config`.
    pub by: String,
}

impl Change {
    /// Lowered mode or a removed target: the tokens issued before are revoked.
    pub fn revokes_tokens(&self) -> bool {
        self.after.mode < self.before.mode
            || self
                .before
                .allowlist
                .entries()
                .iter()
                .any(|e| !self.after.allowlist.entries().contains(e))
    }

    /// English one-liner for the log, the audit and the agent.
    pub fn message(&self) -> String {
        let mut parts = Vec::new();
        if self.before.mode != self.after.mode {
            parts.push(format!(
                "permission mode {} -> {}",
                self.before.mode, self.after.mode
            ));
        }
        if self.before.allowlist != self.after.allowlist {
            let list = |p: &Policy| {
                let t = p.targets();
                if t.is_empty() {
                    "(none)".to_owned()
                } else {
                    t.join(", ")
                }
            };
            parts.push(format!(
                "online targets [{}] -> [{}]",
                list(&self.before),
                list(&self.after)
            ));
        }
        let mut s = format!("a person changed this server ({}): {}", self.by, parts.join("; "));
        if self.revokes_tokens() {
            s.push_str("; confirmation tokens issued before are no longer valid");
        }
        s
    }
}

/// The live policy of a server.
#[derive(Debug)]
pub struct LivePolicy {
    start: Start,
    person_mode: Option<Mode>,
    person_targets: Option<OnlineAllowlist>,
    /// Last good configuration.
    config: Option<UserConfig>,
    config_error: Option<String>,
    stamp: Option<(u64, Option<std::time::SystemTime>)>,
    current: Policy,
    changed_ms: Option<u64>,
    restart_needed: Vec<String>,
}

/// The allowlist of a list of specs (already validated; invalid entries are skipped with a log line).
fn allowlist_of(specs: &[String]) -> OnlineAllowlist {
    let mut a = OnlineAllowlist::empty();
    for s in specs {
        match a.clone().with_specs(std::slice::from_ref(s)) {
            Ok(x) => a = x,
            Err(e) => tracing::warn!("online target ignored: {e}"),
        }
    }
    a
}

/// Resolve the policy: person > command line > configuration > default.
pub fn resolve(
    start: &Start,
    config: Option<&UserConfig>,
    person_mode: Option<Mode>,
    person_targets: Option<&OnlineAllowlist>,
) -> Policy {
    let (mode, mode_source) = match person_mode {
        Some(m) => (m, Source::Person),
        None if start.policy.mode_source == Source::CommandLine => (start.policy.mode, Source::CommandLine),
        None => match config.and_then(|c| c.mode) {
            Some(m) => (m, Source::Config),
            None => (Mode::default(), Source::Default),
        },
    };
    let (allowlist, targets_source) = match person_targets {
        Some(a) => (a.clone(), Source::Person),
        None => match &start.cli_allowlist {
            Some(a) => (a.clone(), Source::CommandLine),
            None => match config.and_then(|c| c.allowed_targets.as_deref()) {
                Some(t) => (allowlist_of(t), Source::Config),
                None => (OnlineAllowlist::empty(), Source::Default),
            },
        },
    };
    Policy {
        mode,
        mode_source,
        allowlist,
        targets_source,
    }
}

impl LivePolicy {
    /// The policy of a server at start; `config` is the configuration read at start.
    pub fn new(start: Start, config: Option<UserConfig>, config_error: Option<String>) -> LivePolicy {
        let stamp = start.config_file.as_deref().and_then(user_config::stamp);
        let current = start.policy.clone();
        LivePolicy {
            start,
            person_mode: None,
            person_targets: None,
            config,
            config_error,
            stamp,
            current,
            changed_ms: None,
            restart_needed: Vec::new(),
        }
    }

    pub fn current(&self) -> &Policy {
        &self.current
    }

    pub fn config_file(&self) -> Option<&std::path::Path> {
        self.start.config_file.as_deref()
    }

    pub fn config_error(&self) -> Option<&str> {
        self.config_error.as_deref()
    }

    pub fn changed_ms(&self) -> Option<u64> {
        self.changed_ms
    }

    pub fn restart_needed(&self) -> &[String] {
        &self.restart_needed
    }

    fn recompute(&mut self, by: &str, now_ms: u64) -> Option<Change> {
        let after = resolve(
            &self.start,
            self.config.as_ref(),
            self.person_mode,
            self.person_targets.as_ref(),
        );
        // Settings read at start only.
        let mut restart = Vec::new();
        if let Some(c) = &self.config {
            let strategy = c.edit_strategy.map(|s| s.as_str().to_owned());
            if self.start.strategy_follows_config && strategy != self.start.strategy_from_config {
                restart.push("edit_strategy".to_owned());
            }
            if self.start.roots_follow_config && c.allowed_roots != self.start.roots_from_config {
                restart.push("allowed_roots".to_owned());
            }
        }
        self.restart_needed = restart;
        if after == self.current {
            return None;
        }
        let change = Change {
            before: self.current.clone(),
            after: after.clone(),
            by: by.to_owned(),
        };
        self.current = after;
        if change.before.mode != change.after.mode || change.before.allowlist != change.after.allowlist {
            self.changed_ms = Some(now_ms);
            Some(change)
        } else {
            // Only a source changed (e.g. the same mode now from the file): no notice.
            None
        }
    }

    /// Re-read the configuration file when it changed. A file that cannot be read keeps the last good
    /// configuration (and is reported in `config_error`).
    pub fn poll_config(&mut self, now_ms: u64) -> Option<Change> {
        let path = self.start.config_file.clone()?;
        let stamp = user_config::stamp(&path);
        if stamp == self.stamp {
            return None;
        }
        self.stamp = stamp;
        match user_config::load(&path) {
            Ok(c) => {
                if self.config_error.take().is_some() {
                    tracing::info!("configuration {} is readable again", path.display());
                }
                self.config = c;
            }
            Err(e) => {
                tracing::warn!(
                    "configuration not applied (the server keeps its current mode and targets): {e}"
                );
                self.config_error = Some(e);
                return None;
            }
        }
        self.recompute(user_config::CONFIG_FILE, now_ms)
    }

    /// Apply a person's request for this server.
    pub fn apply_request(&mut self, r: &ModeRequest, now_ms: u64) -> Option<Change> {
        if r.follow_config {
            self.person_mode = None;
            self.person_targets = None;
        }
        if let Some(m) = r.mode {
            self.person_mode = Some(m);
        }
        if let Some(t) = &r.allowed_targets {
            self.person_targets = Some(allowlist_of(t));
        }
        let by = if r.by.trim().is_empty() {
            "per-server request".to_owned()
        } else {
            r.by.chars().take(64).collect()
        };
        self.recompute(&by, now_ms)
    }
}

/// The hint of a `PERMISSION_MODE` refusal (ADR-0029): how the PERSON switches this running server to
/// `wanted`, without restarting the server, the coding agent or TIA Portal. Names the server's pid and
/// where its current mode comes from.
pub fn mode_hint(current: &Policy, wanted: Mode, pid: u32) -> String {
    let w = wanted.as_str();
    let mut s = format!(
        "ask the user: only a person can switch this server (pid {pid}, mode `{}` from {}) to `{w}`, while it runs \
         (no restart of the server, the coding agent or TIA Portal): in tia-mcp-control, Servers > this server > \
         Mode > {}; or in a terminal `tia-mcp config set mode {w} --pid {pid}`",
        current.mode,
        source_text(current.mode_source),
        match wanted {
            Mode::Readonly => "Read-only",
            Mode::Edit => "Edit",
            Mode::Online => "Online",
        },
    );
    if current.mode_source.follows_config() {
        s.push_str(&format!(
            "; `tia-mcp config set mode {w}` changes the default of every server that follows config.toml"
        ));
    } else if current.mode_source == Source::CommandLine {
        s.push_str(
            "; its --mode argument fixes it against config.toml (remove --mode from the client entry, or run \
             `tia-mcp setup` again, to follow config.toml)",
        );
    }
    if wanted == Mode::Online {
        s.push_str(
            "; online targets must also be allowed by the person (tia-mcp-control > Allowed targets, or \
             `tia-mcp config add-target plcsim:<instance>`)",
        );
    }
    s.push_str(". The agent cannot change the mode.");
    s
}

/// The hint of a target that is not in the online allowlist (ADR-0029).
pub fn allowlist_hint(current: &Policy, pid: u32) -> String {
    format!(
        "ask the user: only a person can allow an online target, while the server runs: in tia-mcp-control, Servers > \
         this server (pid {pid}) > Allowed targets; or `tia-mcp config add-target plcsim:<instance>` / \
         `device:<ip>/<pn_name>` (add --pid {pid} for this server only). The targets of this server come from {}{}. \
         The agent cannot change the allowlist.",
        source_text(current.targets_source),
        if current.targets_source == Source::CommandLine {
            " (its --allowed-target / --online-allowlist fix them against config.toml; --pid still works)"
        } else {
            ""
        }
    )
}

/// Allowed roots named in a path refusal at most.
const MAX_ROOTS_NAMED: usize = 16;

/// The allowed roots as text for a refusal: at most [`MAX_ROOTS_NAMED`], each at most 260 characters.
pub(crate) fn allowed_roots_text(roots: &[PathBuf]) -> Vec<String> {
    let mut v: Vec<String> = roots
        .iter()
        .take(MAX_ROOTS_NAMED)
        .map(|r| r.display().to_string().chars().take(260).collect())
        .collect();
    if roots.len() > MAX_ROOTS_NAMED {
        v.push(format!("... ({} more)", roots.len() - MAX_ROOTS_NAMED));
    }
    v
}

fn source_text(s: Source) -> &'static str {
    match s {
        Source::CommandLine => "its command line",
        Source::Config => "config.toml",
        Source::Default => "the default",
        Source::Person => "a person's change of this server",
    }
}

impl crate::core::Core {
    /// Replace the hint of a `PERMISSION_MODE` / allowlist refusal by the live one ([`mode_hint`]).
    pub(crate) fn explain_mode(
        &self,
        mut e: crate::respond::ToolError,
        wanted: Mode,
    ) -> crate::respond::ToolError {
        if e.code == tia_protocol::ErrorCode::PermissionMode {
            e.hint = Some(self.mode_hint(wanted));
        }
        e
    }

    /// The live hint of a refused online target (mode first, then the allowlist).
    pub(crate) fn explain_online(&self, mut e: crate::respond::ToolError) -> crate::respond::ToolError {
        if e.code == tia_protocol::ErrorCode::PermissionMode {
            e.hint = Some(if e.message.contains("online allowlist") {
                self.allowlist_hint()
            } else {
                self.mode_hint(Mode::Online)
            });
        }
        e
    }

    /// Path safety of every path an MCP call names (SPEC 9.8): inside an allowed root, and never the
    /// person's configuration, the status folder (stop and mode requests) or the control app's folder
    /// (ADR-0029: the agent must not be able to raise its own mode or change the allowlist).
    pub(crate) fn check_path(&self, p: &std::path::Path) -> Result<PathBuf, crate::respond::ToolError> {
        let checked = self
            .roots_guard
            .check(p)
            .map_err(|d| self.path_refused(d.into()))?;
        let mut protected = user_config::protected_paths(&self.cfg.data_dir);
        if let Some(f) = self.live_policy().config_file() {
            protected.push(f.to_path_buf());
        }
        if user_config::is_protected(&checked, &protected) {
            return Err(self.path_refused(crate::respond::ToolError::validation(format!(
                "path `{}` rejected: it is tia-mcp's own configuration or status folder, which only the person \
                 changes (ADR-0029)",
                checked.display()
            ))));
        }
        Ok(checked)
    }

    /// A refused path (field report 2026-12-15: the agent needed a get_capabilities call to learn where it
    /// may read and write): `details.allowed_roots` and the roots in the hint (bounded). `e.hint`, when set,
    /// is kept in front of the roots.
    pub(crate) fn path_refused(&self, e: crate::respond::ToolError) -> crate::respond::ToolError {
        let roots = allowed_roots_text(&self.roots_guard.roots());
        let lead = e
            .hint
            .clone()
            .filter(|h| !h.contains("see get_capabilities"))
            .map_or_else(String::new, |h| format!("{h}. "));
        let hint = format!(
            "{lead}Allowed roots: {}. Use an absolute path inside one of them (without `..`, alternate data \
             streams or device names); a file elsewhere (e.g. Downloads) must be copied into one first. Only the \
             person can add a root (allowed_roots in config.toml or --allowed-root, applied at the next server start)",
            roots.join("; ")
        );
        e.with_hint(hint).with_detail("allowed_roots", json!(roots))
    }

    /// The live mode hint of this server ([`mode_hint`]), naming its data dir when it is not the default one
    /// (`tia-mcp config` must find the same status folder).
    pub(crate) fn mode_hint(&self, wanted: Mode) -> String {
        self.cli_hint(mode_hint(&self.policy(), wanted, std::process::id()))
    }

    /// `tia-mcp config ...` in a hint, with `--data-dir` when this server does not use the default one.
    fn cli_hint(&self, hint: String) -> String {
        let default = crate::config::Config::absolute_dir(&crate::config::default_data_dir());
        if user_config::comparable(&self.cfg.data_dir) == user_config::comparable(&default) {
            return hint;
        }
        hint.replace(
            "`tia-mcp config ",
            &format!("`tia-mcp --data-dir \"{}\" config ", self.cfg.data_dir.display()),
        )
    }

    /// The live allowlist hint of this server.
    pub(crate) fn allowlist_hint(&self) -> String {
        self.cli_hint(allowlist_hint(&self.policy(), std::process::id()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_tell_the_person_how_to_switch_without_restart() {
        let p = Policy {
            mode: Mode::Edit,
            mode_source: Source::Config,
            allowlist: OnlineAllowlist::empty(),
            targets_source: Source::Default,
        };
        let h = mode_hint(&p, Mode::Online, 77);
        assert!(h.contains("tia-mcp-control"), "{h}");
        assert!(h.contains("tia-mcp config set mode online --pid 77"), "{h}");
        assert!(h.contains("tia-mcp config set mode online`"), "{h}");
        assert!(h.contains("no restart"), "{h}");
        assert!(h.contains("add-target"), "{h}");
        assert!(h.contains("The agent cannot change the mode"), "{h}");
        assert!(!h.contains("restart the server with"), "{h}");
        let pinned = Policy {
            mode_source: Source::CommandLine,
            ..p.clone()
        };
        let h = mode_hint(&pinned, Mode::Edit, 77);
        assert!(h.contains("--mode argument fixes it"), "{h}");
        assert!(!h.contains("add-target"), "{h}");
        let h = allowlist_hint(&p, 77);
        assert!(
            h.contains("add-target plcsim:<instance>") && h.contains("--pid 77"),
            "{h}"
        );
    }

    fn start(mode: Option<Mode>, cli_targets: Option<&[&str]>, file: Option<PathBuf>) -> Start {
        let cli_allowlist = cli_targets.map(|t| {
            OnlineAllowlist::empty()
                .with_specs(&t.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
                .unwrap()
        });
        let config = file.as_deref().and_then(|f| user_config::load(f).ok().flatten());
        let base = Start {
            policy: Policy {
                mode: Mode::Readonly,
                mode_source: if mode.is_some() {
                    Source::CommandLine
                } else {
                    Source::Default
                },
                allowlist: OnlineAllowlist::empty(),
                targets_source: if cli_targets.is_some() {
                    Source::CommandLine
                } else {
                    Source::Default
                },
            },
            cli_allowlist,
            config_file: file,
            strategy_from_config: None,
            roots_from_config: None,
            strategy_follows_config: true,
            roots_follow_config: true,
        };
        let mut policy = resolve(&base, config.as_ref(), None, None);
        if let Some(m) = mode {
            policy.mode = m;
            policy.mode_source = Source::CommandLine;
        }
        Start { policy, ..base }
    }

    fn write(p: &std::path::Path, text: &str) {
        std::fs::write(p, text).unwrap();
        // A different size makes the stamp differ even within one mtime tick.
    }

    #[test]
    fn precedence_person_over_command_line_over_config_over_default() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("config.toml");
        write(&f, "mode = \"online\"\nallowed_targets = [\"plcsim:A\"]\n");
        let s = start(None, None, Some(f.clone()));
        assert_eq!(s.policy.mode, Mode::Online);
        assert_eq!(s.policy.mode_source, Source::Config);
        assert_eq!(s.policy.targets(), ["plcsim:A"]);
        assert_eq!(s.policy.targets_source, Source::Config);
        let s = start(Some(Mode::Edit), Some(&["plcsim:B"]), Some(f.clone()));
        assert_eq!(
            (s.policy.mode, s.policy.mode_source),
            (Mode::Edit, Source::CommandLine)
        );
        assert_eq!(s.policy.targets(), ["plcsim:B"]);
        let mut live = LivePolicy::new(s, None, None);
        let c = live
            .apply_request(
                &ModeRequest {
                    mode: Some(Mode::Online),
                    by: "control app".into(),
                    ..ModeRequest::default()
                },
                5,
            )
            .unwrap();
        assert_eq!(c.after.mode_source, Source::Person);
        assert_eq!(c.after.mode, Mode::Online);
        assert!(!c.revokes_tokens(), "raising does not revoke");
        assert!(c.message().contains("control app") && c.message().contains("edit -> online"));
        assert_eq!(live.changed_ms(), Some(5));
        let none = resolve(&start(None, None, None), None, None, None);
        assert_eq!((none.mode, none.mode_source), (Mode::Readonly, Source::Default));
        assert!(none.allowlist.is_empty());
    }

    #[test]
    fn config_changes_apply_only_where_the_command_line_does_not_fix_the_value() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("config.toml");
        write(&f, "mode = \"edit\"\n");
        let mut follows = LivePolicy::new(start(None, None, Some(f.clone())), None, None);
        let mut pinned = LivePolicy::new(start(Some(Mode::Edit), None, Some(f.clone())), None, None);
        assert!(follows.poll_config(1).is_none(), "unchanged file");
        write(
            &f,
            "mode = \"online\"\nallowed_targets = [\"plcsim:Line1_cpu1\"]\n",
        );
        let c = follows.poll_config(2).expect("followed");
        assert_eq!(c.after.mode, Mode::Online);
        assert_eq!(c.after.targets(), ["plcsim:Line1_cpu1"]);
        let c = pinned.poll_config(2).expect("targets follow the file");
        assert_eq!(c.after.mode, Mode::Edit, "--mode on the command line wins");
        assert_eq!(c.after.targets_source, Source::Config);
        // Lowering through the file revokes tokens.
        write(&f, "mode = \"readonly\"\n");
        let c = follows.poll_config(3).unwrap();
        assert!(c.revokes_tokens());
        assert!(c.after.allowlist.is_empty());
        // A broken file keeps the last good policy and is reported.
        write(&f, "mode = \"superuser\"\n");
        assert!(follows.poll_config(4).is_none());
        assert_eq!(follows.current().mode, Mode::Readonly);
        assert!(follows.config_error().unwrap().contains("superuser"));
        // Removed file: back to the defaults.
        std::fs::remove_file(&f).unwrap();
        assert!(follows.poll_config(5).is_none(), "already readonly + empty");
        assert!(follows.config_error().is_none());
    }

    #[test]
    fn follow_config_drops_the_person_override_and_restart_needed_is_reported() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("config.toml");
        write(&f, "mode = \"edit\"\n");
        let mut live = LivePolicy::new(start(None, None, Some(f.clone())), None, None);
        live.apply_request(
            &ModeRequest {
                mode: Some(Mode::Online),
                allowed_targets: Some(vec!["plcsim:X".into()]),
                ..ModeRequest::default()
            },
            1,
        )
        .unwrap();
        write(&f, "mode = \"readonly\"\n");
        assert!(
            live.poll_config(2).is_none(),
            "the person's choice wins over the file"
        );
        let c = live
            .apply_request(
                &ModeRequest {
                    follow_config: true,
                    ..ModeRequest::default()
                },
                3,
            )
            .unwrap();
        assert_eq!(c.after.mode, Mode::Readonly);
        assert!(c.revokes_tokens());
        assert!(c.message().contains("per-server request"));
        write(&f, "mode = \"readonly\"\nedit_strategy = \"copy\"\n");
        live.poll_config(4);
        assert_eq!(live.restart_needed(), ["edit_strategy"]);
    }
}
