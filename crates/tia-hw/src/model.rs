//! Hardware state as read back from a project (no Siemens types).
//!
//! The worker maps Openness objects onto this model; the Rust core plans, applies and checks against it.
//! Attribute keys are stable strings (see [`attr`]); values are typed JSON.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Attribute map: stable string key → typed JSON value.
pub type Attributes = BTreeMap<String, Value>;

/// Well-known attribute keys (stable protocol strings).
pub mod attr {
    /// IPv4 address of an interface, dotted quad (`"192.168.0.1"`).
    pub const IP_ADDRESS: &str = "ip_address";
    /// Subnet mask of an interface, dotted quad (`"255.255.255.0"`).
    pub const SUBNET_MASK: &str = "subnet_mask";
    /// PROFINET device name (NameOfStation) of an interface.
    pub const PN_NAME: &str = "pn_name";
    /// Name of a module; on a module target `set_attributes` with this key renames it.
    pub const NAME: &str = "name";
}

/// Whole hardware configuration of a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwState {
    #[serde(default)]
    pub devices: Vec<Device>,
    #[serde(default)]
    pub subnets: Vec<Subnet>,
    #[serde(default)]
    pub io_systems: Vec<IoSystem>,
}

/// A device (station): PLC, ET 200 head, HMI, ...
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Device {
    pub name: String,
    /// Catalog type identifier, e.g. `OrderNumber:…/V…`, `GSD:…`, `System:…`.
    pub type_identifier: String,
    /// Top-level device items (modules) by rack/slot.
    #[serde(default)]
    pub items: Vec<DeviceItem>,
    /// Network interfaces, addressed by their label (e.g. `X1`).
    #[serde(default)]
    pub interfaces: Vec<Interface>,
    #[serde(default)]
    pub attributes: Attributes,
}

/// A device item (module, submodule) at a rack/slot position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceItem {
    pub name: String,
    #[serde(default)]
    pub rack: u32,
    pub slot: u32,
    #[serde(default)]
    pub type_identifier: Option<String>,
    /// Item that comes with the device (CPU, head module, built-in interface): never unplugged or pruned.
    #[serde(default)]
    pub built_in: bool,
    #[serde(default)]
    pub attributes: Attributes,
    /// Sub-items (sub-slots). Kept for fidelity; the planner works on top-level items only.
    #[serde(default)]
    pub children: Vec<DeviceItem>,
}

/// A network interface of a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Interface {
    /// Interface label, e.g. `X1`.
    pub name: String,
    #[serde(default)]
    pub attributes: Attributes,
}

/// Reference to an interface of a device.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
pub struct InterfaceRef {
    pub device: String,
    pub interface: String,
}

impl InterfaceRef {
    pub fn new(device: impl Into<String>, interface: impl Into<String>) -> Self {
        Self {
            device: device.into(),
            interface: interface.into(),
        }
    }
}

impl std::fmt::Display for InterfaceRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.device, self.interface)
    }
}

/// Subnet type, as a stable protocol string.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub enum SubnetKind {
    /// PROFINET / Industrial Ethernet.
    #[default]
    #[serde(rename = "PROFINET")]
    Profinet,
    #[serde(rename = "PROFIBUS")]
    Profibus,
    #[serde(rename = "MPI")]
    Mpi,
    #[serde(rename = "ASI")]
    Asi,
}

/// A subnet and the interfaces attached to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Subnet {
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: SubnetKind,
    #[serde(default)]
    pub interfaces: Vec<InterfaceRef>,
}

/// An IO system (PROFINET IO system / DP master system).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IoSystem {
    pub name: String,
    pub controller: InterfaceRef,
    pub subnet: String,
    /// Interfaces assigned as IO devices.
    #[serde(default)]
    pub members: Vec<InterfaceRef>,
}

impl HwState {
    pub fn device(&self, name: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.name == name)
    }
    pub fn device_mut(&mut self, name: &str) -> Option<&mut Device> {
        self.devices.iter_mut().find(|d| d.name == name)
    }
    pub fn subnet(&self, name: &str) -> Option<&Subnet> {
        self.subnets.iter().find(|s| s.name == name)
    }
    pub fn io_system(&self, name: &str) -> Option<&IoSystem> {
        self.io_systems.iter().find(|s| s.name == name)
    }
    /// Subnet the interface is attached to.
    pub fn subnet_of(&self, r: &InterfaceRef) -> Option<&str> {
        self.subnets
            .iter()
            .find(|s| s.interfaces.contains(r))
            .map(|s| s.name.as_str())
    }
    /// IO system the interface is assigned to as IO device.
    pub fn io_system_of_member(&self, r: &InterfaceRef) -> Option<&str> {
        self.io_systems
            .iter()
            .find(|s| s.members.contains(r))
            .map(|s| s.name.as_str())
    }
    /// True when the interface is controller of, or member in, any IO system.
    pub fn in_io_system(&self, r: &InterfaceRef) -> bool {
        self.io_systems
            .iter()
            .any(|s| &s.controller == r || s.members.contains(r))
    }

    /// Sorted copy (devices, items, interfaces, subnets, io systems and their references by name/position):
    /// two states describing the same configuration compare equal after this.
    pub fn canonical(&self) -> HwState {
        let mut s = self.clone();
        s.devices.sort_by(|a, b| a.name.cmp(&b.name));
        for d in &mut s.devices {
            sort_items(&mut d.items);
            d.interfaces.sort_by(|a, b| a.name.cmp(&b.name));
        }
        s.subnets.sort_by(|a, b| a.name.cmp(&b.name));
        for n in &mut s.subnets {
            n.interfaces.sort();
        }
        s.io_systems.sort_by(|a, b| a.name.cmp(&b.name));
        for io in &mut s.io_systems {
            io.members.sort();
        }
        s
    }

    /// sha256 (hex) of the canonical JSON form. Usable as a hardware-only project hash.
    pub fn fingerprint(&self) -> String {
        sha256_hex(&serde_json::to_vec(&self.canonical()).unwrap_or_default())
    }
}

fn sort_items(items: &mut [DeviceItem]) {
    items.sort_by_key(|i| (i.rack, i.slot));
    for i in items {
        sort_items(&mut i.children);
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
