//! Proposing `attach` instead of a second TIA Portal (ADR-0027 amendment 2026-12-10).
//!
//! A TIA Portal the server launched with its user interface is never closed when the server ends, so a new
//! server often starts while that instance (or one the person opened) still runs. Two places point the agent
//! to `tia_session(action=list_running)` / `tia_session(action=attach, pid=...)`:
//! * `tia_session(action=launch)` asks `session.list_running` first; when a TIA Portal with user interface
//!   already runs, the launch still happens, but the result carries the warning `TIA_ALREADY_RUNNING` and an
//!   attach hint per instance;
//! * every `NOT_CONNECTED` of an action that needs a connection gets a hint naming list_running / attach as
//!   well as launch.

use serde_json::Value;
use tia_protocol::methods::rpc;
use tia_protocol::{EmptyParams, ErrorCode, ProcessMode, RunningProcess, Warning};
use tia_supervisor::WorkerConnection;

use crate::core::rpc_call;
use crate::respond::{ToolOutput, ToolResult};

/// Warning code of a launch while a TIA Portal with user interface already runs.
pub const TIA_ALREADY_RUNNING: &str = "TIA_ALREADY_RUNNING";

/// At most this many running instances are named in the hints.
const MAX_NAMED: usize = 5;

/// Hint of a `NOT_CONNECTED` outside the connection actions.
pub const NOT_CONNECTED_HINT: &str = "this server is not connected to TIA Portal. If TIA Portal is already open (for \
     example left open by an earlier tia-mcp server: a TIA Portal with user interface is never closed by tia-mcp), \
     tia_session(action=list_running) lists it and tia_session(action=attach, pid=<pid>) connects to it; otherwise \
     tia_session(action=launch) starts one";

/// Hint of a call after the TIA Portal of the session exited (closed by the person or crashed; ADR-0019 amendment
/// 2026-12-14): the worker forgets that session by itself.
pub const TIA_EXITED_HINT: &str = "the TIA Portal of this session is gone (closed or crashed; changes not saved there \
     are lost): tia_session(action=launch) starts a new one, or tia_session(action=attach, pid=<pid>) connects to \
     another running one; no disconnect is needed";

/// Text the worker puts in the message of every call after its TIA Portal exited.
pub const TIA_EXITED_MARK: &str = " exited (closed or crashed)";

/// Text the worker puts in the message of a call after the connection was lost while TIA Portal still runs.
pub const CONNECTION_LOST_MARK: &str = " was lost, but its process still runs";

/// Hint of a lost connection whose TIA Portal process still runs (ADR-0019 amendment 2026-12-14): attaching to the
/// same pid connects again and keeps the session (a TIA Portal this server launched stays owned by it).
pub fn connection_lost_hint(pid: Option<u32>) -> String {
    let pid = pid.map_or_else(|| "<pid>".to_owned(), |p| p.to_string());
    format!(
        "the connection to TIA Portal pid {pid} was lost but its process still runs: \
         tia_session(action=attach, pid={pid}) connects to it again and keeps the session; \
         tia_session(action=disconnect) would close a TIA Portal this server launched (save there first)"
    )
}

/// The pid in a worker message "... TIA Portal pid N ...".
fn pid_in(message: &str) -> Option<u32> {
    let rest = &message[message.find("pid ")? + 4..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The running TIA Portal instances WITH user interface (empty when the worker cannot tell).
pub(crate) async fn running_ui(w: &dyn WorkerConnection) -> Vec<RunningProcess> {
    match rpc_call::<rpc::SessionListRunning>(w, &EmptyParams {}).await {
        Ok(r) => r
            .processes
            .into_iter()
            .filter(|p| p.mode == ProcessMode::Ui)
            .collect(),
        Err(e) => {
            tracing::debug!("list_running before launch failed: {}", e.message);
            Vec::new()
        }
    }
}

/// The launch result, with `TIA_ALREADY_RUNNING` and one attach hint per instance that ran before it.
pub(crate) fn launch_output(data: Value, before: &[RunningProcess]) -> ToolOutput {
    let mut out = ToolOutput::new(data);
    if before.is_empty() {
        return out;
    }
    let named: Vec<String> = before
        .iter()
        .take(MAX_NAMED)
        .map(|p| match &p.project_path {
            Some(path) => format!("pid {} ({path})", p.pid),
            None => format!("pid {} (no project open)", p.pid),
        })
        .collect();
    out.warnings.push(Warning {
        code: TIA_ALREADY_RUNNING.into(),
        message: format!(
            "a TIA Portal with user interface was already running: {}; a further instance was started. To work in \
             the running one instead, connect to it with tia_session(action=attach, pid=<pid>)",
            named.join(", ")
        ),
    });
    for p in before.iter().take(MAX_NAMED) {
        out.next_hints.push(format!(
            "tia_session(action=attach, pid={}) connects to the TIA Portal that was already running{}",
            p.pid,
            p.project_path
                .as_ref()
                .map(|x| format!(" with {x}"))
                .unwrap_or_default()
        ));
    }
    out
}

/// Actions that make or list the connection themselves: their `NOT_CONNECTED` keeps its own hint.
fn is_connection_action(tool: &str, action: &str) -> bool {
    tool == "tia_session"
        && matches!(
            action,
            "launch" | "attach" | "list_running" | "disconnect" | "status"
        )
}

/// A `NOT_CONNECTED` of an action that needs a connection: point to list_running / attach as well as launch.
/// The refusal of a stopping server keeps its own hint.
pub(crate) fn on_result(tool: &str, args: &Value, r: ToolResult) -> ToolResult {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    match r {
        Err(mut e)
            if e.code == ErrorCode::NotConnected
                && !is_connection_action(tool, action)
                && !e.message.starts_with("tia-mcp is stopping") =>
        {
            e.hint = Some(if e.message.contains(TIA_EXITED_MARK) {
                TIA_EXITED_HINT.to_owned()
            } else if e.message.contains(CONNECTION_LOST_MARK) {
                connection_lost_hint(pid_in(&e.message))
            } else {
                NOT_CONNECTED_HINT.to_owned()
            });
            Err(e)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::respond::ToolError;
    use serde_json::json;

    fn proc(pid: u32, project: Option<&str>) -> RunningProcess {
        RunningProcess {
            pid,
            project_path: project.map(str::to_owned),
            mode: ProcessMode::Ui,
        }
    }

    #[test]
    fn launch_without_running_instances_is_unchanged() {
        let out = launch_output(json!({"connected": true}), &[]);
        assert!(out.warnings.is_empty() && out.next_hints.is_empty());
    }

    #[test]
    fn launch_names_every_running_instance_and_proposes_attach() {
        let out = launch_output(
            json!({"connected": true}),
            &[proc(77, Some(r"C:\p\Plant.ap21")), proc(78, None)],
        );
        assert_eq!(out.warnings.len(), 1);
        let w = &out.warnings[0];
        assert_eq!(w.code, TIA_ALREADY_RUNNING);
        assert!(
            w.message.contains("pid 77 (C:\\p\\Plant.ap21)")
                && w.message.contains("pid 78 (no project open)"),
            "{}",
            w.message
        );
        assert_eq!(out.next_hints.len(), 2);
        assert!(out.next_hints[0].contains("tia_session(action=attach, pid=77)"));
        assert!(out.next_hints[0].contains("Plant.ap21"));
        assert!(out.next_hints[1].contains("pid=78"));
    }

    #[test]
    fn lost_connection_with_tia_alive_points_to_attach_by_pid() {
        let lost = Err(ToolError::new(
            ErrorCode::NotConnected,
            "the connection to TIA Portal pid 4242 was lost, but its process still runs",
        ));
        let h = on_result("tia_blocks", &json!({"action":"list"}), lost)
            .unwrap_err()
            .hint
            .unwrap();
        assert!(h.contains("tia_session(action=attach, pid=4242)"), "{h}");
        assert_eq!(pid_in("x pid 17, y"), Some(17));
        assert_eq!(pid_in("no number"), None);
        assert!(connection_lost_hint(None).contains("pid=<pid>"));
    }

    #[test]
    fn not_connected_points_to_attach_except_for_connection_actions_and_a_stop() {
        let nc = || {
            Err(ToolError::new(
                ErrorCode::NotConnected,
                "not connected to TIA Portal",
            ))
        };
        let e = on_result("tia_blocks", &json!({"action":"list"}), nc()).unwrap_err();
        let h = e.hint.unwrap();
        assert!(
            h.contains("list_running") && h.contains("action=attach") && h.contains("action=launch"),
            "{h}"
        );
        let e = on_result("tia_session", &json!({"action":"open_project"}), nc()).unwrap_err();
        assert!(e.hint.unwrap().contains("action=attach"));
        let e = on_result("tia_session", &json!({"action":"attach"}), nc()).unwrap_err();
        assert!(e.hint.is_none(), "attach keeps its own error");
        let stopping = Err(
            ToolError::new(ErrorCode::NotConnected, "tia-mcp is stopping (stdin_closed)")
                .with_hint("restart"),
        );
        let e = on_result("tia_blocks", &json!({"action":"list"}), stopping).unwrap_err();
        assert_eq!(e.hint.as_deref(), Some("restart"));
        let other = Err(ToolError::new(ErrorCode::NotFound, "x"));
        assert!(
            on_result("tia_blocks", &json!({}), other)
                .unwrap_err()
                .hint
                .is_none()
        );
        assert!(on_result("tia_blocks", &json!({}), Ok(ToolOutput::new(json!({})))).is_ok());
    }
}
