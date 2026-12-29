//! Mode and online targets of the servers, changed by the person in the app (ADR-0029, ADR-0024
//! amendment). No GUI here: the window renders these texts and states.
//!
//! * A change for one running server is a request file `<status dir>\<pid>.mode`
//!   ([`tia_mcp::user_config::ModeRequest`]) that the server takes within a second; it wins over the
//!   server's command line and `config.toml` for the rest of that server's life. [`Pending`] follows it
//!   until the server's status shows it.
//! * The default for new servers is `config.toml` ([`Defaults`]); running servers that follow the
//!   configuration (no `--mode` / `--allowed-target` on their command line, no per-server change) take it
//!   too.
//!
//! Only the person changes these files (here, `tia-mcp config`, `tia-mcp setup`, a text editor); the agent
//! cannot write them through MCP (protected paths, ADR-0029).

use std::path::Path;

use tia_mcp::status::ServerStatus;
use tia_mcp::user_config::{self, ModeRequest, UserConfig};
use tia_policy::Mode;

use crate::i18n::{Lang, S, tr};
use crate::servers::ServerView;

/// `by` of the requests written by the app.
pub const BY: &str = "control app";
/// A request not reflected by the server's status after this long is reported as not applied.
pub const APPLY_TIMEOUT_MS: u64 = 10_000;

/// The three modes, as the selector shows them.
pub fn mode_label(lang: Lang, m: Mode) -> &'static str {
    match m {
        Mode::Readonly => S::ModeReadonlyTitle.get(lang),
        Mode::Edit => S::ModeEditTitle.get(lang),
        Mode::Online => S::ModeOnlineTitle.get(lang),
    }
}

/// The mode of a server's status (`None`: unknown text).
pub fn mode_of(s: &ServerStatus) -> Option<Mode> {
    s.mode.parse().ok()
}

/// Where a setting of the server comes from, for people.
pub fn source_label(lang: Lang, source: &str) -> &'static str {
    match source {
        "command_line" => S::SrcCommandLine.get(lang),
        "config" => S::SrcConfig.get(lang),
        "default" => S::SrcDefault.get(lang),
        "person" => S::SrcPerson.get(lang),
        _ => S::SrcUnknown.get(lang),
    }
}

/// The server runs with a per-server change ("Follow the configuration" makes sense).
pub fn has_override(s: &ServerStatus) -> bool {
    s.mode_source == "person" || s.targets_source == "person"
}

/// The server publishes where its mode comes from: it takes live changes. An older server does not
/// (its status has no `mode_source`): changes need a restart there.
pub fn supports_live_change(s: &ServerStatus) -> bool {
    !s.mode_source.is_empty()
}

/// Request: set the mode of one server.
pub fn mode_request(to: Mode) -> ModeRequest {
    ModeRequest {
        mode: Some(to),
        by: BY.to_owned(),
        ..ModeRequest::default()
    }
}

/// Request: replace the online targets of one server.
pub fn targets_request(targets: Vec<String>) -> ModeRequest {
    ModeRequest {
        allowed_targets: Some(targets),
        by: BY.to_owned(),
        ..ModeRequest::default()
    }
}

/// Request: drop the per-server changes, follow command line / configuration again.
pub fn follow_request() -> ModeRequest {
    ModeRequest {
        follow_config: true,
        by: BY.to_owned(),
        ..ModeRequest::default()
    }
}

/// Write a request for server `pid`.
pub fn send(status_dir: &Path, pid: u32, r: &ModeRequest) -> Result<(), String> {
    user_config::write_request(status_dir, pid, r).map(|_| ())
}

// ---------------------------------------------------------------------------------------------
// Targets

/// Kind of a new online target in the "add" form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TargetKind {
    /// A PLCSIM Advanced instance.
    #[default]
    Plcsim,
    /// A real device: IP address and PROFINET name.
    Device,
}

/// The "add target" form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetInput {
    pub kind: TargetKind,
    /// PLCSIM instance name.
    pub instance: String,
    pub ip: String,
    pub pn_name: String,
}

impl TargetInput {
    /// The normalized spec (`plcsim:<instance>` / `device:<ip>/<pn_name>`), or why it is not valid.
    pub fn spec(&self) -> Result<String, String> {
        let raw = match self.kind {
            TargetKind::Plcsim => format!("plcsim:{}", self.instance.trim()),
            TargetKind::Device => format!("device:{}/{}", self.ip.trim(), self.pn_name.trim()),
        };
        user_config::normalize_target(&raw)
    }
}

/// `current` plus `spec` (validated; no duplicate).
pub fn add_target(current: &[String], spec: &str) -> Result<Vec<String>, String> {
    let n = user_config::normalize_target(spec)?;
    let mut v = current.to_vec();
    if !v.contains(&n) {
        v.push(n);
    }
    Ok(v)
}

/// `current` without `spec`.
pub fn remove_target(current: &[String], spec: &str) -> Vec<String> {
    current.iter().filter(|t| *t != spec).cloned().collect()
}

// ---------------------------------------------------------------------------------------------
// Confirmations

/// Title and body of the confirmation of a mode change of server `v`.
pub fn mode_confirm_text(lang: Lang, v: &ServerView, to: Mode) -> (String, String) {
    let from = v.status.as_ref().ok().and_then(mode_of);
    let title = tr(
        lang,
        S::ModeConfirmTitle,
        &[("pid", &v.pid.to_string()), ("mode", mode_label(lang, to))],
    );
    let mut body = Vec::new();
    match (from, to) {
        (Some(f), t) if t > f => {
            body.push(match t {
                Mode::Online => {
                    let targets = v
                        .status
                        .as_ref()
                        .map(|s| s.allowed_targets.clone())
                        .unwrap_or_default();
                    if targets.is_empty() {
                        S::ModeUpOnlineNoTargets.get(lang).to_owned()
                    } else {
                        tr(lang, S::ModeUpOnline, &[("targets", &targets.join(", "))])
                    }
                }
                _ => S::ModeUpEdit.get(lang).to_owned(),
            });
        }
        (Some(f), t) if t < f => {
            body.push(S::ModeDown.get(lang).to_owned());
        }
        _ => {}
    }
    if let Ok(s) = &v.status
        && s.mode_source == "command_line"
    {
        body.push(S::ModeOverridesCmdLine.get(lang).to_owned());
    }
    body.push(S::ModeNoRestart.get(lang).to_owned());
    (title, body.join("\n\n"))
}

/// Title and body of the confirmation of a target list change of server `pid`.
pub fn targets_confirm_text(lang: Lang, pid: u32, old: &[String], new: &[String]) -> (String, String) {
    let title = tr(lang, S::TargetsConfirmTitle, &[("pid", &pid.to_string())]);
    let mut body = Vec::new();
    for a in new.iter().filter(|t| !old.contains(t)) {
        body.push(tr(lang, S::TargetsAdded, &[("t", a)]));
    }
    let removed: Vec<&String> = old.iter().filter(|t| !new.contains(t)).collect();
    for r in &removed {
        body.push(tr(lang, S::TargetsRemoved, &[("t", r)]));
    }
    if !removed.is_empty() {
        body.push(S::TargetsRevoke.get(lang).to_owned());
    }
    (
        title,
        format!("{}\n\n{}", body.join("\n"), S::ModeNoRestart.get(lang)),
    )
}

/// Title and body of the confirmation of "Follow the configuration".
pub fn follow_confirm_text(lang: Lang, pid: u32) -> (String, String) {
    (
        tr(lang, S::FollowConfirmTitle, &[("pid", &pid.to_string())]),
        format!(
            "{}\n\n{}",
            S::FollowConfirmBody.get(lang),
            S::ModeNoRestart.get(lang)
        ),
    )
}

// ---------------------------------------------------------------------------------------------
// Pending requests

/// What a request asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    Mode(Mode),
    Targets(Vec<String>),
    Follow,
}

/// A request sent to a server, followed until its status shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub pid: u32,
    pub want: Want,
    pub sent_ms: u64,
}

/// State of a [`Pending`] request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingState {
    /// Written, not yet visible in the server's status.
    Sent,
    /// The status shows it.
    Applied,
    /// Not visible after [`APPLY_TIMEOUT_MS`] (an older server, or it refused the file: see its log).
    NotApplied,
}

impl Pending {
    pub fn new(pid: u32, want: Want, sent_ms: u64) -> Pending {
        Pending { pid, want, sent_ms }
    }

    /// The request for this want.
    pub fn request(&self) -> ModeRequest {
        match &self.want {
            Want::Mode(m) => mode_request(*m),
            Want::Targets(t) => targets_request(t.clone()),
            Want::Follow => follow_request(),
        }
    }

    pub fn state(&self, s: Option<&ServerStatus>, now_ms: u64) -> PendingState {
        let applied = s.is_some_and(|s| match &self.want {
            Want::Mode(m) => {
                mode_of(s) == Some(*m)
                    && (s.mode_source == "person"
                        || s.policy_changed_ms
                            .is_some_and(|t| t >= self.sent_ms.saturating_sub(2_000)))
            }
            Want::Targets(t) => &s.allowed_targets == t && s.targets_source == "person",
            Want::Follow => !has_override(s),
        });
        if applied {
            PendingState::Applied
        } else if now_ms.saturating_sub(self.sent_ms) >= APPLY_TIMEOUT_MS {
            PendingState::NotApplied
        } else {
            PendingState::Sent
        }
    }

    /// One line for the card.
    pub fn text(&self, lang: Lang, state: PendingState) -> String {
        let what = match &self.want {
            Want::Mode(m) => mode_label(lang, *m).to_owned(),
            Want::Targets(_) => S::TargetsLabel.get(lang).to_owned(),
            Want::Follow => S::ActFollowConfig.get(lang).to_owned(),
        };
        let key = match state {
            PendingState::Sent => S::ReqSent,
            PendingState::Applied => S::ReqApplied,
            PendingState::NotApplied => S::ReqNotApplied,
        };
        tr(lang, key, &[("what", &what)])
    }
}

// ---------------------------------------------------------------------------------------------
// Defaults for new servers (config.toml)

/// What `config.toml` says about mode and targets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Defaults {
    /// `None`: not set (servers start read only).
    pub mode: Option<Mode>,
    pub targets: Vec<String>,
    /// The file cannot be read (it is not rewritten until fixed by hand).
    pub error: Option<String>,
}

impl Defaults {
    pub fn load(data_dir: &Path) -> Defaults {
        match user_config::load(&user_config::config_path(data_dir)) {
            Ok(c) => {
                let c = c.unwrap_or_default();
                Defaults {
                    mode: c.mode,
                    targets: c.allowed_targets.unwrap_or_default(),
                    error: None,
                }
            }
            Err(e) => Defaults {
                error: Some(e),
                ..Defaults::default()
            },
        }
    }

    /// The mode new servers get (`readonly` when not set).
    pub fn effective_mode(&self) -> Mode {
        self.mode.unwrap_or_default()
    }
}

fn apply(c: &mut UserConfig, mode: Mode, targets: &[String]) {
    c.mode = Some(mode);
    c.allowed_targets = if targets.is_empty() && c.allowed_targets.is_none() {
        None
    } else {
        Some(targets.to_vec())
    };
}

/// The `- old` / `+ new` lines `save_defaults` would write (nothing written).
pub fn preview_defaults(data_dir: &Path, mode: Mode, targets: &[String]) -> Result<Vec<String>, String> {
    let path = user_config::config_path(data_dir);
    let before = match std::fs::read_to_string(&path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut c = match &before {
        Some(t) => user_config::parse(t).map_err(|e| format!("{}: {e}", path.display()))?,
        None => UserConfig::default(),
    };
    let mut norm = Vec::new();
    for t in targets {
        let n = user_config::normalize_target(t)?;
        if !norm.contains(&n) {
            norm.push(n);
        }
    }
    apply(&mut c, mode, &norm);
    let after = user_config::render(before.as_deref(), &c);
    Ok(user_config::diff_lines(before.as_deref().unwrap_or(""), &after))
}

/// Write mode and targets into `config.toml`; returns the diff that was written.
pub fn save_defaults(data_dir: &Path, mode: Mode, targets: &[String]) -> Result<Vec<String>, String> {
    let path = user_config::config_path(data_dir);
    let targets = targets.to_vec();
    user_config::update(&path, |c| apply(c, mode, &targets)).map(|s| s.diff())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tia_mcp::status::Liveness;

    fn view(mode: &str, source: &str, targets: &[&str]) -> ServerView {
        ServerView {
            pid: 4242,
            path: "4242.json".into(),
            status: Ok(ServerStatus {
                pid: 4242,
                mode: mode.into(),
                mode_source: source.into(),
                allowed_targets: targets.iter().map(|s| s.to_string()).collect(),
                targets_source: source.into(),
                ..ServerStatus::default()
            }),
            age: Duration::from_secs(1),
            liveness: Liveness::Live,
            gone: false,
            client_gone: false,
        }
    }

    #[test]
    fn requests_carry_the_change_and_the_author() {
        let r = mode_request(Mode::Online);
        assert_eq!(r.mode, Some(Mode::Online));
        assert_eq!(r.by, BY);
        assert!(r.allowed_targets.is_none() && !r.follow_config);
        let r = targets_request(vec!["plcsim:A".into()]);
        assert_eq!(r.allowed_targets.as_deref(), Some(&["plcsim:A".to_owned()][..]));
        assert!(r.mode.is_none());
        assert!(follow_request().follow_config);
        let t = tempfile::tempdir().unwrap();
        send(t.path(), 7, &mode_request(Mode::Edit)).unwrap();
        let got = user_config::take_request(t.path(), 7).unwrap().unwrap();
        assert_eq!(got.mode, Some(Mode::Edit));
        assert_eq!(got.by, BY);
    }

    #[test]
    fn target_input_is_validated_and_normalized() {
        let mut i = TargetInput {
            instance: " Line1_cpu1 ".into(),
            ..TargetInput::default()
        };
        assert_eq!(i.spec().unwrap(), "plcsim:Line1_cpu1");
        i.instance = "  ".into();
        assert!(i.spec().is_err());
        let d = TargetInput {
            kind: TargetKind::Device,
            ip: "192.168.0.10".into(),
            pn_name: "plc1".into(),
            ..TargetInput::default()
        };
        assert_eq!(d.spec().unwrap(), "device:192.168.0.10/plc1");
        let bad = TargetInput {
            ip: "999.1.1.1".into(),
            ..d.clone()
        };
        assert!(bad.spec().is_err());
        let v = add_target(&["plcsim:A".into()], "plcsim:B").unwrap();
        assert_eq!(v, ["plcsim:A", "plcsim:B"]);
        assert_eq!(add_target(&v, "plcsim:A").unwrap(), v, "no duplicate");
        assert!(add_target(&v, "nonsense").is_err());
        assert_eq!(remove_target(&v, "plcsim:A"), ["plcsim:B"]);
    }

    #[test]
    fn confirmations_say_what_happens() {
        for lang in Lang::ALL {
            let v = view("edit", "config", &["plcsim:X"]);
            let (t, b) = mode_confirm_text(lang, &v, Mode::Online);
            assert!(t.contains("4242"), "{t}");
            assert!(b.contains("plcsim:X"), "{b}");
            assert!(b.contains(S::ModeNoRestart.get(lang)));
            let (_, b) = mode_confirm_text(lang, &view("online", "config", &[]), Mode::Edit);
            assert!(b.contains(S::ModeDown.get(lang)), "{b}");
            let (_, b) = mode_confirm_text(lang, &view("edit", "config", &[]), Mode::Online);
            assert!(b.contains(S::ModeUpOnlineNoTargets.get(lang)));
            let (_, b) = mode_confirm_text(lang, &view("readonly", "command_line", &[]), Mode::Edit);
            assert!(b.contains(S::ModeOverridesCmdLine.get(lang)));
            assert!(b.contains(S::ModeUpEdit.get(lang)));
            let (_, b) = targets_confirm_text(lang, 1, &["plcsim:A".into()], &["plcsim:B".into()]);
            assert!(b.contains("plcsim:B") && b.contains("plcsim:A"));
            assert!(b.contains(S::TargetsRevoke.get(lang)));
            let (_, b) = targets_confirm_text(lang, 1, &[], &["plcsim:B".into()]);
            assert!(!b.contains(S::TargetsRevoke.get(lang)));
        }
        assert_eq!(
            source_label(Lang::En, "command_line"),
            S::SrcCommandLine.get(Lang::En)
        );
        assert_eq!(source_label(Lang::En, ""), S::SrcUnknown.get(Lang::En));
    }

    #[test]
    fn pending_follows_the_status() {
        let p = Pending::new(4242, Want::Mode(Mode::Online), 1_000);
        let before = view("edit", "config", &[]);
        let s = before.status.as_ref().unwrap();
        assert_eq!(p.state(Some(s), 2_000), PendingState::Sent);
        assert_eq!(
            p.state(Some(s), 1_000 + APPLY_TIMEOUT_MS),
            PendingState::NotApplied
        );
        assert_eq!(p.state(None, 2_000), PendingState::Sent);
        let after = view("online", "person", &[]);
        assert_eq!(p.state(after.status.as_ref().ok(), 2_000), PendingState::Applied);
        let t = Pending::new(1, Want::Targets(vec!["plcsim:A".into()]), 0);
        assert_eq!(
            t.state(view("online", "person", &["plcsim:A"]).status.as_ref().ok(), 1),
            PendingState::Applied
        );
        let f = Pending::new(1, Want::Follow, 0);
        assert_eq!(f.state(after.status.as_ref().ok(), 1), PendingState::Sent);
        assert_eq!(f.state(before.status.as_ref().ok(), 1), PendingState::Applied);
        assert_eq!(f.request(), follow_request());
        for lang in Lang::ALL {
            assert!(
                p.text(lang, PendingState::Applied)
                    .contains(mode_label(lang, Mode::Online))
            );
        }
        assert!(has_override(after.status.as_ref().unwrap()));
        assert!(!has_override(s));
        assert!(supports_live_change(s));
        assert!(!supports_live_change(&ServerStatus::default()));
    }

    #[test]
    fn defaults_are_read_previewed_and_written() {
        let t = tempfile::tempdir().unwrap();
        let d = Defaults::load(t.path());
        assert_eq!(d, Defaults::default());
        assert_eq!(d.effective_mode(), Mode::Readonly);
        let diff = preview_defaults(t.path(), Mode::Online, &["plcsim:X".into()]).unwrap();
        assert!(diff.contains(&"+ mode = \"online\"".to_owned()), "{diff:?}");
        assert!(
            !user_config::config_path(t.path()).exists(),
            "preview writes nothing"
        );
        let written = save_defaults(t.path(), Mode::Online, &["plcsim:X".into()]).unwrap();
        assert_eq!(written, diff);
        let d = Defaults::load(t.path());
        assert_eq!(d.mode, Some(Mode::Online));
        assert_eq!(d.targets, ["plcsim:X"]);
        // Removing the last target keeps an explicit empty list (the user cleared it).
        save_defaults(t.path(), Mode::Edit, &[]).unwrap();
        assert_eq!(Defaults::load(t.path()).targets, Vec::<String>::new());
        assert!(preview_defaults(t.path(), Mode::Edit, &["bad".into()]).is_err());
        std::fs::write(user_config::config_path(t.path()), "mode = \"x\"").unwrap();
        assert!(Defaults::load(t.path()).error.is_some());
        assert!(save_defaults(t.path(), Mode::Edit, &[]).is_err());
    }
}
