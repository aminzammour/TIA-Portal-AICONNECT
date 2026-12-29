//! The guided setup: the user's choices turned into `tia-mcp setup` arguments and run through the same
//! library code as the command line (`tia_mcp::setup::run`), so the app and `tia-mcp setup` can never
//! disagree. The preview is `setup --dry-run`; nothing is written before the user presses a button.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use tia_mcp::client_config::{self, Client, Scope};
use tia_mcp::discover::{self, SystemProbe};
use tia_mcp::setup::{Report, SetupArgs, SetupEnv};
use tia_policy::{EditStrategy, Mode};

/// The coding agents offered (Print is the command line's "only show it").
pub const CLIENTS: [Client; 6] = [
    Client::ClaudeCode,
    Client::Cursor,
    Client::Vscode,
    Client::Codex,
    Client::Gemini,
    Client::OpenCode,
];

pub fn client_label(c: Client) -> &'static str {
    match c {
        Client::ClaudeCode => "Claude Code",
        Client::Cursor => "Cursor",
        Client::Vscode => "VS Code (GitHub Copilot)",
        Client::Codex => "Codex CLI",
        Client::Gemini => "Gemini CLI",
        Client::OpenCode => "OpenCode",
        Client::Print => "print",
    }
}

/// Whether the client has a project scope at all (Codex reads only the user file).
pub fn has_project_scope(c: Client) -> bool {
    c != Client::Codex
}

/// What the user picked.
#[derive(Debug, Clone, PartialEq)]
pub struct Choices {
    pub client: Client,
    pub scope: Scope,
    /// Project folder of the agent (scope project).
    pub project_dir: Option<PathBuf>,
    pub mode: Mode,
    pub strategy: EditStrategy,
    /// TIA project folders the agent may open; empty = the default (Documents\Automation).
    pub roots: Vec<PathBuf>,
    pub tia_version: Option<String>,
    /// Replace the installed worker host exe ("Aggiorna worker").
    pub update_host: bool,
    /// The client file had `--allowed-root`s when it was loaded (clearing them all means "default").
    pub had_configured_roots: bool,
}

impl Default for Choices {
    fn default() -> Self {
        Choices {
            client: Client::ClaudeCode,
            scope: Scope::Project,
            project_dir: None,
            mode: Mode::Readonly,
            strategy: EditStrategy::Direct,
            roots: Vec::new(),
            tia_version: None,
            update_host: false,
            had_configured_roots: false,
        }
    }
}

/// What a button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// System checks only (dry run, no client).
    Check,
    /// Checks plus what would be written for the chosen client (dry run).
    Preview,
    /// Install / update the worker only.
    UpdateWorker,
    /// Install the worker and write the client configuration.
    WriteConfig,
}

impl Choices {
    /// The effective scope (Codex: user).
    pub fn effective_scope(&self) -> Scope {
        if has_project_scope(self.client) {
            self.scope
        } else {
            Scope::User
        }
    }

    /// A project folder is needed and missing.
    pub fn needs_project_dir(&self) -> bool {
        self.effective_scope() == Scope::Project && self.project_dir.is_none()
    }

    /// The `tia-mcp setup` arguments for `action`.
    pub fn setup_args(&self, action: Action, home: Option<&Path>) -> SetupArgs {
        let with_client = matches!(action, Action::Preview | Action::WriteConfig);
        let mut roots = self.roots.clone();
        if roots.is_empty() && self.had_configured_roots {
            // An empty list would keep the configured folders: write the default explicitly instead.
            roots = discover::default_project_roots(home);
        }
        SetupArgs {
            client: with_client.then_some(self.client),
            scope: Some(self.effective_scope()),
            mode: Some(self.mode),
            edit_strategy: Some(self.strategy),
            allowed_roots: roots,
            tia_version: self.tia_version.clone(),
            dir: self.project_dir.clone(),
            no_install: matches!(action, Action::Check | Action::Preview),
            update_host: self.update_host && action != Action::Check,
            json: true,
            no_gui: true,
            change_folder: false,
            dry_run: matches!(action, Action::Check | Action::Preview),
            allowed_targets: Vec::new(),
            keep_args: false,
        }
    }

    /// Fill mode, strategy, version and folders from the person's config.toml (ADR-0029) and the client's
    /// existing configuration (an argument there wins, as it does for the server). Returns whether a client
    /// entry was found. The wizard thus never writes a lower mode than the configured one by accident.
    pub fn load_existing(&mut self, home: Option<&Path>, codex_home: Option<&Path>) -> bool {
        self.load_existing_in(home, codex_home, &tia_mcp::setup::default_data_dir_from_env())
    }

    /// [`Choices::load_existing`] with the data dir (config.toml) given.
    pub fn load_existing_in(
        &mut self,
        home: Option<&Path>,
        codex_home: Option<&Path>,
        data_dir: &Path,
    ) -> bool {
        let cfg = tia_mcp::user_config::load(&tia_mcp::user_config::config_path(data_dir))
            .ok()
            .flatten()
            .unwrap_or_default();
        self.mode = cfg.mode.unwrap_or(Mode::Readonly);
        self.strategy = cfg.edit_strategy.unwrap_or(EditStrategy::Direct);
        let project = self.project_dir.clone().unwrap_or_else(|| PathBuf::from("."));
        let Some(t) = client_config::target(self.client, self.effective_scope(), &project, home, codex_home)
        else {
            return false;
        };
        let Some(args) = client_config::existing_args(&t) else {
            return false;
        };
        let s = client_config::parse_server_args(&args);
        if let Some(m) = s.mode.and_then(|m| m.parse().ok()) {
            self.mode = m;
        }
        if let Some(st) = s.edit_strategy.and_then(|m| m.parse().ok()) {
            self.strategy = st;
        }
        self.tia_version = s.tia_version;
        self.roots = s.allowed_roots.iter().map(PathBuf::from).collect();
        self.had_configured_roots = !self.roots.is_empty();
        true
    }
}
/// The setup environment for the server exe next to the app (not the app's own exe).
pub fn env<'a>(probe: &'a dyn SystemProbe, server_exe: &Path) -> SetupEnv<'a> {
    let script = server_exe.parent().and_then(|d| {
        d.ancestors()
            .map(|a| a.join("scripts").join("openness-allowlist.ps1"))
            .find(|p| p.is_file())
    });
    SetupEnv {
        probe,
        portable_dir: server_exe.parent().map(|d| d.join(discover::WORKERS_DIR)),
        exe: server_exe.to_path_buf(),
        installed_dir: discover::installed_workers_dir(),
        cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        home: discover::home_dir(),
        codex_home: std::env::var_os("CODEX_HOME").map(PathBuf::from),
        allowlist_script: script,
        data_dir: tia_mcp::setup::default_data_dir_from_env(),
        picker: None,
    }
}

/// Run setup for `action` (blocking: registry queries, file copies).
pub fn run(choices: &Choices, action: Action, env: &SetupEnv<'_>) -> Report {
    tia_mcp::setup::run(&choices.setup_args(action, env.home.as_deref()), env)
}

/// A [`SystemProbe`] that asks the system once and then answers from memory (the preview runs setup
/// at every change of the choices; the registry and group queries take seconds).
pub struct CachedProbe<P: SystemProbe> {
    inner: P,
    openness: OnceLock<Result<Option<String>, String>>,
    allowlist: OnceLock<Option<String>>,
    groups: OnceLock<(Option<String>, Option<String>, Option<String>)>,
    plcsim: OnceLock<Option<PathBuf>>,
}

impl<P: SystemProbe> CachedProbe<P> {
    pub fn new(inner: P) -> Self {
        CachedProbe {
            inner,
            openness: OnceLock::new(),
            allowlist: OnceLock::new(),
            groups: OnceLock::new(),
            plcsim: OnceLock::new(),
        }
    }
}

impl<P: SystemProbe> SystemProbe for CachedProbe<P> {
    fn openness_registry(&self) -> Result<Option<String>, String> {
        self.openness
            .get_or_init(|| self.inner.openness_registry())
            .clone()
    }
    fn allowlist_registry(&self) -> Option<String> {
        // Not cached: the AllowList changes when the user answers the approval prompt.
        let v = self.inner.allowlist_registry();
        let _ = self.allowlist.set(v.clone());
        v
    }
    fn group_outputs(&self) -> (Option<String>, Option<String>, Option<String>) {
        self.groups.get_or_init(|| self.inner.group_outputs()).clone()
    }
    fn plcsim_advanced(&self) -> Option<PathBuf> {
        self.plcsim.get_or_init(|| self.inner.plcsim_advanced()).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn args_per_action() {
        let mut c = Choices {
            client: Client::Cursor,
            project_dir: Some(PathBuf::from("C:/agent")),
            mode: Mode::Edit,
            strategy: EditStrategy::Copy,
            roots: vec![PathBuf::from("D:/TIA")],
            ..Choices::default()
        };
        let a = c.setup_args(Action::Check, None);
        assert!(a.client.is_none() && a.dry_run && a.no_install && a.json && a.no_gui);
        let a = c.setup_args(Action::Preview, None);
        assert_eq!(a.client, Some(Client::Cursor));
        assert!(a.dry_run);
        assert_eq!(a.mode, Some(Mode::Edit));
        assert_eq!(a.edit_strategy, Some(EditStrategy::Copy));
        assert_eq!(a.allowed_roots, [PathBuf::from("D:/TIA")]);
        assert_eq!(a.dir, Some(PathBuf::from("C:/agent")));
        let a = c.setup_args(Action::WriteConfig, None);
        assert!(!a.dry_run && !a.no_install && a.client.is_some());
        let a = c.setup_args(Action::UpdateWorker, None);
        assert!(!a.dry_run && !a.no_install && a.client.is_none());
        // Cleared configured folders: the default is written explicitly.
        c.roots.clear();
        c.had_configured_roots = true;
        let home = Path::new("C:/Users/u");
        let a = c.setup_args(Action::WriteConfig, Some(home));
        assert_eq!(a.allowed_roots, discover::default_project_roots(Some(home)));
        // Codex: always user scope, no project folder needed.
        c.client = Client::Codex;
        c.project_dir = None;
        assert_eq!(c.effective_scope(), Scope::User);
        assert!(!c.needs_project_dir());
        c.client = Client::Gemini;
        assert!(c.needs_project_dir());
        assert_eq!(CLIENTS.len(), 6);
        assert_eq!(client_label(Client::Vscode), "VS Code (GitHub Copilot)");
        // OpenCode: project and user scope, a project folder needed for the project scope.
        c.client = Client::OpenCode;
        assert!(CLIENTS.contains(&Client::OpenCode) && has_project_scope(Client::OpenCode));
        assert!(c.needs_project_dir());
        assert_eq!(client_label(Client::OpenCode), "OpenCode");
        assert_eq!(c.setup_args(Action::Preview, None).client, Some(Client::OpenCode));
    }

    /// OpenCode through the wizard: preview writes nothing, write creates `opencode.json`, a commented
    /// `opencode.jsonc` is edited in place, and loading back reads the folders from `command`.
    #[test]
    fn opencode_through_the_wizard() {
        let t = tempfile::tempdir().unwrap();
        let pkg = t.path().join("pkg");
        std::fs::create_dir_all(pkg.join("workers").join("V21")).unwrap();
        std::fs::write(pkg.join("workers/V21/Worker.V21.exe"), b"host").unwrap();
        let agent = t.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let probe = CachedProbe::new(Counting(Cell::new(0)));
        let mut e = env(&probe, &pkg.join("tia-mcp.exe"));
        e.installed_dir = t.path().join("installed");
        e.home = Some(t.path().join("home"));
        e.data_dir = t.path().join("data");
        let root = t.path().join("TIA");
        let c = Choices {
            client: Client::OpenCode,
            project_dir: Some(agent.clone()),
            roots: vec![root.clone()],
            ..Choices::default()
        };
        let r = run(&c, Action::Preview, &e);
        assert_eq!(r.client.as_ref().unwrap()["action"], "would create");
        assert!(!agent.join("opencode.json").exists());
        let r = run(&c, Action::WriteConfig, &e);
        assert_eq!(r.client.as_ref().unwrap()["action"], "created", "{}", r.to_text());
        let text = std::fs::read_to_string(agent.join("opencode.json")).unwrap();
        assert!(
            text.contains("\"$schema\"") && text.contains("\"type\": \"local\""),
            "{text}"
        );
        // Commented .jsonc: it is the file used from now on, its comment survives.
        std::fs::remove_file(agent.join("opencode.json")).unwrap();
        std::fs::write(
            agent.join("opencode.jsonc"),
            "{\n  // keep\n  \"mcp\": {\"servers\": {\"tia\": {\"type\": \"local\", \"command\": [\"x\", \"--allowed-root\", \"D:/Old\"]}}},\n}\n",
        )
        .unwrap();
        let mut back = Choices {
            client: Client::OpenCode,
            project_dir: Some(agent.clone()),
            ..Choices::default()
        };
        assert!(back.load_existing_in(e.home.as_deref(), None, &e.data_dir));
        assert_eq!(back.roots, [PathBuf::from("D:/Old")]);
        let r = run(&c, Action::WriteConfig, &e);
        assert_eq!(r.client.as_ref().unwrap()["action"], "updated", "{}", r.to_text());
        let text = std::fs::read_to_string(agent.join("opencode.jsonc")).unwrap();
        assert!(text.contains("// keep") && !text.contains("D:/Old"), "{text}");
        assert!(text.contains(&serde_json::to_string(&root.display().to_string()).unwrap()));
    }

    struct Counting(Cell<u32>);
    impl SystemProbe for Counting {
        fn openness_registry(&self) -> Result<Option<String>, String> {
            self.0.set(self.0.get() + 1);
            Ok(Some(
                "HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\21.0\r\n    PortalVersion    REG_SZ    V21\r\n"
                    .into(),
            ))
        }
        fn allowlist_registry(&self) -> Option<String> {
            None
        }
        fn group_outputs(&self) -> (Option<String>, Option<String>, Option<String>) {
            self.0.set(self.0.get() + 1);
            (None, None, None)
        }
        fn plcsim_advanced(&self) -> Option<PathBuf> {
            None
        }
    }

    /// The whole flow on a fake portable folder: check, preview (nothing written), write.
    #[test]
    fn preview_then_write_through_the_setup_library() {
        let t = tempfile::tempdir().unwrap();
        let pkg = t.path().join("pkg");
        std::fs::create_dir_all(pkg.join("workers").join("V21")).unwrap();
        std::fs::write(pkg.join("workers/V21/Worker.V21.exe"), b"host").unwrap();
        let agent = t.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let probe = CachedProbe::new(Counting(Cell::new(0)));
        let mut e = env(&probe, &pkg.join("tia-mcp.exe"));
        e.installed_dir = t.path().join("installed");
        e.home = Some(t.path().join("home"));
        // Never the user's real config.toml (ADR-0029).
        e.data_dir = t.path().join("data");
        let mut c = Choices {
            client: Client::Cursor,
            project_dir: Some(agent.clone()),
            mode: Mode::Edit,
            ..Choices::default()
        };
        let r = run(&c, Action::Check, &e);
        assert!(r.client.is_none());
        let r = run(&c, Action::Preview, &e);
        assert_eq!(r.client.as_ref().unwrap()["action"], "would create");
        assert!(!agent.join(".cursor").exists());
        assert!(!t.path().join("installed").exists());
        // The system was asked once, however often the preview runs.
        assert_eq!(probe.inner.0.get(), 2);
        let r = run(&c, Action::WriteConfig, &e);
        assert_eq!(r.client.as_ref().unwrap()["action"], "created", "{}", r.to_text());
        assert!(t.path().join("installed/V21/Worker.V21.exe").is_file());
        // Loading the configuration back gives the same choices.
        let mut back = Choices {
            client: Client::Cursor,
            project_dir: Some(agent),
            ..Choices::default()
        };
        assert!(back.load_existing_in(e.home.as_deref(), None, &e.data_dir));
        assert_eq!(back.mode, Mode::Edit);
        assert!(back.roots.is_empty() && !back.had_configured_roots);
        c.mode = Mode::Readonly;
        // ADR-0029: the mode lives in config.toml, the client entry stays as it is.
        let r = run(&c, Action::Preview, &e);
        assert_eq!(r.client.unwrap()["action"], "unchanged");
        assert_eq!(r.config.unwrap()["action"], "would update");
    }
}
