//! One-time confirmation tokens for class D (SPEC §9.4): bound to `(action, target,
//! project_hash)`, valid [`TOKEN_TTL`], usable once.
//!
//! Tokens are 128-bit hex strings derived from SHA-256 over (per-store seed, counter, time
//! nanos, process id). The per-store seed comes from `std::collections::hash_map::RandomState`
//! (randomly keyed by the OS at process start), so tokens are unpredictable to the agent without
//! adding an RNG dependency. Any presentation of a token burns it, whether or not it matches.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tia_protocol::ErrorCode;

use crate::clock::{Clock, SystemClock};
use crate::decide::TOKEN_HINT;
use crate::denial::Denial;
use crate::time_fmt::rfc3339_utc;

/// Lifetime of a confirmation token.
pub const TOKEN_TTL: Duration = Duration::from_secs(5 * 60);

/// An issued token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub token: String,
    pub expires_at: SystemTime,
}

impl Token {
    pub fn expires_at_rfc3339(&self) -> String {
        rfc3339_utc(self.expires_at)
    }
}

#[derive(Debug)]
struct Binding {
    action: String,
    target: String,
    project_hash: String,
    expires_at: SystemTime,
}

/// Issues and consumes one-time tokens. Thread-safe.
#[derive(Debug)]
pub struct TokenStore {
    clock: Arc<dyn Clock>,
    seed: [u8; 16],
    counter: AtomicU64,
    live: Mutex<HashMap<String, Binding>>,
}

impl Default for TokenStore {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenStore {
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }

    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        let mut seed = [0u8; 16];
        for (i, chunk) in seed.chunks_mut(8).enumerate() {
            let mut h = RandomState::new().build_hasher();
            h.write_usize(i);
            chunk.copy_from_slice(&h.finish().to_le_bytes());
        }
        TokenStore {
            clock,
            seed,
            counter: AtomicU64::new(0),
            live: Mutex::new(HashMap::new()),
        }
    }

    fn fresh_token(&self) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut h = Sha256::new();
        h.update(self.seed);
        h.update(n.to_le_bytes());
        h.update(nanos.to_le_bytes());
        h.update(std::process::id().to_le_bytes());
        let digest = h.finalize();
        hex::encode(&digest[..16])
    }

    /// Issues a token bound to `(action, target, project_hash)`, valid for [`TOKEN_TTL`].
    pub fn issue(&self, action: &str, target: &str, project_hash: &str) -> Token {
        let now = self.clock.now();
        let expires_at = now + TOKEN_TTL;
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.retain(|_, b| b.expires_at > now);
        let token = loop {
            let t = self.fresh_token();
            if !live.contains_key(&t) {
                break t;
            }
        };
        live.insert(
            token.clone(),
            Binding {
                action: action.to_owned(),
                target: target.to_owned(),
                project_hash: project_hash.to_owned(),
                expires_at,
            },
        );
        Token { token, expires_at }
    }

    /// Consumes a token. Unknown, already used, expired or differently bound tokens are refused
    /// with `CONFIRMATION_REQUIRED`; the token is burned in every case.
    pub fn consume(&self, token: &str, action: &str, target: &str, project_hash: &str) -> Result<(), Denial> {
        let now = self.clock.now();
        let binding = self.live.lock().unwrap_or_else(|e| e.into_inner()).remove(token);
        let refuse = |why: &str| {
            Err(Denial::new(
                ErrorCode::ConfirmationRequired,
                format!("confirmation token {why}"),
                TOKEN_HINT,
            ))
        };
        match binding {
            None => refuse("is unknown or was already used"),
            Some(b) if now >= b.expires_at => refuse("has expired"),
            Some(b) if b.action != action || b.target != target || b.project_hash != project_hash => {
                refuse("was issued for a different action, target or project state")
            }
            Some(_) => Ok(()),
        }
    }

    /// Revoke every issued token (ADR-0029: a person lowered the mode or removed an online target).
    /// Returns how many were still outstanding.
    pub fn revoke_all(&self) -> usize {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let n = live.len();
        live.clear();
        n
    }

    /// Number of issued, unconsumed tokens (including expired ones not yet purged).
    pub fn outstanding(&self) -> usize {
        self.live.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;

    fn store() -> (Arc<ManualClock>, TokenStore) {
        let clock = Arc::new(ManualClock::new(UNIX_EPOCH + Duration::from_secs(1_800_000_000)));
        let store = TokenStore::with_clock(clock.clone());
        (clock, store)
    }

    fn assert_refused(r: Result<(), Denial>) {
        let d = r.unwrap_err();
        assert_eq!(d.code, ErrorCode::ConfirmationRequired);
        assert!(!d.hint.is_empty());
    }

    #[test]
    fn token_shape_and_uniqueness() {
        let (_c, s) = store();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let t = s.issue("download", "PLC_1", "h");
            assert_eq!(t.token.len(), 32);
            assert!(
                t.token
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            );
            assert!(seen.insert(t.token));
        }
        // Two stores never share a seed in practice.
        assert_ne!(TokenStore::new().seed, TokenStore::new().seed);
    }

    #[test]
    fn revoke_all_burns_every_outstanding_token() {
        let (_c, s) = store();
        let a = s.issue("online.download", "plcsim:A", "h");
        let b = s.issue("online.compare", "plcsim:A", "h");
        assert_eq!(s.revoke_all(), 2);
        assert_eq!(s.outstanding(), 0);
        assert_refused(s.consume(&a.token, "online.download", "plcsim:A", "h"));
        assert_refused(s.consume(&b.token, "online.compare", "plcsim:A", "h"));
        let c = s.issue("online.download", "plcsim:A", "h");
        assert!(s.consume(&c.token, "online.download", "plcsim:A", "h").is_ok());
    }

    #[test]
    fn expiry_is_five_minutes() {
        let (c, s) = store();
        let t = s.issue("a", "t", "h");
        assert_eq!(t.expires_at, c.now() + Duration::from_secs(300));
        assert!(t.expires_at_rfc3339().ends_with('Z'));
    }

    #[test]
    fn valid_token_accepted_once() {
        let (_c, s) = store();
        let t = s.issue("download", "PLC_1", "abc");
        assert_eq!(s.consume(&t.token, "download", "PLC_1", "abc"), Ok(()));
        assert_refused(s.consume(&t.token, "download", "PLC_1", "abc"));
    }

    #[test]
    fn just_before_expiry_ok_at_expiry_refused() {
        let (c, s) = store();
        let t = s.issue("a", "t", "h");
        c.advance(TOKEN_TTL - Duration::from_millis(1));
        assert_eq!(s.consume(&t.token, "a", "t", "h"), Ok(()));
        let t = s.issue("a", "t", "h");
        c.advance(TOKEN_TTL);
        assert_refused(s.consume(&t.token, "a", "t", "h"));
    }

    #[test]
    fn wrong_binding_refused_and_burned() {
        let (_c, s) = store();
        for (a, t, h) in [
            ("other", "PLC_1", "abc"),
            ("download", "PLC_2", "abc"),
            ("download", "PLC_1", "xyz"),
        ] {
            let tok = s.issue("download", "PLC_1", "abc");
            assert_refused(s.consume(&tok.token, a, t, h));
            // burned: even the right binding is refused now
            assert_refused(s.consume(&tok.token, "download", "PLC_1", "abc"));
        }
    }

    #[test]
    fn unknown_token_refused() {
        let (_c, s) = store();
        assert_refused(s.consume("deadbeef", "a", "t", "h"));
        assert_refused(s.consume("", "a", "t", "h"));
    }

    #[test]
    fn expired_tokens_purged_on_issue() {
        let (c, s) = store();
        s.issue("a", "t", "h");
        s.issue("a", "t", "h");
        assert_eq!(s.outstanding(), 2);
        c.advance(TOKEN_TTL);
        s.issue("a", "t", "h");
        assert_eq!(s.outstanding(), 1);
    }
}
