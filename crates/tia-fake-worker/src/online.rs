//! M5 online methods of the fake (`docs/worker-protocol.md` §6.3): connection configuration, compare,
//! download and an in-memory PLCSIM Advanced runtime.
//!
//! The fake simulates no logic: a download copies the PLC's tag tables into the instance (inputs,
//! outputs and memory start at 0 / false), `sim.write_tags` stores values, `sim.read_tags` returns them.
//! Compare is `identical` when the project hash at the last download equals the current one. Device
//! targets are never reachable (the fake has no network). Fault flags: `--plcsim-license-dialog`
//! (`sim.start` fails like a real PLCSIM Advanced without a license), `--plc-protected` (the access level asks
//! for a password: download `ModuleWriteAccessPassword`, compare `OnlineReadAccessPassword`), `--password-dialog`
//! (what the simulated person does with the tia-mcp password dialog, ADR-0023; a CPU protected through
//! `hw.protect_plc_configuration` asks `PlcMasterSecretPassword` at every download), `--plc-umac` (the CPU has user
//! management and access control, ADR-0023 amendment 2026-12-11: going online asks user credentials
//! `OnlineAuthenticationConfiguration` offering `project_user` and `anonymous_user`; a download loads the hardware,
//! then asks them while loading the software, so an unanswered question leaves a PARTIAL load, CPU in STOP).

use std::collections::BTreeMap;

use serde_json::{Value, json};
use tia_protocol::{
    CompareElement, DownloadDecision, DownloadInterruption, DownloadMessage, ErrorCode,
    INTERRUPTED_LEGITIMATION, KIND_ONLINE_AUTHENTICATION, LOAD_UNKNOWN, MODE_PN_IE, ObjectPath,
    OnlineCompareResult, OnlineConfigResult, OnlineCpuNode, OnlineDownloadParams, OnlineDownloadResult,
    OnlineMode, OnlinePcInterface, OnlineTarget, PASSWORD_CANCELLED, PASSWORD_ENTERED, PASSWORD_MAX_PROMPTS,
    PASSWORD_NO_DESKTOP, PASSWORD_REJECTED, PASSWORD_REQUIRED, PASSWORD_TIMED_OUT, PASSWORD_TOO_MANY,
    PasswordRequest, SimCommunicationInterface, SimInstanceInfo, SimReadTagsResult, SimStartParams,
    SimStartResult, SimStatusResult, SimTagValue, SimWriteTagsParams, SimWriteTagsResult,
    TLS_CONFIRMATION_REQUIRED, TLS_TRUSTED_ON_CONFIRMATION, TLS_TRUSTED_OWNED_PLCSIM, TlsCertificateInfo,
    TlsVerification, USER_TYPE_ANONYMOUS, USER_TYPE_PROJECT,
};

use crate::error::{FakeError, FakeResult};
use crate::model::{FakeProject, path_of};

/// Fake PG/PC interface of a real NIC (device targets; never reachable).
pub const FAKE_NIC: &str = "Fake Ethernet Adapter";
/// Title of the license dialog the real PLCSIM Advanced shows without a license (verified 2026-12-08).
pub const LICENSE_DIALOG_TITLE: &str = "Automation License Management - PLCSIM Advanced";

/// One simulated PLCSIM Advanced instance.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeSim {
    pub id: i32,
    pub cpu_type: String,
    /// `off`, `stop`, `run`.
    pub state: String,
    /// `(plc, project hash)` of the last download.
    pub downloaded: Option<(String, String)>,
    /// Tag name → (primitive type, value).
    pub tags: BTreeMap<String, (String, Value)>,
    /// `softbus` or `tcpip` (from the network mode at registration).
    pub interface: String,
    /// `tcpip`: the address set by `sim.start ip`.
    pub ip: Option<String>,
    /// Registered by this worker (`sim.start`); a foreign instance (`--plcsim-foreign`) is never stopped and its TLS
    /// certificate is not trusted automatically.
    pub owned: bool,
}

/// The fake PLCSIM runtime (instances by name, all registered by this worker).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FakeSimRuntime {
    pub instances: BTreeMap<String, FakeSim>,
    next_id: i32,
    /// Global network mode: `None` = `softbus` (the PLCSIM Advanced default).
    pub network_mode: Option<String>,
    /// The mode to restore after a switch by `sim.start communication_interface`.
    pub mode_to_restore: Option<String>,
    /// Per-name storage that survives unregistration, like the real PLCSIM Advanced storage folder
    /// (`...\Simulation\Runtime\Persistence\<name>`, verified 2026-12-08): a new registration under the same name
    /// powers on with the earlier program (in RUN if it ran) unless `sim.start fresh` cleans it.
    pub storage: BTreeMap<String, FakeStorage>,
}

/// What a stopped instance leaves in its storage folder.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeStorage {
    pub downloaded: Option<(String, String)>,
    pub tags: BTreeMap<String, (String, Value)>,
    pub running: bool,
}

fn primitive_of(datatype: &str) -> Option<&'static str> {
    Some(match datatype.to_ascii_lowercase().as_str() {
        "bool" => "bool",
        "byte" | "usint" => "uint8",
        "sint" => "int8",
        "word" | "uint" => "uint16",
        "int" => "int16",
        "dword" | "udint" => "uint32",
        "dint" => "int32",
        "lword" | "ulint" => "uint64",
        "lint" => "int64",
        "real" => "float",
        "lreal" => "double",
        _ => return None,
    })
}

fn zero(primitive: &str) -> Value {
    match primitive {
        "bool" => json!(false),
        "float" | "double" => json!(0.0),
        _ => json!(0),
    }
}

/// `value` converted to `primitive`, or `VALIDATION_FAILED`.
fn convert(name: &str, primitive: &str, value: &Value) -> FakeResult<Value> {
    let bad = || {
        FakeError::new(
            ErrorCode::ValidationFailed,
            format!("value {value} does not fit tag `{name}` of type {primitive}"),
        )
    };
    let int_range = |lo: i128, hi: i128| -> FakeResult<Value> {
        let v = value
            .as_i64()
            .map(i128::from)
            .or_else(|| value.as_u64().map(i128::from))
            .ok_or_else(bad)?;
        if (lo..=hi).contains(&v) {
            Ok(value.clone())
        } else {
            Err(bad())
        }
    };
    match primitive {
        "bool" => value.as_bool().map(Value::Bool).ok_or_else(bad),
        "int8" => int_range(i128::from(i8::MIN), i128::from(i8::MAX)),
        "uint8" => int_range(0, i128::from(u8::MAX)),
        "int16" => int_range(i128::from(i16::MIN), i128::from(i16::MAX)),
        "uint16" => int_range(0, i128::from(u16::MAX)),
        "int32" => int_range(i128::from(i32::MIN), i128::from(i32::MAX)),
        "uint32" => int_range(0, i128::from(u32::MAX)),
        "int64" => int_range(i128::from(i64::MIN), i128::from(i64::MAX)),
        "uint64" => int_range(0, i128::from(u64::MAX)),
        "float" | "double" => value.as_f64().map(|f| json!(f)).ok_or_else(bad),
        _ => Err(bad()),
    }
}

impl FakeSimRuntime {
    fn info(name: &str, s: &FakeSim) -> SimInstanceInfo {
        SimInstanceInfo {
            name: name.to_owned(),
            id: s.id,
            cpu_type: Some(s.cpu_type.clone()),
            operating_state: Some(s.state.clone()),
            communication_interface: Some(s.interface.clone()),
            ip: if let Some(ip) = &s.ip {
                vec![ip.clone()]
            } else if s.downloaded.is_some() {
                vec!["192.168.0.1".into()]
            } else {
                Vec::new()
            },
            owned: s.owned,
        }
    }

    pub fn status(&self) -> SimStatusResult {
        SimStatusResult {
            available: true,
            reason: None,
            api_version: Some("8.0".into()),
            network_mode: Some(self.mode().to_owned()),
            network_mode_to_restore: self.mode_to_restore.clone(),
            instances: self.instances.iter().map(|(n, s)| Self::info(n, s)).collect(),
        }
    }

    /// The global network mode (`softbus`, `tcpip_single_adapter`, ...).
    pub fn mode(&self) -> &str {
        self.network_mode.as_deref().unwrap_or("softbus")
    }

    /// Same rules as the real helper: a mode that does not fit the requested interface is switched only while no
    /// instance runs, and the original mode is remembered for [`Self::restore_mode`].
    fn ensure_mode(&mut self, wanted: SimCommunicationInterface) -> FakeResult<()> {
        let tcpip = wanted == SimCommunicationInterface::Tcpip;
        let current = self.mode().to_owned();
        if current.starts_with("tcpip") == tcpip {
            return Ok(());
        }
        if self.instances.values().any(|s| s.state != "off") {
            return Err(FakeError::new(
                ErrorCode::ValidationFailed,
                format!(
                    "the PLCSIM Advanced network mode is {current} and cannot change while an instance runs"
                ),
            )
            .with_hint(
                "stop the running PLCSIM Advanced instances first, or start without communication_interface",
            ));
        }
        if self.mode_to_restore.is_none() {
            self.mode_to_restore = Some(current);
        }
        self.network_mode = Some(if tcpip { "tcpip_single_adapter" } else { "softbus" }.into());
        Ok(())
    }

    /// After the last instance is gone: the original network mode again.
    pub fn restore_mode(&mut self) {
        if let Some(m) = self.mode_to_restore.take() {
            self.network_mode = Some(m);
        }
    }

    pub fn start(&mut self, p: &SimStartParams, license_dialog: bool) -> FakeResult<SimStartResult> {
        if (p.ip.is_some() || p.subnet_mask.is_some())
            && p.communication_interface != Some(SimCommunicationInterface::Tcpip)
        {
            return Err(FakeError::new(
                ErrorCode::ValidationFailed,
                "`ip` and `subnet_mask` need communication_interface `tcpip`",
            ));
        }
        if let Some(s) = self.instances.get_mut(&p.instance) {
            if p.fresh {
                return Err(FakeError::new(
                    ErrorCode::ValidationFailed,
                    format!(
                        "fresh needs an instance that this call registers; PLCSIM instance `{}` is already registered \
                         and its memory is never erased",
                        p.instance
                    ),
                )
                .with_hint("stop it first (tia_plcsim action=stop), then start it with fresh:true")
                .with_details(json!({ "instance": p.instance })));
            }
            if let Some(ci) = p.communication_interface {
                let want = if ci == SimCommunicationInterface::Tcpip {
                    "tcpip"
                } else {
                    "softbus"
                };
                if s.interface != want {
                    return Err(FakeError::new(
                        ErrorCode::ValidationFailed,
                        format!(
                            "PLCSIM instance `{}` already exists with communication interface {}",
                            p.instance, s.interface
                        ),
                    ));
                }
            }
            let changed = s.state == "off" || p.ip.is_some();
            if !p.dry_run {
                if s.state == "off" {
                    s.state = "stop".into();
                }
                if p.ip.is_some() {
                    s.ip = p.ip.clone();
                }
            }
            return Ok(SimStartResult {
                changed,
                created: false,
                fresh_storage: false,
                instance: Self::info(&p.instance, s),
            });
        }
        if license_dialog && !p.dry_run {
            return Err(FakeError::new(
                ErrorCode::TiaDialogBlocked,
                format!(
                    "PLCSIM Advanced instance `{}` did not power on: the dialog \"{LICENSE_DIALOG_TITLE}\" is open \
                     (no license found; simulated by --plcsim-license-dialog)",
                    p.instance
                ),
            )
            .with_hint(
                "a human must activate a PLCSIM Advanced license (the trial in that dialog or a floating license \
                 via the Automation License Manager); the instance was unregistered again",
            )
            .with_details(json!({ "dialog_title": LICENSE_DIALOG_TITLE, "instance": p.instance })));
        }
        if let Some(ci) = p.communication_interface
            && !p.dry_run
        {
            self.ensure_mode(ci)?;
        }
        let tcpip = match p.communication_interface {
            Some(ci) => ci == SimCommunicationInterface::Tcpip,
            None => self.mode().starts_with("tcpip"),
        };
        // The storage of an earlier registration under this name, unless `fresh` cleans it.
        let stored = if p.fresh {
            None
        } else {
            self.storage.get(&p.instance).cloned()
        };
        let sim = FakeSim {
            id: self.next_id,
            cpu_type: p.cpu_type.clone().unwrap_or_else(|| "CPU1500_Unspecified".into()),
            state: if stored.as_ref().is_some_and(|s| s.running) {
                "run"
            } else {
                "stop"
            }
            .into(),
            downloaded: stored.as_ref().and_then(|s| s.downloaded.clone()),
            tags: stored.map(|s| s.tags).unwrap_or_default(),
            interface: if tcpip { "tcpip" } else { "softbus" }.into(),
            ip: p.ip.clone(),
            owned: true,
        };
        let instance = Self::info(&p.instance, &sim);
        if !p.dry_run {
            if p.fresh {
                self.storage.remove(&p.instance);
            }
            self.next_id += 1;
            self.instances.insert(p.instance.clone(), sim);
        }
        Ok(SimStartResult {
            changed: true,
            created: true,
            fresh_storage: p.fresh,
            instance,
        })
    }

    /// `--plcsim-foreign=<name>`: a running Softbus instance registered by someone else (not owned): it is never
    /// stopped, and a compare / download to it asks to confirm its TLS certificate.
    pub fn add_foreign(&mut self, name: &str) {
        let sim = FakeSim {
            id: self.next_id,
            cpu_type: "CPU1500_Unspecified".into(),
            state: "stop".into(),
            downloaded: None,
            tags: BTreeMap::new(),
            interface: "softbus".into(),
            ip: None,
            owned: false,
        };
        self.next_id += 1;
        self.instances.insert(name.to_owned(), sim);
    }

    pub fn stop(&mut self, instance: &str, dry_run: bool) -> FakeResult<bool> {
        if !self.instances.get(instance).is_some_and(|s| s.owned) {
            return Err(FakeError::new(
                ErrorCode::ValidationFailed,
                format!("PLCSIM instance `{instance}` was not started by this worker: it is never stopped"),
            ));
        }
        if !dry_run {
            if let Some(s) = self.instances.remove(instance) {
                self.storage.insert(
                    instance.to_owned(),
                    FakeStorage {
                        running: s.state == "run",
                        downloaded: s.downloaded,
                        tags: s.tags,
                    },
                );
            }
            if self.instances.is_empty() {
                self.restore_mode();
            }
        }
        Ok(true)
    }

    fn running(&mut self, instance: &str) -> FakeResult<&mut FakeSim> {
        match self.instances.get_mut(instance) {
            None => Err(FakeError::new(
                ErrorCode::NotFound,
                format!("no PLCSIM instance `{instance}`"),
            )),
            Some(s) if s.state == "off" => Err(FakeError::new(
                ErrorCode::ValidationFailed,
                format!("PLCSIM instance `{instance}` is powered off"),
            )),
            Some(s) => Ok(s),
        }
    }

    pub fn read(&mut self, instance: &str, names: &[String]) -> FakeResult<SimReadTagsResult> {
        let s = self.running(instance)?;
        let values = names
            .iter()
            .map(|n| {
                s.tags
                    .get(n)
                    .map(|(t, v)| SimTagValue {
                        name: n.clone(),
                        data_type: t.clone(),
                        value: v.clone(),
                    })
                    .ok_or_else(|| {
                        FakeError::new(ErrorCode::NotFound, format!("no tag `{n}` in `{instance}`"))
                    })
            })
            .collect::<FakeResult<Vec<_>>>()?;
        Ok(SimReadTagsResult { values })
    }

    pub fn write(&mut self, p: &SimWriteTagsParams) -> FakeResult<SimWriteTagsResult> {
        let s = self.running(&p.instance)?;
        let mut written = Vec::new();
        for w in &p.values {
            let (t, _) = s
                .tags
                .get(&w.name)
                .ok_or_else(|| FakeError::new(ErrorCode::NotFound, format!("no tag `{}`", w.name)))?;
            let v = convert(&w.name, t, &w.value)?;
            written.push(SimTagValue {
                name: w.name.clone(),
                data_type: t.clone(),
                value: v,
            });
        }
        if !p.dry_run {
            for w in &written {
                if let Some(e) = s.tags.get_mut(&w.name) {
                    e.1 = w.value.clone();
                }
            }
        }
        Ok(SimWriteTagsResult {
            changed: !written.is_empty(),
            written,
        })
    }
}

/// `online.configuration` from the fake model.
pub fn configuration(m: &FakeProject, plc: &str) -> FakeResult<OnlineConfigResult> {
    let p = m
        .plcs
        .iter()
        .find(|p| p.name == plc)
        .ok_or_else(|| FakeError::new(ErrorCode::NotFound, format!("no PLC software `{plc}`")))?;
    let device = p.container[0].clone();
    let mut cpu_segments = vec![tia_protocol::path::ROOT_DEVICES.to_owned()];
    cpu_segments.extend(p.container.iter().cloned());
    let cpu = ObjectPath::from_segments(cpu_segments)
        .map_err(|e| FakeError::new(ErrorCode::Internal, e.to_string()))?;
    let nodes = m
        .device_nodes(&device)
        .into_iter()
        .map(|(interface, address, pn_device_name)| OnlineCpuNode {
            interface,
            address,
            pn_device_name,
        })
        .collect();
    let type_identifier = m
        .devices
        .iter()
        .find(|d| d.name == device)
        .and_then(|d| d.type_identifier.clone());
    Ok(OnlineConfigResult {
        plc: plc.to_owned(),
        device: path_of(&[tia_protocol::path::ROOT_DEVICES, &device]),
        cpu,
        type_identifier,
        nodes,
        modes: vec![OnlineMode {
            name: MODE_PN_IE.into(),
            pc_interfaces: vec![
                OnlinePcInterface {
                    name: "Siemens PLCSIM Virtual Ethernet Adapter".into(),
                    number: 1,
                    target_interfaces: vec!["1 X1".into()],
                },
                OnlinePcInterface {
                    name: FAKE_NIC.into(),
                    number: 1,
                    target_interfaces: vec!["1 X1".into()],
                },
            ],
        }],
        online_state: Some("offline".into()),
        simulation_support: Some(false),
        access_control: Some(tia_protocol::ACCESS_CONTROL_DISABLED.into()),
    })
}

/// The TLS certificate question a target asks when TIA connects (`TlsVerificationConfiguration` of
/// `ConnectionConfiguration.OnlineLegitimation`), answered like the real worker: `Trusted` for a PLCSIM instance
/// this worker owns, `Trusted` on `trust_certificate`, otherwise left untrusted (`confirmation_required`). The
/// fake asks it for every device target and every reachable PLCSIM instance.
pub fn tls_question(target: &OnlineTarget, owned_plcsim: bool, trust: bool) -> TlsVerification {
    let who = match target {
        OnlineTarget::Plcsim { instance } => instance.clone(),
        OnlineTarget::Device { pn_name, .. } => pn_name.clone(),
    };
    let (trusted, decision) = if owned_plcsim && matches!(target, OnlineTarget::Plcsim { .. }) {
        (true, TLS_TRUSTED_OWNED_PLCSIM)
    } else if trust {
        (true, TLS_TRUSTED_ON_CONFIRMATION)
    } else {
        (false, TLS_CONFIRMATION_REQUIRED)
    };
    TlsVerification {
        trusted,
        decision: decision.into(),
        plc_name: Some(who.clone()),
        verification_info: Some("The device is not trusted. Please check the certificate. (FAKE)".into()),
        certificates: vec![TlsCertificateInfo {
            subject: Some(format!("CN={who}")),
            issuer: Some("CN=FAKE device CA".into()),
            thumbprint: Some("FA4E0000000000000000000000000000000000FA".into()),
            serial_number: Some("01".into()),
            not_before: Some("2026-01-01T00:00:00Z".into()),
            not_after: Some("2036-01-01T00:00:00Z".into()),
        }],
    }
}

/// The legitimation decision the worker records for a TLS question.
fn tls_decision(t: &TlsVerification) -> DownloadDecision {
    DownloadDecision {
        phase: "legitimation".into(),
        kind: "TlsVerificationConfiguration".into(),
        message: t.verification_info.clone(),
        decision: match t.decision.as_str() {
            TLS_TRUSTED_OWNED_PLCSIM => {
                "Trusted: certificate of a PLCSIM Advanced instance created by this worker".into()
            }
            TLS_TRUSTED_ON_CONFIRMATION => "Trusted on explicit confirmation (trust_certificate:true)".into(),
            _ => "refused: the certificate needs an explicit confirmation (trust_certificate:true)".into(),
        },
    }
}

/// `CONFIRMATION_REQUIRED` of a compare whose target certificate was not confirmed (details.tls_verification).
fn tls_refusal(target: &OnlineTarget, t: &TlsVerification) -> FakeError {
    FakeError::new(
        ErrorCode::ConfirmationRequired,
        format!(
            "{} asks to trust its TLS certificate; it was not confirmed (trust_certificate is false)",
            target.canonical()
        ),
    )
    .with_hint("repeat with trust_certificate:true if this certificate is trusted")
    .with_details(json!({ "tls_verification": t }))
}

// ---------------------------------------------------------------------------------------------
// Passwords typed by a person (ADR-0023), simulated

/// What the simulated person does with the tia-mcp password dialog (fake only: `--password-dialog`; the real
/// worker has no such switch, T4 drives its real dialog through UI Automation). One answer per dialog, the
/// last one repeats; none given = `cancel`.
#[derive(Debug, Clone, Default)]
pub struct FakePerson {
    answers: Vec<String>,
    next: usize,
}

/// Answers `--password-dialog` accepts: `enter` (the right password; user credentials: a project user with the right
/// name and password), `wrong` (typed, TIA asks again; user credentials: not accepted), `cancel`, `timeout`,
/// `no_desktop`, `anonymous` (user credentials: the person picks the anonymous user; the fake PLC gives it no rights).
pub const PERSON_ANSWERS: &[&str] = &["enter", "wrong", "cancel", "timeout", "no_desktop", "anonymous"];

/// User types the fake PLC with user management offers (`--plc-umac`).
pub const FAKE_UMAC_OFFERED: [&str; 2] = [USER_TYPE_PROJECT, USER_TYPE_ANONYMOUS];

/// What protects the fake target (fault flags of the fake worker).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Protection {
    /// `--plc-protected`: the access level asks for a password.
    pub access_level: bool,
    /// `--plc-umac`: user management and access control (user credentials).
    pub umac: bool,
}

impl From<bool> for Protection {
    /// `--plc-protected` only (the tests that predate user management).
    fn from(access_level: bool) -> Self {
        Protection {
            access_level,
            umac: false,
        }
    }
}

impl FakePerson {
    pub fn new(answers: Vec<String>) -> Self {
        FakePerson { answers, next: 0 }
    }

    fn answer(&mut self) -> String {
        let a = self
            .answers
            .get(self.next)
            .or_else(|| self.answers.last())
            .cloned()
            .unwrap_or_else(|| "cancel".into());
        self.next += 1;
        a
    }

    /// One password question as the real worker answers it: no dialog without `interactive`, at most
    /// [`PASSWORD_MAX_PROMPTS`] dialogs (a `wrong` password makes TIA ask again).
    pub fn ask(&mut self, kind: &str, phase: &str, interactive: bool) -> PasswordRequest {
        let mut prompts = 0;
        let outcome = loop {
            if !interactive {
                break PASSWORD_REQUIRED;
            }
            if prompts >= PASSWORD_MAX_PROMPTS {
                break PASSWORD_TOO_MANY;
            }
            prompts += 1;
            match self.answer().as_str() {
                "enter" => break PASSWORD_ENTERED,
                "wrong" => continue,
                "timeout" => break PASSWORD_TIMED_OUT,
                "no_desktop" => break PASSWORD_NO_DESKTOP,
                _ => break PASSWORD_CANCELLED,
            }
        };
        PasswordRequest::new(kind, phase, outcome, prompts)
    }

    /// One user-credentials question (`OnlineAuthenticationConfiguration`, ADR-0023 amendment 2026-12-11) as the real
    /// worker reports it: `enter` = a project user TIA accepts, `wrong` = credentials TIA does not accept (`rejected`),
    /// `anonymous` = the anonymous user, which the fake PLC gives no rights (`rejected`). One dialog per question.
    pub fn ask_credentials(&mut self, phase: &str, interactive: bool, offered: &[&str]) -> PasswordRequest {
        let mut q = PasswordRequest::new(KIND_ONLINE_AUTHENTICATION, phase, PASSWORD_REQUIRED, 0);
        q.offered = offered.iter().map(|s| (*s).to_owned()).collect();
        if !interactive {
            return q;
        }
        q.prompts = 1;
        let (outcome, user_type) = match self.answer().as_str() {
            "enter" => (PASSWORD_ENTERED, Some(USER_TYPE_PROJECT)),
            "wrong" => (PASSWORD_REJECTED, Some(USER_TYPE_PROJECT)),
            "anonymous" => (PASSWORD_REJECTED, Some(USER_TYPE_ANONYMOUS)),
            "timeout" => (PASSWORD_TIMED_OUT, None),
            "no_desktop" => (PASSWORD_NO_DESKTOP, None),
            _ => (PASSWORD_CANCELLED, None),
        };
        q.outcome = outcome.into();
        q.user_type = user_type.map(str::to_owned);
        q
    }
}

/// The decision text the real worker records for a password question.
fn password_decision(r: &PasswordRequest, message: &str) -> DownloadDecision {
    DownloadDecision {
        phase: r.phase.clone(),
        kind: r.kind.clone(),
        message: Some(message.into()),
        decision: if r.outcome == PASSWORD_ENTERED {
            "password typed by a person in the tia-mcp dialog and handed to TIA Portal (the value never leaves the worker)"
                .into()
        } else {
            format!("refused: password {}", r.outcome)
        },
    }
}

/// `PASSWORD_REQUIRED` / `PASSWORD_CANCELLED` of a compare whose password question stayed unanswered.
fn password_refusal(target: &OnlineTarget, r: &PasswordRequest) -> FakeError {
    FakeError::new(
        r.error_code().unwrap_or(ErrorCode::PasswordRequired),
        if r.is_user_credentials() {
            format!(
                "{} asks for user credentials (user management of the PLC) and they were not given or not accepted ({})",
                target.canonical(),
                r.outcome
            )
        } else {
            format!(
                "{} asks for a password ({}) and none was entered ({})",
                target.canonical(),
                r.kind,
                r.outcome
            )
        },
    )
    .with_hint("repeat with interactive_password:true and a new token, or do it in TIA Portal")
    .with_details(json!({ "password": r }))
}

/// `hw.protect_plc_configuration` (fake: `MasterSecretConfiguration` of the CPU's `PlcMasterSecretConfigurator`).
pub fn protect(
    m: &mut FakeProject,
    p: &tia_protocol::HwProtectPlcConfigParams,
    person: &mut FakePerson,
) -> FakeResult<tia_protocol::HwProtectPlcConfigResult> {
    let before = m.master_secret(&p.path)?;
    let snake = |s: &str| {
        let mut out = String::new();
        for (i, c) in s.chars().enumerate() {
            if c.is_ascii_uppercase() && i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        }
        out
    };
    let mut r = tia_protocol::HwProtectPlcConfigResult {
        changed: false,
        path: p.path.clone(),
        before: Some(snake(&before)),
        after: Some(snake(&before)),
        password: None,
    };
    if p.dry_run {
        return Ok(r);
    }
    if before.starts_with("WithPassword") {
        return Err(FakeError::new(
            ErrorCode::ValidationFailed,
            format!(
                "the PLC configuration data of `{}` is already protected with a password",
                p.path
            ),
        )
        .with_hint("tia-mcp does not change an existing password: change it in TIA Portal"));
    }
    let mut q = person.ask("PlcMasterSecretConfigurator", "protect", p.interactive_password);
    if q.outcome == PASSWORD_TOO_MANY {
        // A new password is never "wrong": the fake person's `wrong` is a mismatch of the two fields, then retyped.
        q.outcome = PASSWORD_CANCELLED.into();
    }
    if let Some(code) = q.error_code() {
        return Err(FakeError::new(
            code,
            format!("no password was entered for `{}` ({})", p.path, q.outcome),
        )
        .with_hint("repeat with interactive_password:true and a new token, or set it in TIA Portal")
        .with_details(json!({ "password": q })));
    }
    let after = if p.scope == tia_protocol::PROTECT_SCOPE_ALL {
        "WithPasswordAllDataProtection"
    } else {
        "WithPassword"
    };
    m.set_master_secret(&p.path, after)?;
    r.after = Some(snake(after));
    r.changed = true;
    r.password = Some(q);
    Ok(r)
}

/// How a fake call goes online (shared by `online.compare` and `online.go_online`).
pub struct Connect<'a> {
    pub plc: &'a str,
    pub target: &'a OnlineTarget,
    pub trust: bool,
    pub interactive_password: bool,
    pub protection: Protection,
}

/// `online.go_online`: connects like a compare (the worker keeps the online state).
pub fn go_online(
    m: &FakeProject,
    sims: &FakeSimRuntime,
    p: &tia_protocol::OnlineGoOnlineParams,
    protection: Protection,
    person: &mut FakePerson,
) -> FakeResult<()> {
    let c = Connect {
        plc: &p.plc,
        target: &p.target,
        trust: p.trust_certificate,
        interactive_password: p.interactive_password,
        protection,
    };
    connect(m, sims, &c, person).map(|_| ())
}

/// `online.compare`.
pub fn compare(
    m: &FakeProject,
    sims: &FakeSimRuntime,
    p: &tia_protocol::OnlineCompareParams,
    protection: Protection,
    person: &mut FakePerson,
) -> FakeResult<OnlineCompareResult> {
    let plc = p.plc.as_str();
    let c = Connect {
        plc,
        target: &p.target,
        trust: p.trust_certificate,
        interactive_password: p.interactive_password,
        protection,
    };
    let sim = connect(m, sims, &c, person)?;
    let identical = sim
        .downloaded
        .as_ref()
        .is_some_and(|(p, h)| p == plc && *h == m.hash());
    Ok(OnlineCompareResult {
        state: if identical {
            "folder_contents_identical".into()
        } else {
            "folder_contents_different".into()
        },
        identical,
        differences: if identical {
            Vec::new()
        } else {
            vec![CompareElement {
                path: plc.to_owned(),
                state: if sim.downloaded.is_some() {
                    "objects_different".into()
                } else {
                    "right_missing".into()
                },
                left: Some(plc.to_owned()),
                right: None,
                detail: None,
            }]
        },
        truncated: false,
    })
}

/// Go online with the PLC: the target must be a powered-on PLCSIM instance (devices are never reachable), its TLS
/// certificate trusted, and a protected PLC asks the simulated person for the read access password.
fn connect<'a>(
    m: &FakeProject,
    sims: &'a FakeSimRuntime,
    c: &Connect<'_>,
    person: &mut FakePerson,
) -> FakeResult<&'a FakeSim> {
    let (plc, target, trust) = (c.plc, c.target, c.trust);
    configuration(m, plc)?;
    let sim = match target {
        OnlineTarget::Device { ip, .. } => {
            let tls = tls_question(target, false, trust);
            if !tls.trusted {
                return Err(tls_refusal(target, &tls));
            }
            return Err(FakeError::new(
                ErrorCode::OpennessException,
                format!("the target {ip} is not reachable (the fake simulates no network)"),
            ));
        }
        OnlineTarget::Plcsim { instance } => sims
            .instances
            .get(instance)
            .filter(|s| s.state != "off")
            .ok_or_else(|| {
                FakeError::new(
                    ErrorCode::OpennessException,
                    format!("PLCSIM instance `{instance}` is not reachable (not started)"),
                )
            })?,
    };
    let tls = tls_question(target, sim.owned, trust);
    if !tls.trusted {
        return Err(tls_refusal(target, &tls));
    }
    // --plc-protected: the access level asks for a password to go online (OnlinePasswordConfiguration).
    if c.protection.access_level {
        let q = person.ask("OnlineReadAccessPassword", "legitimation", c.interactive_password);
        if q.error_code().is_some() {
            return Err(password_refusal(target, &q));
        }
    }
    // --plc-umac: user management and access control ask for user credentials to go online.
    if c.protection.umac {
        let q = person.ask_credentials("legitimation", c.interactive_password, &FAKE_UMAC_OFFERED);
        if q.error_code().is_some() {
            return Err(password_refusal(target, &q));
        }
    }
    Ok(sim)
}

/// Project hash of [`FakeSim::downloaded`] after a download that stopped half way (`--plc-umac`): never equal to a
/// real project hash, so a compare reports the PLC as different.
pub const PARTIAL_LOAD: &str = "partial";

/// The decision text the real worker records for a user-credentials question (only the user type, never a name).
fn credentials_decision(q: &PasswordRequest) -> DownloadDecision {
    DownloadDecision {
        phase: q.phase.clone(),
        kind: q.kind.clone(),
        message: Some(format!("user types offered by the PLC: {}", q.offered.join(", "))),
        decision: if q.outcome == PASSWORD_ENTERED {
            format!(
                "user credentials (user type {}) entered by a person in the tia-mcp dialog and handed to TIA Portal \
                 (user name and password never leave the worker)",
                q.user_type.as_deref().unwrap_or("?")
            )
        } else {
            format!("refused: user credentials {}", q.outcome)
        },
    }
}

fn not_run(decisions: Vec<DownloadDecision>, refused: Option<String>) -> OnlineDownloadResult {
    OnlineDownloadResult {
        downloaded: false,
        state: "not_run".into(),
        errors: 0,
        warnings: 0,
        messages: Vec::new(),
        decisions,
        refused,
        tls_verification: None,
        password: None,
        interrupted: None,
        truncated: false,
    }
}

fn decision(phase: &str, kind: &str, message: &str, decision: &str) -> DownloadDecision {
    DownloadDecision {
        phase: phase.into(),
        kind: kind.into(),
        message: Some(message.into()),
        decision: decision.into(),
    }
}

/// `refused` of a download whose target certificate was not confirmed (no "password" / "stop" in it: the server
/// maps it by `tls_verification`).
pub const TLS_REFUSED: &str = "the target asks to trust its TLS certificate (TlsVerificationConfiguration) and it was \
     not confirmed: repeat with trust_certificate:true if this certificate is trusted";

/// `online.download`.
pub fn download(
    m: &FakeProject,
    sims: &mut FakeSimRuntime,
    p: &OnlineDownloadParams,
    protection: Protection,
    person: &mut FakePerson,
) -> FakeResult<OnlineDownloadResult> {
    let cfg = configuration(m, &p.plc)?;
    // ADR-0023: a CPU whose confidential configuration data is protected with a password asks for it at the
    // download (PlcMasterSecretPassword), like the field report (CPU 1515-2 PN FW V3.0 on PLCSIM Advanced).
    let master_secret = m
        .master_secret(&cfg.cpu)
        .is_ok_and(|s| s.starts_with("WithPassword"));
    let instance = match &p.target {
        OnlineTarget::Device { ip, .. } => {
            if p.dry_run {
                return Ok(not_run(Vec::new(), None));
            }
            // The device answers the connection with its TLS certificate, then (no network) is not reachable.
            let tls = tls_question(&p.target, false, p.trust_certificate);
            let decisions = vec![tls_decision(&tls)];
            if !tls.trusted {
                let mut r = not_run(decisions, Some(TLS_REFUSED.into()));
                r.tls_verification = Some(tls);
                return Ok(r);
            }
            return Ok(OnlineDownloadResult {
                downloaded: false,
                state: "error".into(),
                errors: 1,
                warnings: 0,
                messages: vec![DownloadMessage {
                    state: "error".into(),
                    message: format!("the target {ip} is not reachable (the fake simulates no network)"),
                }],
                decisions,
                refused: None,
                tls_verification: Some(tls),
                password: None,
                interrupted: None,
                truncated: false,
            });
        }
        OnlineTarget::Plcsim { instance } => instance.clone(),
    };
    let Some(sim) = sims.instances.get_mut(&instance).filter(|s| s.state != "off") else {
        return Ok(OnlineDownloadResult {
            downloaded: false,
            state: "error".into(),
            errors: 1,
            warnings: 0,
            messages: vec![DownloadMessage {
                state: "error".into(),
                message: format!("PLCSIM instance `{instance}` is not reachable (not started)"),
            }],
            decisions: Vec::new(),
            refused: None,
            tls_verification: None,
            password: None,
            interrupted: None,
            truncated: false,
        });
    };
    let mut decisions = Vec::new();
    // PG/PC route as the real worker picks it from the instance's communication interface.
    let addresses: Vec<String> = cfg.nodes.iter().filter_map(|n| n.address.clone()).collect();
    let route = if sim.interface == "tcpip" {
        let ip = match &sim.ip {
            Some(ip) if addresses.contains(ip) => ip.clone(),
            None if addresses.len() == 1 => addresses[0].clone(),
            _ => {
                return Err(FakeError::new(
                    ErrorCode::ValidationFailed,
                    format!(
                        "the TCP/IP PLCSIM instance `{instance}` has no address that is a configured address of this CPU"
                    ),
                )
                .with_details(json!({ "instance_ip": sim.ip, "cpu_addresses": addresses })));
            }
        };
        if !p.dry_run {
            sim.ip = Some(ip.clone());
        }
        format!("{MODE_PN_IE} / Siemens PLCSIM Virtual Ethernet Adapter (1) / 1 X1 / {ip}")
    } else {
        format!("{MODE_PN_IE} / PLCSIM (1) / 1 X1")
    };
    decisions.push(DownloadDecision {
        phase: "target".into(),
        kind: "ConnectionConfiguration".into(),
        message: None,
        decision: route,
    });
    let tls = (!p.dry_run).then(|| tls_question(&p.target, sim.owned, p.trust_certificate));
    if let Some(t) = &tls {
        decisions.push(tls_decision(t));
        if !t.trusted {
            let mut r = not_run(decisions, Some(TLS_REFUSED.into()));
            r.tls_verification = tls;
            return Ok(r);
        }
    }
    let mut password = None;
    for (on, kind, message) in [
        (
            protection.access_level,
            "ModuleWriteAccessPassword",
            "The module is protected (simulated by --plc-protected)",
        ),
        (
            master_secret,
            "PlcMasterSecretPassword",
            "The PLC configuration data is protected with a password (FAKE)",
        ),
    ] {
        if !on || p.dry_run {
            continue;
        }
        let q = person.ask(kind, "pre", p.interactive_password);
        decisions.push(password_decision(&q, message));
        if q.error_code().is_some() {
            let mut r = not_run(
                decisions,
                Some(format!(
                    "the target asks for a password ({kind}) and none was entered: {}",
                    q.outcome
                )),
            );
            r.tls_verification = tls;
            r.password = Some(q);
            return Ok(r);
        }
        password = Some(q);
    }
    if sim.state == "run" {
        if !p.stop_cpu {
            decisions.push(decision(
                "pre",
                "StopModules",
                "The CPU must be stopped for the download",
                "refused: stop_cpu is false",
            ));
            return Ok(not_run(
                decisions,
                Some("the download needs to stop the CPU and stop_cpu is false".into()),
            ));
        }
        decisions.push(decision(
            "pre",
            "StopModules",
            "The CPU must be stopped for the download",
            "StopAll",
        ));
    }
    decisions.push(decision(
        "pre",
        "ConsistentBlocksDownload",
        "Download all blocks consistently",
        "ConsistentDownload",
    ));
    if p.dry_run {
        return Ok(not_run(decisions, None));
    }
    // --plc-umac (ADR-0023 amendment 2026-12-11, field report 2026-12-10): TIA loads the hardware configuration with the
    // user management first, then the CPU asks for user credentials while the software is loaded. An unanswered or
    // rejected question leaves a PARTIAL load: the CPU holds the new hardware (and its user management), not the
    // software, and stays in STOP. The real worker reports both parts as `unknown` (Openness has no per-part status).
    if protection.umac {
        let q = person.ask_credentials("legitimation", p.interactive_password, &FAKE_UMAC_OFFERED);
        decisions.push(credentials_decision(&q));
        if q.error_code().is_some() {
            sim.downloaded = Some((p.plc.clone(), PARTIAL_LOAD.into()));
            sim.state = "stop".into();
            return Ok(OnlineDownloadResult {
                downloaded: false,
                state: "error".into(),
                errors: 1,
                warnings: 0,
                messages: vec![DownloadMessage {
                    state: "error".into(),
                    message: "The connection to the module was refused: missing legitimation (FAKE).".into(),
                }],
                decisions,
                refused: Some(format!(
                    "the target asks for {KIND_ONLINE_AUTHENTICATION} (refused: {})",
                    q.outcome
                )),
                tls_verification: tls,
                password: Some(q),
                interrupted: Some(DownloadInterruption {
                    stage: INTERRUPTED_LEGITIMATION.into(),
                    hardware: LOAD_UNKNOWN.into(),
                    software: LOAD_UNKNOWN.into(),
                    cpu_state: Some("stop".into()),
                    reason: "TIA Portal asked for user credentials after the pre-download checks had been answered, i.e. \
                             while it was loading the CPU, and the download did not complete (FAKE)"
                        .into(),
                }),
                truncated: false,
            });
        }
        password = Some(q);
    }
    let plc = &m.plcs[m.plcs.iter().position(|x| x.name == p.plc).unwrap_or(0)];
    let mut tags = BTreeMap::new();
    for table in &plc.tag_tables {
        for t in &table.tags {
            if let Some(prim) = primitive_of(&t.datatype) {
                tags.insert(t.name.clone(), (prim.to_owned(), zero(prim)));
            }
        }
    }
    sim.tags = tags;
    sim.downloaded = Some((p.plc.clone(), m.hash()));
    if p.start_cpu {
        decisions.push(decision("post", "StartModules", "Start the CPU", "StartModule"));
        sim.state = "run".into();
    } else {
        sim.state = "stop".into();
    }
    Ok(OnlineDownloadResult {
        downloaded: true,
        state: "success".into(),
        errors: 0,
        warnings: 0,
        messages: vec![DownloadMessage {
            state: "success".into(),
            message: format!("Download to PLCSIM instance `{instance}` finished (FAKE)."),
        }],
        decisions,
        refused: None,
        tls_verification: tls,
        password,
        interrupted: None,
        truncated: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tia_protocol::SimTagWrite;

    // The tests below predate ADR-0023: nobody answers password dialogs, compare is not access-protected.
    fn download(
        m: &FakeProject,
        rt: &mut FakeSimRuntime,
        p: &OnlineDownloadParams,
        protected: bool,
    ) -> FakeResult<OnlineDownloadResult> {
        super::download(m, rt, p, protected.into(), &mut FakePerson::default())
    }

    fn compare(
        m: &FakeProject,
        rt: &FakeSimRuntime,
        plc: &str,
        target: &OnlineTarget,
        trust: bool,
    ) -> FakeResult<OnlineCompareResult> {
        let p = tia_protocol::OnlineCompareParams {
            plc: plc.into(),
            target: target.clone(),
            trust_certificate: trust,
            interactive_password: false,
        };
        super::compare(m, rt, &p, false.into(), &mut FakePerson::default())
    }

    fn start(rt: &mut FakeSimRuntime, name: &str) {
        rt.start(
            &SimStartParams {
                instance: name.into(),
                cpu_type: None,
                timeout_s: None,
                communication_interface: None,
                ip: None,
                subnet_mask: None,
                fresh: false,
                dry_run: false,
            },
            false,
        )
        .unwrap();
    }

    #[test]
    fn download_compare_and_tags() {
        let m = FakeProject::sample();
        let plc = m.plcs[0].name.clone();
        let mut rt = FakeSimRuntime::default();
        let sim = OnlineTarget::Plcsim { instance: "s".into() };
        // not started: not reachable
        let p = OnlineDownloadParams {
            plc: plc.clone(),
            target: sim.clone(),
            hardware: true,
            software: true,
            stop_cpu: false,
            start_cpu: true,
            trust_certificate: false,
            interactive_password: false,
            dry_run: false,
        };
        assert!(!download(&m, &mut rt, &p, false).unwrap().downloaded);
        start(&mut rt, "s");
        assert!(!compare(&m, &rt, &plc, &sim, false).unwrap().identical);
        let r = download(&m, &mut rt, &p, false).unwrap();
        assert!(r.downloaded, "{r:?}");
        assert!(compare(&m, &rt, &plc, &sim, false).unwrap().identical);
        // running now: a second download needs stop_cpu
        let r = download(&m, &mut rt, &p, false).unwrap();
        assert!(!r.downloaded && r.refused.as_deref().unwrap().contains("stop"));
        let r = download(
            &m,
            &mut rt,
            &OnlineDownloadParams {
                stop_cpu: true,
                ..p.clone()
            },
            false,
        )
        .unwrap();
        assert!(r.downloaded);
        // protected: refused, never a password
        let r = download(
            &m,
            &mut rt,
            &OnlineDownloadParams {
                stop_cpu: true,
                ..p.clone()
            },
            true,
        )
        .unwrap();
        assert!(!r.downloaded && r.refused.as_deref().unwrap().contains("password"));
        // tags of the sample's tag tables
        let name = rt.instances["s"]
            .tags
            .keys()
            .next()
            .cloned()
            .expect("sample has tags");
        let (ty, _) = rt.instances["s"].tags[&name].clone();
        let v = if ty == "bool" { json!(true) } else { json!(1) };
        let w = rt
            .write(&SimWriteTagsParams {
                instance: "s".into(),
                values: vec![SimTagWrite {
                    name: name.clone(),
                    value: v.clone(),
                }],
                dry_run: false,
            })
            .unwrap();
        assert!(w.changed);
        assert_eq!(
            rt.read("s", std::slice::from_ref(&name)).unwrap().values[0].value,
            v
        );
        assert!(rt.read("s", &["nope".into()]).is_err());
        assert!(rt.stop("s", false).unwrap());
        assert!(rt.stop("s", false).is_err());
    }

    /// The storage of an instance survives stop + start under the same name (the CPU comes back in RUN with the
    /// earlier program, as on the real PLCSIM Advanced); `fresh` starts empty; `fresh` on a registered instance is
    /// refused and erases nothing.
    #[test]
    fn storage_persists_and_fresh_cleans_it() {
        let m = FakeProject::sample();
        let plc = m.plcs[0].name.clone();
        let sim = OnlineTarget::Plcsim { instance: "s".into() };
        let p = OnlineDownloadParams {
            plc: plc.clone(),
            target: sim.clone(),
            hardware: true,
            software: true,
            stop_cpu: false,
            start_cpu: true,
            trust_certificate: false,
            interactive_password: false,
            dry_run: false,
        };
        let fresh = |fresh: bool| SimStartParams {
            instance: "s".into(),
            cpu_type: None,
            timeout_s: None,
            communication_interface: None,
            ip: None,
            subnet_mask: None,
            fresh,
            dry_run: false,
        };
        let mut rt = FakeSimRuntime::default();
        start(&mut rt, "s");
        assert!(download(&m, &mut rt, &p, false).unwrap().downloaded);
        // fresh on the registered instance: refused, nothing erased
        let e = rt.start(&fresh(true), false).unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
        assert!(e.message.contains("already registered"), "{}", e.message);
        assert!(compare(&m, &rt, &plc, &sim, false).unwrap().identical);
        rt.stop("s", false).unwrap();

        // not fresh: the earlier program, in RUN
        let r = rt.start(&fresh(false), false).unwrap();
        assert!(r.created && !r.fresh_storage);
        assert_eq!(r.instance.operating_state.as_deref(), Some("run"));
        assert!(compare(&m, &rt, &plc, &sim, false).unwrap().identical);
        assert!(
            !download(&m, &mut rt, &p, false).unwrap().downloaded,
            "needs stop_cpu"
        );
        rt.stop("s", false).unwrap();

        // fresh: empty, in STOP, a download needs no stop
        let r = rt.start(&fresh(true), false).unwrap();
        assert!(r.created && r.fresh_storage);
        assert_eq!(r.instance.operating_state.as_deref(), Some("stop"));
        assert!(!compare(&m, &rt, &plc, &sim, false).unwrap().identical);
        assert!(rt.instances["s"].tags.is_empty());
        assert!(download(&m, &mut rt, &p, false).unwrap().downloaded);
    }

    #[test]
    fn conversions() {
        assert!(convert("x", "bool", &json!(1)).is_err());
        assert!(convert("x", "int16", &json!(40000)).is_err());
        assert!(convert("x", "uint8", &json!(-1)).is_err());
        assert_eq!(convert("x", "int16", &json!(-5)).unwrap(), json!(-5));
        assert_eq!(convert("x", "float", &json!(1)).unwrap(), json!(1.0));
    }

    fn tcpip(name: &str, ip: Option<&str>) -> SimStartParams {
        SimStartParams {
            instance: name.into(),
            cpu_type: None,
            timeout_s: None,
            communication_interface: Some(SimCommunicationInterface::Tcpip),
            ip: ip.map(str::to_owned),
            subnet_mask: None,
            fresh: false,
            dry_run: false,
        }
    }

    /// The network mode is switched for a TCP/IP instance and restored when the last instance is gone; it never
    /// changes while another instance runs; the download goes through the virtual adapter to a CPU address.
    #[test]
    fn tcpip_mode_switch_route_and_restore() {
        // A CPU with a configured address (new devices get 192.168.0.1 in the fake).
        let mut m = FakeProject::sample();
        m.hw_create_device(&tia_protocol::HwCreateDeviceParams {
            type_identifier: "OrderNumber:6ES7 511-1AK02-0AB0/V2.8".into(),
            name: "SIM_PLC".into(),
            item_name: Some("SIM_CPU".into()),
            empty: false,
            dry_run: false,
        })
        .unwrap();
        let plc = m
            .plcs
            .iter()
            .find(|p| p.container[0] == "SIM_PLC")
            .unwrap()
            .name
            .clone();
        let cfg = configuration(&m, &plc).unwrap();
        let cpu_ip = cfg.nodes.iter().find_map(|n| n.address.clone()).unwrap();

        let mut rt = FakeSimRuntime::default();
        start(&mut rt, "soft");
        let e = rt.start(&tcpip("t", None), false).unwrap_err();
        assert_eq!(
            e.code,
            ErrorCode::ValidationFailed,
            "mode switch while an instance runs"
        );
        assert_eq!(rt.mode(), "softbus");
        rt.stop("soft", false).unwrap();

        let ip_without_tcpip = SimStartParams {
            communication_interface: None,
            ..tcpip("x", Some(&cpu_ip))
        };
        assert_eq!(
            rt.start(&ip_without_tcpip, false).unwrap_err().code,
            ErrorCode::ValidationFailed
        );

        let r = rt.start(&tcpip("t", Some("10.9.9.9")), false).unwrap();
        assert_eq!(r.instance.communication_interface.as_deref(), Some("tcpip"));
        let st = rt.status();
        assert_eq!(st.network_mode.as_deref(), Some("tcpip_single_adapter"));
        assert_eq!(st.network_mode_to_restore.as_deref(), Some("softbus"));

        let p = OnlineDownloadParams {
            plc: plc.clone(),
            target: OnlineTarget::Plcsim { instance: "t".into() },
            hardware: true,
            software: true,
            stop_cpu: false,
            start_cpu: true,
            trust_certificate: false,
            interactive_password: false,
            dry_run: false,
        };
        // an instance address that is not a CPU address: refused
        let e = download(&m, &mut rt, &p, false).unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
        rt.start(&tcpip("t", Some(&cpu_ip)), false).unwrap();
        let r = download(&m, &mut rt, &p, false).unwrap();
        assert!(r.downloaded, "{r:?}");
        let route = &r.decisions.iter().find(|d| d.phase == "target").unwrap().decision;
        assert!(
            route.contains("PLCSIM Virtual Ethernet Adapter") && route.ends_with(&cpu_ip),
            "{route}"
        );

        rt.stop("t", false).unwrap();
        let st = rt.status();
        assert_eq!(st.network_mode.as_deref(), Some("softbus"));
        assert_eq!(st.network_mode_to_restore, None);
    }

    #[test]
    fn softbus_route() {
        let m = FakeProject::sample();
        let plc = m.plcs[0].name.clone();
        let mut rt = FakeSimRuntime::default();
        start(&mut rt, "s");
        let p = OnlineDownloadParams {
            plc,
            target: OnlineTarget::Plcsim { instance: "s".into() },
            hardware: true,
            software: true,
            stop_cpu: false,
            start_cpu: true,
            trust_certificate: false,
            interactive_password: false,
            dry_run: true,
        };
        let r = download(&m, &mut rt, &p, false).unwrap();
        let route = &r.decisions.iter().find(|d| d.phase == "target").unwrap().decision;
        assert_eq!(route, &format!("{MODE_PN_IE} / PLCSIM (1) / 1 X1"));
    }

    /// TLS certificate question: owned PLCSIM trusted automatically; a foreign instance or a device needs
    /// trust_certificate (else refused / CONFIRMATION_REQUIRED with the certificate); a foreign instance is never
    /// stopped.
    #[test]
    fn tls_certificate_confirmation() {
        let m = FakeProject::sample();
        let plc = m.plcs[0].name.clone();
        let mut rt = FakeSimRuntime::default();
        start(&mut rt, "own");
        rt.add_foreign("foreign");
        let p = |instance: &str, trust: bool| OnlineDownloadParams {
            plc: plc.clone(),
            target: OnlineTarget::Plcsim {
                instance: instance.into(),
            },
            hardware: true,
            software: true,
            stop_cpu: true,
            start_cpu: true,
            trust_certificate: trust,
            interactive_password: false,
            dry_run: false,
        };
        let r = download(&m, &mut rt, &p("own", false), false).unwrap();
        assert!(r.downloaded, "{r:?}");
        let t = r.tls_verification.unwrap();
        assert!(t.trusted && t.decision == TLS_TRUSTED_OWNED_PLCSIM);
        // foreign, no trust: refused, nothing downloaded, certificate reported
        let r = download(&m, &mut rt, &p("foreign", false), false).unwrap();
        assert!(
            !r.downloaded && r.refused.as_deref() == Some(TLS_REFUSED),
            "{r:?}"
        );
        let t = r.tls_verification.unwrap();
        assert!(!t.trusted && t.decision == TLS_CONFIRMATION_REQUIRED);
        assert!(t.certificates[0].thumbprint.is_some());
        assert!(rt.instances["foreign"].downloaded.is_none());
        let foreign = OnlineTarget::Plcsim {
            instance: "foreign".into(),
        };
        let e = compare(&m, &rt, &plc, &foreign, false).unwrap_err();
        assert_eq!(e.code, ErrorCode::ConfirmationRequired);
        assert!(e.details.as_ref().unwrap()["tls_verification"]["certificates"].is_array());
        // with trust: downloaded, compare identical
        let r = download(&m, &mut rt, &p("foreign", true), false).unwrap();
        assert!(r.downloaded, "{r:?}");
        assert_eq!(r.tls_verification.unwrap().decision, TLS_TRUSTED_ON_CONFIRMATION);
        assert!(
            r.decisions
                .iter()
                .any(|d| d.decision.contains("explicit confirmation"))
        );
        assert!(compare(&m, &rt, &plc, &foreign, true).unwrap().identical);
        // device: refused without trust; with trust the certificate passes, then not reachable (no network)
        let dev = OnlineTarget::Device {
            ip: "192.168.0.1".into(),
            pn_name: "plc_1".into(),
            pc_interface: FAKE_NIC.into(),
        };
        let mut pd = p("own", false);
        pd.target = dev.clone();
        let r = download(&m, &mut rt, &pd, false).unwrap();
        assert_eq!(r.refused.as_deref(), Some(TLS_REFUSED));
        pd.trust_certificate = true;
        let r = download(&m, &mut rt, &pd, false).unwrap();
        assert!(r.refused.is_none() && !r.downloaded && r.tls_verification.unwrap().trusted);
        assert_eq!(
            compare(&m, &rt, &plc, &dev, false).unwrap_err().code,
            ErrorCode::ConfirmationRequired
        );
        assert_eq!(
            compare(&m, &rt, &plc, &dev, true).unwrap_err().code,
            ErrorCode::OpennessException
        );
        // a foreign instance is never stopped
        assert!(rt.stop("foreign", false).is_err());
        assert!(
            !rt.status()
                .instances
                .iter()
                .find(|i| i.name == "foreign")
                .unwrap()
                .owned
        );
    }

    #[test]
    fn license_dialog() {
        let mut rt = FakeSimRuntime::default();
        let e = rt
            .start(
                &SimStartParams {
                    instance: "s".into(),
                    cpu_type: None,
                    timeout_s: None,
                    communication_interface: None,
                    ip: None,
                    subnet_mask: None,
                    fresh: false,
                    dry_run: false,
                },
                true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::TiaDialogBlocked);
        assert!(rt.instances.is_empty());
    }

    /// ADR-0023: the simulated person answers the password dialogs like the real worker reports them.
    #[test]
    fn person_answers_password_questions() {
        let mut p = FakePerson::new(Vec::new());
        // No interactive_password: no dialog at all.
        let q = p.ask("PlcMasterSecretPassword", "pre", false);
        assert_eq!((q.outcome.as_str(), q.prompts), (PASSWORD_REQUIRED, 0));
        assert_eq!(q.error_code(), Some(ErrorCode::PasswordRequired));
        // Nobody configured: cancel.
        assert_eq!(p.ask("k", "pre", true).outcome, PASSWORD_CANCELLED);
        let mut p = FakePerson::new(vec!["wrong".into(), "enter".into()]);
        let q = p.ask("k", "pre", true);
        assert_eq!((q.outcome.as_str(), q.prompts), (PASSWORD_ENTERED, 2));
        assert_eq!(q.error_code(), None);
        let mut p = FakePerson::new(vec!["wrong".into()]);
        let q = p.ask("k", "pre", true);
        assert_eq!(
            (q.outcome.as_str(), q.prompts),
            (PASSWORD_TOO_MANY, PASSWORD_MAX_PROMPTS)
        );
        let mut p = FakePerson::new(vec!["timeout".into()]);
        assert_eq!(
            p.ask("k", "pre", true).error_code(),
            Some(ErrorCode::PasswordCancelled)
        );
        let mut p = FakePerson::new(vec!["no_desktop".into()]);
        assert_eq!(
            p.ask("k", "pre", true).error_code(),
            Some(ErrorCode::PasswordRequired)
        );
    }

    #[test]
    fn protected_download_needs_a_person() {
        let m = FakeProject::sample();
        let plc = m.plcs[0].name.clone();
        let mut rt = FakeSimRuntime::default();
        start(&mut rt, "s");
        let mut p = OnlineDownloadParams {
            plc,
            target: OnlineTarget::Plcsim { instance: "s".into() },
            hardware: true,
            software: true,
            stop_cpu: true,
            start_cpu: true,
            trust_certificate: false,
            interactive_password: false,
            dry_run: false,
        };
        let r = super::download(
            &m,
            &mut rt,
            &p,
            true.into(),
            &mut FakePerson::new(vec!["enter".into()]),
        )
        .unwrap();
        assert!(!r.downloaded);
        assert_eq!(r.password.as_ref().unwrap().outcome, PASSWORD_REQUIRED);
        p.interactive_password = true;
        let r = super::download(
            &m,
            &mut rt,
            &p,
            true.into(),
            &mut FakePerson::new(vec!["cancel".into()]),
        )
        .unwrap();
        assert_eq!(r.password.as_ref().unwrap().outcome, PASSWORD_CANCELLED);
        assert!(!r.downloaded);
        let r = super::download(
            &m,
            &mut rt,
            &p,
            true.into(),
            &mut FakePerson::new(vec!["enter".into()]),
        )
        .unwrap();
        assert!(r.downloaded, "{r:?}");
        let q = r.password.unwrap();
        assert_eq!(
            (q.kind.as_str(), q.outcome.as_str()),
            ("ModuleWriteAccessPassword", PASSWORD_ENTERED)
        );
        // No decision or message carries anything but kind and outcome.
        assert!(
            r.decisions
                .iter()
                .any(|d| d.decision.contains("typed by a person"))
        );
    }
}
