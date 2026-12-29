//! M5 online methods (`docs/worker-protocol.md` §6.3): connection configuration of a PLC, offline/online
//! compare, download, and the PLCSIM Advanced runtime (`sim.*`).
//!
//! Policy (mode `online`, one-time tokens, the target allowlist, the compile right before a download) is
//! enforced by the server (`tia-policy`, ADR-0016); the worker only executes. PLC passwords never cross
//! this protocol: there is no password value anywhere. With `interactive_password:true` (ADR-0023) the worker
//! asks the person at the PC in its own native dialog and hands the typed `SecureString` straight to TIA
//! Portal; only the outcome ([`PasswordRequest`]) comes back.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::path::ObjectPath;

/// Marker of the PG/PC interface TIA Portal offers for PLCSIM / PLCSIM Advanced: the exact name, else the
/// first interface whose name contains it (V21 offers "Siemens PLCSIM Virtual Ethernet Adapter", verified
/// 2026-12-08, docs/verified-facts.md M5).
pub const PLCSIM_PC_INTERFACE: &str = "PLCSIM";
/// Connection mode of a PROFINET / Industrial Ethernet download (`ConfigurationMode.Name`).
pub const MODE_PN_IE: &str = "PN/IE";
/// Maximum compare elements / download messages reported (then `truncated: true`).
pub const ONLINE_MAX_ITEMS: u32 = 2000;
/// Maximum tags of one `sim.read_tags` / `sim.write_tags` call.
pub const SIM_MAX_TAGS: usize = 200;

/// Where a compare or download goes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OnlineTarget {
    /// A PLCSIM Advanced instance (by instance name) reached through the PG/PC interface `PLCSIM`
    /// (softbus: nothing touches a real network).
    Plcsim {
        /// PLCSIM Advanced instance name, e.g. `tia-mcp-sim`.
        instance: String,
    },
    /// A device on a real network: its IP address and PROFINET device name, through the named PG/PC
    /// interface of this PC.
    Device {
        /// IPv4 address of the target interface.
        ip: String,
        /// PROFINET device name of the target (must match the allowlist entry).
        pn_name: String,
        /// PG/PC interface name as TIA lists it (`online.configuration` `modes[].pc_interfaces[].name`).
        pc_interface: String,
    },
}

impl OnlineTarget {
    /// Stable text form used for token bindings, audit and messages: `plcsim:<instance>` or
    /// `device:<ip>/<pn_name>@<pc_interface>`.
    pub fn canonical(&self) -> String {
        match self {
            OnlineTarget::Plcsim { instance } => format!("plcsim:{instance}"),
            OnlineTarget::Device {
                ip,
                pn_name,
                pc_interface,
            } => format!("device:{ip}/{pn_name}@{pc_interface}"),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// online.configuration

/// `online.configuration` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OnlineConfigParams {
    /// PLC software name (as in `project.list_plc_software`).
    pub plc: String,
}

/// One configured PROFINET / Ethernet node of the CPU (from the hardware configuration).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OnlineCpuNode {
    /// Device item path of the interface.
    pub interface: ObjectPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pn_device_name: Option<String>,
}

/// One PG/PC interface of a connection mode (`ConfigurationPcInterface`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OnlinePcInterface {
    pub name: String,
    pub number: i32,
    /// `TargetInterfaces[].Name`, e.g. `1 X1`.
    pub target_interfaces: Vec<String>,
}

/// One connection mode (`ConfigurationMode`), e.g. `PN/IE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OnlineMode {
    pub name: String,
    pub pc_interfaces: Vec<OnlinePcInterface>,
}

/// `online.configuration` result: what a download / compare of this PLC can use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OnlineConfigResult {
    pub plc: String,
    /// `Devices/<device>`.
    pub device: ObjectPath,
    /// Device item path of the CPU (holder of the PLC software and of the download service).
    pub cpu: ObjectPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_identifier: Option<String>,
    /// Configured Ethernet nodes of the CPU.
    pub nodes: Vec<OnlineCpuNode>,
    /// `DownloadProvider.Configuration.Modes`.
    pub modes: Vec<OnlineMode>,
    /// `OnlineProvider.State` as a stable lower-case string (`offline`, `online`, `not_reachable`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online_state: Option<String>,
    /// `PlcSimulationSettingsProvider.IsSimulationDuringBlockCompilationEnabled` (project setting).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulation_support: Option<bool>,
    /// `PlcAccessControlConfigurationProvider.PlcAccessControlConfiguration` of the CPU in snake case
    /// ([`ACCESS_CONTROL_DISABLED`], `enabled_with_access_control`, `enabled_with_access_control_via_access_level`,
    /// ...; S7-1500 FW 3.1 and later): user management and access control (UMAC). Absent when the CPU has no such
    /// feature or it could not be read. Anything but `disabled` means: once the CPU holds this configuration, every
    /// online access (also the software part of a download right after the hardware part) asks for user credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_control: Option<String>,
}

/// [`OnlineConfigResult::access_control`]: the CPU's user management / access control is off.
pub const ACCESS_CONTROL_DISABLED: &str = "disabled";

impl OnlineConfigResult {
    /// True when the CPU is configured with user management and access control (UMAC): going online and
    /// downloading need user credentials typed by a person (ADR-0023 amendment 2026-12-11).
    pub fn access_control_enabled(&self) -> bool {
        self.access_control
            .as_deref()
            .is_some_and(|a| a != ACCESS_CONTROL_DISABLED)
    }

    /// The PG/PC interface `name` in mode `mode`, if TIA offers it.
    pub fn pc_interface(&self, mode: &str, name: &str) -> Option<&OnlinePcInterface> {
        self.modes
            .iter()
            .filter(|m| m.name == mode)
            .flat_map(|m| m.pc_interfaces.iter())
            .find(|p| p.name == name)
    }

    /// The PLCSIM PG/PC interface of `mode`: exact name [`PLCSIM_PC_INTERFACE`], else the first containing it.
    pub fn plcsim_interface(&self, mode: &str) -> Option<&OnlinePcInterface> {
        self.pc_interface(mode, PLCSIM_PC_INTERFACE).or_else(|| {
            self.modes
                .iter()
                .filter(|m| m.name == mode)
                .flat_map(|m| m.pc_interfaces.iter())
                .find(|p| p.name.contains(PLCSIM_PC_INTERFACE))
        })
    }
}

// ---------------------------------------------------------------------------------------------
// online.compare

/// `online.compare` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OnlineCompareParams {
    pub plc: String,
    pub target: OnlineTarget,
    /// Trust the TLS certificate the target presents when going online (explicit confirmation; default
    /// false). Not needed for a PLCSIM instance this worker created (trusted automatically). Without it a
    /// certificate question fails the call with `CONFIRMATION_REQUIRED` and the certificate in `details`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trust_certificate: bool,
    /// When going online asks for a password (`OnlinePasswordConfiguration`), show the tia-mcp password dialog
    /// to the person at the PC (ADR-0023; default false: `PASSWORD_REQUIRED`). The value never leaves the worker.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interactive_password: bool,
}

// ---------------------------------------------------------------------------------------------
// online.go_online / online.go_offline (ADR-0026)

/// `online.go_online` params: connect the project online with the PLC's CPU through the target's PG/PC
/// interface (`OnlineProvider.GoOnline()`), and stay online. Same target resolution, TLS and password rules
/// as `online.compare`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OnlineGoOnlineParams {
    pub plc: String,
    pub target: OnlineTarget,
    /// Trust the TLS certificate the target presents (explicit confirmation; default false). Not needed for a
    /// PLCSIM instance this worker created.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trust_certificate: bool,
    /// When going online asks for a password, show the tia-mcp password dialog to the person at the PC
    /// (ADR-0023; default false: `PASSWORD_REQUIRED`). The value never leaves the worker.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interactive_password: bool,
    /// Resolve the PLC, its configuration and the target only; do not go online (`changed:false`, current state).
    #[serde(default)]
    pub dry_run: bool,
}

/// `online.go_offline` params: end the online connection of the project with the PLC's CPU
/// (`OnlineProvider.GoOffline()`), whoever opened it. Nothing is sent to the device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OnlineGoOfflineParams {
    pub plc: String,
    /// Resolve the PLC only; do not go offline (`changed:false`, current state).
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `online.go_online` / `online.go_offline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OnlineStateChangeResult {
    pub plc: String,
    /// `OnlineProvider.State` before the call (snake case; null when unreadable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_state: Option<String>,
    /// `OnlineProvider.State` after the call (snake case: `online`, `offline`, ...).
    pub online_state: String,
    /// False when the project already was in the requested state (nothing was done).
    pub changed: bool,
}

// ---------------------------------------------------------------------------------------------
// TLS certificate of the target (ConnectionConfiguration.OnlineLegitimation)

/// Stable `TlsVerification.decision` values.
pub const TLS_TRUSTED_OWNED_PLCSIM: &str = "trusted_owned_plcsim";
pub const TLS_TRUSTED_ON_CONFIRMATION: &str = "trusted_on_confirmation";
pub const TLS_CONFIRMATION_REQUIRED: &str = "confirmation_required";

/// One certificate of a `TlsVerificationConfiguration` (`Certificates[].Certificate`, an X509 certificate).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TlsCertificateInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    /// SHA-1 thumbprint (hex), as X509Certificate2.Thumbprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// UTC, RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_before: Option<String>,
    /// UTC, RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after: Option<String>,
}

/// The target asked TIA to verify its TLS certificate (`TlsVerificationConfiguration`) and how the worker
/// answered. Passwords / credentials are never part of this: they are always refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TlsVerification {
    /// `Trusted` was selected.
    pub trusted: bool,
    /// `trusted_owned_plcsim` (a PLCSIM instance this worker created), `trusted_on_confirmation`
    /// (`trust_certificate:true`) or `confirmation_required` (left untrusted: the call is refused).
    pub decision: String,
    /// `TlsVerificationConfiguration.PlcName`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plc_name: Option<String>,
    /// `TlsVerificationConfiguration.VerificationInfo` (at most 500 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_info: Option<String>,
    /// At most 5 certificates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub certificates: Vec<TlsCertificateInfo>,
}

/// One element of the compare tree (flattened depth first).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CompareElement {
    /// `/`-joined left (offline) names from the root.
    pub path: String,
    /// `CompareResultState` member name in snake case (`objects_identical`, `objects_different`,
    /// `left_missing`, `right_missing`, `folder_contents_identical`, ...).
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `online.compare` result (`PlcSoftware.CompareToOnline()`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OnlineCompareResult {
    /// State of the root element.
    pub state: String,
    /// True when the root state is an "identical" state.
    pub identical: bool,
    /// Elements whose state is not identical (identical ones are omitted), at most [`ONLINE_MAX_ITEMS`].
    pub differences: Vec<CompareElement>,
    pub truncated: bool,
}

// ---------------------------------------------------------------------------------------------
// online.download

/// `online.download` params. Hardware and software of the PLC's device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OnlineDownloadParams {
    pub plc: String,
    pub target: OnlineTarget,
    /// Download the hardware configuration (default true).
    #[serde(default = "yes")]
    pub hardware: bool,
    /// Download the software (default true).
    #[serde(default = "yes")]
    pub software: bool,
    /// Allow stopping the CPU when the download asks for it (default false: the download is refused
    /// instead).
    #[serde(default)]
    pub stop_cpu: bool,
    /// Start the CPU after the download (default true).
    #[serde(default = "yes")]
    pub start_cpu: bool,
    /// Trust the TLS certificate the target presents (explicit confirmation; default false). Not needed
    /// for a PLCSIM instance this worker created. Without it a certificate question is `refused` and
    /// reported in `tls_verification`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trust_certificate: bool,
    /// When the download asks for a password (`DownloadPasswordConfiguration`, e.g. `PlcMasterSecretPassword`) or
    /// going online asks for one (`OnlinePasswordConfiguration`), show the tia-mcp password dialog to the person at
    /// the PC (ADR-0023; default false: refused, `password.outcome = required`). The value never leaves the worker.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interactive_password: bool,
    /// Resolve the configuration and target only; download nothing.
    #[serde(default)]
    pub dry_run: bool,
}

fn yes() -> bool {
    true
}

/// One `DownloadConfiguration` the download asked about and how the worker answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DownloadDecision {
    /// `pre` or `post`.
    pub phase: String,
    /// Configuration type name, e.g. `StopModules`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// What was selected (member name), `checked`, or `refused: <why>`.
    pub decision: String,
}

/// One `DownloadResultMessage` (flattened).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DownloadMessage {
    /// `success`, `information`, `warning`, `error`.
    pub state: String,
    pub message: String,
}

/// `online.download` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OnlineDownloadResult {
    /// True when the download ran and TIA reported no error.
    pub downloaded: bool,
    /// `DownloadResult.State` (`success`, `information`, `warning`, `error`); `not_run` for dry runs
    /// and refusals.
    pub state: String,
    pub errors: u32,
    pub warnings: u32,
    pub messages: Vec<DownloadMessage>,
    pub decisions: Vec<DownloadDecision>,
    /// Set when the target asked for something the worker never supplies (a password) or the
    /// download needed a CPU stop that was not allowed: the download was not done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// Set when the target asked to verify its TLS certificate (the last such question).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_verification: Option<TlsVerification>,
    /// Set when TIA asked for a password: the first question that stayed unanswered, else the last one. Kind and
    /// outcome only, never a value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<PasswordRequest>,
    /// Set when the download stopped AFTER TIA Portal had started to load the CPU (e.g. user credentials asked
    /// during the transfer and not given or not accepted): the CPU may hold a partial load. `downloaded` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<DownloadInterruption>,
    pub truncated: bool,
}

/// [`DownloadInterruption::hardware`] / `software`: the part was not part of this download.
pub const LOAD_NOT_REQUESTED: &str = "not_requested";
/// [`DownloadInterruption::hardware`] / `software`: TIA did not report it as loaded and did not say it was
/// skipped: it may be loaded, partly loaded or not loaded.
pub const LOAD_UNKNOWN: &str = "unknown";
/// [`DownloadInterruption::hardware`] / `software`: TIA reported this part as loaded before the interruption.
pub const LOAD_LOADED: &str = "loaded";
/// [`DownloadInterruption::hardware`] / `software`: the interruption came before this part was loaded.
pub const LOAD_NOT_LOADED: &str = "not_loaded";
/// [`DownloadInterruption::stage`]: TIA asked for a legitimation (password / user credentials) after the
/// pre-download checks had been answered, i.e. while it was loading the CPU.
pub const INTERRUPTED_LEGITIMATION: &str = "legitimation_during_transfer";
/// [`DownloadInterruption::stage`]: TIA failed after the pre-download checks had been answered.
pub const INTERRUPTED_TRANSFER: &str = "error_during_transfer";

/// What a download that stopped half way left on the CPU, as far as the worker can tell (ADR-0023 amendment
/// 2026-12-11). Never guessed: a part is `loaded` / `not_loaded` only when TIA said so (or the part was not
/// requested); otherwise `unknown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DownloadInterruption {
    /// [`INTERRUPTED_LEGITIMATION`] or [`INTERRUPTED_TRANSFER`].
    pub stage: String,
    /// [`LOAD_LOADED`], [`LOAD_NOT_LOADED`], [`LOAD_UNKNOWN`] or [`LOAD_NOT_REQUESTED`].
    pub hardware: String,
    /// Same values as `hardware`.
    pub software: String,
    /// Operating state of the target after the interruption, e.g. `run` / `stop` (PLCSIM Advanced: the
    /// instance's operating state); absent when it cannot be read (a real device: see TIA Portal, Online &
    /// diagnostics).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_state: Option<String>,
    /// The evidence, in words (which question came when, what TIA reported). No credential in it.
    pub reason: String,
}

// ---------------------------------------------------------------------------------------------
// Project online with the PLC (ADR-0026)

/// Hint of `PLC_ONLINE` (same text as `OnlineModeFailure.Hint` of the C# workers).
pub const PLC_ONLINE_HINT: &str = "ask the user before going offline (someone may be working online with this PLC). \
     Then go offline in TIA Portal (select the PLC, then Online > Go offline, or the toolbar button \"Go offline\"), or, \
     when the server runs with --mode online and the user agrees, call tia_online(action=go_offline, plc=<PLC>) with a \
     token from tia_server(action=issue_token); then repeat the same call. tia-mcp never takes offline on its own a PLC \
     that was put online outside it (ADR-0026)";

/// Message of `PLC_ONLINE` for `operation` on PLC `plc` (the C# workers append the TIA text when they have it).
pub fn plc_online_message(plc: &str, operation: &str) -> String {
    format!("PLC `{plc}` is connected online in TIA Portal: {operation} is not available in online mode")
}

/// [`DownloadDecision::kind`] of the decision that records the online state after a download (phase `post`).
pub const ONLINE_STATE_DECISION_KIND: &str = "OnlineProvider";
/// [`DownloadDecision::decision`]: the project was offline before the download and went offline again.
pub const ONLINE_STATE_WENT_OFFLINE: &str = "went offline (the project was offline before the download)";
/// [`DownloadDecision::decision`]: the project was online before the download (a person went online): kept online.
pub const ONLINE_STATE_KEPT_ONLINE: &str =
    "kept online (the project was online with the CPU before the download)";

// ---------------------------------------------------------------------------------------------
// Passwords typed by a person (ADR-0023)

/// [`PasswordRequest::outcome`]: typed by the person in the tia-mcp dialog and handed to TIA Portal.
pub const PASSWORD_ENTERED: &str = "entered";
/// [`PasswordRequest::outcome`]: no dialog was shown (`interactive_password` false), the question stayed unanswered.
pub const PASSWORD_REQUIRED: &str = "required";
/// [`PasswordRequest::outcome`]: the person pressed Cancel (or closed the dialog).
pub const PASSWORD_CANCELLED: &str = "cancelled";
/// [`PasswordRequest::outcome`]: nobody answered within [`PASSWORD_DIALOG_TIMEOUT_S`].
pub const PASSWORD_TIMED_OUT: &str = "timed_out";
/// [`PasswordRequest::outcome`]: the dialog could not be shown (no interactive desktop, e.g. a service session).
pub const PASSWORD_NO_DESKTOP: &str = "no_desktop";
/// [`PasswordRequest::outcome`]: TIA asked again after [`PASSWORD_MAX_PROMPTS`] dialogs (wrong password).
pub const PASSWORD_TOO_MANY: &str = "too_many_attempts";
/// [`PasswordRequest::outcome`]: TIA asked for a kind of credential tia-mcp does not answer (single sign-on, or a
/// question type it does not know).
pub const PASSWORD_UNSUPPORTED: &str = "unsupported";
/// [`PasswordRequest::outcome`]: the person entered credentials, TIA Portal / the PLC did not accept them (wrong
/// user name or password, or a user without the rights the operation needs): the operation ended with an error.
pub const PASSWORD_REJECTED: &str = "rejected";

/// Kind of the question of a PLC with user management and access control (UMAC):
/// `Online.Configurations.OnlineAuthenticationConfiguration`, raised by `ConnectionConfiguration.OnlineLegitimation`.
pub const KIND_ONLINE_AUTHENTICATION: &str = "OnlineAuthenticationConfiguration";

/// [`PasswordRequest::user_type`] / `offered` (`Online.Configurations.UserType` in snake case): no legitimation.
pub const USER_TYPE_NONE: &str = "none";
/// Anonymous user: no credentials; only on an explicit choice of the person in the dialog.
pub const USER_TYPE_ANONYMOUS: &str = "anonymous_user";
/// Global user (UMC): user name + password.
pub const USER_TYPE_GLOBAL: &str = "global_user";
/// Project user (user of the TIA project's user management): user name + password.
pub const USER_TYPE_PROJECT: &str = "project_user";
/// Single sign-on user: not supported by tia-mcp (shown, not selectable).
pub const USER_TYPE_SINGLE_SIGN_ON: &str = "single_sign_on_user";
/// Legacy legitimation with the access-level password only.
pub const USER_TYPE_PASSWORD_ONLY: &str = "password_only";
/// Every user type, in the order the dialog lists them.
pub const USER_TYPES: [&str; 6] = [
    USER_TYPE_PROJECT,
    USER_TYPE_GLOBAL,
    USER_TYPE_PASSWORD_ONLY,
    USER_TYPE_ANONYMOUS,
    USER_TYPE_NONE,
    USER_TYPE_SINGLE_SIGN_ON,
];
/// The tia-mcp password dialog closes itself after this many seconds without an answer.
pub const PASSWORD_DIALOG_TIMEOUT_S: u32 = 300;
/// At most this many password dialogs per call (a wrong password makes TIA ask again).
pub const PASSWORD_MAX_PROMPTS: u32 = 3;
/// `$/progress` message of the request while the tia-mcp password dialog is open (no secret in it).
pub const PASSWORD_PROGRESS_OPEN: &str = "password_prompt:open";
/// `$/progress` message of the request once the tia-mcp password dialog has closed.
pub const PASSWORD_PROGRESS_CLOSED: &str = "password_prompt:closed";

/// A password / credentials question of TIA Portal and how it was answered. Never carries a password value and
/// never a user name: for user credentials (UMAC) only the user TYPE the person chose and the types the PLC offered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PasswordRequest {
    /// Configuration type name, e.g. `PlcMasterSecretPassword`, `ModuleWriteAccessPassword`,
    /// `OnlineReadAccessPassword`, [`KIND_ONLINE_AUTHENTICATION`] (user credentials of a PLC with user management),
    /// or `PlcMasterSecretConfigurator` (hw.protect_plc_configuration).
    pub kind: String,
    /// `pre` / `post` (download configurations), `legitimation` (going online) or `protect`.
    pub phase: String,
    /// `entered`, `required`, `cancelled`, `timed_out`, `no_desktop`, `too_many_attempts`, `unsupported` or
    /// `rejected`.
    pub outcome: String,
    /// Dialogs shown during the call.
    pub prompts: u32,
    /// User credentials only: the user type the person chose in the dialog (one of [`USER_TYPES`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_type: Option<String>,
    /// User credentials only: the user types the PLC offered (`GetSupportedAuthenticationTypes()`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offered: Vec<String>,
}

impl PasswordRequest {
    /// A question without user types (every password question but [`KIND_ONLINE_AUTHENTICATION`]).
    pub fn new(kind: &str, phase: &str, outcome: &str, prompts: u32) -> Self {
        PasswordRequest {
            kind: kind.into(),
            phase: phase.into(),
            outcome: outcome.into(),
            prompts,
            user_type: None,
            offered: Vec::new(),
        }
    }

    /// True for a user-credentials question (user name + password, PLC with user management).
    pub fn is_user_credentials(&self) -> bool {
        self.kind == KIND_ONLINE_AUTHENTICATION
    }
}

impl PasswordRequest {
    /// The error of a question that stayed unanswered: `PASSWORD_CANCELLED` when the person cancelled or let the
    /// dialog time out, else `PASSWORD_REQUIRED`; `None` when the password was entered.
    pub fn error_code(&self) -> Option<crate::ErrorCode> {
        match self.outcome.as_str() {
            PASSWORD_ENTERED => None,
            PASSWORD_CANCELLED | PASSWORD_TIMED_OUT => Some(crate::ErrorCode::PasswordCancelled),
            _ => Some(crate::ErrorCode::PasswordRequired),
        }
    }
}

/// `hw.protect_plc_configuration` params: protect the PLC configuration data of a CPU with a password the person at
/// the PC types twice in the tia-mcp dialog (`PlcMasterSecretConfigurator.Protect` /
/// `ProtectAllPlcConfigurationWithPassword`, ADR-0023).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwProtectPlcConfigParams {
    /// CPU device item path (e.g. `Devices/PLC_1/PLC_1`).
    pub path: ObjectPath,
    /// `confidential` (default: the confidential PLC configuration data, `Protect`) or `all` (all PLC
    /// configuration data, `ProtectAllPlcConfigurationWithPassword`).
    #[serde(default = "scope_confidential")]
    pub scope: String,
    /// Must be true: the person types the new password in the tia-mcp dialog (otherwise `PASSWORD_REQUIRED`).
    #[serde(default)]
    pub interactive_password: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// `HwProtectPlcConfigParams::scope` values.
pub const PROTECT_SCOPE_CONFIDENTIAL: &str = "confidential";
pub const PROTECT_SCOPE_ALL: &str = "all";

fn scope_confidential() -> String {
    PROTECT_SCOPE_CONFIDENTIAL.to_owned()
}

/// `hw.protect_plc_configuration` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwProtectPlcConfigResult {
    pub changed: bool,
    pub path: ObjectPath,
    /// `PlcMasterSecretConfigurator.MasterSecretConfiguration` before the call, snake case (`without_password`,
    /// `with_password`, `with_password_all_data_protection`, `none`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// The same after the call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// The password question (kind `PlcMasterSecretConfigurator`, phase `protect`); absent for a dry run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<PasswordRequest>,
}

// ---------------------------------------------------------------------------------------------
// sim.* (PLCSIM Advanced runtime API)

/// One PLCSIM Advanced instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SimInstanceInfo {
    pub name: String,
    pub id: i32,
    /// `ECPUType` member name (e.g. `CPU1500_Unspecified`, `CPU1511`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_type: Option<String>,
    /// `EOperatingState` in snake case: `off`, `booting`, `stop`, `startup`, `run`, `freeze`,
    /// `shutting_down`, `hold`, `invalid_operating_state`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operating_state: Option<String>,
    /// `ECommunicationInterface` (`softbus`, `tcpip`, `none`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub communication_interface: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ip: Vec<String>,
    /// Created by this worker session (only those may be stopped).
    pub owned: bool,
}

/// `sim.status` result. `available: false` with `reason` when the runtime API is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SimStatusResult {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Runtime API version, e.g. `8.0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
    /// `ENetworkMode` in snake case (`softbus`, `tcpip_single_adapter`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_mode: Option<String>,
    /// Set while this worker has switched the global network mode (`sim.start` with `communication_interface`): the
    /// mode it restores when its last instance is stopped or the worker shuts down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_mode_to_restore: Option<String>,
    pub instances: Vec<SimInstanceInfo>,
}

/// Communication interface of a new PLCSIM Advanced instance (stable protocol strings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SimCommunicationInterface {
    /// PLCSIM Softbus (local only; TIA Portal PG/PC interface `PLCSIM`).
    Softbus,
    /// Local TCP/IP (TIA Portal PG/PC interface `Siemens PLCSIM Virtual Ethernet Adapter`).
    Tcpip,
}

/// `sim.start` params: register (if missing) and power on an instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimStartParams {
    pub instance: String,
    /// `ECPUType` member name for a new instance (default: unspecified S7-1500, the download sets it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_type: Option<String>,
    /// Power-on timeout in seconds (default 120, 10..=600).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u32>,
    /// `softbus` or `tcpip` (local TCP/IP through the Siemens PLCSIM Virtual Ethernet Adapter). Absent: the current
    /// global PLCSIM Advanced network mode is kept. A switch of that global mode is undone when the worker's last
    /// instance is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub communication_interface: Option<SimCommunicationInterface>,
    /// `tcpip` only: IPv4 address set on the instance's interface IE1 after power-on (not retentive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    /// `tcpip` only, with `ip`: subnet mask (default 255.255.255.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subnet_mask: Option<String>,
    /// Start from empty memory: only for an instance this call registers, its PLCSIM Advanced storage folder
    /// (program and retentive data persisted from an earlier registration under the same name) is cleaned before
    /// power-on. Refused (`VALIDATION_FAILED`) for an instance that is already registered: the memory of an instance
    /// not registered now is never erased.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fresh: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// `sim.start` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SimStartResult {
    pub changed: bool,
    /// The instance was registered by this call.
    pub created: bool,
    /// `fresh` was honoured: the storage of the newly registered instance was cleaned before power-on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fresh_storage: bool,
    pub instance: SimInstanceInfo,
}

/// `sim.stop` params: power off and unregister an instance this worker created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimStopParams {
    pub instance: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// `sim.read_tags` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimReadTagsParams {
    pub instance: String,
    /// PLC tag names as the runtime lists them (e.g. `Start`, `"DB_1".Value`), 1..=200.
    pub names: Vec<String>,
}

/// One tag value. `value` is a JSON bool / number / string by `data_type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SimTagValue {
    pub name: String,
    /// `EPrimitiveDataType` in snake case (`bool`, `int16`, `float`, ...).
    pub data_type: String,
    pub value: Value,
}

/// `sim.read_tags` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SimReadTagsResult {
    pub values: Vec<SimTagValue>,
}

/// One value to write.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimTagWrite {
    pub name: String,
    /// JSON bool / number / string; converted to the tag's primitive type.
    pub value: Value,
}

/// `sim.write_tags` params.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimWriteTagsParams {
    pub instance: String,
    /// 1..=200 values, written in order.
    pub values: Vec<SimTagWrite>,
    #[serde(default)]
    pub dry_run: bool,
}

/// `sim.write_tags` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SimWriteTagsResult {
    pub changed: bool,
    pub written: Vec<SimTagValue>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn target_json_and_canonical() {
        let t: OnlineTarget =
            serde_json::from_value(json!({"kind":"plcsim","instance":"tia-mcp-sim"})).unwrap();
        assert_eq!(t.canonical(), "plcsim:tia-mcp-sim");
        let d: OnlineTarget = serde_json::from_value(
            json!({"kind":"device","ip":"192.168.0.10","pn_name":"plc1","pc_interface":"Intel NIC"}),
        )
        .unwrap();
        assert_eq!(d.canonical(), "device:192.168.0.10/plc1@Intel NIC");
        assert!(serde_json::from_value::<OnlineTarget>(json!({"kind":"plcsim"})).is_err());
        assert!(
            serde_json::from_value::<OnlineTarget>(json!({"kind":"plcsim","instance":"a","password":"x"}))
                .is_err()
        );
        assert!(serde_json::from_value::<OnlineTarget>(json!({"kind":"device","ip":"1.2.3.4"})).is_err());
    }

    #[test]
    fn download_defaults() {
        let p: OnlineDownloadParams =
            serde_json::from_value(json!({"plc":"PLC_1","target":{"kind":"plcsim","instance":"s"}})).unwrap();
        assert!(p.hardware && p.software && p.start_cpu && !p.stop_cpu && !p.dry_run);
        assert!(!p.trust_certificate);
        let c: OnlineCompareParams =
            serde_json::from_value(json!({"plc":"PLC_1","target":{"kind":"plcsim","instance":"s"}})).unwrap();
        assert!(!c.trust_certificate);
        // false is not serialized (old workers keep accepting the params); true is.
        assert!(
            serde_json::to_value(&c)
                .unwrap()
                .get("trust_certificate")
                .is_none()
        );
        let t: OnlineCompareParams = serde_json::from_value(
            json!({"plc":"PLC_1","target":{"kind":"plcsim","instance":"s"},"trust_certificate":true}),
        )
        .unwrap();
        assert_eq!(serde_json::to_value(&t).unwrap()["trust_certificate"], true);
    }

    #[test]
    fn tls_verification_json() {
        let v: TlsVerification = serde_json::from_value(json!({
            "trusted": false, "decision": TLS_CONFIRMATION_REQUIRED, "plc_name": "PLC_1",
            "certificates": [{"subject": "CN=PLC_1", "thumbprint": "AB12"}]
        }))
        .unwrap();
        assert!(!v.trusted && v.verification_info.is_none());
        assert_eq!(v.certificates[0].subject.as_deref(), Some("CN=PLC_1"));
        let r: OnlineDownloadResult = serde_json::from_value(json!({
            "downloaded": false, "state": "not_run", "errors": 0, "warnings": 0, "messages": [],
            "decisions": [], "truncated": false
        }))
        .unwrap();
        assert!(r.tls_verification.is_none());
        assert!(r.interrupted.is_none());
    }

    /// ADR-0023 amendment 2026-12-11: a download stopped half way says what it left, and the CPU's access control
    /// travels as a stable string.
    #[test]
    fn interruption_and_access_control_json() {
        let r: OnlineDownloadResult = serde_json::from_value(json!({
            "downloaded": false, "state": "error", "errors": 1, "warnings": 0, "messages": [], "decisions": [],
            "truncated": false,
            "interrupted": {"stage": INTERRUPTED_LEGITIMATION, "hardware": LOAD_UNKNOWN, "software": LOAD_NOT_LOADED,
                            "cpu_state": "stop", "reason": "user credentials asked during the transfer"}
        }))
        .unwrap();
        let i = r.interrupted.as_ref().unwrap();
        assert_eq!(
            (i.hardware.as_str(), i.software.as_str(), i.cpu_state.as_deref()),
            (LOAD_UNKNOWN, LOAD_NOT_LOADED, Some("stop"))
        );
        let cfg = |a: Option<&str>| {
            let mut v = json!({"plc": "PLC_1", "device": "Devices/D", "cpu": "Devices/D/CPU", "nodes": [], "modes": []});
            if let Some(a) = a {
                v["access_control"] = json!(a);
            }
            serde_json::from_value::<OnlineConfigResult>(v).unwrap()
        };
        assert!(!cfg(None).access_control_enabled());
        assert!(!cfg(Some(ACCESS_CONTROL_DISABLED)).access_control_enabled());
        assert!(cfg(Some("enabled_with_access_control")).access_control_enabled());
    }

    /// No password / credential value anywhere in the online protocol (SPEC §9.6, ADR-0023): the only property
    /// that names a password is the boolean `interactive_password` (ask the person at the PC); results carry
    /// only the [`PasswordRequest`] outcome.
    #[test]
    fn no_password_fields() {
        fn walk(v: &Value, schema: &str) {
            match v {
                Value::Object(m) => {
                    if let Some(Value::Object(props)) = m.get("properties") {
                        for (name, p) in props {
                            let lower = name.to_lowercase();
                            if lower.contains("password") || lower.contains("secret") {
                                assert!(
                                    name == "interactive_password" && p["type"] == "boolean"
                                        || name == "password" && p.to_string().contains("PasswordRequest"),
                                    "{schema}: property `{name}` = {p}"
                                );
                            }
                        }
                    }
                    m.values().for_each(|c| walk(c, schema));
                }
                Value::Array(a) => a.iter().for_each(|c| walk(c, schema)),
                _ => {}
            }
        }
        for (name, schema) in [
            (
                "download",
                serde_json::to_value(schemars::schema_for!(OnlineDownloadParams)),
            ),
            (
                "compare",
                serde_json::to_value(schemars::schema_for!(OnlineCompareParams)),
            ),
            (
                "sim_start",
                serde_json::to_value(schemars::schema_for!(SimStartParams)),
            ),
            (
                "sim_write",
                serde_json::to_value(schemars::schema_for!(SimWriteTagsParams)),
            ),
            (
                "protect",
                serde_json::to_value(schemars::schema_for!(HwProtectPlcConfigParams)),
            ),
            (
                "download_result",
                serde_json::to_value(schemars::schema_for!(OnlineDownloadResult)),
            ),
            (
                "protect_result",
                serde_json::to_value(schemars::schema_for!(HwProtectPlcConfigResult)),
            ),
            (
                "password_request",
                serde_json::to_value(schemars::schema_for!(PasswordRequest)),
            ),
        ] {
            let schema = schema.unwrap();
            walk(&schema, name);
            // PasswordRequest has exactly kind / phase / outcome / prompts, and for user credentials (ADR-0023
            // amendment 2026-12-11) the chosen user TYPE and the offered types: no value field, no user name.
            if name == "password_request" {
                let props: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
                assert_eq!(
                    props,
                    ["kind", "offered", "outcome", "phase", "prompts", "user_type"]
                );
                for p in &props {
                    assert!(
                        !p.contains("name") && !p.contains("value") && !p.contains("secret"),
                        "{p}"
                    );
                }
            }
        }
        // A password value is not a field: unknown fields are refused.
        assert!(
            serde_json::from_value::<OnlineDownloadParams>(json!({
                "plc": "PLC_1", "target": {"kind": "plcsim", "instance": "s"}, "password": "x"
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<HwProtectPlcConfigParams>(
                json!({"path": "Devices/P/P", "password": "x"})
            )
            .is_err()
        );
    }

    #[test]
    fn interactive_password_flag_and_outcomes() {
        let p: OnlineDownloadParams =
            serde_json::from_value(json!({"plc":"PLC_1","target":{"kind":"plcsim","instance":"s"}})).unwrap();
        assert!(!p.interactive_password);
        assert!(
            serde_json::to_value(&p)
                .unwrap()
                .get("interactive_password")
                .is_none()
        );
        let c: OnlineCompareParams = serde_json::from_value(
            json!({"plc":"PLC_1","target":{"kind":"plcsim","instance":"s"},"interactive_password":true}),
        )
        .unwrap();
        assert_eq!(serde_json::to_value(&c).unwrap()["interactive_password"], true);
        let q = |outcome: &str| PasswordRequest::new("PlcMasterSecretPassword", "pre", outcome, 1);
        assert_eq!(q(PASSWORD_ENTERED).error_code(), None);
        // User credentials: type and offered types only; a rejected login is PASSWORD_REQUIRED.
        let mut u = PasswordRequest::new(KIND_ONLINE_AUTHENTICATION, "legitimation", PASSWORD_REJECTED, 1);
        u.user_type = Some(USER_TYPE_PROJECT.into());
        u.offered = vec![USER_TYPE_PROJECT.into(), USER_TYPE_ANONYMOUS.into()];
        assert!(u.is_user_credentials() && !q(PASSWORD_ENTERED).is_user_credentials());
        assert_eq!(u.error_code(), Some(crate::ErrorCode::PasswordRequired));
        let j = serde_json::to_value(&u).unwrap();
        assert_eq!(j["user_type"], USER_TYPE_PROJECT);
        assert_eq!(j["offered"], json!(["project_user", "anonymous_user"]));
        let plain = serde_json::to_value(q(PASSWORD_ENTERED)).unwrap();
        assert!(plain.get("user_type").is_none() && plain.get("offered").is_none());
        let back: PasswordRequest = serde_json::from_value(
            json!({"kind":"PlcMasterSecretPassword","phase":"pre","outcome":"entered","prompts":1}),
        )
        .unwrap();
        assert_eq!(back, q(PASSWORD_ENTERED));
        assert_eq!(
            q(PASSWORD_CANCELLED).error_code(),
            Some(crate::ErrorCode::PasswordCancelled)
        );
        assert_eq!(
            q(PASSWORD_TIMED_OUT).error_code(),
            Some(crate::ErrorCode::PasswordCancelled)
        );
        for o in [
            PASSWORD_REQUIRED,
            PASSWORD_NO_DESKTOP,
            PASSWORD_TOO_MANY,
            PASSWORD_UNSUPPORTED,
        ] {
            assert_eq!(q(o).error_code(), Some(crate::ErrorCode::PasswordRequired), "{o}");
        }
        let h: HwProtectPlcConfigParams = serde_json::from_value(json!({"path":"Devices/P/P"})).unwrap();
        assert_eq!(h.scope, PROTECT_SCOPE_CONFIDENTIAL);
        assert!(!h.interactive_password && !h.dry_run);
    }
}
