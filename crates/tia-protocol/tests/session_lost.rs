//! ADR-0019 amendment 2026-12-14: additive status fields and the `session.close_project` result.

use serde_json::json;
use tia_protocol::{CloseProjectResult, SessionMode, SessionStatus};

#[test]
fn close_project_result_is_compatible_with_older_workers() {
    // An older worker (and a close that closed the project) answers `{}`.
    let r: CloseProjectResult = serde_json::from_value(json!({})).unwrap();
    assert_eq!(r, CloseProjectResult::default());
    assert_eq!(serde_json::to_value(&r).unwrap(), json!({}));
    let r: CloseProjectResult = serde_json::from_value(
        json!({"already_closed": true, "note": "`C:/p/P.ap21` was already closed in TIA Portal"}),
    )
    .unwrap();
    assert!(r.already_closed);
    assert!(r.note.unwrap().contains("already closed"));
}

#[test]
fn status_of_an_exited_tia_and_of_a_closed_project() {
    let st: SessionStatus = serde_json::from_value(json!({
        "connected": false, "mode": "launched", "tia_pid": 7, "ui": true,
        "degraded": true, "degraded_reason": "TIA Portal pid 7 exited (closed or crashed)", "tia_exited": true
    }))
    .unwrap();
    assert_eq!(st.mode, SessionMode::Launched);
    assert_eq!(st.tia_exited, Some(true));
    assert_eq!(st.degraded, Some(true));
    let st: SessionStatus = serde_json::from_value(json!({
        "connected": true, "mode": "attached", "tia_pid": 8, "project_closed_in_tia": "C:/p/P.ap21"
    }))
    .unwrap();
    assert!(st.project.is_none());
    assert_eq!(st.project_closed_in_tia.as_deref(), Some("C:/p/P.ap21"));
    // An older worker: none of the new fields, none serialized back.
    let st: SessionStatus = serde_json::from_value(json!({"connected": false, "mode": "none"})).unwrap();
    assert_eq!(
        serde_json::to_value(&st).unwrap(),
        json!({"connected": false, "mode": "none"})
    );
}
