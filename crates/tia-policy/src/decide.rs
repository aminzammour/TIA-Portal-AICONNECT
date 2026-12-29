//! The per-call permission decision (docs/mcp-design.md "Policy flow per call", step 4).

use tia_protocol::{ErrorCode, SafetyClass};

use crate::denial::Denial;
use crate::mode::Mode;
use crate::token::TokenStore;

/// Hint attached to every refusal caused by a missing or bad class-D token.
pub const TOKEN_HINT: &str = "this action needs a one-time confirmation token bound to this exact action, target and \
     project state: request one for this action/target (the server issues it after showing what will happen, \
     e.g. from the dry_run / check step), then repeat the call with token:\"<token>\" within 5 minutes; \
     a token can be used once";

const MODE_HINT_EDIT: &str = "the server runs in a mode that does not allow this; only a person can switch the running \
     server to `edit` (or `online`), without restarting it: tia-mcp-control > Mode, or `tia-mcp config set mode edit`. \
     The agent cannot raise the mode.";

const MODE_HINT_ONLINE: &str = "device/online actions need mode `online`; only a person can switch the running server, \
     without restarting it: tia-mcp-control > Mode, or `tia-mcp config set mode online`. The agent cannot raise the mode.";

const CONFIRM_HINT: &str = "this action is destructive on the working copy: repeat the call with confirm:true \
     (a snapshot is taken first, so it can be rolled back)";

/// Binding a class-D token is checked against.
#[derive(Debug, Clone, Copy)]
pub struct TokenContext<'a> {
    pub store: &'a TokenStore,
    pub action: &'a str,
    pub target: &'a str,
    pub project_hash: &'a str,
}

/// Decides whether a call of `class` may run in `mode`.
///
/// - R: always allowed.
/// - W: mode edit/online, else `PERMISSION_MODE`.
/// - X: mode edit/online (`PERMISSION_MODE`) and `confirm` (`CONFIRMATION_REQUIRED`).
/// - D: mode online (`PERMISSION_MODE`) and a valid one-time token, consumed here
///   (`CONFIRMATION_REQUIRED`). `confirm` does not replace the token.
///
/// The mode check comes first; a token is not consumed when the mode refuses the call.
pub fn decide(
    mode: Mode,
    class: SafetyClass,
    confirm: bool,
    token: Option<&str>,
    ctx: &TokenContext<'_>,
) -> Result<(), Denial> {
    match class {
        SafetyClass::R => Ok(()),
        SafetyClass::W => require_write_mode(mode, class),
        SafetyClass::X => {
            require_write_mode(mode, class)?;
            if confirm {
                Ok(())
            } else {
                Err(Denial::new(
                    ErrorCode::ConfirmationRequired,
                    "class X (destructive) action needs confirm:true",
                    CONFIRM_HINT,
                ))
            }
        }
        SafetyClass::D => {
            if mode != Mode::Online {
                return Err(Denial::new(
                    ErrorCode::PermissionMode,
                    format!("class D (online/device) action is not allowed in mode `{mode}`"),
                    MODE_HINT_ONLINE,
                ));
            }
            match token {
                None => Err(Denial::new(
                    ErrorCode::ConfirmationRequired,
                    "class D (online/device) action needs a one-time confirmation token",
                    TOKEN_HINT,
                )),
                Some(t) => ctx.store.consume(t, ctx.action, ctx.target, ctx.project_hash),
            }
        }
    }
}

fn require_write_mode(mode: Mode, class: SafetyClass) -> Result<(), Denial> {
    if mode.allows_working_copy_writes() {
        Ok(())
    } else {
        Err(Denial::new(
            ErrorCode::PermissionMode,
            format!("class {} action is not allowed in mode `{mode}`", class.as_str()),
            MODE_HINT_EDIT,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Tok {
        None,
        Valid,
        Wrong,
    }

    /// mode class confirm token -> expected. 3 x 4 x 2 x 3 = 72 rows.
    const TABLE: &str = "
        readonly R 0 none  ok
        readonly R 0 valid ok
        readonly R 0 wrong ok
        readonly R 1 none  ok
        readonly R 1 valid ok
        readonly R 1 wrong ok
        readonly W 0 none  PERMISSION_MODE
        readonly W 0 valid PERMISSION_MODE
        readonly W 0 wrong PERMISSION_MODE
        readonly W 1 none  PERMISSION_MODE
        readonly W 1 valid PERMISSION_MODE
        readonly W 1 wrong PERMISSION_MODE
        readonly X 0 none  PERMISSION_MODE
        readonly X 0 valid PERMISSION_MODE
        readonly X 0 wrong PERMISSION_MODE
        readonly X 1 none  PERMISSION_MODE
        readonly X 1 valid PERMISSION_MODE
        readonly X 1 wrong PERMISSION_MODE
        readonly D 0 none  PERMISSION_MODE
        readonly D 0 valid PERMISSION_MODE
        readonly D 0 wrong PERMISSION_MODE
        readonly D 1 none  PERMISSION_MODE
        readonly D 1 valid PERMISSION_MODE
        readonly D 1 wrong PERMISSION_MODE
        edit     R 0 none  ok
        edit     R 0 valid ok
        edit     R 0 wrong ok
        edit     R 1 none  ok
        edit     R 1 valid ok
        edit     R 1 wrong ok
        edit     W 0 none  ok
        edit     W 0 valid ok
        edit     W 0 wrong ok
        edit     W 1 none  ok
        edit     W 1 valid ok
        edit     W 1 wrong ok
        edit     X 0 none  CONFIRMATION_REQUIRED
        edit     X 0 valid CONFIRMATION_REQUIRED
        edit     X 0 wrong CONFIRMATION_REQUIRED
        edit     X 1 none  ok
        edit     X 1 valid ok
        edit     X 1 wrong ok
        edit     D 0 none  PERMISSION_MODE
        edit     D 0 valid PERMISSION_MODE
        edit     D 0 wrong PERMISSION_MODE
        edit     D 1 none  PERMISSION_MODE
        edit     D 1 valid PERMISSION_MODE
        edit     D 1 wrong PERMISSION_MODE
        online   R 0 none  ok
        online   R 0 valid ok
        online   R 0 wrong ok
        online   R 1 none  ok
        online   R 1 valid ok
        online   R 1 wrong ok
        online   W 0 none  ok
        online   W 0 valid ok
        online   W 0 wrong ok
        online   W 1 none  ok
        online   W 1 valid ok
        online   W 1 wrong ok
        online   X 0 none  CONFIRMATION_REQUIRED
        online   X 0 valid CONFIRMATION_REQUIRED
        online   X 0 wrong CONFIRMATION_REQUIRED
        online   X 1 none  ok
        online   X 1 valid ok
        online   X 1 wrong ok
        online   D 0 none  CONFIRMATION_REQUIRED
        online   D 0 valid ok
        online   D 0 wrong CONFIRMATION_REQUIRED
        online   D 1 none  CONFIRMATION_REQUIRED
        online   D 1 valid ok
        online   D 1 wrong CONFIRMATION_REQUIRED
    ";

    fn class(s: &str) -> SafetyClass {
        match s {
            "R" => SafetyClass::R,
            "W" => SafetyClass::W,
            "X" => SafetyClass::X,
            "D" => SafetyClass::D,
            _ => panic!("bad class {s}"),
        }
    }

    fn run(mode: Mode, cls: SafetyClass, confirm: bool, tok: Tok) -> Result<(), Denial> {
        let store = TokenStore::new();
        let ctx = TokenContext {
            store: &store,
            action: "download",
            target: "PLC_1",
            project_hash: "h1",
        };
        let token = match tok {
            Tok::None => None,
            // valid for exactly this binding
            Tok::Valid => Some(store.issue("download", "PLC_1", "h1").token),
            // issued for another target
            Tok::Wrong => Some(store.issue("download", "PLC_2", "h1").token),
        };
        decide(mode, cls, confirm, token.as_deref(), &ctx)
    }

    #[test]
    fn full_truth_table() {
        let mut rows = 0;
        let mut seen = std::collections::HashSet::new();
        for line in TABLE.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let f: Vec<&str> = line.split_whitespace().collect();
            let mode: Mode = f[0].parse().unwrap();
            let cls = class(f[1]);
            let confirm = f[2] == "1";
            let tok = match f[3] {
                "none" => Tok::None,
                "valid" => Tok::Valid,
                "wrong" => Tok::Wrong,
                x => panic!("bad token kind {x}"),
            };
            assert!(seen.insert((f[0], f[1], f[2], f[3])), "duplicate row {line}");
            let got = run(mode, cls, confirm, tok);
            match f[4] {
                "ok" => assert_eq!(got, Ok(()), "{line}"),
                code => {
                    let d = got.expect_err(line);
                    assert_eq!(d.code.as_str(), code, "{line}");
                    assert!(!d.message.is_empty() && !d.hint.is_empty(), "{line}");
                }
            }
            rows += 1;
        }
        assert_eq!(rows, 72);
    }

    #[test]
    fn hints_are_actionable() {
        let d = run(Mode::Readonly, SafetyClass::W, false, Tok::None).unwrap_err();
        // ADR-0029: the person switches the running server, no restart.
        assert!(
            d.hint.contains("config set mode edit")
                && d.hint.contains("without restarting")
                && d.hint.contains("cannot raise")
        );
        let d = run(Mode::Edit, SafetyClass::X, false, Tok::None).unwrap_err();
        assert!(d.hint.contains("confirm:true") && d.hint.contains("snapshot"));
        let d = run(Mode::Edit, SafetyClass::D, true, Tok::Valid).unwrap_err();
        assert!(d.hint.contains("config set mode online") && d.hint.contains("without restarting"));
        let d = run(Mode::Online, SafetyClass::D, true, Tok::None).unwrap_err();
        assert!(d.hint.contains("token"));
    }

    #[test]
    fn mode_refusal_does_not_burn_token() {
        let store = TokenStore::new();
        let ctx = TokenContext {
            store: &store,
            action: "a",
            target: "t",
            project_hash: "h",
        };
        let t = store.issue("a", "t", "h").token;
        assert!(decide(Mode::Edit, SafetyClass::D, true, Some(&t), &ctx).is_err());
        assert_eq!(
            decide(Mode::Online, SafetyClass::D, false, Some(&t), &ctx),
            Ok(())
        );
        // and it is one-time
        let d = decide(Mode::Online, SafetyClass::D, false, Some(&t), &ctx).unwrap_err();
        assert_eq!(d.code, ErrorCode::ConfirmationRequired);
    }

    fn any_class() -> impl Strategy<Value = SafetyClass> {
        prop_oneof![
            Just(SafetyClass::R),
            Just(SafetyClass::W),
            Just(SafetyClass::X),
            Just(SafetyClass::D)
        ]
    }

    proptest! {
        #[test]
        fn readonly_allows_only_r(
            cls in any_class(),
            confirm in any::<bool>(),
            tok in prop_oneof![
                Just(None),
                Just(Some("valid".to_owned())),
                "[0-9a-f]{0,40}".prop_map(Some),
            ],
            action in "[a-z_]{1,12}",
            target in "[A-Za-z0-9_/]{0,20}",
        ) {
            let store = TokenStore::new();
            let ctx = TokenContext { store: &store, action: &action, target: &target, project_hash: "h" };
            let token = match tok.as_deref() {
                Some("valid") => Some(store.issue(&action, &target, "h").token),
                other => other.map(str::to_owned),
            };
            let r = decide(Mode::Readonly, cls, confirm, token.as_deref(), &ctx);
            if cls == SafetyClass::R {
                prop_assert_eq!(r, Ok(()));
            } else {
                prop_assert_eq!(r.unwrap_err().code, ErrorCode::PermissionMode);
            }
        }
    }
}
