//! `ui.show_in_editor` (`docs/worker-protocol.md` §6.5): open an object of the open project in
//! the editor of the TIA Portal user interface (ADR-0018).
//!
//! Openness members (V21 inventory): `PlcBlock`, `PlcTagTable`, `PlcType`, `PlcWatchTable`,
//! `PlcForceTable` `.ShowInEditor()` (`IShowable`), `Device.ShowInEditor()` /
//! `Device.ShowInEditor(HW.View)` and `ProjectBase.ShowHwEditor(HW.View)`. The call changes nothing
//! in the project (class R); it needs a session with a user interface (launched with `ui: true` or
//! attached to a TIA Portal with UI), else `UNSUPPORTED_BY_API` with `details.reason = "no_ui"`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::path::ObjectPath;

/// Hardware editor view (`Siemens.Engineering.HW.View`: `Device`, `Network`, `Topology`), as a
/// stable string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HwView {
    Device,
    Network,
    Topology,
}

impl HwView {
    pub const fn as_str(self) -> &'static str {
        match self {
            HwView::Device => "device",
            HwView::Network => "network",
            HwView::Topology => "topology",
        }
    }
}

/// What `ui.show_in_editor` opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShownKind {
    Block,
    TagTable,
    PlcType,
    WatchTable,
    ForceTable,
    Device,
    /// `ProjectBase.ShowHwEditor(view)` (no `path`).
    HwEditor,
}

/// `ui.show_in_editor` params. With `path`: the object, or — when the object itself cannot be
/// shown (a tag, a device item, a block group member...) — its nearest showable ancestor (block,
/// tag table, PLC data type, watch / force table, device). Without `path`: the hardware editor of
/// the project in `view` (required then). `view` with a device path picks the editor view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowInEditorParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<ObjectPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<HwView>,
    /// Bring the TIA Portal window to the foreground afterwards (default true; Win32 on the TIA
    /// process window: Openness has no member for it, ADR-0018 amendment 2026-12-15).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<bool>,
}

/// Foreground state of the TIA Portal window around `ui.show_in_editor` (GetForegroundWindow:
/// the foreground window belongs to the session's TIA Portal process).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShowForeground {
    /// The caller asked to bring TIA Portal to the front.
    pub requested: bool,
    /// TIA Portal was in the foreground before the Openness call.
    pub before: bool,
    /// TIA Portal was in the foreground after the Openness call alone (before any Win32 step).
    pub after_show: bool,
    /// TIA Portal is in the foreground at the end.
    pub focused: bool,
    /// What put it there: `already`, `show_in_editor`, `set_foreground`, `attach_thread_input`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Why it is not in the front (Windows foreground lock, no window...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `ui.show_in_editor` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShowInEditorResult {
    /// Path of the object opened (the requested one or its showable ancestor); absent for
    /// [`ShownKind::HwEditor`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<ObjectPath>,
    pub kind: ShownKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<HwView>,
    /// TIA Portal is the foreground window after the call (absent when the worker does not know
    /// the TIA process).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<ShowForeground>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn views_and_kinds_are_stable_strings() {
        for (v, s) in [
            (HwView::Device, "device"),
            (HwView::Network, "network"),
            (HwView::Topology, "topology"),
        ] {
            assert_eq!(serde_json::to_value(v).unwrap(), json!(s));
            assert_eq!(v.as_str(), s);
        }
        assert_eq!(
            serde_json::to_value(ShownKind::TagTable).unwrap(),
            json!("tag_table")
        );
        assert!(serde_json::from_value::<HwView>(json!("Device")).is_err());
    }

    #[test]
    fn params_reject_unknown_fields() {
        assert!(serde_json::from_value::<ShowInEditorParams>(json!({"path":"PLC_1","x":1})).is_err());
        let p: ShowInEditorParams = serde_json::from_value(json!({})).unwrap();
        assert!(p.path.is_none() && p.view.is_none() && p.focus.is_none());
        let p: ShowInEditorParams = serde_json::from_value(json!({"path":"PLC_1","focus":false})).unwrap();
        assert_eq!(p.focus, Some(false));
    }

    #[test]
    fn result_carries_the_foreground_report() {
        let r: ShowInEditorResult = serde_json::from_value(json!({
            "shown": "PLC_1/Program blocks/B", "kind": "block", "focused": false,
            "foreground": {"requested": true, "before": false, "after_show": false, "focused": false,
                           "reason": "foreground lock"}
        }))
        .unwrap();
        assert_eq!(r.focused, Some(false));
        let f = r.foreground.as_ref().unwrap();
        assert!(f.requested && !f.focused && f.method.is_none());
        // Older workers send neither field.
        let r: ShowInEditorResult =
            serde_json::from_value(json!({"kind": "hw_editor", "view": "topology"})).unwrap();
        assert!(r.focused.is_none() && r.foreground.is_none());
    }
}
