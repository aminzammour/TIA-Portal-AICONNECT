//! Actions answered by the server itself: `tia_server.*` and `tia_exports.*`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tia_protocol::methods::rpc;
use tia_protocol::{
    BlocksListParams, CapabilityStatus, EmptyParams, ErrorCode, PROTOCOL_VERSION, TreeParams,
};
use tia_supervisor::WorkerConnection;

use crate::catalog::{self, ActionSpec, CATALOG, TOOLS};
use crate::core::{Core, local_page, rpc_call};
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::tools::{BlocksArgs, ExportsArgs, HwArgs, ServerArgs, ToolCall};

const DOCTOR_TIMEOUT: Duration = Duration::from_secs(180);
const REG_TIMEOUT: Duration = Duration::from_secs(20);
const OPENNESS_KEY: &str = r"HKLM\SOFTWARE\Siemens\Automation\Openness";

impl Core {
    pub(crate) async fn local(&self, row: &ActionSpec, call: &ToolCall) -> ToolResult {
        match call {
            ToolCall::Server(a) => match a {
                ServerArgs::Info {} => Ok(ToolOutput::new(self.info().await)),
                ServerArgs::ListActions { tool } => list_actions(tool.as_deref()),
                ServerArgs::GetCapabilities {} => self.get_capabilities().await,
                ServerArgs::ListInstallations {} => list_installations().await,
                ServerArgs::Doctor {} => doctor().await,
                ServerArgs::Selftest {} => self.selftest().await,
                ServerArgs::IssueToken { tool, arguments } => self.issue_token(tool, arguments).await,
            },
            ToolCall::Exports(a) => match a {
                ExportsArgs::List { cursor, limit } => {
                    local_page("exports", &self.exports.list(), cursor.clone(), *limit)
                }
                ExportsArgs::Read {
                    export_id,
                    offset,
                    length,
                    entry,
                    line_offset,
                    line_limit,
                } => {
                    let lines = line_offset.is_some() || line_limit.is_some();
                    if crate::export_text::wants_text(&self.exports, export_id, entry.as_deref(), lines) {
                        Ok(ToolOutput::new(crate::export_text::read_text(
                            &self.exports,
                            export_id,
                            entry.as_deref(),
                            *line_offset,
                            *line_limit,
                        )?))
                    } else {
                        Ok(ToolOutput::new(self.exports.read(
                            export_id,
                            offset.unwrap_or(0),
                            *length,
                        )?))
                    }
                }
                ExportsArgs::Purge { export_id } => {
                    let purged = self.exports.purge(export_id.as_deref())?;
                    Ok(ToolOutput::new(json!({ "purged": purged })))
                }
            },
            ToolCall::Blocks(BlocksArgs::LadCheck { document, file, plc }) => {
                let from_file = file.as_deref().map(|f| self.read_input(f, "file")).transpose()?;
                let document =
                    crate::sd_write::one_of(Some(document.clone()), from_file, "document", "file")?;
                let globals = plc.as_deref().and_then(|p| self.plc_globals(p));
                Ok(crate::sd_write::lad_check(
                    &document,
                    globals.as_ref().map(|(g, s)| (g, s.as_str())),
                ))
            }
            ToolCall::Blocks(BlocksArgs::SdReference { topic, instruction }) => {
                crate::sd_guide::sd_reference(topic.as_deref(), instruction.as_deref())
            }
            ToolCall::Hw(HwArgs::SetTopology { .. }) => Err(crate::hw_tool::set_topology_unsupported()),
            _ => Err(ToolError::internal(
                "local dispatch",
                &format!("{}.{} is not local", row.tool, row.action),
            )),
        }
    }

    async fn worker_info(&self) -> Value {
        match self.worker.peek().await {
            None => json!({ "state": "not_started", "launch": self.worker.factory_description() }),
            Some(w) => {
                // `{"state": "ready"}` or `{"state": "degraded", "reason": ...}`.
                let mut v = serde_json::to_value(w.state()).unwrap_or_else(|_| json!({}));
                v["launch"] = self.worker.factory_description();
                if let Some(h) = w.hello() {
                    v["worker"] = json!(h.worker);
                    v["worker_version"] = json!(h.worker_version);
                    v["tia_version"] = json!(h.tia_version);
                    v["tia_build"] = json!(h.tia_build);
                    v["pid"] = json!(h.pid);
                }
                v
            }
        }
    }

    async fn info(&self) -> Value {
        let c = &self.cfg;
        let p = self.policy();
        json!({
            "server": {
                "name": "tia-mcp",
                "version": env!("CARGO_PKG_VERSION"),
                "worker_protocol_version": PROTOCOL_VERSION,
            },
            "mode": p.mode.as_str(),
            "mode_source": p.mode_source.as_str(),
            "pid": std::process::id(),
            "config_file": self.live_policy().config_file().map(|f| f.display().to_string()),
            "session_id": c.session_id,
            "data_dir": c.data_dir.display().to_string(),
            "export_dir": c.export_dir.display().to_string(),
            "work_dir": c.work_dir.display().to_string(),
            "keep_snapshots": c.keep_snapshots,
            "edit_strategy": c.edit_strategy.as_str(),
            "backup_threshold": c.backup_threshold,
            "keep_backups": c.keep_backups,
            "allowed_roots": c.allowed_roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            "online_allowlist": p.targets(),
            "online_targets_source": p.targets_source.as_str(),
            "tia_version_requested": c.tia_version,
            "worker": self.worker_info().await,
            "tools": TOOLS.len(),
            "actions": CATALOG.len(),
            "uptime_s": self.started.elapsed().as_secs(),
        })
    }

    async fn get_capabilities(&self) -> ToolResult {
        let w = self.worker.get().await.map_err(ToolError::from)?;
        let hello = w.hello();
        let caps = hello.map(|h| h.capabilities.clone()).unwrap_or_default();
        let actions: Vec<Value> = CATALOG
            .iter()
            .map(|r| {
                let status = if r.is_local() {
                    "supported".to_owned()
                } else {
                    caps.get(r.capability)
                        .map_or("unknown".to_owned(), |c| status_str(c.status).to_owned())
                };
                json!({
                    "tool": r.tool,
                    "action": r.action,
                    "class": r.class,
                    "capability": r.capability,
                    "status": status,
                    "allowed_in_mode": allowed_in_mode(self.mode(), r.class),
                })
            })
            .collect();
        Ok(ToolOutput::new(json!({
            "mode": self.mode().as_str(),
            "mode_source": self.policy().mode_source.as_str(),
            "mode_hint": "only a person changes the mode of a running server (tia-mcp-control > Mode, or `tia-mcp config set mode <m>`); the agent cannot",
            "online_allowlist": self.policy().targets(),
            "allowed_roots": self.cfg.allowed_roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            "tia_version": hello.map(|h| h.tia_version.clone()),
            "worker": self.worker_info().await,
            "capabilities": caps,
            "actions": actions,
        })))
    }

    async fn selftest(&self) -> ToolResult {
        let w = self.worker.get().await.map_err(ToolError::from)?;
        let mut checks = Vec::new();
        let mut push = |name: &str, r: Result<Value, ToolError>| {
            checks.push(match r {
                Ok(detail) => json!({"name": name, "ok": true, "detail": detail}),
                Err(e) => json!({"name": name, "ok": false, "error": {"code": e.code, "message": e.message}}),
            });
        };
        push(
            "hello",
            w.hello()
                .map(|h| json!({"worker": h.worker, "tia_version": h.tia_version, "protocol_version": h.protocol_version}))
                .ok_or_else(|| ToolError::new(ErrorCode::NotConnected, "no handshake result")),
        );
        let status = rpc_call::<rpc::SessionStatusMethod>(&*w, &EmptyParams {}).await;
        let project_open = status.as_ref().is_ok_and(|s| s.project.is_some());
        push(
            "status",
            status.map(|s| serde_json::to_value(s).unwrap_or(Value::Null)),
        );
        push("capabilities", capability_check(&*w));
        if project_open {
            let tree = rpc_call::<rpc::ProjectTree>(
                &*w,
                &TreeParams {
                    root: None,
                    depth: Some(1),
                    cursor: None,
                    limit: Some(50),
                },
            )
            .await;
            push("tree_depth_1", tree.map(|t| json!({"nodes": t.nodes.len()})));
            let plcs = rpc_call::<rpc::ProjectListPlcSoftware>(&*w, &EmptyParams {}).await;
            match plcs {
                Ok(p) => match p.plcs.first() {
                    Some(plc) => {
                        let r = rpc_call::<rpc::BlocksList>(
                            &*w,
                            &BlocksListParams {
                                plc: plc.name.clone(),
                                group: None,
                                cursor: None,
                                limit: Some(5),
                            },
                        )
                        .await;
                        push(
                            "blocks_list_5",
                            r.map(|b| json!({"plc": plc.name, "blocks": b.blocks.len()})),
                        );
                    }
                    None => push(
                        "blocks_list_5",
                        Ok(json!({"skipped": "project has no PLC software"})),
                    ),
                },
                Err(e) => push("blocks_list_5", Err(e)),
            }
        }
        let passed = checks.iter().all(|c| c["ok"] == true);
        Ok(ToolOutput::new(json!({
            "passed": passed,
            "project_open": project_open,
            "checks": checks,
        })))
    }
}

fn capability_check(w: &dyn WorkerConnection) -> Result<Value, ToolError> {
    let h = w
        .hello()
        .ok_or_else(|| ToolError::new(ErrorCode::NotConnected, "no handshake result"))?;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for c in h.capabilities.values() {
        *counts.entry(status_str(c.status)).or_default() += 1;
    }
    let unknown_keys: Vec<&String> = h
        .capabilities
        .keys()
        .filter(|k| !tia_protocol::is_capability_key(k))
        .collect();
    if h.capabilities.is_empty() {
        return Err(ToolError::new(
            ErrorCode::Internal,
            "the worker reported no capabilities",
        ));
    }
    Ok(json!({"counts": counts, "unrecognized_keys": unknown_keys}))
}

fn status_str(s: CapabilityStatus) -> &'static str {
    match s {
        CapabilityStatus::Supported => "supported",
        CapabilityStatus::Unsupported => "unsupported",
        CapabilityStatus::Unknown => "unknown",
    }
}

fn allowed_in_mode(mode: tia_policy::Mode, class: tia_protocol::SafetyClass) -> bool {
    use tia_protocol::SafetyClass::*;
    match class {
        R => true,
        W | X => mode.allows_working_copy_writes(),
        D => mode == tia_policy::Mode::Online,
    }
}

fn list_actions(tool: Option<&str>) -> ToolResult {
    if let Some(t) = tool
        && catalog::tool(t).is_none()
    {
        return Err(ToolError::validation(format!("unknown tool `{t}`")));
    }
    let tools: Vec<Value> = TOOLS
        .iter()
        .filter(|t| tool.is_none_or(|n| n == t.name))
        .map(|t| {
            let h = catalog::hints(t);
            json!({
                "name": t.name,
                "title": t.title,
                "description": t.description,
                "read_only": h.read_only,
                "destructive": h.destructive,
                "idempotent": h.idempotent,
            })
        })
        .collect();
    let actions: Vec<&ActionSpec> = CATALOG
        .iter()
        .filter(|r| tool.is_none_or(|n| n == r.tool))
        .collect();
    Ok(ToolOutput::new(json!({
        "tools": tools,
        "count": actions.len(),
        "actions": actions,
    })))
}

// ---------------------------------------------------------------------------------------------
// list_installations

/// Local group whose members may use TIA Portal Openness.
pub(crate) const OPENNESS_GROUP: &str = "Siemens TIA Openness";

async fn run_text(program: &str, args: &[&str]) -> Option<String> {
    let out = tokio::time::timeout(
        REG_TIMEOUT,
        tia_supervisor::spawn::tokio_command(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Openness group status of the current user (AC-010): `in_token` = the group is in this logon's token
/// (what Openness checks), `in_local_group` = the user is a member of the local group (a new member
/// needs a new logon before it is in the token).
async fn openness_group_status() -> Value {
    let user = run_text("whoami", &[]).await.map(|s| s.trim().to_owned());
    let groups = run_text("whoami", &["/groups", "/fo", "csv", "/nh"]).await;
    let members = run_text("net", &["localgroup", OPENNESS_GROUP]).await;
    openness_group_from(user.as_deref(), groups.as_deref(), members.as_deref())
}

/// Pure part of [`openness_group_status`] (unit tested): `whoami`, `whoami /groups /fo csv /nh` and
/// `net localgroup "Siemens TIA Openness"` outputs; `null` where a command could not run.
pub(crate) fn openness_group_from(
    user: Option<&str>,
    groups_csv: Option<&str>,
    members: Option<&str>,
) -> Value {
    let suffix = format!("{}{}", '\u{5c}', OPENNESS_GROUP.to_ascii_lowercase());
    let in_token = groups_csv.map(|g| {
        g.lines().any(|l| {
            let first = l
                .split("\",")
                .next()
                .unwrap_or("")
                .trim_matches('"')
                .to_ascii_lowercase();
            first.ends_with(&suffix) || first == OPENNESS_GROUP.to_ascii_lowercase()
        })
    });
    let in_local_group = match (user, members) {
        (Some(u), Some(m)) => {
            let u = u.to_ascii_lowercase();
            let short = u.rsplit('\u{5c}').next().unwrap_or(&u).to_owned();
            // Member lines follow the dashed separator line; local accounts appear without domain.
            let mut after = false;
            let mut found = false;
            for l in m.lines() {
                let t = l.trim();
                if t.starts_with("-----") {
                    after = true;
                    continue;
                }
                if after && !t.is_empty() {
                    let t = t.to_ascii_lowercase();
                    if t == u || t == short {
                        found = true;
                    }
                }
            }
            Some(found)
        }
        _ => None,
    };
    json!({
        "group": OPENNESS_GROUP,
        "user": user,
        "in_token": in_token,
        "in_local_group": in_local_group,
    })
}

/// Hints of `list_installations` (AC-010).
pub(crate) fn installation_hints(installations: &[Value], group: &Value) -> Vec<String> {
    let mut hints = Vec::new();
    if installations.is_empty() {
        hints.push(
            "no TIA Portal Openness installation found: install TIA Portal with the Openness option"
                .to_owned(),
        );
    }
    for i in installations {
        if let Some(missing) = i["assemblies"]
            .as_array()
            .and_then(|a| a.iter().find(|x| x["exists"] == json!(false)))
        {
            hints.push(format!(
                "Openness {}: assembly {} is registered but missing on disk ({}): repair the installation",
                i["openness_version"].as_str().unwrap_or("?"),
                missing["name"].as_str().unwrap_or("?"),
                missing["path"].as_str().unwrap_or("?")
            ));
        }
    }
    match (group["in_token"].as_bool(), group["in_local_group"].as_bool()) {
        (Some(true), _) => {}
        (_, Some(true)) => hints.push(format!(
            "the user is a member of \"{OPENNESS_GROUP}\" but this logon does not have it yet: log off and on again"
        )),
        (Some(false), _) => hints.push(format!(
            "add the user to the local group \"{OPENNESS_GROUP}\" (needs an administrator), then log off and on again"
        )),
        _ => hints.push(format!(
            "the \"{OPENNESS_GROUP}\" membership could not be checked (whoami / net not available)"
        )),
    }
    hints
}

async fn list_installations() -> ToolResult {
    if !cfg!(windows) {
        return Ok(ToolOutput::new(json!({
            "installations": [],
            "note": "TIA Portal only runs on Windows; no registry on this platform",
        })));
    }
    let group = openness_group_status().await;
    let out = tokio::time::timeout(
        REG_TIMEOUT,
        tia_supervisor::spawn::tokio_command("reg")
            .args(["query", OPENNESS_KEY, "/s"])
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| ToolError::new(ErrorCode::Timeout, "reg query timed out"))?
    .map_err(|e| ToolError::internal("running reg.exe", &e))?;
    let (installations, note) = if out.status.success() {
        (parse_reg_query(&String::from_utf8_lossy(&out.stdout)), None)
    } else {
        // Key missing: no Openness installed.
        (
            Vec::new(),
            Some(format!(
                "registry key {OPENNESS_KEY} not found: TIA Portal Openness does not seem to be installed"
            )),
        )
    };
    let hints = installation_hints(&installations, &group);
    let mut data = json!({ "installations": installations, "openness_group": group, "hints": hints });
    if let Some(n) = note {
        data["note"] = json!(n);
    }
    Ok(ToolOutput::new(data))
}

/// Values, assemblies and PublicAPI versions of one Openness installation.
type Install = (BTreeMap<String, String>, Vec<Value>, Vec<String>);

/// Parse `reg query <OPENNESS_KEY> /s` output into one entry per first-level subkey.
pub(crate) fn parse_reg_query(text: &str) -> Vec<Value> {
    let mut installs: BTreeMap<String, Install> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if line.starts_with("HKEY_") {
            current = Some(line.trim().to_owned());
            continue;
        }
        let Some(key) = &current else { continue };
        let t = line.trim_start();
        if t.is_empty() || !line.starts_with("    ") {
            continue;
        }
        let parts: Vec<&str> = t.splitn(3, "    ").collect();
        let (name, data) = match parts.as_slice() {
            [n, _ty, d] => (n.trim(), d.trim()),
            [n, _ty] => (n.trim(), ""),
            _ => continue,
        };
        let Some(rel) = relative_key(key) else { continue };
        let mut segs = rel.split('\\');
        // Only version subkeys (`21.0`, ...) are installations; e.g. `AllowList` (V21) is not.
        let Some(version) = segs
            .next()
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.'))
        else {
            continue;
        };
        let rest: Vec<&str> = segs.collect();
        let entry = installs.entry(version.to_owned()).or_default();
        if rest.is_empty() {
            entry.0.insert(name.to_owned(), data.to_owned());
        } else if data.to_ascii_lowercase().ends_with(".dll") {
            entry.1.push(json!({
                "name": name,
                "path": data,
                "exists": Path::new(data).is_file(),
            }));
        }
        if rest.first() == Some(&"PublicAPI") && rest.len() >= 2 && !entry.2.contains(&rest[1].to_owned()) {
            entry.2.push(rest[1].to_owned());
        }
    }
    installs
        .into_iter()
        .map(|(version, (values, assemblies, api))| {
            json!({
                "openness_version": version,
                "portal_version": values.get("PortalVersion"),
                "values": values,
                "public_api_versions": api,
                "assemblies": assemblies,
            })
        })
        .collect()
}

fn relative_key(key: &str) -> Option<&str> {
    let lower = key.to_ascii_lowercase();
    let marker = r"\siemens\automation\openness\";
    let i = lower.find(marker)?;
    Some(&key[i + marker.len()..])
}

// ---------------------------------------------------------------------------------------------
// doctor

fn find_doctor() -> Option<PathBuf> {
    let mut starts = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(d) = exe.parent()
    {
        starts.push(d.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    for s in starts {
        for dir in s.ancestors() {
            let candidate = dir.join("scripts").join("doctor.ps1");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

async fn doctor() -> ToolResult {
    let unsupported = |why: &str| {
        Err(ToolError::new(
            ErrorCode::UnsupportedByApi,
            format!("doctor is not available: {why}"),
        )
        .with_hint("run scripts/doctor.ps1 from a tia-mcp checkout and read artifacts/doctor.json"))
    };
    if !cfg!(windows) {
        return unsupported("doctor.ps1 needs Windows PowerShell");
    }
    let Some(script) = find_doctor() else {
        return unsupported(
            "scripts/doctor.ps1 was not found next to the executable or the working directory",
        );
    };
    let repo = script
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let out = tokio::time::timeout(
        DOCTOR_TIMEOUT,
        tia_supervisor::spawn::tokio_command("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script)
            .arg("-Quiet")
            .current_dir(&repo)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| ToolError::new(ErrorCode::Timeout, "doctor.ps1 did not finish in time"))?
    .map_err(|e| ToolError::internal("running doctor.ps1", &e))?;
    let report_path = repo.join("artifacts").join("doctor.json");
    let text = std::fs::read_to_string(&report_path).map_err(|e| {
        ToolError::internal(
            "reading artifacts/doctor.json",
            &format!("{e} (doctor exit status {:?})", out.status.code()),
        )
    })?;
    let report: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| ToolError::internal("parsing artifacts/doctor.json", &e))?;
    Ok(ToolOutput::new(json!({
        "report": report,
        "report_path": report_path.display().to_string(),
        "exit_code": out.status.code(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\r\n    (Default)    REG_SZ    \r\n\r\n\
HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\21.0\r\n    PortalVersion    REG_SZ    V21\r\n\r\n\
HKEY_LOCAL_MACHINE\\SOFTWARE\\Siemens\\Automation\\Openness\\21.0\\PublicAPI\\21.0.0.0\\net48\r\n    AssemblyVersion    REG_SZ    21.0.0.0\r\n    Siemens.Engineering.Base    REG_SZ    C:\\nowhere\\Siemens.Engineering.Base.dll\r\n";

    #[test]
    fn parses_reg_output() {
        let v = parse_reg_query(SAMPLE);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0]["openness_version"], "21.0");
        assert_eq!(v[0]["portal_version"], "V21");
        assert_eq!(v[0]["public_api_versions"], json!(["21.0.0.0"]));
        assert_eq!(v[0]["assemblies"][0]["name"], "Siemens.Engineering.Base");
        assert_eq!(v[0]["assemblies"][0]["exists"], false);
    }

    #[test]
    fn non_version_subkeys_are_not_installations() {
        let key = r"HKEY_LOCAL_MACHINE\SOFTWARE\Siemens\Automation\Openness\AllowList\x";
        let text = format!("{SAMPLE}\r\n{key}\r\n    a    REG_SZ    b\r\n");
        let v = parse_reg_query(&text);
        assert_eq!(v.len(), 1, "{v:?}");
    }

    const GROUPS: &str = concat!(
        "\"Everyone\",\"Well-known group\",\"S-1-1-0\",\"x\"\r\n",
        r#""PC-1\Siemens TIA Openness","Alias","S-1-5-21-1","enabled""#,
        "\r\n"
    );
    const ALICE: &str = r"pc-1\alice";
    const BOB: &str = r"pc-1\bob";
    const MEMBERS: &str = "Alias name     Siemens TIA Openness\r\nComment        c\r\n\r\nMembers\r\n\r\n\
-------------------------------------------------------------------------------\r\nalice\r\nThe command completed successfully.\r\n";

    #[test]
    fn openness_group_status_from_command_output() {
        let g = openness_group_from(Some(ALICE), Some(GROUPS), Some(MEMBERS));
        assert_eq!(g["in_token"], true);
        assert_eq!(g["in_local_group"], true);
        assert!(
            installation_hints(&parse_reg_query(SAMPLE), &g)
                .iter()
                .all(|h| !h.contains("log off"))
        );
        // Member but not in this logon's token: re-logon hint.
        let g = openness_group_from(Some(ALICE), Some("\"Everyone\",\"x\"\r\n"), Some(MEMBERS));
        assert_eq!(g["in_token"], false);
        let h = installation_hints(&[], &g);
        assert!(h.iter().any(|x| x.contains("log off and on again")), "{h:?}");
        assert!(
            h.iter()
                .any(|x| x.contains("no TIA Portal Openness installation")),
            "{h:?}"
        );
        // Not a member at all.
        let g = openness_group_from(Some(BOB), Some("\"Everyone\",\"x\"\r\n"), Some(MEMBERS));
        assert_eq!(g["in_local_group"], false);
        assert!(
            installation_hints(&[], &g)
                .iter()
                .any(|x| x.contains("add the user"))
        );
        // Commands unavailable.
        let g = openness_group_from(None, None, None);
        assert!(g["in_token"].is_null());
        assert!(
            installation_hints(&[], &g)
                .iter()
                .any(|x| x.contains("could not be checked"))
        );
        // A missing assembly is reported.
        let h = installation_hints(
            &parse_reg_query(SAMPLE),
            &openness_group_from(Some(ALICE), Some(GROUPS), Some(MEMBERS)),
        );
        assert!(h.iter().any(|x| x.contains("missing on disk")), "{h:?}");
    }

    #[test]
    fn list_actions_filters() {
        let all = list_actions(None).unwrap();
        assert_eq!(all.data["count"], CATALOG.len());
        let one = list_actions(Some("tia_tags")).unwrap();
        // list_tables, list_tags, find_usages, create_tag, delete_tag, delete_tags_bulk,
        // create_table, list_constants, create_constant, delete_constant (M6), create_tags_bulk, set_tag,
        // set_tags_bulk, rename_tag, export_table, import_table (§6.9)
        assert_eq!(one.data["count"], 16);
        assert!(list_actions(Some("nope")).is_err());
    }
}
