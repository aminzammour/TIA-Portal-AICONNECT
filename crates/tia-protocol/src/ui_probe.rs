//! `$/probe_ui`: the supervisor's out-of-band look at the windows of TIA Portal while a request is
//! in flight (AC-021, `docs/worker-protocol.md` §7).
//!
//! Openness has no API that reports a modal dialog or the first-connection approval prompt, and a
//! call blocked by either never returns. The worker therefore answers `$/probe_ui` on its stdin
//! reader thread, *outside* the single Openness thread (which may be the one that is stuck), with the
//! raw list of visible top-level windows of the TIA Portal processes. It never touches Openness
//! objects and never clicks anything. The supervisor (Rust) decides what the windows mean.
//!
//! `$/probe_ui` is a request (it has an id and a response) but, like `$/cancel`, it is not part of
//! the method table: it needs no capability, no hello gate on the TIA side and is never queued.
//! A worker advertises it with [`FEATURE_UI_PROBE`] in `worker.hello.features`; the supervisor
//! never sends it to a worker that does not.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Supervisor → worker request (with id), answered with [`UiProbeResult`] out of band.
pub const PROBE_UI: &str = "$/probe_ui";
/// `worker.hello.features` entry of a worker that answers [`PROBE_UI`].
pub const FEATURE_UI_PROBE: &str = "ui_probe";

/// Params of `$/probe_ui`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UiProbeParams {
    /// Method of the request that is in flight (for the worker log only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
}

/// Result of `$/probe_ui`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UiProbeResult {
    /// Pid of the TIA Portal process the session targets (connected, being launched or attached),
    /// when the worker knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_pid: Option<u32>,
    /// Visible top-level windows of TIA Portal processes (all of them when `session_pid` is
    /// unknown), in enumeration order, bounded by the worker (at most [`MAX_PROBE_WINDOWS`]).
    #[serde(default)]
    pub windows: Vec<UiWindow>,
}

/// Upper bound on [`UiProbeResult::windows`].
pub const MAX_PROBE_WINDOWS: usize = 64;

/// One visible top-level window, as the OS reports it (no interpretation).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UiWindow {
    pub pid: u32,
    /// Process name without extension (e.g. `Siemens.Automation.Portal`).
    pub process: String,
    /// Window caption (may be empty).
    #[serde(default)]
    pub title: String,
    /// Win32 window class name (`#32770` is the standard dialog class).
    #[serde(default)]
    pub class_name: String,
    /// The window has an owner window.
    #[serde(default)]
    pub owned: bool,
    /// The owner window is disabled: the usual sign of a modal dialog over it.
    #[serde(default)]
    pub owner_disabled: bool,
    /// The window is the process's main window.
    #[serde(default)]
    pub main_window: bool,
    /// The window is enabled (a window disabled by a modal child is not).
    #[serde(default)]
    pub enabled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn probe_result_round_trips_and_defaults() {
        let r: UiProbeResult = serde_json::from_value(json!({
            "windows": [{"pid": 7, "process": "Siemens.Automation.Portal", "title": "x"}]
        }))
        .unwrap();
        assert_eq!(r.session_pid, None);
        assert_eq!(r.windows[0].pid, 7);
        assert!(!r.windows[0].owner_disabled);
        let back = serde_json::to_value(&r).unwrap();
        assert!(back.get("session_pid").is_none());
        assert_eq!(
            UiProbeParams::default(),
            serde_json::from_value(json!({})).unwrap()
        );
        assert!(serde_json::from_value::<UiProbeParams>(json!({"bogus": 1})).is_err());
    }
}
