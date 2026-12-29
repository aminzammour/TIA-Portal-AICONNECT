//! Show objects in the TIA Portal user interface (ADR-0018): `tia_session(action=show_in_editor)`,
//! `tia_session(action=show_changes)` and the `show:true` option of the main block writes.
//!
//! The server remembers, per session, the objects that successful (non-dry-run) class-W writes
//! touched ([`WorkState::record_touched`]); `show_changes` opens the newest of them through the
//! worker method `ui.show_in_editor` (class R: nothing in the project changes). The worker opens
//! the object or its nearest showable ancestor (a tag → its table, a device item → its device), so
//! the recorded paths need no classification here. The list is cleared when the session switches
//! project (open / create / retrieve / close / disconnect / launch / attach) and on discard.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use tia_protocol::methods::rpc;
use tia_protocol::{ErrorCode, ObjectPath, SafetyClass, ShowInEditorParams, Warning};
use tia_supervisor::WorkerConnection;

use crate::catalog::ActionSpec;
use crate::core::{Core, rpc_call, to_value};
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::workcopy::WorkState;

/// Hint of `show_in_editor` / `show_changes`: there is no way to close an editor (V21 inventory:
/// `ShowInEditor` / `ShowHwEditor` only; docs/verified-facts.md, ADR-0018).
pub(crate) const NO_CLOSE_API: &str =
    "Openness offers no API to close an editor: close it in TIA Portal (tia-mcp automates no UI)";

/// Hint when TIA Portal could not be brought to the front (ADR-0018 amendment 2026-12-15).
pub(crate) const NOT_FOCUSED: &str = "the editor is open but TIA Portal is not the foreground window (Windows may \
     refuse it: foreground lock; the TIA Portal taskbar button then flashes): switch to TIA Portal to see it";

/// Objects remembered per session (newest kept).
pub(crate) const MAX_TOUCHED: usize = 100;
/// Editors opened by one `show_changes` / `show:true` at most.
pub(crate) const MAX_SHOW: usize = 10;
/// Editors opened automatically after one write at most (bulk / apply / refactor: the rest is listed).
pub(crate) const MAX_AUTO_SHOW: usize = 5;

/// Keys of the write result whose string value is the path of the changed object.
const RESULT_PATH_KEYS: &[&str] = &["path", "table"];
/// Keys of the write result whose array of strings lists changed objects.
const RESULT_LIST_KEYS: &[&str] = &["imported", "generated", "devices", "tables"];
/// Argument keys naming the target object when the result names none.
const ARG_PATH_KEYS: &[&str] = &["path", "table", "parent", "target"];

/// Paths of the objects a successful write changed (empty for actions that change no showable
/// object: reads, compiles, session actions, online, deletes).
pub(crate) fn touched_paths(row: &ActionSpec, args: &Value, data: &Value) -> Vec<String> {
    if row.class != SafetyClass::W
        || row.tool == "tia_session"
        || matches!(row.action, "compile" | "compile_hardware" | "lad_check_tia")
    {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let push = |out: &mut Vec<String>, v: &Value| {
        if let Some(s) = v.as_str()
            && !s.is_empty()
            && !out.iter().any(|o| o == s)
        {
            out.push(s.to_owned());
        }
    };
    for k in RESULT_PATH_KEYS {
        if let Some(v) = data.get(*k) {
            push(&mut out, v);
        }
    }
    let lists = RESULT_LIST_KEYS
        .iter()
        .copied()
        // `created` is a list of paths only for library instantiation (tag bulk lists names).
        .chain((row.tool == "tia_lib").then_some("created"));
    for k in lists {
        if let Some(Value::Array(a)) = data.get(k) {
            a.iter().for_each(|v| push(&mut out, v));
        }
    }
    if out.is_empty() {
        for k in ARG_PATH_KEYS {
            if let Some(v) = args.get(*k) {
                push(&mut out, v);
                break;
            }
        }
    }
    out
}

/// Paths a successful destructive action removed (its `path` argument).
pub(crate) fn removed_path(row: &ActionSpec, args: &Value) -> Option<String> {
    (row.class == SafetyClass::X && row.tool != "tia_session")
        .then(|| args.get("path").and_then(Value::as_str).map(str::to_owned))
        .flatten()
}

impl WorkState {
    /// Remember the objects of one successful write (newest last, no duplicates).
    pub(crate) fn record_touched(&mut self, paths: Vec<String>) {
        for p in &paths {
            if self.export_dirty.len() < 10_000 {
                self.export_dirty.insert(p.clone());
            }
        }
        for p in paths {
            self.touched.retain(|t| *t != p);
            self.touched.push_back(p);
        }
        while self.touched.len() > MAX_TOUCHED {
            self.touched.pop_front();
        }
    }

    pub(crate) fn forget_touched(&mut self, path: &str) {
        let prefix = format!("{path}/");
        self.touched.retain(|t| t != path && !t.starts_with(&prefix));
    }

    pub(crate) fn clear_touched(&mut self) {
        self.touched.clear();
    }

    /// Remembered objects, newest first.
    pub(crate) fn touched_newest_first(&self) -> Vec<String> {
        self.touched.iter().rev().cloned().collect()
    }
}

/// What [`show_paths`] opened: the shown entries (in `paths` order), per-path failures as warnings
/// and whether TIA Portal ended in the foreground (None: the last editor was not opened, or the
/// worker does not report it).
type Shown = (Vec<Value>, Vec<Warning>, Option<bool>);

/// One `ui.show_in_editor` per path, oldest first so that the newest ends as the active editor;
/// `focus` is asked only for the last one (ADR-0018 amendment 2026-12-15). A session without UI
/// fails the whole call at the first path.
async fn show_paths(w: &dyn WorkerConnection, paths: &[String], focus: bool) -> Result<Shown, ToolError> {
    let mut shown: Vec<Option<Value>> = vec![None; paths.len()];
    let mut warnings = Vec::new();
    let mut seen = BTreeSet::new();
    let mut focused = None;
    for (i, p) in paths.iter().enumerate().rev() {
        let path = match ObjectPath::parse(p) {
            Ok(x) => x,
            Err(e) => {
                warnings.push(not_shown(p, &format!("invalid path: {e}")));
                continue;
            }
        };
        let params = ShowInEditorParams {
            path: Some(path),
            view: None,
            focus: Some(focus && i == 0),
        };
        match rpc_call::<rpc::UiShowInEditor>(w, &params).await {
            Ok(r) => {
                if i == 0 {
                    focused = r.focused;
                }
                let key = r.shown.as_ref().map(ToString::to_string).unwrap_or_default();
                let mut v = to_value(&r);
                if let Value::Object(m) = &mut v {
                    // The foreground is reported once, by the caller (only the last call asked for it).
                    m.remove("focused");
                    if i != 0 {
                        m.remove("foreground");
                    }
                    m.insert("path".into(), json!(p));
                    if !seen.insert(key) {
                        m.insert("already_open".into(), json!(true));
                    }
                }
                shown[i] = Some(v);
            }
            Err(e) if is_fatal(&e) => return Err(e),
            Err(e) => warnings.push(not_shown(p, &format!("{:?}: {}", e.code, e.message))),
        }
    }
    // The newest path could not be opened: ask for the focus with the newest one that was (opening
    // it again only makes it the active editor).
    if focus
        && shown.first().is_some_and(Option::is_none)
        && let Some(last) = shown.iter().flatten().next()
        && let Some(path) = last
            .get("shown")
            .and_then(Value::as_str)
            .and_then(|s| ObjectPath::parse(s).ok())
    {
        let params = ShowInEditorParams {
            path: Some(path),
            view: None,
            focus: Some(true),
        };
        if let Ok(r) = rpc_call::<rpc::UiShowInEditor>(w, &params).await {
            focused = r.focused;
        }
    }
    warnings.reverse();
    Ok((shown.into_iter().flatten().collect(), warnings, focused))
}

/// Errors that make every further show pointless: no UI, no connection, no project, a dialog.
fn is_fatal(e: &ToolError) -> bool {
    matches!(
        e.code,
        ErrorCode::UnsupportedByApi
            | ErrorCode::UnsupportedOnVersion
            | ErrorCode::NotConnected
            | ErrorCode::NoProjectOpen
            | ErrorCode::TiaDialogBlocked
            | ErrorCode::Timeout
    )
}

fn not_shown(path: &str, why: &str) -> Warning {
    Warning {
        code: "NOT_SHOWN".into(),
        message: format!("`{path}` was not opened in the editor ({why})"),
    }
}

/// Callers listed by `show_in_editor` at most.
pub(crate) const MAX_USED_BY: usize = 20;
/// Time budget of the `used_by` lookup on a cached export set (it is skipped beyond).
const USED_BY_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

/// Where block `name` is used in `project`: calls, instance uses and instance DBs, one entry per
/// (block, network, kind), sorted; with the total before truncation.
pub(crate) fn used_by(project: &tia_analysis::Project, name: &str) -> Option<(Vec<Value>, usize)> {
    use tia_analysis::RefKind;
    project.block(name)?;
    let sym = tia_analysis::Symbol::parse(&format!("block:{name}"))?;
    let a = tia_analysis::Analysis::new(project);
    let mut rows: BTreeSet<(String, Option<u32>, &'static str)> = BTreeSet::new();
    for r in a.find_references(&sym) {
        let kind = match r.kind {
            RefKind::Call => "call",
            RefKind::Instance => "instance",
            RefKind::InstanceOf => "instance_db",
            _ => continue,
        };
        if r.location.unit != name {
            rows.insert((r.location.unit.clone(), r.location.network, kind));
        }
    }
    let total = rows.len();
    let list = rows
        .into_iter()
        .take(MAX_USED_BY)
        .map(|(block, network, kind)| {
            let mut v = json!({"block": block, "kind": kind});
            if let Some(n) = network {
                v["network"] = json!(n);
            }
            v
        })
        .collect();
    Some((list, total))
}

impl Core {
    /// Result of `tia_session(action=show_in_editor)`: the worker answer, a hint when TIA Portal
    /// could not be brought to the front, and for a block where it is used when this session holds
    /// an export set of its PLC (no TIA call; ADR-0018 amendment 2026-12-15).
    pub(crate) async fn show_in_editor_output(&self, r: tia_protocol::ShowInEditorResult) -> ToolOutput {
        let not_focused = r.focused == Some(false) && r.foreground.as_ref().is_some_and(|f| f.requested);
        let block = (r.kind == tia_protocol::ShownKind::Block)
            .then(|| r.shown.clone())
            .flatten();
        let mut out = ToolOutput::new(to_value(&r));
        if let Some(path) = block
            && let Some((list, total, source)) = self.used_by_cached(&path).await
            && let Value::Object(m) = &mut out.data
        {
            m.insert("used_by".into(), Value::Array(list));
            m.insert("used_by_total".into(), json!(total));
            m.insert("used_by_source".into(), source);
        }
        if not_focused {
            out = out.hint(NOT_FOCUSED);
        }
        out.hint(NO_CLOSE_API)
    }

    /// `used_by` of a block path from the newest cached export set of its PLC, within
    /// [`USED_BY_BUDGET`]; None without a set, for a block not in it, or past the budget.
    async fn used_by_cached(&self, path: &ObjectPath) -> Option<(Vec<Value>, usize, Value)> {
        let plc = path.segments().first()?.clone();
        let name = path.name().to_owned();
        let set = self
            .code
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .newest(&plc)?;
        let project = set.project.clone();
        let job = tokio::task::spawn_blocking(move || used_by(&project, &name));
        let (list, total) = tokio::time::timeout(USED_BY_BUDGET, job).await.ok()?.ok()??;
        let source = json!({
            "set_id": set.id,
            "created_at": set.created_at,
            "note": "from the export set this session already holds (no TIA call); changes made after it \
                     are not reflected: tia_code(action=find_references) gives the current answer",
        });
        Some((list, total, source))
    }

    /// Remember the objects of a successful write that ran its own flow (code patch, plan apply, invoke).
    pub(crate) async fn note_write(&self, row: &ActionSpec, args: &Value, data: &Value) {
        let mut st = self.work.lock().await;
        if let Some(p) = removed_path(row, args) {
            st.forget_touched(&p);
        }
        st.record_touched(touched_paths(row, args, data));
    }

    /// `tia_session(action=show_changes)`.
    pub(crate) async fn show_changes(
        &self,
        w: &dyn WorkerConnection,
        paths: Option<Vec<ObjectPath>>,
        limit: Option<u32>,
        focus: Option<bool>,
    ) -> ToolResult {
        let limit = limit
            .map_or(MAX_SHOW, |l| usize::try_from(l).unwrap_or(MAX_SHOW))
            .clamp(1, MAX_SHOW);
        let explicit = paths.is_some();
        let mut all: Vec<String> = match paths {
            Some(p) => p.iter().map(ToString::to_string).collect(),
            None => self.work.lock().await.touched_newest_first(),
        };
        let mut seen = BTreeSet::new();
        all.retain(|p| seen.insert(p.clone()));
        if all.is_empty() {
            return Ok(ToolOutput::new(json!({"shown": [], "total": 0})).hint(
                "no object was changed by this session yet; tia_session(action=show_in_editor, path=...) \
                 opens any block, tag table, PLC data type or device",
            ));
        }
        let total = all.len();
        let pick: Vec<String> = all.into_iter().take(limit).collect();
        let (shown, warnings, focused) = show_paths(w, &pick, focus.unwrap_or(true)).await?;
        let mut out = ToolOutput::new(json!({
            "shown": shown,
            "total": total,
            "source": if explicit { "paths" } else { "session_changes" },
        }));
        if let (Some(f), Value::Object(m)) = (focused, &mut out.data) {
            m.insert("focused".into(), json!(f));
        }
        out.warnings = warnings;
        if focused == Some(false) && focus != Some(false) {
            out = out.hint(NOT_FOCUSED);
        }
        if total > pick.len() {
            out = out.warn(
                "TRUNCATED",
                format!(
                    "{total} objects changed; only the {} newest were opened (limit {limit})",
                    pick.len()
                ),
            );
            out.truncated = true;
        }
        Ok(out)
    }

    /// ADR-0018: after a successful (non-dry-run) class-W write, open the changed objects in the
    /// TIA Portal editor — by default when the session has a user interface; `show:false` (per
    /// call) or `--no-auto-show` (server) turn it off. Never fails the write: the result gets
    /// `shown_in_editor` (bool), the opened paths (`shown_paths`), the changed objects beyond
    /// [`MAX_AUTO_SHOW`] (`not_shown_paths`) and, when nothing was opened, `shown_reason`.
    /// Independent of where the write went (working copy or original): it only needs the
    /// successful write and the object paths.
    pub(crate) async fn auto_show(
        &self,
        w: &dyn WorkerConnection,
        row: &ActionSpec,
        args: &Value,
        out: &mut ToolOutput,
    ) {
        if args.get("dry_run").and_then(Value::as_bool).unwrap_or(false) || !out.data.is_object() {
            return;
        }
        let paths = touched_paths(row, args, &out.data);
        if paths.is_empty() {
            return;
        }
        let wanted = args
            .get(crate::tools::SHOW_ARG)
            .and_then(Value::as_bool)
            .unwrap_or(self.cfg.auto_show);
        let ui = *self
            .ui_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let reason = if !wanted {
            Some(if args.get(crate::tools::SHOW_ARG).is_some() {
                "disabled by show:false"
            } else {
                "disabled by --no-auto-show"
            })
        } else if ui == Some(false) {
            Some(
                "no_ui: the TIA Portal of this session has no user interface (launch it with its user interface, the default, to see changes)",
            )
        } else {
            None
        };
        let (pick, rest) = paths.split_at(paths.len().min(MAX_AUTO_SHOW));
        let mut result = (false, Vec::<Value>::new(), reason.map(str::to_owned));
        let mut focused = None;
        if reason.is_none() {
            match show_paths(w, pick, true).await {
                Ok((shown, warnings, f)) => {
                    focused = f;
                    let opened: Vec<Value> = shown.iter().filter_map(|s| s.get("shown").cloned()).collect();
                    result = (
                        !opened.is_empty(),
                        opened,
                        (shown.is_empty())
                            .then(|| "no changed object could be opened (see warnings)".to_owned()),
                    );
                    out.warnings.extend(warnings);
                }
                Err(e) => {
                    if e.code == ErrorCode::UnsupportedByApi {
                        self.set_ui(Some(false));
                        result.2 = Some(format!("no_ui: {}", e.message));
                    } else {
                        result.2 = Some(format!("{:?}: {}", e.code, e.message));
                        out.warnings.push(Warning {
                            code: "NOT_SHOWN".into(),
                            message: format!(
                                "the write succeeded but nothing was opened in the editor ({:?}: {})",
                                e.code, e.message
                            ),
                        });
                    }
                }
            }
        }
        let (shown, opened, why) = result;
        if let Value::Object(m) = &mut out.data {
            m.insert("shown_in_editor".into(), json!(shown));
            if !opened.is_empty() {
                m.insert("shown_paths".into(), Value::Array(opened));
            }
            if let Some(f) = focused {
                m.insert("focused".into(), json!(f));
            }
            if !rest.is_empty() {
                m.insert("not_shown_paths".into(), json!(rest));
            }
            if let Some(r) = why {
                m.insert("shown_reason".into(), json!(r));
            }
        }
    }

    /// Take the `ui` flag of a session status (launch / attach / status result).
    pub(crate) fn note_ui(&self, status: &Value) {
        let connected = status.get("connected").and_then(Value::as_bool).unwrap_or(false);
        self.set_ui(if connected {
            status.get("ui").and_then(Value::as_bool)
        } else {
            None
        });
    }

    /// Whether the connected TIA Portal has a user interface (None = unknown / not connected).
    pub(crate) fn set_ui(&self, ui: Option<bool>) {
        *self
            .ui_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ui;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::lookup;

    fn row(tool: &str, action: &str) -> &'static ActionSpec {
        lookup(tool, action).unwrap_or_else(|| panic!("{tool}.{action}"))
    }

    #[test]
    fn touched_paths_per_result_shape() {
        let b = "PLC_1/Program blocks/B";
        assert_eq!(
            touched_paths(
                row("tia_blocks", "import_sd"),
                &json!({"plc":"PLC_1"}),
                &json!({"imported":[b]})
            ),
            [b]
        );
        assert_eq!(
            touched_paths(
                row("tia_blocks", "create_from_source"),
                &json!({"plc":"PLC_1"}),
                &json!({"generated":[b, "PLC_1/PLC data types/U"]})
            ),
            [b, "PLC_1/PLC data types/U"]
        );
        // Tag writes: the table from the arguments.
        let t = "PLC_1/PLC tags/T";
        assert_eq!(
            touched_paths(
                row("tia_tags", "create_tag"),
                &json!({"table":t,"name":"A"}),
                &json!({"changed":true,"tag":{"name":"A"}})
            ),
            [t]
        );
        assert_eq!(
            touched_paths(
                row("tia_tags", "import_table"),
                &json!({"plc":"PLC_1"}),
                &json!({"changed":true,"tables":[t],"table_name":"T"})
            ),
            [t]
        );
        // `created` is a path list only for library instantiation.
        assert_eq!(
            touched_paths(
                row("tia_lib", "instantiate"),
                &json!({"source":"Project library/Master copies/M"}),
                &json!({"changed":true,"created":[b]})
            ),
            [b]
        );
        assert_eq!(
            touched_paths(
                row("tia_tags", "create_table"),
                &json!({"plc":"PLC_1"}),
                &json!({"table":t})
            ),
            [t]
        );
        assert_eq!(
            touched_paths(
                row("tia_hw", "create_device"),
                &json!({"name":"D"}),
                &json!({"path":"Devices/D"})
            ),
            ["Devices/D"]
        );
        // Not recorded: reads, compile, session actions, deletes.
        assert!(touched_paths(row("tia_blocks", "compile"), &json!({"path":b}), &json!({})).is_empty());
        assert!(touched_paths(row("tia_blocks", "export_xml"), &json!({"path":b}), &json!({})).is_empty());
        assert!(touched_paths(row("tia_session", "save"), &json!({}), &json!({})).is_empty());
        assert!(touched_paths(row("tia_blocks", "delete"), &json!({"path":b}), &json!({})).is_empty());
        assert_eq!(
            removed_path(row("tia_blocks", "delete"), &json!({"path":b})).as_deref(),
            Some(b)
        );
        assert_eq!(removed_path(row("tia_session", "discard"), &json!({})), None);
    }

    #[test]
    fn touched_list_is_bounded_deduplicated_newest_first() {
        let mut st = WorkState::default();
        st.record_touched(vec!["a".into(), "b".into()]);
        st.record_touched(vec!["a".into()]);
        assert_eq!(st.touched_newest_first(), ["a", "b"]);
        st.record_touched((0..MAX_TOUCHED + 5).map(|i| format!("x{i}")).collect());
        let all = st.touched_newest_first();
        assert_eq!(all.len(), MAX_TOUCHED);
        assert_eq!(all[0], format!("x{}", MAX_TOUCHED + 4));
        st.record_touched(vec!["G/a".into(), "G".into()]);
        st.forget_touched("G");
        assert!(!st.touched_newest_first().iter().any(|t| t.starts_with('G')));
        st.clear_touched();
        assert!(st.touched_newest_first().is_empty());
    }
}
