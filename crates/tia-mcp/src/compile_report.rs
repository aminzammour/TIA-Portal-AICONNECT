//! What a compile result tells the agent beyond its messages (field log 2026-12-15):
//! * the message list is bounded: when the worker left messages out, a `COMPILE_MESSAGES_TRUNCATED` warning
//!   with the per-severity totals and `meta.truncated` say so (the list itself puts errors first, then
//!   warnings, then info: `tia_protocol::compile`);
//! * a compile changes the project (its compile state): the result says `project_modified` and that saving is
//!   up to the person; tia-mcp never saves on its own.

use serde_json::{Value, json};
use tia_protocol::methods::rpc;
use tia_protocol::{CompileResult, CompileSeverityFilter, EmptyParams, SeverityCounts};
use tia_supervisor::WorkerConnection;

use crate::core::{Core, rpc_call};
use crate::respond::ToolOutput;

/// Warning code of a compile result whose message list omits messages.
pub(crate) const TRUNCATED: &str = "COMPILE_MESSAGES_TRUNCATED";

/// Apply the severity filter of the call to a result (also when an older worker ignored it) and keep the
/// listing consistent with the messages that remain.
pub(crate) fn filtered(mut r: CompileResult, filter: Option<CompileSeverityFilter>) -> CompileResult {
    let Some(f) = filter.filter(|f| *f != CompileSeverityFilter::All) else {
        return r;
    };
    r.messages.retain(|m| f.admits(m.severity));
    if let Some(l) = &mut r.listing {
        l.listed = SeverityCounts::of(&r.messages);
        l.filter = f;
        l.truncated = l.depth_limited
            || [
                tia_protocol::Severity::Error,
                tia_protocol::Severity::Warning,
                tia_protocol::Severity::Info,
            ]
            .into_iter()
            .any(|s| f.admits(s) && l.listed.get(s) < l.total.get(s));
    }
    r
}

/// `(listed, total)` per severity as text: `errors 12/12, warnings 250/259, info 738/1229`.
fn counts_text(listed: &SeverityCounts, total: &SeverityCounts) -> String {
    format!(
        "errors {}/{}, warnings {}/{}, info {}/{}",
        listed.error, total.error, listed.warning, total.warning, listed.info, total.info
    )
}

/// Add the truncation signal of `r` to `out` (warning, hint, `meta.truncated`).
pub(crate) fn annotate_listing(r: &CompileResult, out: &mut ToolOutput) {
    let Some(l) = r.listing.as_ref().filter(|l| l.truncated) else {
        return;
    };
    let mut message = format!(
        "the compile message list is incomplete: listed/total {} (at most {} listed{})",
        counts_text(&l.listed, &l.total),
        l.max,
        if l.listed.sum() >= l.max {
            "; errors first, then warnings, then info"
        } else {
            ""
        }
    );
    if l.depth_limited {
        message.push_str("; messages nested deeper than the worker reads were not looked at (not counted)");
    }
    out.warnings.push(tia_protocol::Warning {
        code: TRUNCATED.into(),
        message,
    });
    out.truncated = true;
    let hint = "repeat the compile with severity=\"error\" (or \"warning\") to list only those, or compile a \
                block group or block instead of the whole PLC software; listing.total counts every message";
    if !out.next_hints.iter().any(|h| h == hint) {
        out.next_hints.push(hint.into());
    }
}

/// Hint of a compile that ran (not a dry run): the project changed even though no block was edited.
pub(crate) fn modified_hint(direct: bool, modified: Option<bool>) -> String {
    let what = if direct {
        "the project open in TIA Portal"
    } else {
        "the working copy (the original project is untouched until promote)"
    };
    let tail = "tia-mcp never saves on its own: saving it (or closing it without saving) is up to the person in \
                TIA Portal; tia_session(action=save) only when the person asks for it. A compile is not an undo step";
    match modified {
        // Real V21 (T3 run t3-v21-7611035-a): compiling the fixture PLC_1 (already compiled) left
        // Project.IsModified false, so the result does not claim a change when TIA reports none.
        Some(false) => format!(
            "TIA Portal reports no unsaved changes for {what} after this compile: nothing to save from it. {tail}"
        ),
        Some(true) => format!(
            "compiling changed the compile state of {what} although no block was edited: it now has unsaved \
             changes. {tail}"
        ),
        None => format!(
            "compiling may have changed the compile state of {what} although no block was edited: it may now \
             have unsaved changes (its modified state could not be read). {tail}"
        ),
    }
}

impl Core {
    /// After a compile that ran: `project_modified` (as TIA reports it right after the compile, if the
    /// worker can tell) and the hint that saving is up to the person.
    pub(crate) async fn note_compile_modified(&self, w: &dyn WorkerConnection, out: &mut ToolOutput) {
        let modified = match rpc_call::<rpc::SessionStatusMethod>(w, &EmptyParams {}).await {
            Ok(st) => st.project.map(|p| p.modified),
            Err(_) => None,
        };
        if let Value::Object(m) = &mut out.data {
            m.insert("project_modified".into(), json!(modified.unwrap_or(true)));
        }
        out.next_hints
            .insert(0, modified_hint(self.is_direct(), modified));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tia_protocol::{CompileListing, CompileMessage, CompileState, Severity};

    fn result(truncated: bool) -> CompileResult {
        let m = |s, d: &str| CompileMessage {
            path: "PLC_1/Program blocks/FC_Alarms".into(),
            severity: s,
            description: d.into(),
            line: None,
        };
        CompileResult {
            state: CompileState::Warning,
            errors: 0,
            warnings: 259,
            messages: vec![m(Severity::Warning, "w"), m(Severity::Info, "i")],
            listing: Some(CompileListing {
                truncated,
                max: 2,
                filter: CompileSeverityFilter::All,
                listed: SeverityCounts {
                    error: 0,
                    warning: 1,
                    info: 1,
                },
                total: SeverityCounts {
                    error: 0,
                    warning: 259,
                    info: 1229,
                },
                depth_limited: false,
            }),
        }
    }

    #[test]
    fn truncated_listing_warns_with_totals() {
        let mut out = ToolOutput::new(json!({}));
        annotate_listing(&result(true), &mut out);
        assert!(out.truncated);
        let w = &out.warnings[0];
        assert_eq!(w.code, TRUNCATED);
        assert!(
            w.message.contains("warnings 1/259") && w.message.contains("info 1/1229"),
            "{}",
            w.message
        );
        let mut out = ToolOutput::new(json!({}));
        annotate_listing(&result(false), &mut out);
        assert!(out.warnings.is_empty() && !out.truncated);
    }

    #[test]
    fn filter_keeps_listing_consistent() {
        let r = filtered(result(true), Some(CompileSeverityFilter::Warning));
        assert_eq!(r.messages.len(), 1);
        let l = r.listing.unwrap();
        assert_eq!(l.listed.info, 0);
        assert_eq!(l.filter, CompileSeverityFilter::Warning);
        assert!(l.truncated, "warnings 1/259 still missing");
        // An older worker (no listing): only the messages are filtered.
        let mut old = result(false);
        old.listing = None;
        let r = filtered(old, Some(CompileSeverityFilter::Error));
        assert!(r.messages.is_empty() && r.listing.is_none());
    }

    #[test]
    fn modified_hint_names_the_target_and_never_promises_a_save() {
        let h = modified_hint(true, Some(true));
        assert!(h.contains("open in TIA Portal") && h.contains("unsaved changes") && h.contains("person"));
        assert!(modified_hint(false, None).contains("working copy"));
        let h = modified_hint(true, Some(false));
        assert!(h.contains("no unsaved changes") && h.contains("person"), "{h}");
        // Real V21: a compile with nothing out of date leaves the project unmodified; no change is claimed.
        assert!(!h.contains("changed the compile state"), "{h}");
    }
}
