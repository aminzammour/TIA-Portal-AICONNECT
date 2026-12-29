//! Permission mode (SPEC §5.2), set at server start; the agent cannot raise it.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Server permission mode. Default is `readonly`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Read and analyze only.
    #[default]
    Readonly,
    /// Read + write (on the open project or a working copy, see [`crate::EditStrategy`]).
    Edit,
    /// Also compare/download/live, each with confirmation tokens.
    Online,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Readonly, Mode::Edit, Mode::Online];

    pub const fn as_str(self) -> &'static str {
        match self {
            Mode::Readonly => "readonly",
            Mode::Edit => "edit",
            Mode::Online => "online",
        }
    }

    /// Edit and Online may write (edit strategy: [`crate::EditStrategy`]).
    pub const fn allows_working_copy_writes(self) -> bool {
        matches!(self, Mode::Edit | Mode::Online)
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error for a string that is not a mode. There is no silent fallback to a default.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid permission mode `{0}` (expected readonly, edit or online)")]
pub struct InvalidMode(pub String);

impl FromStr for Mode {
    type Err = InvalidMode;

    /// Accepts `readonly`, `edit`, `online` (ASCII case-insensitive, surrounding whitespace
    /// ignored). Anything else, including the empty string, is an error.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let t = s.trim();
        Mode::ALL
            .into_iter()
            .find(|m| m.as_str().eq_ignore_ascii_case(t))
            .ok_or_else(|| InvalidMode(s.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_readonly() {
        assert_eq!(Mode::default(), Mode::Readonly);
    }

    #[test]
    fn parse_and_display_round_trip() {
        for m in Mode::ALL {
            assert_eq!(m.as_str().parse::<Mode>().unwrap(), m);
            assert_eq!(m.to_string(), m.as_str());
            let json = serde_json::to_string(&m).unwrap();
            assert_eq!(json, format!("\"{}\"", m.as_str()));
            assert_eq!(serde_json::from_str::<Mode>(&json).unwrap(), m);
        }
        assert_eq!(" Edit ".parse::<Mode>().unwrap(), Mode::Edit);
    }

    #[test]
    fn invalid_mode_is_error() {
        for s in ["", "write", "admin", "read-only", "ro", "edit2", "online!"] {
            assert_eq!(s.parse::<Mode>(), Err(InvalidMode(s.to_owned())), "{s:?}");
        }
        assert!(serde_json::from_str::<Mode>("\"Edit\"").is_err());
        assert!(serde_json::from_str::<Mode>("\"admin\"").is_err());
    }
}
