//! Worker selection by TIA version.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use tia_protocol::ErrorCode;

use crate::config::WorkerCommand;
use crate::error::CallError;

/// A TIA Portal major version with a worker build. Ordered oldest → newest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TiaVersion {
    V19,
    V20,
    V21,
}

impl TiaVersion {
    pub const ALL: [TiaVersion; 3] = [TiaVersion::V19, TiaVersion::V20, TiaVersion::V21];

    /// Stable string (`"V21"`), as used on the protocol.
    pub const fn as_str(self) -> &'static str {
        match self {
            TiaVersion::V19 => "V19",
            TiaVersion::V20 => "V20",
            TiaVersion::V21 => "V21",
        }
    }
}

impl fmt::Display for TiaVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TiaVersion {
    type Err = CallError;

    /// Accepts `V21`, `v21` and `21`.
    fn from_str(s: &str) -> Result<Self, CallError> {
        let t = s.trim();
        let digits = t.strip_prefix(['V', 'v']).unwrap_or(t);
        TiaVersion::ALL
            .into_iter()
            .find(|v| &v.as_str()[1..] == digits)
            .ok_or_else(|| {
                CallError::new(
                    ErrorCode::UnsupportedOnVersion,
                    format!("unknown TIA version `{s}`"),
                )
                .with_hint("supported versions: V19, V20, V21")
            })
    }
}

/// Available worker commands per TIA version.
#[derive(Debug, Clone, Default)]
pub struct WorkerRegistry {
    workers: BTreeMap<TiaVersion, WorkerCommand>,
}

impl WorkerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register (or replace) the worker for `version`.
    pub fn insert(&mut self, version: TiaVersion, command: WorkerCommand) -> &mut Self {
        self.workers.insert(version, command);
        self
    }

    /// Available versions, oldest first.
    pub fn available(&self) -> Vec<TiaVersion> {
        self.workers.keys().copied().collect()
    }

    pub fn get(&self, version: TiaVersion) -> Option<&WorkerCommand> {
        self.workers.get(&version)
    }

    /// Pick the requested version, or the highest available one when `requested` is `None`.
    /// Missing ⇒ `UNSUPPORTED_ON_VERSION` with a hint listing the available versions.
    pub fn select(&self, requested: Option<&str>) -> Result<(TiaVersion, &WorkerCommand), CallError> {
        let found = match requested {
            Some(s) => {
                let v = s
                    .parse::<TiaVersion>()
                    .map_err(|e| e.with_hint(self.available_hint()))?;
                self.workers.get_key_value(&v)
            }
            None => self.workers.last_key_value(),
        };
        found.map(|(v, c)| (*v, c)).ok_or_else(|| {
            let message = match requested {
                Some(s) => format!("no worker is available for TIA {s}"),
                None => "no TIA worker is available".to_owned(),
            };
            CallError::new(ErrorCode::UnsupportedOnVersion, message).with_hint(self.available_hint())
        })
    }

    fn available_hint(&self) -> String {
        let list: Vec<&str> = self.workers.keys().map(|v| v.as_str()).collect();
        if list.is_empty() {
            "available versions: none (no TIA worker is installed)".to_owned()
        } else {
            format!("available versions: {}", list.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(versions: &[TiaVersion]) -> WorkerRegistry {
        let mut r = WorkerRegistry::new();
        for v in versions {
            r.insert(*v, WorkerCommand::new(format!("worker-{v}.exe")));
        }
        r
    }

    #[test]
    fn picks_highest_by_default() {
        let r = reg(&[TiaVersion::V19, TiaVersion::V21]);
        let (v, c) = r.select(None).unwrap();
        assert_eq!(v, TiaVersion::V21);
        assert_eq!(c.program.to_str(), Some("worker-V21.exe"));
    }

    #[test]
    fn picks_requested() {
        let r = reg(&[TiaVersion::V19, TiaVersion::V21]);
        assert_eq!(r.select(Some("V19")).unwrap().0, TiaVersion::V19);
        assert_eq!(r.select(Some("v21")).unwrap().0, TiaVersion::V21);
        assert_eq!(r.available(), vec![TiaVersion::V19, TiaVersion::V21]);
    }

    #[test]
    fn missing_version_is_unsupported_with_hint() {
        let r = reg(&[TiaVersion::V19, TiaVersion::V21]);
        let e = r.select(Some("V20")).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedOnVersion);
        assert_eq!(e.hint.as_deref(), Some("available versions: V19, V21"));
        let e = r.select(Some("V18")).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedOnVersion);
        assert_eq!(e.hint.as_deref(), Some("available versions: V19, V21"));
        let e = WorkerRegistry::new().select(None).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedOnVersion);
        assert!(e.hint.unwrap().contains("none"));
    }

    #[test]
    fn version_strings() {
        for v in TiaVersion::ALL {
            assert_eq!(v.as_str().parse::<TiaVersion>().unwrap(), v);
            assert_eq!(v.to_string(), v.as_str());
        }
        assert!(TiaVersion::V19 < TiaVersion::V21);
    }
}
