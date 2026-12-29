//! Pagination: `limit` bounds and opaque cursors.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error_code::ErrorCode;

/// Default page size.
pub const DEFAULT_LIMIT: u32 = 200;
/// Maximum page size.
pub const MAX_LIMIT: u32 = 1000;

const CURSOR_PREFIX: &str = "c1";
const CURSOR_HEX_LEN: usize = 16;

/// Pagination request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Page {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// The cursor string was not produced by [`encode_cursor`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid cursor `{0}`")]
pub struct CursorError(pub String);

impl CursorError {
    pub const fn error_code(&self) -> ErrorCode {
        ErrorCode::ValidationFailed
    }
}

/// Encode an item offset as an opaque cursor.
pub fn encode_cursor(offset: u64) -> String {
    format!("{CURSOR_PREFIX}{offset:0width$x}", width = CURSOR_HEX_LEN)
}

/// Decode a cursor produced by [`encode_cursor`].
pub fn decode_cursor(cursor: &str) -> Result<u64, CursorError> {
    let bad = || CursorError(cursor.chars().take(64).collect());
    let hex = cursor.strip_prefix(CURSOR_PREFIX).ok_or_else(bad)?;
    if hex.len() != CURSOR_HEX_LEN
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(bad());
    }
    u64::from_str_radix(hex, 16).map_err(|_| bad())
}

impl Page {
    /// `limit` clamped to `1..=MAX_LIMIT`, `DEFAULT_LIMIT` when absent.
    pub fn effective_limit(&self) -> u32 {
        self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
    }

    /// Start offset (0 without cursor).
    pub fn offset(&self) -> Result<u64, CursorError> {
        self.cursor.as_deref().map_or(Ok(0), decode_cursor)
    }

    /// Apply the page to an already sorted slice: returns the items and the next cursor.
    pub fn slice<'a, T>(&self, items: &'a [T]) -> Result<(&'a [T], Option<String>), CursorError> {
        let start = usize::try_from(self.offset()?)
            .unwrap_or(usize::MAX)
            .min(items.len());
        let end = start
            .saturating_add(self.effective_limit() as usize)
            .min(items.len());
        let next = (end < items.len()).then(|| encode_cursor(end as u64));
        Ok((&items[start..end], next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits() {
        assert_eq!(Page::default().effective_limit(), 200);
        assert_eq!(
            Page {
                cursor: None,
                limit: Some(5000)
            }
            .effective_limit(),
            1000
        );
        assert_eq!(
            Page {
                cursor: None,
                limit: Some(0)
            }
            .effective_limit(),
            1
        );
        assert_eq!(
            Page {
                cursor: None,
                limit: Some(42)
            }
            .effective_limit(),
            42
        );
    }

    #[test]
    fn cursor_round_trip() {
        for off in [0u64, 1, 199, 1 << 40, u64::MAX] {
            assert_eq!(decode_cursor(&encode_cursor(off)).unwrap(), off);
        }
        assert_eq!(encode_cursor(255), "c100000000000000ff");
    }

    #[test]
    fn cursor_garbage_rejected() {
        for bad in [
            "",
            "c1",
            "garbage",
            "c1zz00000000000000",
            "c100000000000000FF",
            "c2000000000000000a",
            "c1+0000000000000a",
        ] {
            let e = decode_cursor(bad).unwrap_err();
            assert_eq!(e.error_code(), ErrorCode::ValidationFailed);
        }
    }

    #[test]
    fn slicing() {
        let items: Vec<u32> = (0..5).collect();
        let p = Page {
            cursor: None,
            limit: Some(2),
        };
        let (a, next) = p.slice(&items).unwrap();
        assert_eq!(a, [0, 1]);
        let p2 = Page {
            cursor: next,
            limit: Some(2),
        };
        let (b, next) = p2.slice(&items).unwrap();
        assert_eq!(b, [2, 3]);
        let (c, next) = Page {
            cursor: next,
            limit: Some(2),
        }
        .slice(&items)
        .unwrap();
        assert_eq!(c, [4]);
        assert_eq!(next, None);
        let past = Page {
            cursor: Some(encode_cursor(99)),
            limit: None,
        };
        assert_eq!(past.slice(&items).unwrap(), (&[][..], None));
        assert!(
            Page {
                cursor: Some("x".into()),
                limit: None
            }
            .slice(&items)
            .is_err()
        );
    }
}
