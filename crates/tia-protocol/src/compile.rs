//! Bounded compile message lists (field log 2026-12-15: a PLC of ~1500 blocks reported 259 warnings, the
//! list showed 250 of them and said nothing, because the first 1000 messages, info included, were kept).
//!
//! [`CompileMessageSelector`] is the reference selection used by the fake worker; the real worker has the
//! same rules in `workers/Tia.Worker.Common/CompileMessages.cs` (T1: `Tools.SessionChecks`):
//! * every message of TIA's result tree is counted per severity (`total`);
//! * at most `max` messages are listed; when that is not enough for every message the filter admits,
//!   errors come first, then warnings, then info, each in TIA's order, and the list is in that order;
//!   otherwise the list keeps TIA's order;
//! * a severity filter (`error`: errors only, `warning`: errors and warnings, `all`) leaves the other
//!   messages out of the list (they are still counted);
//! * `truncated` says that the list omits messages the filter admits (or that nesting deeper than the
//!   worker reads was not looked at: `depth_limited`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::envelope::Severity;
use crate::types::CompileMessage;

/// Default and upper bound of the listed compile messages per result.
pub const MAX_COMPILE_MESSAGES: u32 = 1000;

/// Which compile messages are listed (`plc.compile` `severity`); the others are only counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CompileSeverityFilter {
    /// Errors only.
    Error,
    /// Errors and warnings.
    Warning,
    /// Every message (default).
    #[default]
    All,
}

impl CompileSeverityFilter {
    /// Whether a message of severity `s` is listed under this filter.
    pub fn admits(self, s: Severity) -> bool {
        match self {
            CompileSeverityFilter::Error => s == Severity::Error,
            CompileSeverityFilter::Warning => s != Severity::Info,
            CompileSeverityFilter::All => true,
        }
    }
}

/// Message counts per severity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SeverityCounts {
    pub error: u32,
    pub warning: u32,
    pub info: u32,
}

impl SeverityCounts {
    pub fn get(&self, s: Severity) -> u32 {
        match s {
            Severity::Error => self.error,
            Severity::Warning => self.warning,
            Severity::Info => self.info,
        }
    }

    pub fn add(&mut self, s: Severity, n: u32) {
        let c = match s {
            Severity::Error => &mut self.error,
            Severity::Warning => &mut self.warning,
            Severity::Info => &mut self.info,
        };
        *c = c.saturating_add(n);
    }

    pub fn sum(&self) -> u32 {
        self.error.saturating_add(self.warning).saturating_add(self.info)
    }

    /// Counts of `messages`.
    pub fn of(messages: &[CompileMessage]) -> Self {
        let mut c = Self::default();
        for m in messages {
            c.add(m.severity, 1);
        }
        c
    }
}

/// How complete the `messages` of a compile result are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CompileListing {
    /// The list omits messages the filter admits (`listed` < `total` for an admitted severity), or
    /// nesting deeper than the worker reads was not looked at (`depth_limited`).
    pub truncated: bool,
    /// Upper bound of listed messages for this result.
    pub max: u32,
    /// Filter applied to the list.
    pub filter: CompileSeverityFilter,
    /// Messages in `messages`, per severity.
    pub listed: SeverityCounts,
    /// Messages found in TIA's result tree, per severity (TIA's own `errors` / `warnings` counts of the
    /// result may differ from these: they are kept as TIA reports them).
    pub total: SeverityCounts,
    /// Messages nested deeper than the worker reads were not looked at (not counted in `total`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub depth_limited: bool,
}

/// Streaming selection of the listed compile messages (bounded memory: at most `max` kept per severity).
#[derive(Debug, Clone)]
pub struct CompileMessageSelector {
    max: u32,
    filter: CompileSeverityFilter,
    seq: u64,
    /// Kept messages per severity (index: error, warning, info) with their position in TIA's order.
    kept: [Vec<(u64, CompileMessage)>; 3],
    total: SeverityCounts,
    depth_limited: bool,
}

fn slot(s: Severity) -> usize {
    match s {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Info => 2,
    }
}

impl CompileMessageSelector {
    /// `max` is clamped to 1..=[`MAX_COMPILE_MESSAGES`] (`None`: the maximum).
    pub fn new(max: Option<u32>, filter: Option<CompileSeverityFilter>) -> Self {
        Self {
            max: max.unwrap_or(MAX_COMPILE_MESSAGES).clamp(1, MAX_COMPILE_MESSAGES),
            filter: filter.unwrap_or_default(),
            seq: 0,
            kept: [Vec::new(), Vec::new(), Vec::new()],
            total: SeverityCounts::default(),
            depth_limited: false,
        }
    }

    /// One message of TIA's result, in TIA's order.
    pub fn add(&mut self, m: CompileMessage) {
        self.total.add(m.severity, 1);
        self.seq += 1;
        if !self.filter.admits(m.severity) {
            return;
        }
        let bucket = &mut self.kept[slot(m.severity)];
        if bucket.len() < self.max as usize {
            bucket.push((self.seq, m));
        }
    }

    /// Messages that exist but are not passed to [`Self::add`] (e.g. already left out of a partial result
    /// that is merged): counted, never listed.
    pub fn add_unlisted(&mut self, s: Severity, n: u32) {
        self.total.add(s, n);
    }

    /// Nesting deeper than the reader goes was not looked at.
    pub fn mark_depth_limited(&mut self) {
        self.depth_limited = true;
    }

    /// The listed messages and their listing.
    pub fn finish(self) -> (Vec<CompileMessage>, CompileListing) {
        let max = self.max as usize;
        let admitted: usize = [Severity::Error, Severity::Warning, Severity::Info]
            .into_iter()
            .filter(|s| self.filter.admits(*s))
            .map(|s| self.total.get(s) as usize)
            .sum();
        let [errors, warnings, infos] = self.kept;
        let messages: Vec<CompileMessage> = if admitted <= max {
            // Everything fits: TIA's order.
            let mut all: Vec<(u64, CompileMessage)> =
                errors.into_iter().chain(warnings).chain(infos).collect();
            all.sort_by_key(|(seq, _)| *seq);
            all.into_iter().map(|(_, m)| m).collect()
        } else {
            errors
                .into_iter()
                .chain(warnings)
                .chain(infos)
                .take(max)
                .map(|(_, m)| m)
                .collect()
        };
        let listed = SeverityCounts::of(&messages);
        let omitted = [Severity::Error, Severity::Warning, Severity::Info]
            .into_iter()
            .any(|s| self.filter.admits(s) && listed.get(s) < self.total.get(s));
        let listing = CompileListing {
            truncated: omitted || self.depth_limited,
            max: self.max,
            filter: self.filter,
            listed,
            total: self.total,
            depth_limited: self.depth_limited,
        };
        (messages, listing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn msg(s: Severity, i: usize) -> CompileMessage {
        CompileMessage {
            path: format!("PLC_1/Program blocks/FC_{i}"),
            severity: s,
            description: format!("m{i}"),
            line: None,
        }
    }

    fn sev(n: u8) -> Severity {
        match n % 3 {
            0 => Severity::Error,
            1 => Severity::Warning,
            _ => Severity::Info,
        }
    }

    #[test]
    fn under_the_cap_keeps_tia_order_and_is_not_truncated() {
        let mut s = CompileMessageSelector::new(Some(10), None);
        for (i, v) in [2u8, 0, 1, 2, 0].into_iter().enumerate() {
            s.add(msg(sev(v), i));
        }
        let (m, l) = s.finish();
        let d: Vec<_> = m.iter().map(|m| m.description.as_str()).collect();
        assert_eq!(d, ["m0", "m1", "m2", "m3", "m4"]);
        assert!(!l.truncated);
        assert_eq!(
            l.total,
            SeverityCounts {
                error: 2,
                warning: 1,
                info: 2
            }
        );
        assert_eq!(l.listed, l.total);
    }

    /// The field case in small: info first in TIA's order used to push warnings out of the list.
    #[test]
    fn over_the_cap_errors_then_warnings_then_info() {
        let mut s = CompileMessageSelector::new(Some(4), None);
        let order = [2u8, 2, 1, 2, 0, 1, 1, 0, 2];
        for (i, v) in order.into_iter().enumerate() {
            s.add(msg(sev(v), i));
        }
        let (m, l) = s.finish();
        let got: Vec<_> = m.iter().map(|m| (m.severity, m.description.as_str())).collect();
        assert_eq!(
            got,
            [
                (Severity::Error, "m4"),
                (Severity::Error, "m7"),
                (Severity::Warning, "m2"),
                (Severity::Warning, "m5")
            ]
        );
        assert!(l.truncated);
        assert_eq!(
            l.total,
            SeverityCounts {
                error: 2,
                warning: 3,
                info: 4
            }
        );
        assert_eq!(
            l.listed,
            SeverityCounts {
                error: 2,
                warning: 2,
                info: 0
            }
        );
    }

    #[test]
    fn filter_lists_only_admitted_and_counts_all() {
        let mut s = CompileMessageSelector::new(None, Some(CompileSeverityFilter::Error));
        for (i, v) in [2u8, 0, 1, 2].into_iter().enumerate() {
            s.add(msg(sev(v), i));
        }
        let (m, l) = s.finish();
        assert_eq!(m.len(), 1);
        assert!(!l.truncated, "nothing the filter admits was left out");
        assert_eq!(
            l.total,
            SeverityCounts {
                error: 1,
                warning: 1,
                info: 2
            }
        );
        assert_eq!(l.filter, CompileSeverityFilter::Error);
    }

    #[test]
    fn depth_limit_and_unlisted_are_signalled() {
        let mut s = CompileMessageSelector::new(None, None);
        s.add(msg(Severity::Info, 0));
        s.mark_depth_limited();
        let (_, l) = s.finish();
        assert!(l.truncated && l.depth_limited);
        let mut s = CompileMessageSelector::new(None, None);
        s.add_unlisted(Severity::Warning, 3);
        let (m, l) = s.finish();
        assert!(m.is_empty() && l.truncated);
        assert_eq!(l.total.warning, 3);
        // max is clamped.
        assert_eq!(CompileMessageSelector::new(Some(0), None).finish().1.max, 1);
        assert_eq!(
            CompileMessageSelector::new(Some(5000), None).finish().1.max,
            MAX_COMPILE_MESSAGES
        );
    }

    proptest! {
        /// Invariants: at most max listed; totals count everything; an admitted severity is fully listed
        /// before any lower one is listed at all; truncated iff something admitted is missing.
        #[test]
        fn selection_invariants(sevs in proptest::collection::vec(0u8..3, 0..200), max in 1u32..50, f in 0u8..3) {
            let filter = [CompileSeverityFilter::Error, CompileSeverityFilter::Warning, CompileSeverityFilter::All][f as usize];
            let mut s = CompileMessageSelector::new(Some(max), Some(filter));
            for (i, v) in sevs.iter().enumerate() {
                s.add(msg(sev(*v), i));
            }
            let (m, l) = s.finish();
            prop_assert!(m.len() <= max as usize);
            prop_assert_eq!(l.total.sum() as usize, sevs.len());
            prop_assert_eq!(l.listed, SeverityCounts::of(&m));
            let order = [Severity::Error, Severity::Warning, Severity::Info];
            for (i, hi) in order.iter().enumerate() {
                for lo in &order[i + 1..] {
                    if l.listed.get(*lo) > 0 {
                        prop_assert_eq!(l.listed.get(*hi), if filter.admits(*hi) { l.total.get(*hi) } else { 0 });
                    }
                }
            }
            for s in order {
                if !filter.admits(s) {
                    prop_assert_eq!(l.listed.get(s), 0);
                }
            }
            let missing = order.iter().any(|s| filter.admits(*s) && l.listed.get(*s) < l.total.get(*s));
            prop_assert_eq!(l.truncated, missing);
            // Within a severity, TIA's order.
            for s in order {
                let idx: Vec<usize> = m.iter().filter(|x| x.severity == s)
                    .map(|x| x.description[1..].parse().unwrap()).collect();
                prop_assert!(idx.windows(2).all(|w| w[0] < w[1]));
            }
        }
    }
}
