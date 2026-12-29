//! Edit strategy (ADR-0020): where writes go and which writes need `confirm`.
//!
//! * `direct` (**default**, owner decision 2026-12-09): every write acts on the open project. The
//!   worker wraps each write call in an Openness transaction (one undo step in TIA Portal, rolled
//!   back when the call fails); nothing is saved automatically; large operations take a temporary
//!   backup first. Class W needs no confirmation; class X (deletes) and W actions that overwrite an
//!   existing object (`overwrite:true`) need `confirm:true`.
//! * `copy` (ADR-0008 / ADR-0010, optional): the first write copies the project into a working
//!   copy, every content write takes a snapshot, `promote` / `discard` end the copy. Class X needs
//!   `confirm:true`; overwrites are class W (the snapshot covers them).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use tia_protocol::{ErrorCode, SafetyClass};

use crate::decide::{TokenContext, decide};
use crate::denial::Denial;
use crate::mode::Mode;

/// Where the writes of a server go. Default: [`EditStrategy::Direct`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditStrategy {
    /// Writes change the open project (Openness transaction per call, TIA undo, no auto-save).
    #[default]
    Direct,
    /// Writes go to a managed working copy (snapshot per write, promote / discard).
    Copy,
}

impl EditStrategy {
    pub const ALL: [EditStrategy; 2] = [EditStrategy::Direct, EditStrategy::Copy];

    pub const fn as_str(self) -> &'static str {
        match self {
            EditStrategy::Direct => "direct",
            EditStrategy::Copy => "copy",
        }
    }

    pub const fn is_direct(self) -> bool {
        matches!(self, EditStrategy::Direct)
    }

    /// The class a call is decided with. In `direct` a class-W call that overwrites an existing
    /// object (`overwrite:true`, not a dry run) is destructive: there is no snapshot, only the TIA
    /// undo, so it needs `confirm` like a delete. `copy` keeps the catalog class.
    pub const fn effective_class(self, class: SafetyClass, overwrite: bool, dry_run: bool) -> SafetyClass {
        match (self, class) {
            (EditStrategy::Direct, SafetyClass::W) if overwrite && !dry_run => SafetyClass::X,
            _ => class,
        }
    }

    /// Hint of a refused class-X call.
    pub const fn confirm_hint(self) -> &'static str {
        match self {
            EditStrategy::Direct => {
                "this action deletes or overwrites objects of the open project: repeat the call with confirm:true \
                 (the change is one undo step in TIA Portal: Edit > Undo / Ctrl+Z reverts it until the project is \
                 closed; nothing is saved automatically)"
            }
            EditStrategy::Copy => {
                "this action is destructive on the working copy: repeat the call with confirm:true (a snapshot is \
                 taken first, so it can be rolled back)"
            }
        }
    }
}

impl fmt::Display for EditStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error for a string that is not an edit strategy (no silent fallback).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid edit strategy `{0}` (expected direct or copy)")]
pub struct InvalidEditStrategy(pub String);

impl FromStr for EditStrategy {
    type Err = InvalidEditStrategy;

    /// `direct` or `copy` (ASCII case-insensitive, surrounding whitespace ignored).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let t = s.trim();
        EditStrategy::ALL
            .into_iter()
            .find(|m| m.as_str().eq_ignore_ascii_case(t))
            .ok_or_else(|| InvalidEditStrategy(s.to_owned()))
    }
}

/// [`decide`] for a server running `strategy`: the same mode / confirm / token rules, with the
/// strategy's hint on a missing `confirm`.
pub fn decide_in(
    strategy: EditStrategy,
    mode: Mode,
    class: SafetyClass,
    confirm: bool,
    token: Option<&str>,
    ctx: &TokenContext<'_>,
) -> Result<(), Denial> {
    decide(mode, class, confirm, token, ctx).map_err(|mut d| {
        if class == SafetyClass::X && d.code == ErrorCode::ConfirmationRequired {
            d.hint = strategy.confirm_hint().to_owned();
        }
        d
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::TokenStore;

    #[test]
    fn default_is_direct_and_strings_round_trip() {
        assert_eq!(EditStrategy::default(), EditStrategy::Direct);
        for s in EditStrategy::ALL {
            assert_eq!(s.as_str().parse::<EditStrategy>().unwrap(), s);
            assert_eq!(serde_json::to_string(&s).unwrap(), format!("\"{s}\""));
        }
        assert_eq!(" Copy ".parse::<EditStrategy>().unwrap(), EditStrategy::Copy);
        for bad in ["", "inplace", "working_copy", "direct!"] {
            assert!(bad.parse::<EditStrategy>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn overwrite_is_destructive_only_in_direct() {
        use SafetyClass::{D, R, W, X};
        let d = EditStrategy::Direct;
        let c = EditStrategy::Copy;
        assert_eq!(d.effective_class(W, true, false), X);
        assert_eq!(d.effective_class(W, true, true), W, "a dry run changes nothing");
        assert_eq!(d.effective_class(W, false, false), W);
        assert_eq!(c.effective_class(W, true, false), W);
        for k in [R, X, D] {
            assert_eq!(d.effective_class(k, true, false), k);
            assert_eq!(c.effective_class(k, true, false), k);
        }
    }

    #[test]
    fn decide_in_uses_the_strategy_hint_and_keeps_the_rules() {
        let store = TokenStore::new();
        let ctx = TokenContext {
            store: &store,
            action: "a",
            target: "t",
            project_hash: "",
        };
        let e = decide_in(
            EditStrategy::Direct,
            Mode::Edit,
            SafetyClass::X,
            false,
            None,
            &ctx,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ConfirmationRequired);
        assert!(e.hint.contains("Undo"), "{}", e.hint);
        let e = decide_in(EditStrategy::Copy, Mode::Edit, SafetyClass::X, false, None, &ctx).unwrap_err();
        assert!(e.hint.contains("snapshot"), "{}", e.hint);
        assert!(
            decide_in(
                EditStrategy::Direct,
                Mode::Edit,
                SafetyClass::W,
                false,
                None,
                &ctx
            )
            .is_ok()
        );
        assert!(decide_in(EditStrategy::Direct, Mode::Edit, SafetyClass::X, true, None, &ctx).is_ok());
        let e = decide_in(
            EditStrategy::Direct,
            Mode::Readonly,
            SafetyClass::W,
            false,
            None,
            &ctx,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::PermissionMode);
    }
}
