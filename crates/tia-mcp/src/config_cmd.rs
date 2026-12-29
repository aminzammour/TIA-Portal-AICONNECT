//! `tia-mcp config ...` (ADR-0029): the person's command line for `config.toml` and for changing one running
//! server (`--pid`) without restarting it. Never reachable through MCP.

use std::path::Path;
use std::time::{Duration, Instant};

use tia_policy::{EditStrategy, Mode};

use crate::user_config::{self, ModeRequest};

/// `tia-mcp config <command>`.
#[derive(Debug, Clone, clap::Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigCommand,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum ConfigCommand {
    /// Show config.toml and the mode / targets of every running server.
    Show,
    /// Print the path of config.toml.
    Path,
    /// Set `mode` (readonly|edit|online) or `edit_strategy` (direct|copy). With --pid only that running server
    /// changes (mode only); without, config.toml changes (every running server that follows it within a second).
    Set {
        /// `mode` or `edit_strategy`.
        key: String,
        value: String,
        /// Change only the running server with this process id (wins over its command line).
        #[arg(long)]
        pid: Option<u32>,
        /// Do not wait for the server to confirm the change.
        #[arg(long)]
        no_wait: bool,
    },
    /// Allow an online target: plcsim:<instance> or device:<ip>/<pn_name>.
    AddTarget {
        target: String,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long)]
        no_wait: bool,
    },
    /// Remove an online target.
    RemoveTarget {
        target: String,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long)]
        no_wait: bool,
    },
    /// Make a running server follow its command line / config.toml again (drops changes made with --pid or the
    /// control app).
    Follow {
        #[arg(long)]
        pid: u32,
        #[arg(long)]
        no_wait: bool,
    },
}

fn status_of(status_dir: &Path, pid: u32) -> Result<crate::status::ServerStatus, String> {
    let now = crate::status::now_ms();
    crate::status::read_all(status_dir, now)
        .into_iter()
        .find(|e| e.pid == pid && e.liveness == crate::status::Liveness::Live)
        .ok_or_else(|| format!("no running tia-mcp server with pid {pid} (see `tia-mcp config show`)"))?
        .status
}

fn describe(s: &crate::status::ServerStatus) -> String {
    format!(
        "pid {}: mode {} (from {}), online targets [{}] (from {})",
        s.pid,
        s.mode,
        s.mode_source,
        s.allowed_targets.join(", "),
        s.targets_source
    )
}

/// Run a config command; the text for the person is appended to `out`.
pub fn run(args: &ConfigArgs, data_dir: &Path, out: &mut String) -> Result<(), String> {
    let path = user_config::config_path(data_dir);
    let status_dir = crate::status::status_dir(data_dir);
    match &args.command {
        ConfigCommand::Path => {
            out.push_str(&format!("{}\n", path.display()));
            Ok(())
        }
        ConfigCommand::Show => show(&path, &status_dir, out),
        ConfigCommand::Set {
            key,
            value,
            pid,
            no_wait,
        } => match key.as_str() {
            "mode" => {
                let m: Mode = value
                    .parse()
                    .map_err(|e: tia_policy::InvalidMode| e.to_string())?;
                match pid {
                    Some(pid) => request(
                        &status_dir,
                        *pid,
                        ModeRequest {
                            mode: Some(m),
                            ..ModeRequest::default()
                        },
                        *no_wait,
                        out,
                    ),
                    None => save(&path, out, |c| c.mode = Some(m)),
                }
            }
            "edit_strategy" | "edit-strategy" => {
                if pid.is_some() {
                    return Err("edit_strategy is read at start only: change config.toml (without --pid) and restart \
                                the server"
                        .to_owned());
                }
                let s: EditStrategy = value
                    .parse()
                    .map_err(|e: tia_policy::InvalidEditStrategy| e.to_string())?;
                save(&path, out, |c| c.edit_strategy = Some(s))?;
                out.push_str("edit_strategy applies to servers started from now on\n");
                Ok(())
            }
            other => Err(format!("unknown key `{other}` (mode, edit_strategy)")),
        },
        ConfigCommand::AddTarget { target, pid, no_wait }
        | ConfigCommand::RemoveTarget { target, pid, no_wait } => {
            let add = matches!(args.command, ConfigCommand::AddTarget { .. });
            let t = user_config::normalize_target(target)?;
            let edit = |list: &mut Vec<String>| {
                if add {
                    if !list.contains(&t) {
                        list.push(t.clone());
                    }
                } else {
                    list.retain(|x| x != &t);
                }
            };
            match pid {
                Some(pid) => {
                    let mut list = status_of(&status_dir, *pid)?.allowed_targets;
                    edit(&mut list);
                    request(
                        &status_dir,
                        *pid,
                        ModeRequest {
                            allowed_targets: Some(list),
                            ..ModeRequest::default()
                        },
                        *no_wait,
                        out,
                    )
                }
                None => save(&path, out, |c| {
                    edit(c.allowed_targets.get_or_insert_with(Vec::new))
                }),
            }
        }
        ConfigCommand::Follow { pid, no_wait } => request(
            &status_dir,
            *pid,
            ModeRequest {
                follow_config: true,
                ..ModeRequest::default()
            },
            *no_wait,
            out,
        ),
    }
}

fn save(path: &Path, out: &mut String, f: impl FnOnce(&mut user_config::UserConfig)) -> Result<(), String> {
    let s = user_config::update(path, f)?;
    if s.written {
        out.push_str(&format!("{} updated:\n", path.display()));
        for l in s.diff() {
            out.push_str(&format!("  {l}\n"));
        }
        out.push_str(
            "running servers that follow config.toml apply mode and targets within a second (servers started with \
             --mode / --allowed-target keep theirs: use --pid or tia-mcp-control)\n",
        );
    } else {
        out.push_str(&format!("{} unchanged\n", path.display()));
    }
    Ok(())
}

fn request(
    status_dir: &Path,
    pid: u32,
    mut r: ModeRequest,
    no_wait: bool,
    out: &mut String,
) -> Result<(), String> {
    let before = status_of(status_dir, pid)?;
    r.by = "tia-mcp config".to_owned();
    user_config::write_request(status_dir, pid, &r)?;
    out.push_str(&format!(
        "request sent to pid {pid} (was: {})\n",
        describe(&before)
    ));
    if no_wait {
        return Ok(());
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        if user_config::request_file(status_dir, pid).exists() {
            continue;
        }
        if let Ok(s) = status_of(status_dir, pid) {
            let done = r.mode.is_none_or(|m| s.mode == m.as_str())
                && r.allowed_targets.as_ref().is_none_or(|t| &s.allowed_targets == t);
            if done || r.follow_config {
                out.push_str(&format!("applied: {}\n", describe(&s)));
                return Ok(());
            }
        }
    }
    Err(format!(
        "pid {pid} did not confirm the change within 6 s (is it an older tia-mcp without ADR-0029?)"
    ))
}

fn show(path: &Path, status_dir: &Path, out: &mut String) -> Result<(), String> {
    out.push_str(&format!("configuration: {}\n", path.display()));
    match user_config::load(path) {
        Ok(None) => out.push_str("  (no file: defaults readonly, no online target, edit_strategy direct)\n"),
        Ok(Some(c)) => {
            out.push_str(&format!(
                "  mode = {}\n  edit_strategy = {}\n  allowed_roots = {}\n  allowed_targets = {}\n",
                c.mode.map_or("(default readonly)".to_owned(), |m| m.to_string()),
                c.edit_strategy
                    .map_or("(default direct)".to_owned(), |s| s.to_string()),
                c.allowed_roots
                    .map_or("(default Documents\\Automation)".to_owned(), |r| r.join("; ")),
                c.allowed_targets.map_or("(none)".to_owned(), |t| t.join(", ")),
            ));
        }
        Err(e) => out.push_str(&format!("  ERROR: {e}\n")),
    }
    let servers: Vec<_> = crate::status::read_all(status_dir, crate::status::now_ms())
        .into_iter()
        .filter(|e| e.liveness == crate::status::Liveness::Live)
        .filter_map(|e| e.status.ok())
        .collect();
    if servers.is_empty() {
        out.push_str("running servers: none\n");
    } else {
        out.push_str("running servers:\n");
        for s in &servers {
            out.push_str(&format!("  {}\n", describe(s)));
            if !s.restart_needed.is_empty() {
                out.push_str(&format!(
                    "    changed in config.toml, applied at its next start: {}\n",
                    s.restart_needed.join(", ")
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct T {
        #[command(subcommand)]
        c: ConfigCommand,
    }

    fn parse(a: &[&str]) -> ConfigArgs {
        let mut v = vec!["t"];
        v.extend_from_slice(a);
        ConfigArgs {
            command: T::try_parse_from(v).unwrap().c,
        }
    }

    fn fake_server(status_dir: &Path, pid: u32, mode: &str, targets: &[&str]) {
        let s = crate::status::ServerStatus {
            schema: crate::status::SCHEMA,
            pid,
            mode: mode.into(),
            mode_source: "config".into(),
            allowed_targets: targets.iter().map(|t| (*t).to_owned()).collect(),
            updated_ms: crate::status::now_ms(),
            ..Default::default()
        };
        crate::status::write_status(status_dir, &s).unwrap();
    }

    #[test]
    fn set_and_targets_write_config_toml_with_a_diff() {
        let t = tempfile::tempdir().unwrap();
        let mut out = String::new();
        run(&parse(&["set", "mode", "online"]), t.path(), &mut out).unwrap();
        assert!(out.contains("+ mode = \"online\""), "{out}");
        out.clear();
        run(&parse(&["add-target", "plcsim:Line1_cpu1"]), t.path(), &mut out).unwrap();
        run(&parse(&["add-target", "plcsim:Line1_cpu1"]), t.path(), &mut out).unwrap();
        assert!(out.contains("unchanged"), "{out}");
        let c = user_config::load(&user_config::config_path(t.path()))
            .unwrap()
            .unwrap();
        assert_eq!(c.mode, Some(Mode::Online));
        assert_eq!(c.allowed_targets.unwrap(), ["plcsim:Line1_cpu1"]);
        run(
            &parse(&["remove-target", "plcsim:Line1_cpu1"]),
            t.path(),
            &mut out,
        )
        .unwrap();
        let c = user_config::load(&user_config::config_path(t.path()))
            .unwrap()
            .unwrap();
        assert_eq!(c.allowed_targets.unwrap(), Vec::<String>::new());
        assert!(run(&parse(&["set", "mode", "root"]), t.path(), &mut out).is_err());
        assert!(run(&parse(&["add-target", "x"]), t.path(), &mut out).is_err());
        assert!(run(&parse(&["set", "colour", "x"]), t.path(), &mut out).is_err());
        out.clear();
        run(&parse(&["show"]), t.path(), &mut out).unwrap();
        assert!(
            out.contains("mode = online") && out.contains("running servers: none"),
            "{out}"
        );
    }

    #[test]
    fn pid_writes_a_request_for_that_server_only() {
        let t = tempfile::tempdir().unwrap();
        let sd = crate::status::status_dir(t.path());
        let pid = std::process::id();
        fake_server(&sd, pid, "edit", &["plcsim:A"]);
        let mut out = String::new();
        let p = pid.to_string();
        run(
            &parse(&["set", "mode", "online", "--pid", &p, "--no-wait"]),
            t.path(),
            &mut out,
        )
        .unwrap();
        let r = user_config::take_request(&sd, pid).unwrap().unwrap();
        assert_eq!(r.mode, Some(Mode::Online));
        assert_eq!(r.by, "tia-mcp config");
        run(
            &parse(&["add-target", "plcsim:B", "--pid", &p, "--no-wait"]),
            t.path(),
            &mut out,
        )
        .unwrap();
        let r = user_config::take_request(&sd, pid).unwrap().unwrap();
        assert_eq!(r.allowed_targets.unwrap(), ["plcsim:A", "plcsim:B"]);
        run(&parse(&["follow", "--pid", &p, "--no-wait"]), t.path(), &mut out).unwrap();
        assert!(
            user_config::take_request(&sd, pid)
                .unwrap()
                .unwrap()
                .follow_config
        );
        assert!(
            !user_config::config_path(t.path()).exists(),
            "config.toml untouched"
        );
        assert!(
            run(
                &parse(&["set", "mode", "edit", "--pid", "1", "--no-wait"]),
                t.path(),
                &mut out
            )
            .is_err()
        );
        assert!(
            run(
                &parse(&["set", "edit_strategy", "copy", "--pid", &p]),
                t.path(),
                &mut out
            )
            .is_err()
        );
    }
}
