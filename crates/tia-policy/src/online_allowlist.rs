//! Download / compare target allowlist (AC-070, SPEC §9.5, ADR-0016).
//!
//! Format of `policy/online-allowlist.toml` (also any file given with `--online-allowlist`):
//!
//! ```toml
//! target = [
//!   { plcsim_instance = "tia-mcp-sim" },               # a PLCSIM Advanced instance (softbus)
//!   { ip = "192.168.0.10", pn_name = "plc-line1" },     # a real device: IP AND PROFINET name
//! ]
//! ```
//! (`[[target]]` tables are equivalent.) Entries from `--allowed-target` / `TIA_MCP_ALLOWED_TARGETS`
//! use the text form `plcsim:<instance>` or `device:<ip>/<pn_name>`. The default is EMPTY: nothing
//! may be downloaded to or compared with until a human lists the target. The PG/PC interface is not
//! part of an entry: a device entry allows that device through any interface, a PLCSIM entry only
//! through the softbus `PLCSIM` interface.

use std::fmt;
use std::net::Ipv4Addr;
use std::path::Path;

use serde::Deserialize;
use tia_protocol::{ErrorCode, OnlineTarget};

use crate::denial::Denial;

/// Hint of every allowlist refusal.
pub const ALLOWLIST_HINT: &str = "the target is not in the online allowlist (default: empty, nothing allowed). \
     Only a person can allow it, while the server runs: tia-mcp-control > Allowed targets, or \
     `tia-mcp config add-target plcsim:<instance>` / `device:<ip>/<pn_name>` (config.toml); or at start \
     --allowed-target / --online-allowlist <file> (format: policy/online-allowlist.toml). The agent cannot change it.";

/// One allowed target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowEntry {
    Plcsim { instance: String },
    Device { ip: Ipv4Addr, pn_name: String },
}

impl fmt::Display for AllowEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AllowEntry::Plcsim { instance } => write!(f, "plcsim:{instance}"),
            AllowEntry::Device { ip, pn_name } => write!(f, "device:{ip}/{pn_name}"),
        }
    }
}

/// A malformed allowlist file or entry.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("online allowlist: {0}")]
pub struct AllowlistError(pub String);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    #[serde(default)]
    plcsim_instance: Option<String>,
    #[serde(default)]
    ip: Option<String>,
    #[serde(default)]
    pn_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    target: Vec<RawEntry>,
}

fn non_empty(what: &str, s: &str) -> Result<String, AllowlistError> {
    let t = s.trim();
    if t.is_empty() || t.chars().any(char::is_control) {
        return Err(AllowlistError(format!(
            "{what} must be a non-empty single-line text"
        )));
    }
    Ok(t.to_owned())
}

fn parse_ip(s: &str) -> Result<Ipv4Addr, AllowlistError> {
    s.trim()
        .parse::<Ipv4Addr>()
        .map_err(|_| AllowlistError(format!("`{s}` is not an IPv4 address")))
}

impl AllowEntry {
    fn from_raw(r: RawEntry) -> Result<AllowEntry, AllowlistError> {
        match (r.plcsim_instance, r.ip, r.pn_name) {
            (Some(i), None, None) => Ok(AllowEntry::Plcsim {
                instance: non_empty("plcsim_instance", &i)?,
            }),
            (None, Some(ip), Some(pn)) => Ok(AllowEntry::Device {
                ip: parse_ip(&ip)?,
                pn_name: non_empty("pn_name", &pn)?,
            }),
            _ => Err(AllowlistError(
                "an entry is either { plcsim_instance = \"..\" } or { ip = \"..\", pn_name = \"..\" } (both ip and \
                 pn_name)"
                    .into(),
            )),
        }
    }

    /// Text form `plcsim:<instance>` or `device:<ip>/<pn_name>`.
    pub fn parse_spec(s: &str) -> Result<AllowEntry, AllowlistError> {
        let s = s.trim();
        if let Some(i) = s.strip_prefix("plcsim:") {
            return Ok(AllowEntry::Plcsim {
                instance: non_empty("plcsim instance", i)?,
            });
        }
        if let Some(rest) = s.strip_prefix("device:")
            && let Some((ip, pn)) = rest.split_once('/')
        {
            return Ok(AllowEntry::Device {
                ip: parse_ip(ip)?,
                pn_name: non_empty("pn_name", pn)?,
            });
        }
        Err(AllowlistError(format!(
            "`{s}`: expected plcsim:<instance> or device:<ip>/<pn_name>"
        )))
    }

    fn matches(&self, t: &OnlineTarget) -> bool {
        match (self, t) {
            (AllowEntry::Plcsim { instance }, OnlineTarget::Plcsim { instance: i }) => instance == i,
            (
                AllowEntry::Device { ip, pn_name },
                OnlineTarget::Device {
                    ip: tip,
                    pn_name: tpn,
                    ..
                },
            ) => {
                tip.trim().parse::<Ipv4Addr>().is_ok_and(|a| a == *ip)
                    && pn_name.eq_ignore_ascii_case(tpn.trim())
            }
            _ => false,
        }
    }
}

/// The allowlist. Default: empty (nothing allowed).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnlineAllowlist {
    entries: Vec<AllowEntry>,
}

impl OnlineAllowlist {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn from_toml_str(text: &str) -> Result<Self, AllowlistError> {
        let raw: RawFile = toml::from_str(text).map_err(|e| AllowlistError(e.to_string()))?;
        let entries = raw
            .target
            .into_iter()
            .map(AllowEntry::from_raw)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(OnlineAllowlist { entries })
    }

    pub fn load(path: &Path) -> Result<Self, AllowlistError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| AllowlistError(format!("cannot read {}: {e}", path.display())))?;
        Self::from_toml_str(&text).map_err(|e| AllowlistError(format!("{}: {}", path.display(), e.0)))
    }

    /// Adds entries in text form (`--allowed-target`); empty strings are ignored.
    pub fn with_specs<S: AsRef<str>>(mut self, specs: &[S]) -> Result<Self, AllowlistError> {
        for s in specs.iter().map(AsRef::as_ref).filter(|s| !s.trim().is_empty()) {
            self.entries.push(AllowEntry::parse_spec(s)?);
        }
        Ok(self)
    }

    pub fn entries(&self) -> &[AllowEntry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `Ok` if `target` is listed, else `PERMISSION_MODE` with [`ALLOWLIST_HINT`].
    pub fn check(&self, target: &OnlineTarget) -> Result<(), Denial> {
        if self.entries.iter().any(|e| e.matches(target)) {
            Ok(())
        } else {
            Err(Denial::new(
                ErrorCode::PermissionMode,
                format!(
                    "target `{}` is not in the online allowlist ({} entr{})",
                    target.canonical(),
                    self.entries.len(),
                    if self.entries.len() == 1 { "y" } else { "ies" }
                ),
                ALLOWLIST_HINT,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sim(i: &str) -> OnlineTarget {
        OnlineTarget::Plcsim { instance: i.into() }
    }

    fn dev(ip: &str, pn: &str) -> OnlineTarget {
        OnlineTarget::Device {
            ip: ip.into(),
            pn_name: pn.into(),
            pc_interface: "NIC".into(),
        }
    }

    #[test]
    fn default_is_empty_and_refuses_everything() {
        let a = OnlineAllowlist::default();
        assert!(a.is_empty());
        for t in [sim("tia-mcp-sim"), dev("192.168.0.1", "plc")] {
            let d = a.check(&t).unwrap_err();
            assert_eq!(d.code, ErrorCode::PermissionMode);
            assert!(d.hint.contains("allowlist") && d.hint.contains("cannot change"));
        }
    }

    #[test]
    fn repo_file_is_empty() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/online-allowlist.toml");
        let a = OnlineAllowlist::load(&p).unwrap();
        assert!(
            a.is_empty(),
            "policy/online-allowlist.toml must stay empty by default"
        );
    }

    #[test]
    fn toml_forms() {
        let a = OnlineAllowlist::from_toml_str(
            r#"target = [ { plcsim_instance = "tia-mcp-sim" }, { ip = "192.168.0.10", pn_name = "plc-line1" } ]"#,
        )
        .unwrap();
        assert_eq!(a.entries().len(), 2);
        let b = OnlineAllowlist::from_toml_str(
            "[[target]]\nplcsim_instance = \"tia-mcp-sim\"\n[[target]]\nip = \"192.168.0.10\"\npn_name = \"plc-line1\"\n",
        )
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(a.entries()[0].to_string(), "plcsim:tia-mcp-sim");
        assert_eq!(a.entries()[1].to_string(), "device:192.168.0.10/plc-line1");
    }

    #[test]
    fn bad_entries_are_errors() {
        for bad in [
            r#"target = [ { ip = "192.168.0.10" } ]"#,
            r#"target = [ { pn_name = "x" } ]"#,
            r#"target = [ { plcsim_instance = "a", ip = "1.2.3.4", pn_name = "x" } ]"#,
            r#"target = [ { plcsim_instance = "" } ]"#,
            r#"target = [ { ip = "999.1.1.1", pn_name = "x" } ]"#,
            r#"target = [ { ip = "1.2.3.4", pn_name = "x", password = "p" } ]"#,
            r#"targets = []"#,
            r#"target = [ {} ]"#,
        ] {
            assert!(OnlineAllowlist::from_toml_str(bad).is_err(), "{bad}");
        }
        for bad in [
            "",
            "plcsim:",
            "device:1.2.3.4",
            "device:nope/x",
            "sim:a",
            "1.2.3.4",
        ] {
            assert!(AllowEntry::parse_spec(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn matching() {
        let a = OnlineAllowlist::empty()
            .with_specs(&["plcsim:tia-mcp-sim", "device:192.168.0.10/plc-line1", " "])
            .unwrap();
        assert_eq!(a.entries().len(), 2);
        assert!(a.check(&sim("tia-mcp-sim")).is_ok());
        // exact instance name only
        assert!(a.check(&sim("TIA-MCP-SIM")).is_err());
        assert!(a.check(&sim("tia-mcp-sim2")).is_err());
        // device: IP and PROFINET name must both match (name case-insensitive)
        assert!(a.check(&dev("192.168.0.10", "plc-line1")).is_ok());
        assert!(a.check(&dev("192.168.0.10", "PLC-LINE1")).is_ok());
        assert!(a.check(&dev("192.168.0.11", "plc-line1")).is_err());
        assert!(a.check(&dev("192.168.0.10", "plc-line2")).is_err());
        assert!(a.check(&dev("not-an-ip", "plc-line1")).is_err());
        // a PLCSIM entry never allows a device and vice versa
        let only_sim = OnlineAllowlist::empty()
            .with_specs(&["plcsim:plc-line1"])
            .unwrap();
        assert!(only_sim.check(&dev("192.168.0.10", "plc-line1")).is_err());
        let only_dev = OnlineAllowlist::empty()
            .with_specs(&["device:192.168.0.10/tia-mcp-sim"])
            .unwrap();
        assert!(only_dev.check(&sim("tia-mcp-sim")).is_err());
    }
}
