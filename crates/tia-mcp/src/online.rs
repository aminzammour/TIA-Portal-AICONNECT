//! `tia_online` (download_check, compare, download), `tia_plcsim` and `tia_server(action=issue_token)`
//! (AC-070, AC-071, ADR-0016).
//!
//! Order of the gates of a class-D online call: schema → capability → mode `online` → target allowlist
//! (before the token, so a refused target never burns a token) → one-time token (bound to tool.action,
//! `<plc>@<target>` and the project hash) → for a download: working copy, software + hardware compile with
//! 0 errors → `online.download`. No PLC password is ever accepted from the agent, stored or sent: with
//! `interactive_password:true` (ADR-0023, part of the token binding) the worker asks the person at the PC in its
//! own dialog and only the outcome comes back (`PASSWORD_REQUIRED` / `PASSWORD_CANCELLED` otherwise).

use serde_json::{Map, Value, json};
use tia_policy::{Denial, Mode, OnlineAllowlist};
use tia_protocol::methods::rpc;
use tia_protocol::{
    CapabilityStatus, CompileParams, CompileResult, Diagnostic, DownloadInterruption, EmptyParams, ErrorCode,
    LOAD_LOADED, LOAD_NOT_LOADED, LOAD_NOT_REQUESTED, MODE_PN_IE, ObjectPath, OnlineCompareParams,
    OnlineConfigParams, OnlineConfigResult, OnlineDownloadParams, OnlineDownloadResult,
    OnlineGoOfflineParams, OnlineGoOnlineParams, OnlineTarget, PASSWORD_CANCELLED, PASSWORD_NO_DESKTOP,
    PASSWORD_REJECTED, PASSWORD_REQUIRED, PASSWORD_TIMED_OUT, PASSWORD_TOO_MANY, PLCSIM_PC_INTERFACE,
    PasswordRequest, SIM_MAX_TAGS, SafetyClass, Severity, SimCommunicationInterface, SimReadTagsParams,
    SimStartParams, SimStopParams, SimWriteTagsParams, TLS_CONFIRMATION_REQUIRED, TlsVerification,
};
use tia_supervisor::{CallError, WorkerConnection, WorkerConnectionExt};

use crate::catalog;
use crate::core::{Core, rpc_call, target_of, to_value};
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::tools::{OnlineArgs, PlcsimArgs, ToolCall};

/// Token target suffix of a `tia_online` call with `trust_certificate:true`.
const TRUST_SUFFIX: &str = "#trust_certificate";
/// Token target suffix of a call with `interactive_password:true` (ADR-0023).
const PASSWORD_SUFFIX: &str = "#interactive_password";

/// Hint of a call refused because the target's TLS certificate needs an explicit confirmation.
const TLS_CONFIRM_HINT: &str = "the target asks to trust its TLS certificate (see diagnostics: subject, issuer, \
     thumbprint, validity). If a human confirms this certificate, repeat the call with trust_certificate:true and a \
     NEW token (download_check with trust_certificate:true, or tia_server(action=issue_token) with the same arguments \
     plus trust_certificate:true).";

const MODE_ONLINE_HINT: &str = "online actions need mode `online`: only a person can switch the running server \
     (tia-mcp-control > Mode, or `tia-mcp config set mode online`), no restart needed. The agent cannot raise the mode.";

/// `(action key, token target, binds the project hash)` of a call, for class-D tokens.
///
/// - `tia_online`: target `<plc>@<target canonical>` (e.g. `PLC_1@plcsim:tia-mcp-sim`), bound to the project.
/// - `tia_plcsim`: target = the instance name; not bound to a project (a simulator needs none).
/// - anything else: the generic target of the arguments, bound to the project.
pub(crate) fn token_binding(tool: &str, action: &str, args: &Value) -> (String, String, bool) {
    let key = format!("{tool}.{action}");
    match tool {
        // go_offline has no target: nothing is sent to a device; the token names the PLC only (ADR-0026).
        "tia_online" if action == "go_offline" => {
            let plc = args.get("plc").and_then(Value::as_str).unwrap_or_default();
            (key, plc.to_owned(), true)
        }
        "tia_online" => {
            let plc = args.get("plc").and_then(Value::as_str).unwrap_or_default();
            let target = args
                .get("target")
                .and_then(|t| serde_json::from_value::<OnlineTarget>(t.clone()).ok())
                .map_or_else(|| "?".to_owned(), |t| t.canonical());
            // Trusting the target's TLS certificate is an explicit confirmation: a token issued without it never
            // covers a call with it (and vice versa).
            let trust = args.get("trust_certificate").and_then(Value::as_bool) == Some(true);
            let suffix = if trust { TRUST_SUFFIX } else { "" };
            // Showing the password dialog to the person at the PC is part of what the token allows (ADR-0023).
            let interactive = args.get("interactive_password").and_then(Value::as_bool) == Some(true);
            let password = if interactive { PASSWORD_SUFFIX } else { "" };
            (key, format!("{plc}@{target}{suffix}{password}"), true)
        }
        "tia_hw" if action == "protect_plc_configuration" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or_default();
            let scope = args
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or(tia_protocol::PROTECT_SCOPE_CONFIDENTIAL);
            (key, format!("{path}#{scope}"), true)
        }
        "tia_plcsim" => {
            let instance = args.get("instance").and_then(Value::as_str).unwrap_or_default();
            // `fresh` erases the instance's stored memory: a token for a plain start never covers it.
            let fresh = action == "start" && args.get("fresh").and_then(Value::as_bool) == Some(true);
            let target = if fresh {
                format!("{instance}#fresh")
            } else {
                instance.to_owned()
            };
            (key, target, false)
        }
        _ => (key, target_of(args).unwrap_or_default(), true),
    }
}

/// Mode `online` first, then the allowlist (pure; tested in `core_tests`).
pub(crate) fn online_gate(
    mode: Mode,
    allowlist: &OnlineAllowlist,
    target: &OnlineTarget,
) -> Result<(), Denial> {
    if mode != Mode::Online {
        return Err(Denial::new(
            ErrorCode::PermissionMode,
            format!("online actions are not allowed in mode `{mode}`"),
            MODE_ONLINE_HINT,
        ));
    }
    allowlist.check(target)
}

/// PLCSIM instance names: 1..=64 of letters, digits, `-`, `_`, `.`.
fn check_instance(name: &str) -> Result<(), ToolError> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(ToolError::validation(format!(
            "invalid PLCSIM instance name `{}`: 1 to 64 letters, digits, `-`, `_`, `.`",
            name.chars().take(80).collect::<String>()
        )))
    }
}

fn compile_diagnostics(r: &CompileResult) -> Vec<Diagnostic> {
    r.messages
        .iter()
        .map(|m| Diagnostic {
            severity: m.severity,
            path: Some(m.path.clone()),
            line: m.line,
            code: None,
            message: m.description.clone(),
        })
        .collect()
}

/// Check entry of `download_check`.
fn check(name: &str, ok: bool, detail: impl Into<String>) -> Value {
    json!({ "check": name, "ok": ok, "detail": detail.into() })
}

impl Core {
    /// Before the policy decision: online targets are gated by mode and allowlist (no token burned).
    pub(crate) fn online_pre_gate(&self, call: &ToolCall) -> Result<(), ToolError> {
        match call {
            ToolCall::Online(
                OnlineArgs::Compare { target, .. }
                | OnlineArgs::Download { target, .. }
                | OnlineArgs::GoOnline { target, .. },
            ) if self.mode() == Mode::Online => online_gate(self.mode(), &self.policy().allowlist, target)
                .map_err(|d| self.explain_online(ToolError::from(d))),
            _ => Ok(()),
        }
    }

    /// The project hash a token binds, or "" when the call binds none.
    pub(crate) async fn token_hash(
        &self,
        w: &dyn WorkerConnection,
        binds_project: bool,
    ) -> Result<String, ToolError> {
        if binds_project {
            Ok(rpc_call::<rpc::ProjectHash>(w, &EmptyParams {}).await?.hash)
        } else {
            Ok(String::new())
        }
    }

    /// `tia_server(action=issue_token)`.
    pub(crate) async fn issue_token(&self, tool: &str, arguments: &Map<String, Value>) -> ToolResult {
        if self.mode() != Mode::Online {
            return Err(ToolError::new(
                ErrorCode::PermissionMode,
                format!(
                    "tokens are only issued in mode `online` (server mode: `{}`)",
                    self.mode()
                ),
            )
            .with_hint(self.mode_hint(Mode::Online)));
        }
        let mut args = arguments.clone();
        args.remove("token");
        let args = Value::Object(args);
        let action = args.get("action").and_then(Value::as_str).unwrap_or_default();
        let row = catalog::lookup(tool, action).ok_or_else(|| {
            ToolError::validation(format!(
                "unknown action `{}.{}`",
                tool.chars().take(64).collect::<String>(),
                action.chars().take(64).collect::<String>()
            ))
            .with_hint("tia_server(action=list_actions) lists every action with its class")
        })?;
        if row.tool == "tia_object" && row.action == "invoke" {
            // The class of an invoke is that of the resolved member; class-D members are never invoked through the
            // generic layer (ADR-0026), and the others need no token.
            return Err(ToolError::validation(
                "tia_object.invoke takes no token: class-D members (online, device, passwords) are not invocable \
                 through the generic object layer, and the other members need none (X: confirm:true)",
            )
            .with_hint(crate::m6::D_MEMBER_HINT));
        }
        if row.class != SafetyClass::D {
            return Err(ToolError::validation(format!(
                "{}.{} is class {}: it needs no token",
                row.tool,
                row.action,
                row.class.as_str()
            ))
            .with_hint("tokens are only for class-D (online / device) actions"));
        }
        let call = ToolCall::parse(tool, &args).map_err(|e| {
            ToolError::validation(format!("the arguments do not match {tool}.{action}: {e:?}"))
                .with_hint(format!("see the input schema of {tool}"))
        })?;
        // Never hand out a token for a target the allowlist refuses.
        self.online_pre_gate(&call)?;
        let (key, target, binds_project) = token_binding(row.tool, row.action, &args);
        let hash = if binds_project {
            let w = self.worker.get().await.map_err(ToolError::from)?;
            self.token_hash(&*w, true).await?
        } else {
            String::new()
        };
        let t = self.tokens.issue(&key, &target, &hash);
        Ok(ToolOutput::new(json!({
            "token": t.token,
            "expires_at": t.expires_at_rfc3339(),
            "binding": { "action": key, "target": target, "project_bound": binds_project },
        }))
        .hint(format!(
            "repeat {tool}(action={action}) with exactly these arguments plus token:\"{}\" within 5 minutes; the \
             token works once",
            t.token
        )))
    }

    /// `tia_online` (composite: own steps after the generic gates).
    pub(crate) async fn online(&self, w: &dyn WorkerConnection, a: OnlineArgs) -> ToolResult {
        match a {
            OnlineArgs::DownloadCheck {
                plc,
                target,
                trust_certificate,
                interactive_password,
            } => {
                self.download_check(w, plc, target, trust_certificate, interactive_password)
                    .await
            }
            OnlineArgs::Compare {
                plc,
                target,
                trust_certificate,
                interactive_password,
                ..
            } => {
                let r = w
                    .call_typed::<rpc::OnlineCompare>(&OnlineCompareParams {
                        plc,
                        target,
                        trust_certificate,
                        interactive_password,
                    })
                    .await
                    .map_err(compare_error)?;
                let identical = r.identical;
                let out = ToolOutput::new(to_value(&r));
                Ok(if identical {
                    out
                } else {
                    out.hint(
                        "offline and online differ: tia_online(action=download_check) prepares a download",
                    )
                })
            }
            OnlineArgs::Download {
                plc,
                target,
                stop_cpu,
                trust_certificate,
                interactive_password,
                ..
            } => {
                let choices = DownloadChoices {
                    stop_cpu,
                    trust_certificate,
                    interactive_password,
                };
                self.download(w, plc, target, choices).await
            }
            OnlineArgs::GoOnline {
                plc,
                target,
                trust_certificate,
                interactive_password,
                ..
            } => {
                let cfg =
                    rpc_call::<rpc::OnlineConfiguration>(w, &OnlineConfigParams { plc: plc.clone() }).await?;
                let (iface_ok, iface_detail) = target_interface_check(&cfg, &target);
                if !iface_ok {
                    return Err(ToolError::validation(iface_detail).with_hint(
                        "tia_online(action=download_check) lists the PG/PC interfaces and configured addresses",
                    ));
                }
                let r = w
                    .call_typed::<rpc::OnlineGoOnline>(&OnlineGoOnlineParams {
                        plc: plc.clone(),
                        target,
                        trust_certificate,
                        interactive_password,
                        dry_run: false,
                    })
                    .await
                    .map_err(compare_error)?;
                Ok(ToolOutput::new(to_value(&r)).hint(format!(
                    "the project is online with `{plc}`: block exports answer PLC_ONLINE until \
                     tia_online(action=go_offline, plc=\"{plc}\") (token from tia_server(action=issue_token))"
                )))
            }
            OnlineArgs::GoOffline { plc, .. } => {
                let r = rpc_call::<rpc::OnlineGoOffline>(w, &OnlineGoOfflineParams { plc, dry_run: false })
                    .await?;
                Ok(ToolOutput::new(to_value(&r)))
            }
        }
    }

    async fn download_check(
        &self,
        w: &dyn WorkerConnection,
        plc: String,
        target: OnlineTarget,
        trust_certificate: bool,
        interactive_password: bool,
    ) -> ToolResult {
        let mut checks = Vec::new();
        let online = self.mode() == Mode::Online;
        checks.push(check(
            "mode_online",
            online,
            if online {
                "server mode is online".to_owned()
            } else {
                format!(
                    "server mode is `{}`; {}",
                    self.mode(),
                    self.mode_hint(Mode::Online)
                )
            },
        ));
        let allowed = self.policy().allowlist.check(&target);
        checks.push(check(
            "target_allowlisted",
            allowed.is_ok(),
            match &allowed {
                Ok(()) => format!("`{}` is in the online allowlist", target.canonical()),
                Err(d) => format!("{} — {}", d.message, self.allowlist_hint()),
            },
        ));
        let cfg = rpc_call::<rpc::OnlineConfiguration>(w, &OnlineConfigParams { plc: plc.clone() }).await?;
        let (iface_ok, iface_detail) = target_interface_check(&cfg, &target);
        checks.push(check("target_interface", iface_ok, iface_detail));
        let mut owned_plcsim = false;
        if let OnlineTarget::Plcsim { instance } = &target {
            let (ok, detail, owned) = self.plcsim_instance_check(w, instance).await;
            owned_plcsim = owned;
            checks.push(check("plcsim_instance", ok, detail));
        }
        // Informational (ok: null): whether the target may ask to confirm its TLS certificate.
        checks.push(json!({
            "check": "tls_certificate",
            "ok": Value::Null,
            "detail": tls_certificate_detail(&target, owned_plcsim, trust_certificate),
        }));
        // Informational (ok: null): what happens when TIA asks for a PLC password (ADR-0023).
        checks.push(json!({
            "check": "password",
            "ok": Value::Null,
            "detail": password_detail(interactive_password),
        }));
        // ADR-0023 amendment 2026-12-11: a CPU with user management asks for user credentials, possibly half way.
        if let Some((ok, detail)) = user_legitimation_check(&cfg, interactive_password) {
            checks.push(json!({ "check": "user_legitimation", "ok": ok, "detail": detail }));
        }
        checks.push(json!({
            "check": "compile",
            "ok": Value::Null,
            "detail": "runs right before the download (software and hardware); 0 errors are required",
        }));
        let ready = checks.iter().all(|c| c["ok"] != json!(false));
        let mut data = json!({
            "plc": plc,
            "target": target,
            "ready": ready,
            "trust_certificate": trust_certificate,
            "interactive_password": interactive_password,
            "checks": checks,
            "configuration": cfg,
        });
        let mut out_hints = Vec::new();
        if ready && online {
            let mut args = json!({"action": "download", "plc": plc, "target": target});
            if trust_certificate {
                args["trust_certificate"] = json!(true);
            }
            if interactive_password {
                args["interactive_password"] = json!(true);
            }
            let (key, binding, _) = token_binding("tia_online", "download", &args);
            let hash = self.token_hash(w, true).await?;
            let t = self.tokens.issue(&key, &binding, &hash);
            data["token"] = json!(t.token);
            data["expires_at"] = json!(t.expires_at_rfc3339());
            out_hints.push(format!(
                "call tia_online(action=download, plc=\"{plc}\", target=<same target>{}{}, token=\"{}\") within 5 \
                 minutes; the project must stay unchanged until then",
                if trust_certificate {
                    ", trust_certificate:true"
                } else {
                    ""
                },
                if interactive_password {
                    ", interactive_password:true"
                } else {
                    ""
                },
                t.token
            ));
        } else {
            out_hints.push("fix the failed checks; no download token was issued".to_owned());
        }
        let mut out = ToolOutput::new(data);
        out.next_hints = out_hints;
        Ok(out)
    }

    /// `(ok, detail, owned)`: whether the instance runs, and whether this worker created it (owned).
    async fn plcsim_instance_check(&self, w: &dyn WorkerConnection, instance: &str) -> (bool, String, bool) {
        let supported = w
            .hello()
            .and_then(|h| h.capabilities.get("plcsim_adv"))
            .is_some_and(|c| c.status == CapabilityStatus::Supported);
        if !supported {
            return (
                false,
                "PLCSIM Advanced is not available on this worker (capability plcsim_adv)".to_owned(),
                false,
            );
        }
        match rpc_call::<rpc::SimStatus>(w, &EmptyParams {}).await {
            Err(e) => (false, format!("sim.status failed: {}", e.message), false),
            Ok(s) if !s.available => (
                false,
                format!(
                    "PLCSIM Advanced runtime not available: {}",
                    s.reason.unwrap_or_default()
                ),
                false,
            ),
            Ok(s) => match s.instances.iter().find(|i| i.name == instance) {
                None => (
                    false,
                    format!(
                        "no PLCSIM Advanced instance `{instance}`: start it with tia_plcsim(action=start)"
                    ),
                    false,
                ),
                Some(i) => {
                    let state = i.operating_state.clone().unwrap_or_default();
                    let up = matches!(state.as_str(), "stop" | "run" | "startup");
                    (
                        up,
                        if up {
                            format!("instance `{instance}` is powered on ({state})")
                        } else {
                            format!(
                                "instance `{instance}` is `{state}`: power it on with tia_plcsim(action=start)"
                            )
                        },
                        i.owned,
                    )
                }
            },
        }
    }

    async fn download(
        &self,
        w: &dyn WorkerConnection,
        plc: String,
        target: OnlineTarget,
        choices: DownloadChoices,
    ) -> ToolResult {
        let DownloadChoices {
            stop_cpu,
            trust_certificate,
            interactive_password,
        } = choices;
        // Serialized with every write; the download sends exactly the working copy.
        let mut work = self.work.lock().await;
        let (_key, created) = self.ensure_working_copy(w, &mut work).await?;
        let cfg = rpc_call::<rpc::OnlineConfiguration>(w, &OnlineConfigParams { plc: plc.clone() }).await?;
        let (iface_ok, iface_detail) = target_interface_check(&cfg, &target);
        if !iface_ok {
            return Err(ToolError::validation(iface_detail).with_hint(
                "tia_online(action=download_check) lists the PG/PC interfaces and configured addresses",
            ));
        }
        // ADR-0023 amendment 2026-12-11: a CPU with user management asks for user credentials, possibly after TIA has
        // loaded the hardware; without interactive_password nobody can answer them, so the download would stop half
        // way. Refused before anything is loaded (also with a token issued by tia_server(issue_token)).
        if cfg.access_control_enabled() && !interactive_password {
            let (_, detail) = user_legitimation_check(&cfg, false).unwrap_or_default();
            let mut e = ToolError::new(
                ErrorCode::PasswordRequired,
                format!(
                    "{} has user management and access control: TIA Portal will ask for user credentials, and this \
                     call has no interactive_password: nothing was downloaded",
                    target.canonical()
                ),
            )
            .with_hint(credentials_hint(PASSWORD_REQUIRED));
            e.diagnostics = Some(Box::new(vec![Diagnostic {
                severity: Severity::Warning,
                path: None,
                line: None,
                code: Some("user_legitimation".into()),
                message: detail,
            }]));
            return Err(e);
        }
        let sw = rpc_call::<rpc::PlcCompile>(
            w,
            &CompileParams {
                path: ObjectPath::from_segments([plc.as_str()])
                    .map_err(|e| ToolError::validation(e.to_string()))?,
                dry_run: false,
                max_messages: None,
                severity: None,
            },
        )
        .await?;
        let hw = rpc_call::<rpc::HwCompile>(
            w,
            &CompileParams {
                path: cfg.device.clone(),
                dry_run: false,
                max_messages: None,
                severity: None,
            },
        )
        .await?;
        let mut diagnostics = compile_diagnostics(&sw);
        diagnostics.extend(compile_diagnostics(&hw));
        let compile = json!({
            "software": { "state": sw.state, "errors": sw.errors, "warnings": sw.warnings, "listing": sw.listing },
            "hardware": { "state": hw.state, "errors": hw.errors, "warnings": hw.warnings, "listing": hw.listing },
        });
        if sw.errors > 0 || hw.errors > 0 {
            let mut e = ToolError::new(
                ErrorCode::CompileFailed,
                format!(
                    "compile before the download reported {} software and {} hardware error(s): nothing was downloaded",
                    sw.errors, hw.errors
                ),
            )
            .with_hint("fix the errors (see diagnostics), then repeat download_check and download with a new token");
            e.diagnostics = Some(Box::new(diagnostics));
            return Err(e);
        }
        let r = rpc_call::<rpc::OnlineDownload>(
            w,
            &OnlineDownloadParams {
                plc: plc.clone(),
                target: target.clone(),
                hardware: true,
                software: true,
                stop_cpu,
                start_cpu: true,
                trust_certificate,
                interactive_password,
                dry_run: false,
            },
        )
        .await?;
        drop(work);
        // ADR-0023: a password question that stayed unanswered (no dialog, cancelled, timed out, ...).
        if let Some(q) = r.password.as_ref().filter(|q| q.error_code().is_some()) {
            let mut e = password_error(&target, q, None);
            let mut diags = vec![password_diagnostic(q)];
            diags.extend(download_diagnostics(&r));
            diags.truncate(MAX_DOWNLOAD_DIAGNOSTICS);
            e.diagnostics = Some(Box::new(diags));
            return Err(with_interruption(e, &r));
        }
        if let Some(why) = &r.refused {
            let lower = why.to_lowercase();
            let tls_unconfirmed = r
                .tls_verification
                .as_ref()
                .is_some_and(|t| !t.trusted && t.decision == TLS_CONFIRMATION_REQUIRED);
            let (code, hint) = if lower.contains("password") || lower.contains("protect") {
                (
                    ErrorCode::PasswordRequired,
                    "the target is protected: repeat download_check and download with interactive_password:true \
                     so a person at this PC types the password in the tia-mcp dialog (never the agent), or \
                     download from TIA Portal",
                )
            } else if tls_unconfirmed {
                (ErrorCode::ConfirmationRequired, TLS_CONFIRM_HINT)
            } else if lower.contains("stop") {
                (
                    ErrorCode::ConfirmationRequired,
                    "the download needs to stop the CPU: repeat download_check and download with stop_cpu:true and \
                     a new token if stopping this target is acceptable",
                )
            } else {
                (
                    ErrorCode::OpennessException,
                    "see the download decisions; nothing was downloaded",
                )
            };
            let mut e = ToolError::new(code, format!("download refused: {why}")).with_hint(hint);
            let mut diags = r
                .tls_verification
                .as_ref()
                .map(tls_diagnostics)
                .unwrap_or_default();
            diags.extend(download_diagnostics(&r));
            diags.truncate(MAX_DOWNLOAD_DIAGNOSTICS);
            e.diagnostics = Some(Box::new(diags));
            return Err(with_interruption(e, &r));
        }
        if !r.downloaded {
            let first = r
                .messages
                .iter()
                .find(|m| m.state == "error")
                .map(|m| m.message.clone())
                .unwrap_or_else(|| format!("state {}", r.state));
            let mut e = ToolError::new(
                ErrorCode::OpennessException,
                format!("download failed ({} error(s)): {first}", r.errors),
            )
            .with_hint("check the target (tia_online(action=download_check)) and the download messages (diagnostics)");
            e.diagnostics = Some(Box::new(download_diagnostics(&r)));
            return Err(with_interruption(e, &r));
        }
        let download_diags = download_diagnostics(&r);
        let mut data = json!({
            "plc": plc,
            "target": target,
            "downloaded": true,
            "compile": compile,
            "download": r,
        });
        let mut out = ToolOutput::new(Value::Null);
        if let Some(info) = created {
            data["working_copy"] = info;
        }
        out.data = data;
        // The download's own messages and decisions (password typed by a person, stop, overwrite ...) are
        // diagnostics on success too, like on failure: what TIA asked and how it was answered is visible
        // whatever PLCSIM / the target did afterwards (T4 password runs end both ways).
        diagnostics.extend(download_diags);
        diagnostics.truncate(MAX_DOWNLOAD_DIAGNOSTICS);
        out.diagnostics = diagnostics;
        Ok(out.hint("tia_online(action=compare) checks that offline and online are identical"))
    }

    /// `tia_plcsim` (worker methods `sim.*`).
    pub(crate) async fn plcsim(&self, w: &dyn WorkerConnection, a: PlcsimArgs) -> ToolResult {
        let v = match a {
            PlcsimArgs::Status {} => to_value(rpc_call::<rpc::SimStatus>(w, &EmptyParams {}).await?),
            PlcsimArgs::Start {
                instance,
                cpu_type,
                timeout_s,
                communication_interface,
                ip,
                subnet_mask,
                fresh,
                ..
            } => {
                check_instance(&instance)?;
                if (ip.is_some() || subnet_mask.is_some())
                    && communication_interface != Some(SimCommunicationInterface::Tcpip)
                {
                    return Err(ToolError::validation(
                        "ip and subnet_mask need communication_interface tcpip",
                    ));
                }
                if subnet_mask.is_some() && ip.is_none() {
                    return Err(ToolError::validation("subnet_mask needs ip"));
                }
                if let Some(t) = timeout_s
                    && !(10..=600).contains(&t)
                {
                    return Err(ToolError::validation("timeout_s must be 10..=600"));
                }
                let r = rpc_call::<rpc::SimStart>(
                    w,
                    &SimStartParams {
                        instance,
                        cpu_type,
                        timeout_s,
                        communication_interface,
                        ip,
                        subnet_mask,
                        fresh,
                        dry_run: false,
                    },
                )
                .await?;
                return Ok(ToolOutput::new(to_value(&r))
                    .hint("download to it with tia_online(action=download_check) then download"));
            }
            PlcsimArgs::Stop { instance, .. } => {
                check_instance(&instance)?;
                to_value(
                    rpc_call::<rpc::SimStop>(
                        w,
                        &SimStopParams {
                            instance,
                            dry_run: false,
                        },
                    )
                    .await?,
                )
            }
            PlcsimArgs::ReadTags { instance, names } => {
                check_instance(&instance)?;
                if names.is_empty() || names.len() > SIM_MAX_TAGS {
                    return Err(ToolError::validation(format!(
                        "names must list 1 to {SIM_MAX_TAGS} tags"
                    )));
                }
                to_value(rpc_call::<rpc::SimReadTags>(w, &SimReadTagsParams { instance, names }).await?)
            }
            PlcsimArgs::WriteTags { instance, values, .. } => {
                check_instance(&instance)?;
                if values.is_empty() || values.len() > SIM_MAX_TAGS {
                    return Err(ToolError::validation(format!(
                        "values must list 1 to {SIM_MAX_TAGS} tags"
                    )));
                }
                to_value(
                    rpc_call::<rpc::SimWriteTags>(
                        w,
                        &SimWriteTagsParams {
                            instance,
                            values,
                            dry_run: false,
                        },
                    )
                    .await?,
                )
            }
        };
        Ok(ToolOutput::new(v))
    }
}

/// At most this many download messages / decisions are copied into the diagnostics of a download.
const MAX_DOWNLOAD_DIAGNOSTICS: usize = 50;

/// Messages (error/warning/info) and decisions of a download (failed or done), as envelope diagnostics
/// (bounded), so the caller sees why without a second call.
pub(crate) fn download_diagnostics(r: &tia_protocol::OnlineDownloadResult) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = r
        .messages
        .iter()
        .map(|m| Diagnostic {
            severity: match m.state.as_str() {
                "error" => Severity::Error,
                "warning" => Severity::Warning,
                _ => Severity::Info,
            },
            path: None,
            line: None,
            code: Some("download_message".into()),
            message: m.message.clone(),
        })
        .collect();
    out.extend(r.decisions.iter().map(|d| Diagnostic {
        severity: if d.decision.starts_with("refused") {
            Severity::Warning
        } else {
            Severity::Info
        },
        path: None,
        line: None,
        code: Some(format!("download_decision:{}:{}", d.phase, d.kind)),
        message: match &d.message {
            Some(m) => format!("{} ({m})", d.decision),
            None => d.decision.clone(),
        },
    }));
    out.truncate(MAX_DOWNLOAD_DIAGNOSTICS);
    out
}

/// The certificate a target asked TIA to verify, as envelope diagnostics (the envelope error has no details).
pub(crate) fn tls_diagnostics(t: &TlsVerification) -> Vec<Diagnostic> {
    let severity = if t.trusted {
        Severity::Info
    } else {
        Severity::Warning
    };
    let mut out = vec![Diagnostic {
        severity,
        path: None,
        line: None,
        code: Some(format!("tls_verification:{}", t.decision)),
        message: format!(
            "TLS certificate verification{}: {}{}",
            t.plc_name
                .as_deref()
                .map(|p| format!(" of `{p}`"))
                .unwrap_or_default(),
            if t.trusted {
                "trusted"
            } else {
                "not trusted (needs trust_certificate:true)"
            },
            t.verification_info
                .as_deref()
                .map(|i| format!(" — {i}"))
                .unwrap_or_default()
        ),
    }];
    out.extend(t.certificates.iter().map(|c| {
        let field = |name: &str, v: &Option<String>| v.as_deref().map(|v| format!("{name}={v}"));
        let parts: Vec<String> = [
            field("subject", &c.subject),
            field("issuer", &c.issuer),
            field("thumbprint", &c.thumbprint),
            field("serial_number", &c.serial_number),
            field("not_before", &c.not_before),
            field("not_after", &c.not_after),
        ]
        .into_iter()
        .flatten()
        .collect();
        Diagnostic {
            severity,
            path: None,
            line: None,
            code: Some("tls_certificate".into()),
            message: if parts.is_empty() {
                "certificate without readable fields".to_owned()
            } else {
                parts.join("; ")
            },
        }
    }));
    out
}

/// Worker error of `online.compare` → tool error. A `CONFIRMATION_REQUIRED` with `details.tls_verification` (the
/// target asked to trust its TLS certificate and `trust_certificate` was false) gets the certificate as
/// diagnostics and the hint to repeat with `trust_certificate:true` and a new token.
pub(crate) fn compare_error(e: CallError) -> ToolError {
    if matches!(e.code, ErrorCode::PasswordRequired | ErrorCode::PasswordCancelled) {
        return password_call_error(e);
    }
    let tls = (e.code == ErrorCode::ConfirmationRequired)
        .then(|| {
            e.details
                .as_ref()
                .and_then(|d| d.get("tls_verification"))
                .and_then(|v| serde_json::from_value::<TlsVerification>(v.clone()).ok())
        })
        .flatten();
    let mut out = ToolError::from(e);
    if let Some(t) = tls {
        out.hint = Some(TLS_CONFIRM_HINT.to_owned());
        out.diagnostics = Some(Box::new(tls_diagnostics(&t)));
    }
    out
}

/// What a call chose besides the target (all part of the token binding except `stop_cpu`).
#[derive(Debug, Clone, Copy)]
struct DownloadChoices {
    stop_cpu: bool,
    trust_certificate: bool,
    interactive_password: bool,
}

/// Hint of an unanswered password question (ADR-0023).
fn password_hint(outcome: &str) -> &'static str {
    match outcome {
        PASSWORD_REQUIRED => {
            "TIA Portal asks for a PLC password. The agent never passes one: repeat the call with \
             interactive_password:true and a NEW token (download_check with interactive_password:true, or \
             tia_server(action=issue_token) with the same arguments plus interactive_password:true); the person at this \
             PC then types the password in the tia-mcp dialog. Or do it in TIA Portal."
        }
        PASSWORD_CANCELLED | PASSWORD_TIMED_OUT => {
            "the person did not enter the password in the tia-mcp dialog (cancelled, or no answer within 5 minutes): \
             ask the user, then repeat with a NEW token when someone at this PC can type it; or do it in TIA Portal"
        }
        PASSWORD_TOO_MANY => {
            "TIA Portal did not accept the password typed in the tia-mcp dialog (asked again 3 times): the user must \
             check the password, then repeat with a NEW token"
        }
        PASSWORD_NO_DESKTOP => {
            "the worker cannot show the tia-mcp password dialog (no interactive desktop, e.g. a service session): do \
             it in TIA Portal"
        }
        PASSWORD_REJECTED => {
            "the PLC did not accept the user credentials the person entered in the tia-mcp dialog (wrong user name or \
             password, or the user lacks the rights this operation needs, e.g. download): ask the user to check them \
             and the user's roles in the project's user management, then repeat with a NEW token"
        }
        _ => {
            "TIA Portal asks for a kind of legitimation tia-mcp does not answer (e.g. single sign-on only): do it in \
             TIA Portal"
        }
    }
}

/// Hint of an unanswered user-credentials question (PLC with user management, ADR-0023 amendment 2026-12-11).
fn credentials_hint(outcome: &str) -> &'static str {
    match outcome {
        PASSWORD_REQUIRED => {
            "the PLC has user management: TIA Portal asks for user credentials (user type, user name, password). The \
             agent never passes them: repeat the call with interactive_password:true and a NEW token; the person at \
             this PC then picks the user type and types user name and password in the tia-mcp dialog. Or do it in TIA \
             Portal."
        }
        PASSWORD_CANCELLED | PASSWORD_TIMED_OUT => {
            "the person did not enter the user credentials in the tia-mcp dialog (cancelled, or no answer within 5 \
             minutes): ask the user, then repeat with a NEW token when someone at this PC can enter them"
        }
        other => password_hint(other),
    }
}

/// Hint of a question by its kind (user credentials or password).
fn question_hint(q: &PasswordRequest) -> &'static str {
    if q.is_user_credentials() {
        credentials_hint(&q.outcome)
    } else {
        password_hint(&q.outcome)
    }
}

/// ADR-0023 amendment 2026-12-11: a download that stopped after TIA had started to load the CPU is never "nothing
/// was downloaded": the error says that the CPU may hold a partial load, what is known of it and the CPU state, and
/// the hint says to repeat the download. Adds the diagnostic `download_interrupted`.
fn interrupted_error(mut e: ToolError, i: &DownloadInterruption) -> ToolError {
    let part = |s: &str| match s {
        LOAD_LOADED => "loaded",
        LOAD_NOT_LOADED => "not loaded",
        LOAD_NOT_REQUESTED => "not requested",
        _ => "unknown (may be partly loaded)",
    };
    let summary = format!(
        "hardware: {}, software: {}, CPU: {}",
        part(&i.hardware),
        part(&i.software),
        i.cpu_state.as_deref().map_or_else(
            || "state unknown (check it in TIA Portal, Online & diagnostics)".to_owned(),
            |s| s.to_uppercase()
        )
    );
    let cause = e.message.replace(": nothing was downloaded", "");
    e.message = format!(
        "download INTERRUPTED after TIA Portal had started to load the CPU: the CPU may hold a PARTIAL load \
         ({summary}). Cause: {cause}"
    );
    let old = e
        .hint
        .take()
        .unwrap_or_default()
        .replace("; nothing was downloaded", "");
    e.hint = Some(format!(
        "do not use the CPU as it is: repeat the complete download (download_check, then download with a NEW token) \
         as soon as the cause is fixed; {old}"
    ));
    let mut diags = e.diagnostics.take().map(|d| *d).unwrap_or_default();
    diags.insert(
        0,
        Diagnostic {
            severity: Severity::Error,
            path: None,
            line: None,
            code: Some(format!("download_interrupted:{}", i.stage)),
            message: format!("{summary}; {}", i.reason),
        },
    );
    diags.truncate(MAX_DOWNLOAD_DIAGNOSTICS);
    e.diagnostics = Some(Box::new(diags));
    e
}

/// [`interrupted_error`] when the download result says it was interrupted, else the error unchanged.
fn with_interruption(e: ToolError, r: &OnlineDownloadResult) -> ToolError {
    match &r.interrupted {
        Some(i) => interrupted_error(e, i),
        None => e,
    }
}

/// `PASSWORD_REQUIRED` / `PASSWORD_CANCELLED` of an unanswered password question, with the question (kind,
/// outcome, dialogs shown; never a value) in the diagnostics.
pub(crate) fn password_error(
    target: &OnlineTarget,
    q: &PasswordRequest,
    message: Option<String>,
) -> ToolError {
    let code = q.error_code().unwrap_or(ErrorCode::PasswordRequired);
    let mut e = ToolError::new(
        code,
        message.unwrap_or_else(|| {
            if q.is_user_credentials() {
                format!(
                    "{} asks for user credentials (user management of the PLC) and they were not given or not \
                     accepted ({})",
                    target.canonical(),
                    q.outcome
                )
            } else {
                format!(
                    "{} asks for a password ({}) and none was entered ({})",
                    target.canonical(),
                    q.kind,
                    q.outcome
                )
            }
        }),
    )
    .with_hint(question_hint(q));
    e.diagnostics = Some(Box::new(vec![password_diagnostic(q)]));
    e
}

fn password_diagnostic(q: &PasswordRequest) -> Diagnostic {
    Diagnostic {
        severity: Severity::Warning,
        path: None,
        line: None,
        code: Some(format!("password:{}:{}", q.kind, q.outcome)),
        message: if q.is_user_credentials() {
            // Only the user TYPE (never a user name): what the PLC offered and what the person chose.
            format!(
                "user credentials question {} ({}): {}, {} dialog(s) shown; offered user types: {}; chosen: {}",
                q.kind,
                q.phase,
                q.outcome,
                q.prompts,
                if q.offered.is_empty() {
                    "?".to_owned()
                } else {
                    q.offered.join(", ")
                },
                q.user_type.as_deref().unwrap_or("none")
            )
        } else {
            format!(
                "password question {} ({}): {}, {} dialog(s) shown",
                q.kind, q.phase, q.outcome, q.prompts
            )
        },
    }
}

/// Worker error of a call that may answer a password question (`online.compare`, `hw.protect_plc_configuration`):
/// `PASSWORD_*` with `details.password` gets the server's hint and the question as a diagnostic.
pub(crate) fn password_call_error(e: CallError) -> ToolError {
    let q = matches!(e.code, ErrorCode::PasswordRequired | ErrorCode::PasswordCancelled)
        .then(|| {
            e.details
                .as_ref()
                .and_then(|d| d.get("password"))
                .and_then(|v| serde_json::from_value::<PasswordRequest>(v.clone()).ok())
        })
        .flatten();
    let mut out = ToolError::from(e);
    if let Some(q) = q {
        out.hint = Some(question_hint(&q).to_owned());
        out.diagnostics = Some(Box::new(vec![password_diagnostic(&q)]));
    }
    out
}

/// Detail of the `user_legitimation` check of `download_check` (ADR-0023 amendment 2026-12-11): `None` when the
/// CPU has no user management (no check), else `(ok, detail)`: without interactive_password the check fails (the
/// download would stop half way, after the hardware, with a partial load), with it it is informational.
fn user_legitimation_check(cfg: &OnlineConfigResult, interactive: bool) -> Option<(Option<bool>, String)> {
    if !cfg.access_control_enabled() {
        return None;
    }
    let ac = cfg.access_control.as_deref().unwrap_or("?");
    Some(if interactive {
        (
            None,
            format!(
                "the CPU has user management and access control (`{ac}`): when the CPU holds it, TIA Portal asks for \
                 user credentials (also in the middle of the download, after the hardware); the person at this PC \
                 picks the user type and types user name and password in the tia-mcp dialog (never the agent). \
                 Cancel or wrong credentials stop the download, possibly with a partial load"
            ),
        )
    } else {
        (
            Some(false),
            format!(
                "the CPU has user management and access control (`{ac}`): TIA Portal will ask for user credentials, \
                 possibly in the middle of the download (after the hardware), which would leave a PARTIAL load. Repeat \
                 download_check with interactive_password:true (new token) so the person at this PC can enter them in \
                 the tia-mcp dialog, or download from TIA Portal"
            ),
        )
    })
}

/// Detail of the informational `password` check of `download_check`.
fn password_detail(interactive: bool) -> &'static str {
    if interactive {
        "interactive_password:true: if TIA Portal asks for a PLC password, the person at this PC types it in the tia-mcp \
         dialog (5 minutes; never the agent); cancel = PASSWORD_CANCELLED"
    } else {
        "if TIA Portal asks for a PLC password the download fails with PASSWORD_REQUIRED; repeat download_check with \
         interactive_password:true (new token) so the person at this PC can type it in the tia-mcp dialog"
    }
}

/// Detail of the informational `tls_certificate` check of `download_check`.
fn tls_certificate_detail(target: &OnlineTarget, owned_plcsim: bool, trust: bool) -> String {
    match target {
        OnlineTarget::Plcsim { instance } if owned_plcsim => format!(
            "the certificate of PLCSIM instance `{instance}` (created by this server) is trusted automatically"
        ),
        _ if trust => "trust_certificate:true: a TLS certificate the target presents will be trusted (explicit \
             confirmation, bound to the token)"
            .to_owned(),
        _ => "the target may ask to confirm its TLS certificate: the download then fails with CONFIRMATION_REQUIRED \
             and the certificate details; to trust it, repeat download_check with trust_certificate:true (new token)"
            .to_owned(),
    }
}

/// Whether TIA offers the PG/PC interface the target needs (and, for a device, whether its IP is a
/// configured address of the CPU).
pub(crate) fn target_interface_check(cfg: &OnlineConfigResult, target: &OnlineTarget) -> (bool, String) {
    match target {
        OnlineTarget::Plcsim { .. } => match cfg.plcsim_interface(MODE_PN_IE) {
            Some(p) => (
                true,
                format!(
                    "PG/PC interface `{}` ({}) in mode {MODE_PN_IE}, target interfaces {:?}",
                    p.name, p.number, p.target_interfaces
                ),
            ),
            None => (
                false,
                format!(
                    "TIA offers no PG/PC interface containing `{PLCSIM_PC_INTERFACE}` in mode {MODE_PN_IE} for this PLC (is \
                     PLCSIM installed?); offered: {}",
                    offered(cfg)
                ),
            ),
        },
        OnlineTarget::Device { ip, pc_interface, .. } => {
            let has_iface = cfg
                .modes
                .iter()
                .any(|m| m.pc_interfaces.iter().any(|p| p.name == *pc_interface));
            let has_ip = cfg
                .nodes
                .iter()
                .any(|n| n.address.as_deref() == Some(ip.as_str()));
            match (has_iface, has_ip) {
                (true, true) => (
                    true,
                    format!("PG/PC interface `{pc_interface}`; {ip} is a configured address of the CPU"),
                ),
                (false, _) => (
                    false,
                    format!(
                        "TIA offers no PG/PC interface `{pc_interface}`; offered: {}",
                        offered(cfg)
                    ),
                ),
                (true, false) => (
                    false,
                    format!(
                        "{ip} is not a configured address of the CPU (configured: {:?})",
                        cfg.nodes
                            .iter()
                            .filter_map(|n| n.address.clone())
                            .collect::<Vec<_>>()
                    ),
                ),
            }
        }
    }
}

fn offered(cfg: &OnlineConfigResult) -> String {
    let v: Vec<String> = cfg
        .modes
        .iter()
        .flat_map(|m| {
            m.pc_interfaces
                .iter()
                .map(move |p| format!("{}: {}", m.name, p.name))
        })
        .collect();
    if v.is_empty() {
        "none".to_owned()
    } else {
        v.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings() {
        let a =
            json!({"action":"download","plc":"PLC_1","target":{"kind":"plcsim","instance":"s1"},"token":"x"});
        assert_eq!(
            token_binding("tia_online", "download", &a),
            ("tia_online.download".into(), "PLC_1@plcsim:s1".into(), true)
        );
        let b = json!({"action":"start","instance":"s1"});
        assert_eq!(
            token_binding("tia_plcsim", "start", &b),
            ("tia_plcsim.start".into(), "s1".into(), false)
        );
        // fresh is part of the binding: a token for a plain start does not cover a fresh one (and vice versa)
        let f = json!({"action":"start","instance":"s1","fresh":true});
        assert_eq!(
            token_binding("tia_plcsim", "start", &f),
            ("tia_plcsim.start".into(), "s1#fresh".into(), false)
        );
        let nf = json!({"action":"start","instance":"s1","fresh":false});
        assert_eq!(token_binding("tia_plcsim", "start", &nf).1, "s1");
        let c = json!({"action":"compare","plc":"PLC_1","target":{"kind":"device","ip":"1.2.3.4","pn_name":"p","pc_interface":"n"}});
        assert_eq!(
            token_binding("tia_online", "compare", &c).1,
            "PLC_1@device:1.2.3.4/p@n"
        );
        // trust_certificate is part of the binding (compare and download), false = absent
        let mut ct = c.clone();
        ct["trust_certificate"] = json!(true);
        assert_eq!(
            token_binding("tia_online", "compare", &ct).1,
            "PLC_1@device:1.2.3.4/p@n#trust_certificate"
        );
        ct["trust_certificate"] = json!(false);
        assert_eq!(
            token_binding("tia_online", "compare", &ct).1,
            "PLC_1@device:1.2.3.4/p@n"
        );
        let mut at = a.clone();
        at["trust_certificate"] = json!(true);
        assert_ne!(
            token_binding("tia_online", "download", &at),
            token_binding("tia_online", "download", &a)
        );
        // ADR-0023: interactive_password is part of the binding too (false = absent), with or without trust.
        let mut ap = a.clone();
        ap["interactive_password"] = json!(true);
        assert_eq!(
            token_binding("tia_online", "download", &ap).1,
            "PLC_1@plcsim:s1#interactive_password"
        );
        at["interactive_password"] = json!(true);
        assert_eq!(
            token_binding("tia_online", "download", &at).1,
            "PLC_1@plcsim:s1#trust_certificate#interactive_password"
        );
        ap["interactive_password"] = json!(false);
        assert_eq!(token_binding("tia_online", "download", &ap).1, "PLC_1@plcsim:s1");
        let mut cp = c.clone();
        cp["interactive_password"] = json!(true);
        assert_ne!(
            token_binding("tia_online", "compare", &cp),
            token_binding("tia_online", "compare", &c)
        );
        // hw.protect_plc_configuration: path and scope.
        let pr =
            json!({"action":"protect_plc_configuration","path":"Devices/P/P","interactive_password":true});
        assert_eq!(
            token_binding("tia_hw", "protect_plc_configuration", &pr),
            (
                "tia_hw.protect_plc_configuration".into(),
                "Devices/P/P#confidential".into(),
                true
            )
        );
        let mut all = pr.clone();
        all["scope"] = json!("all");
        assert_eq!(
            token_binding("tia_hw", "protect_plc_configuration", &all).1,
            "Devices/P/P#all"
        );
    }

    #[test]
    fn password_errors_and_hints() {
        let sim = OnlineTarget::Plcsim { instance: "s".into() };
        let q = |outcome: &str| PasswordRequest::new("PlcMasterSecretPassword", "pre", outcome, 1);
        let e = password_error(&sim, &q(PASSWORD_REQUIRED), None);
        assert_eq!(e.code, ErrorCode::PasswordRequired);
        let hint = e.hint.as_deref().unwrap();
        assert!(
            hint.contains("interactive_password:true") && hint.contains("NEW token"),
            "{hint}"
        );
        assert!(hint.contains("never passes"), "{hint}");
        let d = e.diagnostics.unwrap();
        assert_eq!(
            d[0].code.as_deref(),
            Some("password:PlcMasterSecretPassword:required")
        );
        for o in [PASSWORD_CANCELLED, PASSWORD_TIMED_OUT] {
            let e = password_error(&sim, &q(o), None);
            assert_eq!(e.code, ErrorCode::PasswordCancelled, "{o}");
        }
        assert_eq!(
            password_error(&sim, &q(PASSWORD_NO_DESKTOP), None).code,
            ErrorCode::PasswordRequired
        );
        // Worker errors with details.password get the server's hint (compare, protect).
        let mut ce = CallError::new(ErrorCode::PasswordCancelled, "cancelled");
        ce.details = Some(json!({"password": q(PASSWORD_CANCELLED)}));
        let t = compare_error(ce);
        assert_eq!(t.code, ErrorCode::PasswordCancelled);
        assert!(t.hint.unwrap().contains("did not enter"));
        assert!(password_detail(false).contains("PASSWORD_REQUIRED"));
        assert!(password_detail(true).contains("tia-mcp dialog"));
    }

    /// ADR-0023 amendment 2026-12-11: user credentials (PLC with user management), partial downloads, download_check.
    #[test]
    fn user_credentials_partial_download_and_check() {
        let sim = OnlineTarget::Plcsim { instance: "s".into() };
        let mut q = PasswordRequest::new(
            tia_protocol::KIND_ONLINE_AUTHENTICATION,
            "legitimation",
            PASSWORD_REQUIRED,
            0,
        );
        q.offered = vec!["project_user".into(), "anonymous_user".into()];
        let e = password_error(&sim, &q, None);
        assert_eq!(e.code, ErrorCode::PasswordRequired);
        assert!(e.message.contains("user credentials"), "{}", e.message);
        let hint = e.hint.as_deref().unwrap();
        assert!(hint.contains("user name") && hint.contains("NEW token"), "{hint}");
        let d = e.diagnostics.as_ref().unwrap();
        assert!(
            d[0].message.contains("project_user, anonymous_user"),
            "{}",
            d[0].message
        );
        q.outcome = PASSWORD_REJECTED.into();
        q.user_type = Some("project_user".into());
        let e = password_error(&sim, &q, None);
        assert!(e.hint.as_deref().unwrap().contains("rights"));
        assert!(e.diagnostics.unwrap()[0].message.contains("chosen: project_user"));

        // A partial download is never "nothing was downloaded".
        let i = DownloadInterruption {
            stage: tia_protocol::INTERRUPTED_LEGITIMATION.into(),
            hardware: tia_protocol::LOAD_UNKNOWN.into(),
            software: tia_protocol::LOAD_UNKNOWN.into(),
            cpu_state: Some("stop".into()),
            reason: "asked during the transfer".into(),
        };
        let base = ToolError::new(
            ErrorCode::OpennessException,
            "download refused: x: nothing was downloaded",
        )
        .with_hint("see the download decisions; nothing was downloaded");
        let e = interrupted_error(base, &i);
        assert!(e.message.starts_with("download INTERRUPTED"), "{}", e.message);
        assert!(
            e.message.contains("PARTIAL") && e.message.contains("CPU: STOP"),
            "{}",
            e.message
        );
        assert!(!e.message.contains("nothing was downloaded"), "{}", e.message);
        let hint = e.hint.unwrap();
        assert!(
            hint.contains("repeat the complete download") && !hint.contains("nothing was downloaded"),
            "{hint}"
        );
        let d = e.diagnostics.unwrap();
        assert_eq!(d[0].severity, Severity::Error);
        assert_eq!(
            d[0].code.as_deref(),
            Some("download_interrupted:legitimation_during_transfer")
        );
        let no_state = DownloadInterruption { cpu_state: None, ..i };
        assert!(
            interrupted_error(ToolError::new(ErrorCode::OpennessException, "x"), &no_state)
                .message
                .contains("state unknown")
        );

        // download_check: no user management -> no check; with it: fails without interactive_password.
        let mut cfg: OnlineConfigResult = serde_json::from_value(json!({
            "plc": "PLC_1", "device": "Devices/D", "cpu": "Devices/D/CPU", "nodes": [], "modes": []
        }))
        .unwrap();
        assert!(user_legitimation_check(&cfg, false).is_none());
        cfg.access_control = Some("disabled".into());
        assert!(user_legitimation_check(&cfg, false).is_none());
        cfg.access_control = Some("enabled_with_access_control".into());
        let (ok, detail) = user_legitimation_check(&cfg, false).unwrap();
        assert_eq!(ok, Some(false));
        assert!(
            detail.contains("PARTIAL") && detail.contains("interactive_password:true"),
            "{detail}"
        );
        let (ok, detail) = user_legitimation_check(&cfg, true).unwrap();
        assert_eq!(ok, None);
        assert!(detail.contains("tia-mcp dialog"), "{detail}");
    }

    #[test]
    fn tls_confirmation_error_and_details() {
        let details = json!({"tls_verification": {
            "trusted": false, "decision": "confirmation_required", "plc_name": "PLC_1",
            "verification_info": "The device is not trusted.",
            "certificates": [{"subject": "CN=PLC_1", "issuer": "CN=CA", "thumbprint": "AB12",
                              "not_before": "2026-01-01T00:00:00Z", "not_after": "2036-01-01T00:00:00Z"}]}});
        let mut e = CallError::new(
            ErrorCode::ConfirmationRequired,
            "the target asks to trust its certificate",
        );
        e.details = Some(details);
        let t = compare_error(e);
        assert_eq!(t.code, ErrorCode::ConfirmationRequired);
        assert!(t.hint.as_deref().unwrap().contains("trust_certificate:true"));
        assert!(t.hint.as_deref().unwrap().contains("NEW token"));
        let d = t.diagnostics.unwrap();
        assert!(d[0].message.contains("not trusted"), "{d:?}");
        assert!(d[1].message.contains("thumbprint=AB12") && d[1].message.contains("subject=CN=PLC_1"));
        // Other errors pass unchanged.
        let other = compare_error(CallError::new(ErrorCode::OpennessException, "x"));
        assert_eq!(other.code, ErrorCode::OpennessException);
        assert!(other.diagnostics.is_none());
        // download_check detail
        let sim = OnlineTarget::Plcsim { instance: "s".into() };
        assert!(tls_certificate_detail(&sim, true, false).contains("automatically"));
        assert!(tls_certificate_detail(&sim, false, false).contains("CONFIRMATION_REQUIRED"));
        assert!(tls_certificate_detail(&sim, false, true).contains("will be trusted"));
    }

    #[test]
    fn gate_order_mode_then_allowlist() {
        let sim = OnlineTarget::Plcsim {
            instance: "s1".into(),
        };
        let empty = OnlineAllowlist::empty();
        let listed = OnlineAllowlist::empty().with_specs(&["plcsim:s1"]).unwrap();
        for m in [Mode::Readonly, Mode::Edit] {
            for a in [&empty, &listed] {
                let d = online_gate(m, a, &sim).unwrap_err();
                assert_eq!(d.code, ErrorCode::PermissionMode);
                assert!(d.hint.contains("config set mode online") && d.hint.contains("no restart needed"));
            }
        }
        let d = online_gate(Mode::Online, &empty, &sim).unwrap_err();
        assert_eq!(d.code, ErrorCode::PermissionMode);
        assert!(d.hint.contains("allowlist"));
        assert!(online_gate(Mode::Online, &listed, &sim).is_ok());
    }

    #[test]
    fn instance_names() {
        assert!(check_instance("tia-mcp-sim").is_ok());
        assert!(check_instance("a.b_c-1").is_ok());
        for bad in ["", "a b", "a/b", "ä", &"x".repeat(65)] {
            assert!(check_instance(bad).is_err(), "{bad:?}");
        }
    }
}
