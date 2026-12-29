//! Capability matrix (SPEC §3.5) and feature keys.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Every known feature key (dot-separated, sorted). Workers report a status for each key in
/// `worker.hello`; every `MethodSpec::capability` is one of these.
pub const CAPABILITY_KEYS: &[&str] = &[
    "block.compile",
    "block.create_from_source",
    "block.delete",
    "block.export.scl_source",
    "block.export.simatic_sd",
    "block.export.xml",
    "block.import.scl_source",
    "block.import.simatic_sd",
    "block.import.xml",
    "block.interface",
    "block.list",
    "block.rename",
    "db.create_instance",
    "db.set_start_values",
    "db.snapshot",
    "hw.aml_export",
    "hw.aml_import",
    "hw.attributes",
    "hw.catalog",
    "hw.compile",
    "hw.create_device",
    "hw.delete",
    "hw.hwd_yaml",
    "hw.network",
    "hw.plug",
    "hw.protect",
    "hw.read",
    "hw.rename",
    "lib.read",
    "lib.write",
    "object.describe",
    "object.get_attributes",
    "object.invoke",
    "object.list_children",
    "object.set_attributes",
    "online.compare",
    "online.download",
    "plcsim_adv",
    "project.close",
    "project.create",
    "project.hash",
    "project.list_devices",
    "project.list_plc_software",
    "project.open",
    "project.retrieve_archive",
    "project.save",
    "project.tree",
    "session.attach",
    "session.core",
    "session.launch",
    "session.list_running",
    "snapshot",
    "tags.bulk",
    "tags.constants",
    "tags.create",
    "tags.delete",
    "tags.list",
    "tags.rename",
    "tags.set",
    "tags.table.create",
    "tags.table.delete",
    "tags.table.export",
    "tags.table.import",
    "tags.table.rename",
    "udt.delete",
    "udt.export",
    "udt.list",
    "ui.show_in_editor",
    "worker.core",
    "xref.references",
    "xref.tag_usages",
];

/// Whether `key` is a known capability key.
pub fn is_capability_key(key: &str) -> bool {
    CAPABILITY_KEYS.binary_search(&key).is_ok()
}

/// Support status of one feature on the connected TIA version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    Supported,
    Unsupported,
    Unknown,
}

/// One entry of the capability matrix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Capability {
    pub status: CapabilityStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Minimum TIA version supporting the feature, e.g. `V21.1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_version: Option<String>,
}

impl Capability {
    pub fn supported() -> Self {
        Capability {
            status: CapabilityStatus::Supported,
            reason: None,
            min_version: None,
        }
    }

    pub fn unsupported(reason: impl Into<String>, min_version: Option<String>) -> Self {
        Capability {
            status: CapabilityStatus::Unsupported,
            reason: Some(reason.into()),
            min_version,
        }
    }

    pub fn unknown() -> Self {
        Capability {
            status: CapabilityStatus::Unknown,
            reason: None,
            min_version: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_sorted_unique_and_well_formed() {
        let mut sorted = CAPABILITY_KEYS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted, CAPABILITY_KEYS,
            "CAPABILITY_KEYS must be sorted and unique"
        );
        for k in CAPABILITY_KEYS {
            assert!(
                !k.is_empty() && k.split('.').all(|p| !p.is_empty()),
                "bad key {k}"
            );
            assert!(
                k.chars().all(|c| c.is_ascii_lowercase() || c == '.' || c == '_'),
                "bad key {k}"
            );
        }
    }

    #[test]
    fn spec_keys_present() {
        for k in [
            "session.attach",
            "project.tree",
            "block.list",
            "block.export.xml",
            "block.export.scl_source",
            "block.export.simatic_sd",
            "block.compile",
            "tags.list",
            "tags.create",
            "tags.delete",
            "udt.list",
            "snapshot",
            "object.describe",
            "object.get_attributes",
            "object.list_children",
            "block.import.xml",
            "block.import.scl_source",
            "hw.create_device",
            "hw.aml_import",
            "hw.hwd_yaml",
            "db.snapshot",
            "online.download",
            "plcsim_adv",
            // worker-protocol.md §6.1
            "tags.table.create",
            "tags.table.rename",
            "tags.table.delete",
            "tags.set",
            "tags.rename",
            "tags.bulk",
            "tags.constants",
            "xref.tag_usages",
            "block.create_from_source",
            "block.import.simatic_sd",
            "block.delete",
            "block.rename",
            "udt.export",
            "udt.delete",
            "db.create_instance",
            "db.set_start_values",
            "project.save",
            "project.create",
            "project.retrieve_archive",
        ] {
            assert!(is_capability_key(k), "missing {k}");
        }
        assert!(!is_capability_key("nope"));
    }

    #[test]
    fn capability_json() {
        let c = Capability::unsupported("needs V21.1", Some("V21.1".into()));
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"status":"unsupported","reason":"needs V21.1","min_version":"V21.1"}"#
        );
        assert_eq!(
            serde_json::to_string(&Capability::supported()).unwrap(),
            r#"{"status":"supported"}"#
        );
        let back: Capability = serde_json::from_str(r#"{"status":"unknown"}"#).unwrap();
        assert_eq!(back, Capability::unknown());
    }
}
