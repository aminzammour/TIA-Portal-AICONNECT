//! Watchdog classification of a stuck request from the windows TIA Portal shows (AC-021).
//!
//! The worker answers `$/probe_ui` with the raw list of visible top-level windows of the TIA Portal
//! processes in scope (and of its own process). This module decides what they mean:
//!
//! * **Approval prompt** (`AWAITING_USER_APPROVAL`): a window whose title mentions Openness, or any
//!   blocking window while the request is a connection (`session.launch` / `session.attach`) — the
//!   first-connection access prompt is the documented dialog of that moment (docs/verified-facts.md).
//!   [VERIFY] the exact title / class of the V21 prompt with `scripts/t3-approval.ps1`.
//! * **Modal dialog** (`TIA_DIALOG_BLOCKED`): a dialog-class window (`#32770`) or a window whose owner
//!   is disabled (the usual shape of a modal dialog), reported with its title.
//! * Nothing of the above: a plain hang (`TIMEOUT`).
//!
//! Nothing here clicks, closes or answers a window: tia-mcp only reports.

use std::time::Duration;

use serde_json::{Value, json};
use tia_protocol::methods::{SESSION_ATTACH, SESSION_LAUNCH};
use tia_protocol::{ErrorCode, UiProbeResult, UiWindow};

use crate::error::CallError;

/// Hint of an `AWAITING_USER_APPROVAL` raised by the watchdog.
pub const APPROVAL_HINT: &str = "answer the TIA Portal Openness access prompt on this PC yourself (tia-mcp never clicks it), \
     or run scripts/openness-allowlist.ps1 once to allowlist the worker; the pending call then ends by itself \
     (tia_session(action=status) shows when the worker is ready again; restart=true gives up on it), then retry";
/// Hint of a `TIA_DIALOG_BLOCKED` raised by the watchdog.
pub const DIALOG_HINT: &str = "close the dialog in TIA Portal yourself (tia-mcp never clicks dialogs); the blocked \
     call then goes on and the worker becomes ready by itself (tia_session(action=status) shows it), then retry";

/// Win32 class name of the standard dialog box.
const DIALOG_CLASS: &str = "#32770";
/// Longest window title quoted in a message.
const MAX_TITLE_CHARS: usize = 200;

/// What blocks a request, according to the windows TIA Portal shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocker {
    /// The Openness first-connection access prompt (or a window that waits for the user while
    /// connecting).
    Approval { title: String, pid: u32 },
    /// A modal dialog.
    Dialog { title: String, pid: u32 },
}

impl Blocker {
    pub fn code(&self) -> ErrorCode {
        match self {
            Blocker::Approval { .. } => ErrorCode::AwaitingUserApproval,
            Blocker::Dialog { .. } => ErrorCode::TiaDialogBlocked,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Blocker::Approval { title, .. } | Blocker::Dialog { title, .. } => title,
        }
    }

    /// Short reason for the degraded state.
    pub fn reason(&self) -> String {
        match self {
            Blocker::Approval { title, .. } => format!("waiting for the Openness approval (\"{title}\")"),
            Blocker::Dialog { title, .. } => format!("modal TIA Portal dialog \"{title}\""),
        }
    }
}

/// `session.launch` and `session.attach` establish the Openness connection (approval moment).
pub fn is_connecting(method: &str) -> bool {
    method == SESSION_LAUNCH || method == SESSION_ATTACH
}

fn mentions_openness(w: &UiWindow) -> bool {
    w.title.to_ascii_lowercase().contains("openness")
}

fn is_blocking(w: &UiWindow) -> bool {
    w.class_name == DIALOG_CLASS || (w.owned && w.owner_disabled)
}

fn clean_title(t: &str) -> String {
    let t: String = t
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_TITLE_CHARS)
        .collect();
    let t = t.trim();
    if t.is_empty() {
        "(untitled window)".to_owned()
    } else {
        t.to_owned()
    }
}

/// Classify a probe result for a request of `method`. `worker_pid` is the worker's own process
/// (a window there is shown by Openness inside the worker and always counts).
pub fn classify(method: &str, probe: &UiProbeResult, worker_pid: u32) -> Option<Blocker> {
    let relevant = |w: &&UiWindow| w.pid == worker_pid || probe.session_pid.is_none_or(|p| p == w.pid);
    let windows: Vec<&UiWindow> = probe.windows.iter().filter(relevant).collect();
    if let Some(w) = windows.iter().find(|w| mentions_openness(w)) {
        return Some(Blocker::Approval {
            title: clean_title(&w.title),
            pid: w.pid,
        });
    }
    let blocking = windows
        .iter()
        .find(|w| is_blocking(w) || (w.pid == worker_pid && !w.title.trim().is_empty()))?;
    let (title, pid) = (clean_title(&blocking.title), blocking.pid);
    Some(if is_connecting(method) {
        Blocker::Approval { title, pid }
    } else {
        Blocker::Dialog { title, pid }
    })
}

/// Bounded summary of the probed windows for error details.
pub fn windows_detail(probe: &UiProbeResult) -> Value {
    Value::Array(
        probe
            .windows
            .iter()
            .take(16)
            .map(|w| {
                json!({
                    "pid": w.pid,
                    "process": w.process,
                    "title": clean_title(&w.title),
                    "class_name": w.class_name,
                    "owner_disabled": w.owner_disabled,
                })
            })
            .collect(),
    )
}

/// The error a request fails with when the watchdog found `blocker`.
pub fn blocker_error(
    method: &str,
    blocker: &Blocker,
    elapsed: Duration,
    at_deadline: bool,
    probe: &UiProbeResult,
) -> CallError {
    let elapsed_ms = elapsed.as_millis() as u64;
    let when = if at_deadline {
        format!("exceeded its watchdog ({elapsed_ms} ms)")
    } else {
        format!("has been blocked for {elapsed_ms} ms")
    };
    let (message, hint) = match blocker {
        Blocker::Approval { title, .. } => (
            format!(
                "`{method}` {when}: TIA Portal waits for the user in \"{title}\" (most likely the Openness access approval prompt)"
            ),
            APPROVAL_HINT,
        ),
        Blocker::Dialog { title, .. } => (
            format!("`{method}` {when} while TIA Portal shows the modal dialog \"{title}\""),
            DIALOG_HINT,
        ),
    };
    CallError::new(blocker.code(), message)
        .with_hint(hint)
        .with_retryable(true)
        .with_details(json!({
            "method": method,
            "elapsed_ms": elapsed_ms,
            "window_title": blocker.title(),
            "windows": windows_detail(probe),
            "watchdog": if at_deadline { "timeout" } else { "probe" },
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(pid: u32, title: &str, class: &str, owner_disabled: bool) -> UiWindow {
        UiWindow {
            pid,
            process: "Siemens.Automation.Portal".into(),
            title: title.into(),
            class_name: class.into(),
            owned: owner_disabled,
            owner_disabled,
            main_window: false,
            enabled: true,
        }
    }

    fn probe(session_pid: Option<u32>, windows: Vec<UiWindow>) -> UiProbeResult {
        UiProbeResult { session_pid, windows }
    }

    #[test]
    fn main_window_alone_is_not_blocking() {
        let mut main = win(10, "Siemens - C:\\p\\P.ap21", "HwndWrapper[x]", false);
        main.main_window = true;
        assert_eq!(
            classify("project.tree", &probe(Some(10), vec![main.clone()]), 1),
            None
        );
        assert_eq!(classify(SESSION_LAUNCH, &probe(None, vec![main]), 1), None);
        assert_eq!(classify("project.tree", &probe(None, vec![]), 1), None);
    }

    #[test]
    fn modal_dialog_of_the_session_process_blocks() {
        let p = probe(Some(10), vec![win(10, "Save changes?", "HwndWrapper[y]", true)]);
        assert_eq!(
            classify("plc.compile", &p, 1),
            Some(Blocker::Dialog {
                title: "Save changes?".into(),
                pid: 10
            })
        );
        let p = probe(Some(10), vec![win(10, "", DIALOG_CLASS, false)]);
        assert_eq!(
            classify("blocks.export", &p, 1).unwrap().title(),
            "(untitled window)"
        );
    }

    #[test]
    fn dialogs_of_other_tia_processes_are_ignored_when_the_session_pid_is_known() {
        let p = probe(Some(10), vec![win(11, "Other user's dialog", DIALOG_CLASS, true)]);
        assert_eq!(classify("plc.compile", &p, 1), None);
    }

    #[test]
    fn connecting_blocking_window_is_the_approval_prompt() {
        let p = probe(None, vec![win(12, "Some prompt", DIALOG_CLASS, false)]);
        let b = classify(SESSION_ATTACH, &p, 1).unwrap();
        assert_eq!(b.code(), ErrorCode::AwaitingUserApproval);
        assert_eq!(
            classify("project.tree", &p, 1).unwrap().code(),
            ErrorCode::TiaDialogBlocked
        );
    }

    #[test]
    fn openness_title_is_approval_on_any_method_and_worker_windows_count() {
        let p = probe(Some(10), vec![win(99, "TIA Portal Openness", "X", false)]);
        // pid 99 is neither the session process nor the worker: ignored.
        assert_eq!(classify("project.tree", &p, 1), None);
        let b = classify("project.tree", &p, 99).unwrap();
        assert_eq!(b.code(), ErrorCode::AwaitingUserApproval);
        // A titled window in the worker process blocks even without dialog markers.
        let p = probe(Some(10), vec![win(99, "Access", "X", false)]);
        assert_eq!(
            classify(SESSION_LAUNCH, &p, 99).unwrap().code(),
            ErrorCode::AwaitingUserApproval
        );
    }

    #[test]
    fn error_carries_title_hint_and_bounded_details() {
        let long = "x".repeat(1000);
        let p = probe(Some(10), vec![win(10, &format!("A\n{long}"), DIALOG_CLASS, true)]);
        let b = classify("plc.compile", &p, 1).unwrap();
        assert!(b.title().chars().count() <= MAX_TITLE_CHARS);
        assert!(!b.title().contains('\n'));
        let e = blocker_error("plc.compile", &b, Duration::from_millis(1500), true, &p);
        assert_eq!(e.code, ErrorCode::TiaDialogBlocked);
        assert!(e.retryable);
        assert!(e.message.contains("modal dialog \"A x"), "{}", e.message);
        assert!(e.hint.as_deref().unwrap().contains("never clicks"));
        let d = e.details.unwrap();
        assert_eq!(d["watchdog"], "timeout");
        assert_eq!(d["elapsed_ms"], 1500);
        let a = Blocker::Approval {
            title: "t".into(),
            pid: 1,
        };
        let e = blocker_error(SESSION_LAUNCH, &a, Duration::from_millis(10), false, &p);
        assert_eq!(e.code, ErrorCode::AwaitingUserApproval);
        assert!(e.hint.unwrap().contains("scripts/openness-allowlist.ps1"));
        assert!(a.reason().contains("approval"));
    }
}
