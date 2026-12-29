//! Which notifications to show: one per new attention item (server, kind, start time). An item that
//! stays is not repeated; one that goes and comes back is a new item and notifies again.

use std::collections::BTreeSet;

use tia_mcp::status::AttentionKind;

use crate::i18n::{Lang, S, tr};
use crate::servers::{PasswordAsk, ServerView, attention_text_of, is_quiet, password_ask};

/// A notification to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub title: String,
    pub body: String,
    pub pid: u32,
    pub kind: AttentionKind,
    /// The worker whose password window a click on the notification brings to the front.
    pub focus_worker: Option<u32>,
}

/// Remembers what was already notified.
#[derive(Debug, Default)]
pub struct Notifier {
    seen: BTreeSet<(u32, AttentionKind, u64)>,
    primed: bool,
}

impl Notifier {
    /// The toasts for items not seen in the previous call. The very first call only records what is
    /// there when `announce_existing` is false (so starting the app does not replay old items).
    pub fn update(&mut self, views: &[ServerView], lang: Lang, announce_existing: bool) -> Vec<Toast> {
        let mut now = BTreeSet::new();
        let mut out = Vec::new();
        for v in views {
            let Ok(s) = &v.status else { continue };
            for a in &s.attention {
                // A call that only MAY ask for a password: no toast (it would come long before the
                // window and point at nothing); the toast comes when the window is visible.
                if is_quiet(s, a) {
                    continue;
                }
                let key = (v.pid, a.kind, a.since_ms);
                if now.insert(key) && !self.seen.contains(&key) && (self.primed || announce_existing) {
                    let (title, body) = attention_text_of(lang, s, a);
                    let from = tr(
                        lang,
                        S::AttnFrom,
                        &[("pid", &v.pid.to_string()), ("client", &v.client(lang))],
                    );
                    let focus_worker = match (a.kind, password_ask(s)) {
                        (AttentionKind::PasswordPrompt, Some(PasswordAsk::WindowOpen { worker_pid })) => {
                            worker_pid
                        }
                        _ => None,
                    };
                    let body = if focus_worker.is_some() {
                        // Short: what to do now. The long text (never stores passwords) is in the window.
                        format!("{}\n{from}", S::AttnPasswordClick.get(lang))
                    } else {
                        format!("{body}\n{from}")
                    };
                    out.push(Toast {
                        title: title.to_owned(),
                        body,
                        pid: v.pid,
                        kind: a.kind,
                        focus_worker,
                    });
                }
            }
        }
        self.seen = now;
        self.primed = true;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;
    use tia_mcp::status::{Attention, Liveness, ServerStatus};

    fn view(pid: u32, att: &[(AttentionKind, u64)]) -> ServerView {
        ServerView {
            pid,
            path: PathBuf::new(),
            status: Ok(ServerStatus {
                pid,
                attention: att
                    .iter()
                    .map(|(k, t)| Attention {
                        kind: *k,
                        since_ms: *t,
                        ..Attention::default()
                    })
                    .collect(),
                ..ServerStatus::default()
            }),
            age: Duration::ZERO,
            liveness: Liveness::Live,
            gone: false,
            client_gone: false,
        }
    }

    #[test]
    fn notifies_once_per_new_item() {
        let mut n = Notifier::default();
        // Start: existing items are only recorded.
        assert!(
            n.update(&[view(1, &[(AttentionKind::TiaDialog, 5)])], Lang::It, false)
                .is_empty()
        );
        // Same item again: nothing.
        assert!(
            n.update(&[view(1, &[(AttentionKind::TiaDialog, 5)])], Lang::It, false)
                .is_empty()
        );
        // New item on another server.
        let t = n.update(
            &[
                view(1, &[(AttentionKind::TiaDialog, 5)]),
                view(2, &[(AttentionKind::OpennessApproval, 9)]),
            ],
            Lang::It,
            false,
        );
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].pid, 2);
        assert!(t[0].title.contains("approvazione Openness"), "{}", t[0].title);
        assert!(t[0].body.contains("Server PID 2"), "{}", t[0].body);
        // Gone and back (new start time): notifies again.
        n.update(&[], Lang::It, false);
        let t = n.update(
            &[view(2, &[(AttentionKind::OpennessApproval, 20)])],
            Lang::En,
            false,
        );
        assert_eq!(t.len(), 1);
        assert!(t[0].title.contains("Openness approval"));
        // Password: the text points at the tia-mcp window and carries no secret.
        let t = n.update(&[view(3, &[(AttentionKind::PasswordPrompt, 1)])], Lang::It, false);
        assert!(t[0].body.contains("finestra tia-mcp"), "{}", t[0].body);
        // announce_existing on the first call.
        let mut n = Notifier::default();
        assert_eq!(
            n.update(&[view(1, &[(AttentionKind::Confirmation, 5)])], Lang::It, true)
                .len(),
            1
        );
    }

    /// Field report 2026-12-10: the toast came long before the password window (it was raised when a
    /// call with interactive_password started) and clicking it showed nothing. Now: no toast while a
    /// call only MAY ask; one toast per window that really opens, and it targets that worker's window.
    #[test]
    fn password_toast_only_for_an_open_window_and_it_targets_the_worker() {
        let mut n = Notifier::default();
        n.update(&[], Lang::En, false);
        // A download with interactive_password runs: TIA Portal has not asked yet.
        let mut v = view(7, &[(AttentionKind::PasswordPrompt, 100)]);
        if let Ok(s) = &mut v.status {
            s.calls.in_flight.push(tia_mcp::status::InFlight {
                tool: "tia_online".into(),
                action: "download".into(),
                since_ms: 100,
                may_ask_password: true,
            });
            s.worker.pid = Some(4711);
        }
        assert!(n.update(std::slice::from_ref(&v), Lang::En, false).is_empty());
        // TIA Portal asks: the window is visible.
        if let Ok(s) = &mut v.status {
            s.attention[0].since_ms = 5000;
            s.password_window = Some(tia_mcp::status::PasswordWindow {
                since_ms: 5000,
                worker_pid: Some(4711),
            });
        }
        let t = n.update(std::slice::from_ref(&v), Lang::En, false);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].focus_worker, Some(4711));
        assert!(t[0].title.contains("password"), "{}", t[0].title);
        assert!(t[0].body.contains("front"), "{}", t[0].body);
        // Same window: no second toast.
        assert!(n.update(std::slice::from_ref(&v), Lang::En, false).is_empty());
        // TIA Portal asks again (attempt 2): a new window, a new toast.
        if let Ok(s) = &mut v.status {
            s.attention[0].since_ms = 9000;
            s.password_window.as_mut().unwrap().since_ms = 9000;
        }
        assert_eq!(n.update(std::slice::from_ref(&v), Lang::En, false).len(), 1);
        // Call ended with PASSWORD_REQUIRED: a toast that does not point at a window.
        let mut r = view(8, &[(AttentionKind::PasswordPrompt, 20_000)]);
        if let Ok(s) = &mut r.status {
            s.worker.pid = Some(4712);
        }
        let t = n.update(&[r], Lang::En, false);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].focus_worker, None);
        assert!(t[0].body.contains("interactive_password"), "{}", t[0].body);
    }
}
