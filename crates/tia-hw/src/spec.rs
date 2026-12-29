//! Declarative desired hardware state (SPEC §5.5) and its normalized form.
//!
//! Type identifiers are always taken from `catalog_search` on the connected installation; this crate only
//! checks their syntax.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{Attributes, InterfaceRef, SubnetKind, attr};
use crate::validate::parse_ip;

/// Desired hardware state. Everything not mentioned is left alone unless `prune` is set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwPlanSpec {
    /// Delete devices, non built-in modules, subnets and IO systems the spec does not mention.
    #[serde(default)]
    pub prune: bool,
    #[serde(default)]
    pub devices: Vec<DeviceSpec>,
    #[serde(default)]
    pub subnets: Vec<SubnetSpec>,
    #[serde(default)]
    pub io_systems: Vec<IoSystemSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeviceSpec {
    pub name: String,
    /// Catalog type identifier (from `catalog_search`). A different type than the existing device = recreate.
    #[serde(rename = "type")]
    pub type_identifier: String,
    #[serde(default)]
    pub modules: Vec<ModuleSpec>,
    #[serde(default)]
    pub interfaces: Vec<InterfaceSpec>,
    #[serde(default)]
    pub attributes: Attributes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleSpec {
    #[serde(default)]
    pub rack: u32,
    pub slot: u32,
    #[serde(rename = "type")]
    pub type_identifier: String,
    /// Module name; absent = whatever TIA assigns (not checked).
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub attributes: Attributes,
}

pub const DEFAULT_INTERFACE: &str = "X1";

fn default_interface() -> String {
    DEFAULT_INTERFACE.to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InterfaceSpec {
    /// Interface label; default `X1`.
    #[serde(default = "default_interface")]
    pub name: String,
    /// IPv4 address, optionally with prefix length: `192.168.0.1/24`.
    #[serde(default)]
    pub ip: Option<String>,
    /// PROFINET device name.
    #[serde(default)]
    pub pn_name: Option<String>,
    /// Subnet to connect to. Implied by `io_system` when absent.
    #[serde(default)]
    pub subnet: Option<String>,
    /// IO system to join as IO device (or the one this interface controls: then it is a no-op).
    #[serde(default)]
    pub io_system: Option<String>,
    #[serde(default)]
    pub attributes: Attributes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubnetSpec {
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: SubnetKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IoSystemSpec {
    pub name: String,
    pub controller: InterfaceRef,
    /// Subnet; default = the subnet of the controller interface.
    #[serde(default)]
    pub subnet: Option<String>,
}

// ---------------------------------------------------------------------------------------------------------------
// Normalized form (internal): implicit values resolved, keyed by name, deterministic order.

#[derive(Debug, Clone, Default)]
pub(crate) struct NormSpec {
    pub prune: bool,
    pub devices: BTreeMap<String, NormDevice>,
    pub subnets: BTreeMap<String, SubnetKind>,
    pub io_systems: BTreeMap<String, NormIo>,
}

#[derive(Debug, Clone)]
pub(crate) struct NormDevice {
    pub type_identifier: String,
    pub attributes: Attributes,
    pub modules: BTreeMap<(u32, u32), NormModule>,
    pub interfaces: BTreeMap<String, NormIface>,
}

#[derive(Debug, Clone)]
pub(crate) struct NormModule {
    pub type_identifier: String,
    pub name: Option<String>,
    pub attributes: Attributes,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct NormIface {
    /// Includes ip_address / subnet_mask / pn_name.
    pub attributes: Attributes,
    pub subnet: Option<String>,
    /// IO system joined as member (None when unmanaged or when the interface controls it).
    pub io_member: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct NormIo {
    pub controller: InterfaceRef,
    pub subnet: Option<String>,
}

impl HwPlanSpec {
    /// Parse a JSON spec (YAML is converted to JSON by the caller).
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }

    /// Total (never fails): on an invalid spec, first occurrence wins. Call after `validate` for meaningful
    /// results.
    pub(crate) fn normalize(&self) -> NormSpec {
        let mut n = NormSpec {
            prune: self.prune,
            ..Default::default()
        };
        for s in &self.subnets {
            n.subnets.entry(s.name.clone()).or_insert(s.kind);
        }
        for d in &self.devices {
            if n.devices.contains_key(&d.name) {
                continue;
            }
            let mut nd = NormDevice {
                type_identifier: d.type_identifier.clone(),
                attributes: d.attributes.clone(),
                modules: BTreeMap::new(),
                interfaces: BTreeMap::new(),
            };
            for m in &d.modules {
                nd.modules.entry((m.rack, m.slot)).or_insert_with(|| NormModule {
                    type_identifier: m.type_identifier.clone(),
                    name: m.name.clone(),
                    attributes: m.attributes.clone(),
                });
            }
            for i in &d.interfaces {
                if nd.interfaces.contains_key(&i.name) {
                    continue;
                }
                let mut attrs = i.attributes.clone();
                if let Some(ip) = i.ip.as_deref().and_then(|s| parse_ip(s).ok()) {
                    attrs.insert(attr::IP_ADDRESS.into(), ip.addr.to_string().into());
                    if let Some(mask) = ip.mask() {
                        attrs.insert(attr::SUBNET_MASK.into(), mask.to_string().into());
                    }
                }
                if let Some(pn) = &i.pn_name {
                    attrs.insert(attr::PN_NAME.into(), pn.clone().into());
                }
                nd.interfaces.insert(
                    i.name.clone(),
                    NormIface {
                        attributes: attrs,
                        subnet: i.subnet.clone(),
                        io_member: i.io_system.clone(),
                    },
                );
            }
            n.devices.insert(d.name.clone(), nd);
        }
        for io in &self.io_systems {
            if n.io_systems.contains_key(&io.name) {
                continue;
            }
            let ctrl_subnet = n
                .devices
                .get(&io.controller.device)
                .and_then(|d| d.interfaces.get(&io.controller.interface))
                .and_then(|i| i.subnet.clone());
            let subnet = io.subnet.clone().or(ctrl_subnet);
            // The controller interface is managed by the spec even when not listed under its device.
            if let Some(d) = n.devices.get_mut(&io.controller.device) {
                let iface = d.interfaces.entry(io.controller.interface.clone()).or_default();
                if iface.subnet.is_none() {
                    iface.subnet = subnet.clone();
                }
            }
            n.io_systems.insert(
                io.name.clone(),
                NormIo {
                    controller: io.controller.clone(),
                    subnet,
                },
            );
        }
        // Member interfaces: implied subnet; joining the system you control is a no-op.
        let ios = n.io_systems.clone();
        for (dname, d) in &mut n.devices {
            for (iname, i) in &mut d.interfaces {
                let Some(x) = i.io_member.clone() else { continue };
                let Some(io) = ios.get(&x) else { continue };
                if io.controller.device == *dname && io.controller.interface == *iname {
                    i.io_member = None;
                }
                if i.subnet.is_none() {
                    i.subnet = io.subnet.clone();
                }
            }
        }
        n
    }
}
