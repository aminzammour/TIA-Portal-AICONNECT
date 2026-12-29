//! What a call result tells the agent beyond the handler's own answer (field report 2026-12-15):
//!
//! * **Write epoch**: every call that may change the project (any class other than R, and every
//!   `tia_session` / `tia_object` / `tia_online` call) is counted before and after it runs. `cache=auto`
//!   of `tia_code` reuses a set whose project hash was checked recently only while the count is unchanged
//!   (`ExportSet::still_fresh`, ADR-0014 amendment 2026-12-15).
//! * **`NOT_FOUND` suggestions**: a `NOT_FOUND` for an object `path` or a `symbol` / `block` name gets
//!   `details.suggestions` (at most [`MAX_SUGGESTIONS`]) and a hint naming them. Candidates come from data the
//!   server already holds: the cached export sets and the object paths of recent listings; never an extra
//!   TIA call. Ranking: equal apart from whitespace and case first, then the same last path segment apart
//!   from whitespace and case, then a small edit distance.
//! * **`NOT_CONNECTED` next step**: when no connection exists (typically the first call after a server
//!   restart), the hint names the exact next call; if a TIA Portal with user interface runs, it names its
//!   pid and open project (`details.running`). Nothing is attached automatically.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};
use tia_protocol::{ErrorCode, RunningProcess, SafetyClass};

use crate::core::Core;
use crate::respond::{ToolError, ToolResult};

/// Suggestions of a `NOT_FOUND` at most.
pub(crate) const MAX_SUGGESTIONS: usize = 5;
/// Object paths remembered from listings at most.
const MAX_RECENT_PATHS: usize = 20_000;
/// Candidates compared at most for one `NOT_FOUND` (bounded work).
const MAX_CANDIDATES: usize = 50_000;
/// Running instances named in a `NOT_CONNECTED` at most.
const MAX_RUNNING_NAMED: usize = 5;
/// How long the `NOT_CONNECTED` refinement may ask the worker for the running TIA Portals.
const LIST_RUNNING_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether a call may change the open project (or which project is open).
pub(crate) fn may_change_project(tool: &str, args: &Value) -> bool {
    if matches!(tool, "tia_server" | "tia_exports") {
        return false;
    }
    if matches!(tool, "tia_session" | "tia_object" | "tia_online") {
        return true;
    }
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    crate::catalog::lookup(tool, action).is_none_or(|r| r.class != SafetyClass::R)
}

/// Object paths seen in recent listings (`data.<list>[].path`), bounded.
#[derive(Debug, Default)]
pub(crate) struct RecentPaths {
    paths: BTreeSet<String>,
}

impl RecentPaths {
    /// Remember the `path` strings of the objects in the top-level arrays of `data`.
    pub(crate) fn record(&mut self, data: &Value) {
        let Value::Object(m) = data else { return };
        for v in m.values() {
            let Value::Array(items) = v else { continue };
            for it in items {
                if self.paths.len() >= MAX_RECENT_PATHS {
                    return;
                }
                if let Some(p) = it.get("path").and_then(Value::as_str)
                    && p.len() <= 1024
                {
                    self.paths.insert(p.to_owned());
                }
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.paths.clear();
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &String> {
        self.paths.iter()
    }
}

/// Lower case without any whitespace (`"-- FC --X"` and `"-- fc -- x"` are equal).
fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Levenshtein distance, `None` when it exceeds `max` (early exit; strings compared by chars).
fn distance(a: &[char], b: &[char], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        let mut row_min = cur[0];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != cb);
            cur[j + 1] = sub.min(prev[j + 1] + 1).min(cur[j] + 1);
            row_min = row_min.min(cur[j + 1]);
        }
        if row_min > max {
            return None;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let d = prev[b.len()];
    (d <= max).then_some(d)
}

fn last_segment(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

/// Up to [`MAX_SUGGESTIONS`] candidates close to `query`, best first: equal apart from whitespace and case,
/// then (paths) the same last segment apart from whitespace and case, then an edit distance of at most a
/// quarter of the length (at least 2, at most 6) on the whitespace-free lower-case forms. The query itself
/// is never suggested; ties are sorted by name.
pub(crate) fn suggest<'a>(query: &str, candidates: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let q = squash(query);
    if q.is_empty() {
        return Vec::new();
    }
    let q_chars: Vec<char> = q.chars().collect();
    let q_last = squash(last_segment(query));
    let max = (q_chars.len() / 4).clamp(2, 6);
    let mut scored: Vec<(usize, String)> = Vec::new();
    let mut seen = BTreeSet::new();
    for c in candidates.into_iter().take(MAX_CANDIDATES) {
        if c == query || !seen.insert(c) {
            continue;
        }
        let s = squash(c);
        let score = if s == q {
            0
        } else if query.contains('/') && squash(last_segment(c)) == q_last {
            1
        } else {
            let c_chars: Vec<char> = s.chars().collect();
            match distance(&q_chars, &c_chars, max) {
                Some(d) => 1 + d,
                None => continue,
            }
        };
        scored.push((score, c.to_owned()));
    }
    scored.sort();
    scored.into_iter().take(MAX_SUGGESTIONS).map(|(_, c)| c).collect()
}

/// The name part of a `tia_code` symbol argument: `tag:X` / `block:X` / `udt:X` → `X`, `"DB".m` → `DB`,
/// quotes removed.
fn symbol_name(symbol: &str) -> &str {
    let s = symbol.trim();
    let s = ["tag:", "block:", "udt:"]
        .iter()
        .find_map(|p| s.strip_prefix(p))
        .unwrap_or(s);
    if let Some(rest) = s.strip_prefix('"') {
        return rest.split('"').next().unwrap_or(rest);
    }
    s.trim_matches('"')
}

/// The hint of a `NOT_CONNECTED` with the running TIA Portals with user interface (from list_running).
pub(crate) fn not_connected_hint(running: &[RunningProcess]) -> String {
    let lead = "this server is not connected to TIA Portal (a server that was restarted starts unconnected; it \
                never attaches by itself).";
    let with_project: Vec<&RunningProcess> = running.iter().filter(|p| p.project_path.is_some()).collect();
    if let Some(first) = with_project.first() {
        let named: Vec<String> = with_project
            .iter()
            .take(MAX_RUNNING_NAMED)
            .map(|p| {
                let path = p.project_path.as_deref().unwrap_or("");
                format!("pid {} with project `{}` ({path})", p.pid, project_name(path))
            })
            .collect();
        return format!(
            "{lead} Next step: tia_session(action=attach, pid={}) connects to the TIA Portal already running with \
             its project, then repeat this call. Running: {}",
            first.pid,
            named.join("; ")
        );
    }
    if let Some(first) = running.first() {
        return format!(
            "{lead} Next step: tia_session(action=attach, pid={}) connects to the TIA Portal already running (no \
             project open there), then tia_session(action=open_project, path=<.apXX inside an allowed root>), then \
             repeat this call",
            first.pid
        );
    }
    format!(
        "{lead} No TIA Portal with user interface is running. Next step: tia_session(action=launch) starts one, \
         then tia_session(action=open_project, path=<.apXX inside an allowed root>), then repeat this call"
    )
}

/// File stem of a project path (`C:\p\Plant.ap21` → `Plant`).
fn project_name(path: &str) -> &str {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    file.rsplit_once('.').map_or(file, |(stem, _)| stem)
}

/// Session actions after which the remembered listing paths may belong to another project.
fn changes_project(tool: &str, action: &str) -> bool {
    tool == "tia_session"
        && !matches!(
            action,
            "status" | "list_running" | "show_in_editor" | "show_changes" | "save"
        )
}

impl Core {
    /// Number of calls so far that may have changed the project ([`may_change_project`]).
    pub(crate) fn write_epoch(&self) -> u64 {
        self.write_epoch.load(Ordering::SeqCst)
    }

    pub(crate) fn bump_write_epoch(&self) {
        self.write_epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn recent(&self) -> std::sync::MutexGuard<'_, RecentPaths> {
        self.recent_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Bookkeeping and refinements of a finished call (see the module doc).
    pub(crate) async fn after_call(&self, tool: &str, args: &Value, r: ToolResult) -> ToolResult {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        match r {
            Ok(out) => {
                let mut recent = self.recent();
                if changes_project(tool, action) {
                    recent.clear();
                }
                recent.record(&out.data);
                Ok(out)
            }
            Err(e) if e.code == ErrorCode::NotFound && e.detail("suggestions").is_none() => {
                Err(self.with_suggestions(args, e))
            }
            Err(e)
                if e.code == ErrorCode::NotConnected
                    && e.hint.as_deref() == Some(crate::attach_hint::NOT_CONNECTED_HINT) =>
            {
                Err(self.with_running(e).await)
            }
            Err(e) => Err(e),
        }
    }

    /// `details.suggestions` of a `NOT_FOUND` for `path`, `symbol` or `block`.
    fn with_suggestions(&self, args: &Value, e: ToolError) -> ToolError {
        let arg = |k: &str| args.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        let plc = arg("plc");
        // Object paths only (`PLC_1/Program blocks/...`), never a file path of open_project / retrieve.
        let object_path =
            arg("path").filter(|p| !p.contains(':') && !p.contains('\\') && !p.starts_with('/'));
        let found = if let Some(path) = object_path {
            let mut cands: Vec<String> = self.recent().iter().cloned().collect();
            cands.extend(self.code_state().object_paths());
            Some(("path", path, suggest(path, cands.iter().map(String::as_str))))
        } else if let Some(sym) = arg("symbol").or_else(|| arg("block")) {
            let names = self.code_state().symbol_names(plc);
            let name = symbol_name(sym);
            Some(("name", sym, suggest(name, names.iter().map(String::as_str))))
        } else {
            None
        };
        match found {
            Some((what, query, s)) if !s.is_empty() => {
                let quoted: Vec<String> = s.iter().map(|x| format!("`{x}`")).collect();
                let lead = e.hint.clone().map_or_else(String::new, |h| format!("{h}. "));
                let hint = format!(
                    "{lead}Close matches of `{}` (whitespace and case first, from the cached export sets and recent \
                     listings): {}",
                    query.chars().take(200).collect::<String>(),
                    quoted.join(", ")
                );
                e.with_hint(hint)
                    .with_detail("suggestions", json!(s))
                    .with_detail("suggestions_for", json!(what))
            }
            _ => e,
        }
    }

    /// The `NOT_CONNECTED` hint with the running TIA Portals (never attaches).
    async fn with_running(&self, e: ToolError) -> ToolError {
        // No worker process: nothing is known about running TIA Portals (the static hint stays).
        let Some(w) = self.worker.peek().await else {
            return e;
        };
        let running = tokio::time::timeout(LIST_RUNNING_TIMEOUT, crate::attach_hint::running_ui(&*w)).await;
        let Ok(running) = running else {
            return e;
        };
        let listed: Vec<Value> = running
            .iter()
            .take(MAX_RUNNING_NAMED)
            .map(|p| {
                json!({
                    "pid": p.pid,
                    "project_path": p.project_path,
                    "project_name": p.project_path.as_deref().map(project_name),
                })
            })
            .collect();
        e.with_hint(not_connected_hint(&running))
            .with_detail("running", Value::Array(listed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tia_protocol::ProcessMode;

    #[test]
    fn whitespace_and_case_differences_come_first() {
        let cands = [
            "PLC_1/Program blocks/-- FC --X/FC_Alarms",
            "PLC_1/Program blocks/-- FC -- Y/FC_Alarms2",
            "PLC_1/Program blocks/Other/FC_Pumps",
        ];
        let s = suggest("PLC_1/Program blocks/-- FC -- X/FC_Alarms", cands);
        assert_eq!(s[0], "PLC_1/Program blocks/-- FC --X/FC_Alarms", "{s:?}");
        let s = suggest("plc_1/program blocks/-- fc --x/fc_alarms", cands);
        assert_eq!(s[0], cands[0]);
    }

    #[test]
    fn same_name_in_another_group_and_small_typos_are_suggested() {
        let cands = [
            "PLC_1/Program blocks/LineA/FC_Alarms",
            "PLC_1/Program blocks/LineB/FB_Motor",
        ];
        let s = suggest("PLC_1/Program blocks/LineX/FC_Alarms", cands);
        assert_eq!(s, ["PLC_1/Program blocks/LineA/FC_Alarms"]);
        let s = suggest("FC_Alarm", ["FC_Alarms", "FB_Motor", "Start"]);
        assert_eq!(s, ["FC_Alarms"]);
        // Swapped letters in a short name.
        assert_eq!(suggest("Strat", ["Start", "Stop", "MotorOn"]), ["Start"]);
        // Nothing close: no garbage.
        assert!(suggest("Conveyor_Speed", ["FB_Motor", "Start", "Stop"]).is_empty());
        // The query itself is no suggestion; at most five, best first.
        let many: Vec<String> = (0..20).map(|i| format!("Tag_{i}")).collect();
        let s = suggest("Tag_1", many.iter().map(String::as_str));
        assert_eq!(s.len(), MAX_SUGGESTIONS);
        assert!(!s.contains(&"Tag_1".to_owned()));
    }

    #[test]
    fn distance_is_bounded() {
        let a: Vec<char> = "kitten".chars().collect();
        let b: Vec<char> = "sitting".chars().collect();
        assert_eq!(distance(&a, &b, 3), Some(3));
        assert_eq!(distance(&a, &b, 2), None);
        assert_eq!(distance(&a, &a, 0), Some(0));
    }

    #[test]
    fn symbol_names_drop_prefixes_and_quotes() {
        assert_eq!(symbol_name("tag:Start"), "Start");
        assert_eq!(symbol_name("block:FC_Alarms"), "FC_Alarms");
        assert_eq!(symbol_name("\"DB_Line\".speed"), "DB_Line");
        assert_eq!(symbol_name("\"Start\""), "Start");
        assert_eq!(symbol_name("Start"), "Start");
    }

    #[test]
    fn recent_paths_come_from_listings_and_are_bounded() {
        let mut r = RecentPaths::default();
        r.record(&json!({"blocks": [{"path": "PLC_1/Program blocks/FC_Alarms"}, {"name": "x"}], "total": 1}));
        assert_eq!(r.iter().count(), 1);
        let many: Vec<Value> = (0..MAX_RECENT_PATHS + 10)
            .map(|i| json!({"path": format!("P/{i}")}))
            .collect();
        r.record(&json!({ "items": many }));
        assert_eq!(r.iter().count(), MAX_RECENT_PATHS);
        r.clear();
        assert_eq!(r.iter().count(), 0);
    }

    #[test]
    fn writes_and_session_calls_change_the_project_reads_do_not() {
        assert!(!may_change_project("tia_code", &json!({"action":"lint"})));
        assert!(!may_change_project("tia_code", &json!({"action":"render"})));
        assert!(!may_change_project("tia_blocks", &json!({"action":"list"})));
        assert!(!may_change_project("tia_exports", &json!({"action":"read"})));
        assert!(may_change_project("tia_code", &json!({"action":"patch"})));
        assert!(may_change_project("tia_blocks", &json!({"action":"import_xml"})));
        assert!(may_change_project(
            "tia_session",
            &json!({"action":"open_project"})
        ));
        assert!(may_change_project("tia_object", &json!({"action":"invoke"})));
        assert!(may_change_project("tia_unknown", &json!({})));
    }

    fn proc(pid: u32, project: Option<&str>) -> RunningProcess {
        RunningProcess {
            pid,
            project_path: project.map(str::to_owned),
            mode: ProcessMode::Ui,
        }
    }

    #[test]
    fn not_connected_names_the_next_call() {
        let h = not_connected_hint(&[proc(10, None), proc(42, Some(r"C:\p\LineA.ap21"))]);
        assert!(h.contains("tia_session(action=attach, pid=42)"), "{h}");
        assert!(
            h.contains("project `LineA`") && h.contains(r"C:\p\LineA.ap21"),
            "{h}"
        );
        assert!(h.contains("never attaches by itself"), "{h}");
        let h = not_connected_hint(&[proc(10, None)]);
        assert!(
            h.contains("attach, pid=10") && h.contains("action=open_project"),
            "{h}"
        );
        let h = not_connected_hint(&[]);
        assert!(
            h.contains("action=launch") && h.contains("No TIA Portal with user interface is running"),
            "{h}"
        );
        assert_eq!(project_name(r"C:\p\LineA.ap21"), "LineA");
        assert_eq!(project_name("x"), "x");
    }
}
