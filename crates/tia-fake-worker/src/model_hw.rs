//! M3 hardware model of the fake worker (`docs/worker-protocol.md` §6.2): a tiny hardware catalog,
//! devices / device items with plug positions, network interfaces (node, IO controller, IO
//! connector attributes), subnets, IO systems, a hardware compile and AML export / import.
//!
//! The shapes mirror what real TIA V21 reported (docs/verified-facts.md, "M3 hardware"): a CPU device
//! is `System:Device.S71500` with the CPU and `Rail_0` listed by the DEVICE, modules plugged into a
//! rack / rail are listed by the device, `PnDeviceName` is read-only while
//! `PnDeviceNameAutoGeneration` is true, connecting the next interface assigns the next free IP, the
//! first IO system gets number 100. Everything else (attribute sets, catalog descriptions, compile
//! messages, the AML file content) is FAKE: the AML file only carries the fake model as JSON inside
//! a CAEX shell and must never be fed to a real TIA Portal.
//!
//! Every write works on the clone handed out by `Worker::transact`, so failures and dry runs never
//! change `project.hash`. The hardware state is part of the serialized model (hence of the hash).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tia_protocol::path::{ROOT_DEVICES, ROOT_NETWORKS};
use tia_protocol::{
    AmlImportMode, CatalogEntryInfo, CatalogSearchParams, CatalogSearchResult, ChangedResult, CompileMessage,
    CompileResult, CompileState, ErrorCode, HW_MAX_ITEMS, HwAttributeValue, HwCreateDeviceParams,
    HwCreateDeviceResult, HwDescription, HwDeviceInfo, HwGetAttributesParams, HwGetAttributesResult,
    HwInterfaceInfo, HwIoEndpointInfo, HwIoSystemInfo, HwItemInfo, HwListResult, HwListSubnetsResult,
    HwNodeInfo, HwPlugLocation, HwScope, HwSetAttributesParams, HwSetAttributesResult, HwSubnetInfo,
    HwSubnetNode, ObjectPath, PathChangedResult, Severity,
};

use crate::error::{FakeError, FakeResult};
use crate::model::{Device, DeviceItem, FakeProject, Node, RenderedExport, file_safe, join, path_of};

#[path = "model_hw_addr.rs"]
mod addr;
pub use addr::FakeAddress;
#[path = "model_hw_chan.rs"]
mod chan;
pub use chan::{FakeChannel, FakeChannelAttr};

// ---------------------------------------------------------------------------------------------
// Persistent hardware state

/// Hardware details of a device item.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HwItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classification: Option<String>,
    #[serde(default)]
    pub built_in: bool,
    /// Device-level module: name of the rack / rail (a sibling) it is plugged into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rack: Option<String>,
    /// Rack / rail: every plug position it offers (free = these minus the occupied ones).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<i32>,
    /// Writable item attributes (`Comment`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, Value>,
    /// `NetworkInterface` service (PROFINET interfaces).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iface: Option<HwIface>,
    /// Services with their own attributes (`PlcAccessLevelProvider`, ...), by type name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, BTreeMap<String, Value>>,
    /// `DeviceItem.Addresses` (FAKE allocation, `model_hw_addr.rs`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<FakeAddress>,
    /// `DeviceItem.Channels` (`model_hw_chan.rs`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<FakeChannel>,
}

/// One Ethernet `NetworkInterface` with one node and an IO controller and / or IO connector.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HwIface {
    /// Stored node attributes (`Address`, `PnDeviceName`, ...).
    pub node: BTreeMap<String, Value>,
    /// Name of the subnet the node is connected to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subnet: Option<String>,
    /// IO controller attributes (present for a controller interface).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<BTreeMap<String, Value>>,
    /// Name of the IO system this controller owns (in `subnet`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io_system: Option<String>,
    /// IO connector attributes (present for an IO device interface).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector: Option<BTreeMap<String, Value>>,
    /// `(subnet, io system)` the connector is assigned to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subnet {
    pub name: String,
    pub type_identifier: String,
    pub io_systems: Vec<IoSystem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IoSystem {
    pub name: String,
    pub number: i64,
}

// ---------------------------------------------------------------------------------------------
// Catalog

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatKind {
    Cpu,
    Im,
    Module,
}

struct CatEntry {
    type_identifier: &'static str,
    article: &'static str,
    type_name: &'static str,
    version: &'static str,
    description: &'static str,
    catalog_path: &'static str,
    /// Type identifiers this entry is compatible with (`HardwareCatalog.Find(filter, type)`).
    compatible: &'static [&'static str],
    kind: CatKind,
}

const S71500_DEVICE: &str = "System:Device.S71500";
const ET200SP_DEVICE: &str = "System:Device.ET200SP";
const ET200SP_RACK: &str = "System:Rack.ET200SP";
const S71500_RAIL: &str = "OrderNumber:6ES7 590-1***0-0AA0";
const IM_TYPE: &str = "OrderNumber:6ES7 155-6AU01-0BN0/V4.2";
const ET200SP_MODULE_COMPAT: &[&str] = &[ET200SP_RACK, IM_TYPE];

/// The fake hardware catalog (sorted by type identifier). Identifiers, article numbers, type names,
/// versions and the CPU catalog path are the ones real V21 reported; descriptions and the other
/// catalog paths are FAKE.
const CATALOG: &[CatEntry] = &[
    CatEntry {
        type_identifier: "OrderNumber:6ES7 131-6BF01-0BA0/V0.0",
        article: "6ES7 131-6BF01-0BA0",
        type_name: "DI 8x24VDC ST",
        version: "V0.0",
        description: "Digital input module, 8 inputs (FAKE description)",
        catalog_path: "Root\\Distributed I/O\\ET 200SP\\DI\\DI 8x24VDC ST\\6ES7 131-6BF01-0BA0",
        compatible: ET200SP_MODULE_COMPAT,
        kind: CatKind::Module,
    },
    CatEntry {
        type_identifier: "OrderNumber:6ES7 132-6BF01-0BA0/V0.0",
        article: "6ES7 132-6BF01-0BA0",
        type_name: "DQ 8x24VDC/0.5A ST",
        version: "V0.0",
        description: "Digital output module, 8 outputs (FAKE description)",
        catalog_path: "Root\\Distributed I/O\\ET 200SP\\DQ\\DQ 8x24VDC/0.5A ST\\6ES7 132-6BF01-0BA0",
        compatible: ET200SP_MODULE_COMPAT,
        kind: CatKind::Module,
    },
    CatEntry {
        type_identifier: chan::AQ_TYPE,
        article: "6ES7 135-6GB00-0BA1",
        type_name: "AQ 2xI ST",
        version: "V1.0",
        description: "Analog output module, 2 current outputs (FAKE description)",
        catalog_path: "Root\\Distributed I/O\\ET 200SP\\AQ\\AQ 2xI ST\\6ES7 135-6GB00-0BA1",
        compatible: ET200SP_MODULE_COMPAT,
        kind: CatKind::Module,
    },
    CatEntry {
        type_identifier: IM_TYPE,
        article: "6ES7 155-6AU01-0BN0",
        type_name: "IM 155-6 PN ST",
        version: "V4.2",
        description: "PROFINET interface module (FAKE description)",
        catalog_path: "Root\\Distributed I/O\\ET 200SP\\Interface modules\\PROFINET\\IM 155-6 PN ST\\6ES7 155-6AU01-0BN0",
        compatible: &[],
        kind: CatKind::Im,
    },
    CatEntry {
        type_identifier: "OrderNumber:6ES7 511-1AK02-0AB0/V2.8",
        article: "6ES7 511-1AK02-0AB0",
        type_name: "CPU 1511-1 PN",
        version: "V2.8",
        description: "CPU with display, 1 PROFINET interface (FAKE description)",
        catalog_path: "Root\\Controllers\\SIMATIC S7-1500\\CPU\\CPU 1511-1 PN\\6ES7 511-1AK02-0AB0",
        compatible: &[],
        kind: CatKind::Cpu,
    },
    CatEntry {
        type_identifier: "OrderNumber:6ES7 511-1AK02-0AB0/V2.9",
        article: "6ES7 511-1AK02-0AB0",
        type_name: "CPU 1511-1 PN",
        version: "V2.9",
        description: "CPU with display, 1 PROFINET interface (FAKE description)",
        catalog_path: "Root\\Controllers\\SIMATIC S7-1500\\CPU\\CPU 1511-1 PN\\6ES7 511-1AK02-0AB0",
        compatible: &[],
        kind: CatKind::Cpu,
    },
];

fn catalog_entry(type_identifier: &str) -> Option<&'static CatEntry> {
    CATALOG
        .iter()
        .find(|e| e.type_identifier.eq_ignore_ascii_case(type_identifier))
}

fn entry_info(e: &CatEntry) -> CatalogEntryInfo {
    CatalogEntryInfo {
        type_identifier: e.type_identifier.into(),
        article_number: Some(e.article.into()),
        type_name: Some(e.type_name.into()),
        version: Some(e.version.into()),
        description: Some(e.description.into()),
        catalog_path: Some(e.catalog_path.into()),
    }
}

// ---------------------------------------------------------------------------------------------
// Attributes

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ty {
    Str,
    Bool,
    Int,
    Enum(&'static [&'static str]),
    /// An enum whose members are known at run time (channel attributes, `model_hw_chan.rs`).
    Members(Vec<String>),
}

struct AttrDef {
    name: String,
    value: Value,
    writable: bool,
    ty: Ty,
}

fn def(name: &str, value: Value, writable: bool, ty: Ty) -> AttrDef {
    AttrDef {
        name: name.into(),
        value,
        writable,
        ty,
    }
}

const ACCESS_LEVELS: &[&str] = &["FullAccess", "ReadAccess", "HMIAccess", "NoAccess"];
const IP_PROTOCOL_SELECTION: &[&str] = &["Project", "SetDirectlyAtDevice"];
const ACCESS_LEVEL_SERVICE: &str = "PlcAccessLevelProvider";
const MASTER_SECRET_SERVICE: &str = "PlcMasterSecretConfigurator";

/// The object an attribute call addresses (§6.2 `scope`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Device(usize),
    Item(usize, Vec<usize>),
    Node(usize, Vec<usize>),
    Connector(usize, Vec<usize>),
    Controller(usize, Vec<usize>),
    Iface(usize, Vec<usize>),
    Service(usize, Vec<usize>, String),
    Subnet(usize),
    IoSystem(usize, usize),
    /// `DeviceItem.Addresses[index]` of a device item.
    Address(usize, Vec<usize>, usize),
    /// `DeviceItem.Channels[index]` of a device item.
    Channel(usize, Vec<usize>, usize),
}

/// Network object addressed by a `Networks/...` path.
enum Net {
    Subnet(usize),
    IoSystem(usize, usize),
}

fn validate_name(name: &str, what: &str) -> FakeResult<()> {
    if name.is_empty() || name.trim() != name || name.chars().any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err(FakeError::validation(format!("invalid {what} name `{name}`"))
            .with_details(json!({ "name": name })));
    }
    Ok(())
}

fn already_exists(what: &str, path: &ObjectPath) -> FakeError {
    FakeError::new(
        ErrorCode::AlreadyExists,
        format!("{what} `{path}` already exists"),
    )
    .with_details(json!({ "path": path.to_string() }))
}

fn order_from_type(type_identifier: Option<&str>) -> Option<String> {
    type_identifier
        .and_then(|t| t.strip_prefix("OrderNumber:"))
        .map(|t| t.split('/').next().unwrap_or(t).to_owned())
}

fn is_network_path(path: &ObjectPath) -> bool {
    path.segments()[0] == ROOT_NETWORKS
}

fn subnet_path(subnet: &str) -> ObjectPath {
    path_of(&[ROOT_NETWORKS, subnet])
}

fn io_system_path(subnet: &str, io: &str) -> ObjectPath {
    path_of(&[ROOT_NETWORKS, subnet, io])
}

fn builtin(name: &str, position: i32) -> DeviceItem {
    DeviceItem {
        name: name.into(),
        hw: Some(HwItem {
            position: Some(position),
            built_in: true,
            ..HwItem::default()
        }),
        ..DeviceItem::default()
    }
}

/// PROFINET converted name (FAKE approximation of the DNS-compatible conversion).
fn converted_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn new_iface(node_name: &str, pn_device_name: &str, controller: bool) -> HwIface {
    let mut node = BTreeMap::new();
    node.insert("Address".to_owned(), json!("192.168.0.1"));
    node.insert("SubnetMask".to_owned(), json!("255.255.255.0"));
    node.insert("Name".to_owned(), json!(node_name));
    node.insert("PnDeviceName".to_owned(), json!(pn_device_name));
    node.insert("PnDeviceNameAutoGeneration".to_owned(), json!(true));
    node.insert("IpProtocolSelection".to_owned(), json!("Project"));
    node.insert("UseIpProtocol".to_owned(), json!(true));
    node.insert("UseIsoProtocol".to_owned(), json!(false));
    node.insert("UseRouter".to_owned(), json!(false));
    let mut ctrl = BTreeMap::new();
    ctrl.insert("PnDeviceNumber".to_owned(), json!(0));
    ctrl.insert("SyncRole".to_owned(), json!("NotSynchronized"));
    let mut conn = BTreeMap::new();
    conn.insert("PnDeviceNumber".to_owned(), json!(0));
    conn.insert("RtClass".to_owned(), json!("RT"));
    HwIface {
        node,
        subnet: None,
        controller: controller.then_some(ctrl),
        io_system: None,
        connector: (!controller).then_some(conn),
        connected: None,
    }
}

fn cpu_device(name: &str, item_name: &str, e: &CatEntry) -> Device {
    let mut pn = builtin("PROFINET interface_1", 32768);
    pn.items = vec![builtin("Port_1", 32769), builtin("Port_2", 32770)];
    if let Some(hw) = pn.hw.as_mut() {
        let pn_name = format!("{item_name}.profinet interface_1").to_lowercase();
        hw.iface = Some(new_iface("X1", &pn_name, true));
    }
    let mut services = BTreeMap::new();
    services.insert(
        ACCESS_LEVEL_SERVICE.to_owned(),
        BTreeMap::from([("PlcProtectionAccessLevel".to_owned(), json!("NoAccess"))]),
    );
    services.insert(
        MASTER_SECRET_SERVICE.to_owned(),
        BTreeMap::from([("MasterSecretConfiguration".to_owned(), json!("WithoutPassword"))]),
    );
    let cpu = DeviceItem {
        name: item_name.into(),
        type_identifier: Some(e.type_identifier.into()),
        items: vec![
            builtin("CPU display_1", 3),
            builtin("Card reader/writer_1", 4),
            builtin("OPC UA_1", 254),
            pn,
        ],
        hw: Some(HwItem {
            position: Some(1),
            order_number: Some(e.article.into()),
            firmware_version: Some(e.version.into()),
            classification: Some("CPU".into()),
            rack: Some("Rail_0".into()),
            services,
            ..HwItem::default()
        }),
    };
    let rail = DeviceItem {
        name: "Rail_0".into(),
        type_identifier: Some(S71500_RAIL.into()),
        items: Vec::new(),
        hw: Some(HwItem {
            position: Some(0),
            classification: Some("None".into()),
            slots: (0..=31).collect(),
            ..HwItem::default()
        }),
    };
    Device {
        name: name.into(),
        type_identifier: Some(S71500_DEVICE.into()),
        items: vec![cpu, rail],
        attrs: BTreeMap::new(),
    }
}

fn et200sp_device(name: &str, item_name: &str, e: &CatEntry) -> Device {
    let ba = DeviceItem {
        name: "BA 2xRJ45".into(),
        type_identifier: Some("OrderNumber:6ES7 193-6AR00-0AA0/V0.0".into()),
        items: vec![builtin("Port_1", 1), builtin("Port_2", 2)],
        hw: Some(HwItem {
            position: Some(127),
            order_number: Some("6ES7 193-6AR00-0AA0".into()),
            ..HwItem::default()
        }),
    };
    let mut pn = builtin("PROFINET interface", 1);
    if let Some(hw) = pn.hw.as_mut() {
        hw.iface = Some(new_iface("IE1", &item_name.to_lowercase(), false));
    }
    let im = DeviceItem {
        name: item_name.into(),
        type_identifier: Some(e.type_identifier.into()),
        items: vec![builtin(item_name, 0), pn],
        hw: Some(HwItem {
            position: Some(0),
            order_number: Some(e.article.into()),
            firmware_version: Some(e.version.into()),
            classification: Some("HM".into()),
            rack: Some("Rack_0".into()),
            ..HwItem::default()
        }),
    };
    let mut slots: Vec<i32> = (0..=33).collect();
    slots.push(300);
    let rack = DeviceItem {
        name: "Rack_0".into(),
        type_identifier: Some(ET200SP_RACK.into()),
        items: Vec::new(),
        hw: Some(HwItem {
            position: Some(0),
            classification: Some("None".into()),
            slots,
            ..HwItem::default()
        }),
    };
    Device {
        name: name.into(),
        type_identifier: Some(ET200SP_DEVICE.into()),
        items: vec![ba, im, rack],
        attrs: BTreeMap::new(),
    }
}

/// JSON value → the attribute's type; `VALIDATION_FAILED` on a mismatch.
fn convert(value: &Value, ty: &Ty, name: &str) -> FakeResult<Value> {
    let bad = || {
        FakeError::validation(format!("value {value} does not fit attribute `{name}`"))
            .with_details(json!({ "attribute": name }))
    };
    match ty {
        Ty::Str if value.is_string() => Ok(value.clone()),
        Ty::Bool if value.is_boolean() => Ok(value.clone()),
        Ty::Int if value.is_i64() => Ok(value.clone()),
        Ty::Enum(allowed) => match value.as_str() {
            Some(s) if allowed.contains(&s) => Ok(value.clone()),
            Some(s) => Err(FakeError::validation(format!(
                "`{s}` is not a member of the `{name}` enumeration"
            ))
            .with_details(json!({ "attribute": name, "allowed": allowed }))),
            None => Err(bad()),
        },
        Ty::Members(allowed) => match value.as_str() {
            Some(s) if allowed.iter().any(|a| a == s) => Ok(value.clone()),
            Some(s) => {
                let mut sorted = allowed.clone();
                sorted.sort();
                Err(
                    FakeError::validation(format!("`{s}` is not a member of the `{name}` enumeration"))
                        .with_details(json!({ "attribute": name, "allowed": sorted })),
                )
            }
            None => Err(bad()),
        },
        _ => Err(bad()),
    }
}

fn not_writable(path: &ObjectPath, scope: HwScope, name: &str, why: &str) -> FakeError {
    FakeError::new(
        ErrorCode::UnsupportedByApi,
        format!("attribute `{name}` at `{path}` (scope {}) {why}", scope.as_str()),
    )
    .with_hint(
        "Openness only writes attributes listed by GetAttributeInfos (list them with hw.get_attributes); \
         PnDeviceName is writable only after PnDeviceNameAutoGeneration=false; workarounds: TIA Portal, \
         hw.import_aml or a template device",
    )
    .with_details(json!({ "path": path.to_string(), "scope": scope.as_str(), "attribute": name }))
}

/// The AML document the fake writes (inside a CAEX shell).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct FakeAml {
    fake_aml: u32,
    devices: Vec<Device>,
    subnets: Vec<Subnet>,
}

const AML_START: &str = "<![CDATA[";
const AML_END: &str = "]]>";

impl FakeProject {
    // ----------------------------------------------------------------------------------------
    // Navigation

    fn hw_item(&self, dev: usize, chain: &[usize]) -> &DeviceItem {
        let mut cur = &self.devices[dev].items[chain[0]];
        for &i in &chain[1..] {
            cur = &cur.items[i];
        }
        cur
    }

    fn hw_item_mut(&mut self, dev: usize, chain: &[usize]) -> &mut DeviceItem {
        let mut cur = &mut self.devices[dev].items[chain[0]];
        for &i in &chain[1..] {
            cur = &mut cur.items[i];
        }
        cur
    }

    fn item_path(&self, dev: usize, chain: &[usize]) -> ObjectPath {
        let mut p = path_of(&[ROOT_DEVICES, &self.devices[dev].name]);
        let mut items = &self.devices[dev].items;
        for &i in chain {
            p = join(&p, &items[i].name);
            items = &items[i].items;
        }
        p
    }

    /// A device or device item: `(device, chain)` (chain empty = the device).
    fn resolve_hw(&self, path: &ObjectPath) -> FakeResult<(usize, Vec<usize>)> {
        if is_network_path(path) {
            return Err(FakeError::wrong_kind(path, "a device or device item", "Subnet"));
        }
        match self.resolve(path)? {
            Node::Device { dev, item } => Ok((dev, item)),
            other => Err(FakeError::wrong_kind(
                path,
                "a device or device item",
                self.kind(&other),
            )),
        }
    }

    fn resolve_hw_item(&self, path: &ObjectPath) -> FakeResult<(usize, Vec<usize>)> {
        let (dev, chain) = self.resolve_hw(path)?;
        if chain.is_empty() {
            return Err(FakeError::wrong_kind(path, "a device item", "Device"));
        }
        Ok((dev, chain))
    }

    fn resolve_device(&self, path: &ObjectPath) -> FakeResult<usize> {
        let (dev, chain) = self.resolve_hw(path)?;
        if !chain.is_empty() {
            return Err(FakeError::wrong_kind(path, "a device", "DeviceItem"));
        }
        Ok(dev)
    }

    fn resolve_net(&self, path: &ObjectPath) -> FakeResult<Net> {
        let segs = path.segments();
        if !is_network_path(path) || segs.len() < 2 || segs.len() > 3 {
            return Err(FakeError::not_found(path));
        }
        let s = self
            .subnets
            .iter()
            .position(|s| s.name == segs[1])
            .ok_or_else(|| FakeError::not_found(path))?;
        if segs.len() == 2 {
            return Ok(Net::Subnet(s));
        }
        self.subnets[s]
            .io_systems
            .iter()
            .position(|io| io.name == segs[2])
            .map(|io| Net::IoSystem(s, io))
            .ok_or_else(|| FakeError::not_found(path))
    }

    /// Every device item of every device: `(path, device, chain)`.
    fn hw_walk(&self) -> Vec<(ObjectPath, usize, Vec<usize>)> {
        fn rec(
            items: &[DeviceItem],
            base: &ObjectPath,
            dev: usize,
            chain: &[usize],
            out: &mut Vec<(ObjectPath, usize, Vec<usize>)>,
        ) {
            for (i, it) in items.iter().enumerate() {
                let p = join(base, &it.name);
                let mut c = chain.to_vec();
                c.push(i);
                out.push((p.clone(), dev, c.clone()));
                rec(&it.items, &p, dev, &c, out);
            }
        }
        let mut out = Vec::new();
        for (d, dev) in self.devices.iter().enumerate() {
            rec(&dev.items, &path_of(&[ROOT_DEVICES, &dev.name]), d, &[], &mut out);
        }
        out
    }

    /// Interfaces of the project: `(owner path, iface)`.
    fn ifaces(&self) -> Vec<(ObjectPath, &HwIface)> {
        self.hw_walk()
            .into_iter()
            .filter_map(|(p, d, c)| {
                self.hw_item(d, &c)
                    .hw
                    .as_ref()
                    .and_then(|h| h.iface.as_ref())
                    .map(|i| (p, i))
            })
            .collect()
    }

    /// Ethernet nodes of the interfaces below `Devices/<device>`: `(interface path, address, PROFINET name)`
    /// (`online.configuration`).
    pub(crate) fn device_nodes(&self, device: &str) -> Vec<(ObjectPath, Option<String>, Option<String>)> {
        let s = |i: &HwIface, k: &str| i.node.get(k).and_then(Value::as_str).map(str::to_owned);
        self.ifaces()
            .into_iter()
            .filter(|(_, i)| i.node.contains_key("Address") || i.node.contains_key("PnDeviceName"))
            .filter(|(p, _)| p.segments().get(1).map(String::as_str) == Some(device))
            .map(|(p, i)| (p.clone(), s(i, "Address"), s(i, "PnDeviceName")))
            .collect()
    }

    fn iface_of(&self, path: &ObjectPath) -> FakeResult<(usize, Vec<usize>)> {
        let (dev, chain) = self.resolve_hw_item(path)?;
        if self
            .hw_item(dev, &chain)
            .hw
            .as_ref()
            .and_then(|h| h.iface.as_ref())
            .is_none()
        {
            return Err(FakeError::validation(format!(
                "`{path}` is not a network interface (no NetworkInterface service)"
            ))
            .with_details(json!({ "path": path.to_string() })));
        }
        Ok((dev, chain))
    }

    fn iface(&self, dev: usize, chain: &[usize]) -> &HwIface {
        self.hw_item(dev, chain)
            .hw
            .as_ref()
            .and_then(|h| h.iface.as_ref())
            .expect("checked by iface_of")
    }

    fn iface_mut(&mut self, dev: usize, chain: &[usize]) -> &mut HwIface {
        self.hw_item_mut(dev, chain)
            .hw
            .as_mut()
            .and_then(|h| h.iface.as_mut())
            .expect("checked by iface_of")
    }

    fn element_check(path: &ObjectPath, index: u32, count: usize, what: &str) -> FakeResult<()> {
        if (index as usize) < count {
            return Ok(());
        }
        Err(FakeError::new(
            ErrorCode::NotFound,
            format!("`{path}` has no {what} #{index} (it has {count})"),
        )
        .with_details(json!({ "path": path.to_string(), "index": index, "count": count })))
    }

    /// Device-level item that is a rack / rail (offers plug positions).
    fn is_rack(&self, dev: usize, chain: &[usize]) -> bool {
        chain.len() == 1
            && self
                .hw_item(dev, chain)
                .hw
                .as_ref()
                .is_some_and(|h| !h.slots.is_empty())
    }

    /// Free plug positions of a rack, `except` (device-level index) ignored as occupant.
    fn free_slots(&self, dev: usize, rack: usize, except: Option<usize>) -> Vec<i32> {
        let r = &self.devices[dev].items[rack];
        let Some(h) = r.hw.as_ref() else {
            return Vec::new();
        };
        let occupied: Vec<i32> = self.devices[dev]
            .items
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != except)
            .filter_map(|(_, it)| it.hw.as_ref())
            .filter(|ih| ih.rack.as_deref() == Some(r.name.as_str()))
            .filter_map(|ih| ih.position)
            .collect();
        h.slots
            .iter()
            .copied()
            .filter(|s| !occupied.contains(s))
            .collect()
    }

    fn plug_locations_json(slots: &[i32]) -> Value {
        Value::Array(slots.iter().map(|p| json!({ "position": p })).collect())
    }

    // ----------------------------------------------------------------------------------------
    // Info builders

    fn item_info(&self, dev: usize, chain: &[usize]) -> HwItemInfo {
        let it = self.hw_item(dev, chain);
        let hw = it.hw.as_ref();
        HwItemInfo {
            path: self.item_path(dev, chain),
            name: it.name.clone(),
            position: hw.and_then(|h| h.position),
            type_identifier: it.type_identifier.clone(),
            order_number: hw
                .and_then(|h| h.order_number.clone())
                .or_else(|| order_from_type(it.type_identifier.as_deref())),
            firmware_version: hw.and_then(|h| h.firmware_version.clone()),
            classification: hw.and_then(|h| h.classification.clone()),
            built_in: hw.is_some_and(|h| h.built_in),
            network_interface: hw.is_some_and(|h| h.iface.is_some()),
        }
    }

    fn device_item_info(&self, dev: usize) -> HwItemInfo {
        let d = &self.devices[dev];
        HwItemInfo {
            path: path_of(&[ROOT_DEVICES, &d.name]),
            name: d.name.clone(),
            position: None,
            type_identifier: d.type_identifier.clone(),
            order_number: order_from_type(d.type_identifier.as_deref()),
            firmware_version: None,
            classification: None,
            built_in: false,
            network_interface: false,
        }
    }

    fn device_info(&self, dev: usize, budget: &mut usize, truncated: &mut bool) -> HwDeviceInfo {
        let head = self.device_item_info(dev);
        let mut items: Vec<HwItemInfo> = self
            .hw_walk()
            .into_iter()
            .filter(|(_, d, _)| *d == dev)
            .map(|(_, d, c)| self.item_info(d, &c))
            .collect();
        items.sort_by_cached_key(|i| i.path.to_string());
        if items.len() > *budget {
            items.truncate(*budget);
            *truncated = true;
        }
        *budget -= items.len();
        HwDeviceInfo {
            path: head.path,
            name: head.name,
            type_identifier: head.type_identifier,
            order_number: head.order_number,
            items,
        }
    }

    fn connector_io_value(conn: Option<&(String, String)>) -> Value {
        conn.map_or(Value::Null, |(_, io)| json!({ "type": "IoSystem", "name": io }))
    }

    fn interface_info(iface: &HwIface) -> HwInterfaceInfo {
        let s = |k: &str| iface.node.get(k).and_then(Value::as_str).map(str::to_owned);
        HwInterfaceInfo {
            nodes: vec![HwNodeInfo {
                name: s("Name").unwrap_or_default(),
                node_type: Some("Ethernet".into()),
                subnet: iface.subnet.as_deref().map(subnet_path),
                address: s("Address"),
                subnet_mask: s("SubnetMask"),
                pn_device_name: s("PnDeviceName"),
            }],
            io_controllers: iface
                .controller
                .iter()
                .map(|_| HwIoEndpointInfo {
                    io_system: match (&iface.subnet, &iface.io_system) {
                        (Some(sn), Some(io)) => Some(io_system_path(sn, io)),
                        _ => None,
                    },
                })
                .collect(),
            // Real V21 (contract case 48, 2026-12-08): the IM 155-6 PN interface reports TWO IO
            // connectors; the second one is never connected by our calls.
            io_connectors: iface
                .connector
                .iter()
                .flat_map(|_| {
                    [
                        HwIoEndpointInfo {
                            io_system: iface.connected.as_ref().map(|(sn, io)| io_system_path(sn, io)),
                        },
                        HwIoEndpointInfo { io_system: None },
                    ]
                })
                .collect(),
        }
    }

    fn io_system_info(&self, s: usize, io: usize) -> HwIoSystemInfo {
        let subnet = &self.subnets[s];
        let sys = &subnet.io_systems[io];
        let ifaces = self.ifaces();
        let controller = ifaces
            .iter()
            .find(|(_, i)| {
                i.subnet.as_deref() == Some(subnet.name.as_str())
                    && i.io_system.as_deref() == Some(sys.name.as_str())
            })
            .map(|(p, _)| p.clone());
        let mut devices: Vec<ObjectPath> = ifaces
            .iter()
            .filter(|(_, i)| {
                i.connected
                    .as_ref()
                    .is_some_and(|(sn, n)| *sn == subnet.name && *n == sys.name)
            })
            .map(|(p, _)| p.clone())
            .collect();
        devices.sort_by_cached_key(ToString::to_string);
        HwIoSystemInfo {
            path: io_system_path(&subnet.name, &sys.name),
            name: sys.name.clone(),
            number: i32::try_from(sys.number).ok(),
            controller,
            devices,
        }
    }

    fn subnet_info(&self, s: usize) -> HwSubnetInfo {
        let subnet = &self.subnets[s];
        let mut nodes: Vec<HwSubnetNode> = self
            .ifaces()
            .into_iter()
            .filter(|(_, i)| i.subnet.as_deref() == Some(subnet.name.as_str()))
            .map(|(p, i)| HwSubnetNode {
                interface: p,
                node: i
                    .node
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                address: i.node.get("Address").and_then(Value::as_str).map(str::to_owned),
            })
            .collect();
        nodes.sort_by_cached_key(|n| (n.interface.to_string(), n.node.clone()));
        let mut io_systems: Vec<HwIoSystemInfo> = (0..subnet.io_systems.len())
            .map(|io| self.io_system_info(s, io))
            .collect();
        io_systems.sort_by_cached_key(|i| i.path.to_string());
        HwSubnetInfo {
            path: subnet_path(&subnet.name),
            name: subnet.name.clone(),
            type_identifier: Some(subnet.type_identifier.clone()),
            net_type: Some(net_type(&subnet.type_identifier).into()),
            nodes,
            io_systems,
        }
    }

    // ----------------------------------------------------------------------------------------
    // Reads

    /// `hw.catalog_search`. `compatible_with` may be a `Devices/...` path (resolved against the
    /// open project, if any).
    pub fn catalog_search(
        project: Option<&FakeProject>,
        p: &CatalogSearchParams,
    ) -> FakeResult<CatalogSearchResult> {
        if p.filter.trim().is_empty() {
            return Err(FakeError::validation("`filter` must not be empty")
                .with_hint("search by article number or type identifier, e.g. `6ES7 511-1AK`"));
        }
        let compat = match p.compatible_with.as_deref() {
            None | Some("") => None,
            Some(c) if c.starts_with("Devices/") => {
                let path = ObjectPath::parse(c).map_err(|e| FakeError::validation(e.to_string()))?;
                let m = project.ok_or_else(|| {
                    FakeError::new(ErrorCode::NoProjectOpen, "no project is open")
                        .with_hint("call session.open_project first")
                })?;
                let (dev, chain) = m.resolve_hw(&path)?;
                let t = if chain.is_empty() {
                    m.devices[dev].type_identifier.clone()
                } else {
                    m.hw_item(dev, &chain).type_identifier.clone()
                };
                Some(t.ok_or_else(|| {
                    FakeError::validation(format!(
                        "`{path}` has no type identifier to filter the catalog by"
                    ))
                    .with_details(json!({ "path": path.to_string() }))
                })?)
            }
            Some(c) if !c.contains(':') => {
                return Err(FakeError::validation(format!(
                    "the hardware catalog rejected compatible_with `{c}`"
                ))
                .with_hint(
                    "compatible_with takes a type identifier (from hw.catalog_search or hw.list_devices) or a Devices/... path",
                )
                .with_details(json!({ "compatible_with": c })));
            }
            Some(c) => Some(c.to_owned()),
        };
        let needle = p.filter.to_lowercase();
        let found: Vec<CatalogEntryInfo> = CATALOG
            .iter()
            .filter(|e| {
                [e.type_identifier, e.article, e.description]
                    .iter()
                    .any(|f| f.to_lowercase().contains(&needle))
            })
            .filter(|e| {
                compat
                    .as_deref()
                    .is_none_or(|c| e.compatible.iter().any(|x| x.eq_ignore_ascii_case(c)))
            })
            .map(entry_info)
            .collect();
        let limit = p.effective_limit() as usize;
        Ok(CatalogSearchResult {
            total: u32::try_from(found.len()).unwrap_or(u32::MAX),
            truncated: found.len() > limit,
            entries: found.into_iter().take(limit).collect(),
        })
    }

    /// `hw.list_devices`.
    pub fn hw_list_devices(&self, device: Option<&ObjectPath>) -> FakeResult<HwListResult> {
        let devs: Vec<usize> = match device {
            Some(p) => vec![self.resolve_device(p)?],
            None => (0..self.devices.len()).collect(),
        };
        let mut budget = HW_MAX_ITEMS as usize;
        let mut truncated = false;
        let mut devices: Vec<HwDeviceInfo> = devs
            .into_iter()
            .map(|d| self.device_info(d, &mut budget, &mut truncated))
            .collect();
        devices.sort_by_cached_key(|d| d.path.to_string());
        Ok(HwListResult { devices, truncated })
    }

    /// `hw.describe`.
    pub fn hw_describe(&self, path: &ObjectPath) -> FakeResult<HwDescription> {
        if is_network_path(path) {
            return Ok(match self.resolve_net(path)? {
                Net::Subnet(s) => HwDescription {
                    path: path.clone(),
                    kind: "Subnet".into(),
                    name: self.subnets[s].name.clone(),
                    item: None,
                    children: Vec::new(),
                    plug_locations: Vec::new(),
                    interface: None,
                    subnet: Some(self.subnet_info(s)),
                    io_system: None,
                    addresses: Vec::new(),
                    channels: Vec::new(),
                },
                Net::IoSystem(s, io) => HwDescription {
                    path: path.clone(),
                    kind: "IoSystem".into(),
                    name: self.subnets[s].io_systems[io].name.clone(),
                    item: None,
                    children: Vec::new(),
                    plug_locations: Vec::new(),
                    interface: None,
                    subnet: None,
                    io_system: Some(self.io_system_info(s, io)),
                    addresses: Vec::new(),
                    channels: Vec::new(),
                },
            });
        }
        let (dev, chain) = self.resolve_hw(path)?;
        let (kind, item, kids) = if chain.is_empty() {
            ("Device", self.device_item_info(dev), &self.devices[dev].items)
        } else {
            (
                "DeviceItem",
                self.item_info(dev, &chain),
                &self.hw_item(dev, &chain).items,
            )
        };
        let mut children: Vec<HwItemInfo> = (0..kids.len())
            .map(|i| {
                let mut c = chain.clone();
                c.push(i);
                self.item_info(dev, &c)
            })
            .collect();
        children.sort_by_cached_key(|c| c.path.to_string());
        let plug_locations = if self.is_rack(dev, &chain) {
            self.free_slots(dev, chain[0], None)
                .into_iter()
                .map(|position| HwPlugLocation {
                    position,
                    label: None,
                })
                .collect()
        } else {
            Vec::new()
        };
        let interface = if chain.is_empty() {
            None
        } else {
            self.hw_item(dev, &chain)
                .hw
                .as_ref()
                .and_then(|h| h.iface.as_ref())
                .map(Self::interface_info)
        };
        Ok(HwDescription {
            path: path.clone(),
            kind: kind.into(),
            name: item.name.clone(),
            item: Some(item),
            children,
            plug_locations,
            interface,
            subnet: None,
            io_system: None,
            addresses: self.item_addresses(dev, &chain),
            channels: self.item_channels(dev, &chain),
        })
    }

    /// `hw.list_subnets`.
    pub fn hw_list_subnets(&self) -> HwListSubnetsResult {
        let mut subnets: Vec<HwSubnetInfo> = (0..self.subnets.len()).map(|s| self.subnet_info(s)).collect();
        subnets.sort_by_cached_key(|s| s.path.to_string());
        HwListSubnetsResult { subnets }
    }

    // ----------------------------------------------------------------------------------------
    // Attributes

    fn target(
        &self,
        path: &ObjectPath,
        scope: HwScope,
        index: u32,
        service: Option<&str>,
    ) -> FakeResult<Target> {
        if scope != HwScope::Service && service.is_some() {
            return Err(FakeError::validation(
                "`service` is only allowed with scope `service`",
            ));
        }
        let iface_target =
            |make: fn(usize, Vec<usize>) -> Target, count: fn(&HwIface) -> usize, what: &str| {
                let (dev, chain) = self.iface_of(path)?;
                Self::element_check(path, index, count(self.iface(dev, &chain)), what)?;
                Ok(make(dev, chain))
            };
        match scope {
            HwScope::Item => {
                if is_network_path(path) {
                    return Ok(match self.resolve_net(path)? {
                        Net::Subnet(s) => Target::Subnet(s),
                        Net::IoSystem(s, io) => Target::IoSystem(s, io),
                    });
                }
                let (dev, chain) = self.resolve_hw(path)?;
                Ok(if chain.is_empty() {
                    Target::Device(dev)
                } else {
                    Target::Item(dev, chain)
                })
            }
            HwScope::Node => iface_target(Target::Node, |_| 1, "node"),
            HwScope::IoConnector => iface_target(
                Target::Connector,
                |i| usize::from(i.connector.is_some()),
                "IO connector",
            ),
            HwScope::IoController => iface_target(
                Target::Controller,
                |i| usize::from(i.controller.is_some()),
                "IO controller",
            ),
            HwScope::NetworkInterface => {
                let (dev, chain) = self.iface_of(path)?;
                Ok(Target::Iface(dev, chain))
            }
            HwScope::Address => {
                let (dev, chain, i) = self.address_target(path, index)?;
                Ok(Target::Address(dev, chain, i))
            }
            HwScope::Channel => {
                let (dev, chain, i) = self.channel_target(path, index)?;
                Ok(Target::Channel(dev, chain, i))
            }
            HwScope::Service => {
                let svc = service.ok_or_else(|| {
                    FakeError::validation("scope `service` needs `service` (a service type name)")
                })?;
                let none = || {
                    FakeError::new(ErrorCode::NotFound, format!("`{path}` offers no service `{svc}`"))
                        .with_hint("list services with tia_object describe")
                        .with_details(json!({ "path": path.to_string(), "service": svc }))
                };
                if is_network_path(path) {
                    self.resolve_net(path)?;
                    return Err(none());
                }
                let (dev, chain) = self.resolve_hw(path)?;
                if chain.is_empty() {
                    return Err(none());
                }
                let has = self
                    .hw_item(dev, &chain)
                    .hw
                    .as_ref()
                    .is_some_and(|h| h.services.contains_key(svc));
                if !has {
                    return Err(none());
                }
                Ok(Target::Service(dev, chain, svc.to_owned()))
            }
        }
    }

    fn defs(&self, t: &Target) -> Vec<AttrDef> {
        let opt = |v: Option<&str>| v.map_or(Value::Null, |s| json!(s));
        match t {
            Target::Device(d) => {
                let dev = &self.devices[*d];
                vec![
                    def("Name", json!(dev.name), false, Ty::Str),
                    def(
                        "TypeIdentifier",
                        opt(dev.type_identifier.as_deref()),
                        false,
                        Ty::Str,
                    ),
                    def(
                        "Comment",
                        dev.attrs.get("Comment").cloned().unwrap_or_else(|| json!("")),
                        true,
                        Ty::Str,
                    ),
                ]
            }
            Target::Item(d, c) => {
                let info = self.item_info(*d, c);
                let it = self.hw_item(*d, c);
                vec![
                    def("Name", json!(info.name), false, Ty::Str),
                    def(
                        "TypeIdentifier",
                        opt(info.type_identifier.as_deref()),
                        false,
                        Ty::Str,
                    ),
                    def("OrderNumber", opt(info.order_number.as_deref()), false, Ty::Str),
                    def(
                        "FirmwareVersion",
                        opt(info.firmware_version.as_deref()),
                        false,
                        Ty::Str,
                    ),
                    def(
                        "PositionNumber",
                        info.position.map_or(Value::Null, |p| json!(p)),
                        false,
                        Ty::Int,
                    ),
                    def(
                        "Classification",
                        opt(info.classification.as_deref()),
                        false,
                        Ty::Str,
                    ),
                    def("IsBuiltIn", json!(info.built_in), false, Ty::Bool),
                    def(
                        "Comment",
                        it.hw
                            .as_ref()
                            .and_then(|h| h.attrs.get("Comment").cloned())
                            .unwrap_or_else(|| json!("")),
                        true,
                        Ty::Str,
                    ),
                ]
            }
            Target::Node(d, c) => {
                let i = self.iface(*d, c);
                let g = |k: &str| i.node.get(k).cloned().unwrap_or(Value::Null);
                let auto = i
                    .node
                    .get("PnDeviceNameAutoGeneration")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let pn = i
                    .node
                    .get("PnDeviceName")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                vec![
                    def("Address", g("Address"), true, Ty::Str),
                    def("SubnetMask", g("SubnetMask"), true, Ty::Str),
                    def("Name", g("Name"), false, Ty::Str),
                    def("NodeType", json!("Ethernet"), false, Ty::Str),
                    def("PnDeviceName", g("PnDeviceName"), !auto, Ty::Str),
                    def("PnDeviceNameAutoGeneration", json!(auto), true, Ty::Bool),
                    def("PnDeviceNameConverted", json!(converted_name(pn)), false, Ty::Str),
                    def("UseRouter", g("UseRouter"), false, Ty::Bool),
                    def(
                        "IpProtocolSelection",
                        g("IpProtocolSelection"),
                        true,
                        Ty::Enum(IP_PROTOCOL_SELECTION),
                    ),
                    def("UseIpProtocol", g("UseIpProtocol"), true, Ty::Bool),
                    def("UseIsoProtocol", g("UseIsoProtocol"), true, Ty::Bool),
                    def(
                        "ConnectedSubnet",
                        i.subnet
                            .as_ref()
                            .map_or(Value::Null, |s| json!({ "type": "Subnet", "name": s })),
                        false,
                        Ty::Str,
                    ),
                ]
            }
            Target::Connector(d, c) => {
                let i = self.iface(*d, c);
                let m = i.connector.clone().unwrap_or_default();
                let g = |k: &str| m.get(k).cloned().unwrap_or(Value::Null);
                vec![
                    def(
                        "ConnectedToIoSystem",
                        Self::connector_io_value(i.connected.as_ref()),
                        false,
                        Ty::Str,
                    ),
                    def("PnDeviceNumber", g("PnDeviceNumber"), true, Ty::Int),
                    def("RtClass", g("RtClass"), false, Ty::Str),
                ]
            }
            Target::Controller(d, c) => {
                let m = self.iface(*d, c).controller.clone().unwrap_or_default();
                let g = |k: &str| m.get(k).cloned().unwrap_or(Value::Null);
                vec![
                    def("PnDeviceNumber", g("PnDeviceNumber"), true, Ty::Int),
                    def("SyncRole", g("SyncRole"), false, Ty::Str),
                ]
            }
            Target::Iface(d, c) => {
                let i = self.iface(*d, c);
                let mode = if i.controller.is_some() {
                    "IoController"
                } else {
                    "IoDevice"
                };
                vec![
                    def("InterfaceOperatingMode", json!(mode), false, Ty::Str),
                    def("InterfaceType", json!("Ethernet"), false, Ty::Str),
                ]
            }
            Target::Service(d, c, svc) => {
                let mut v = self.defs(&Target::Item(*d, c.clone()));
                let own = self
                    .hw_item(*d, c)
                    .hw
                    .as_ref()
                    .and_then(|h| h.services.get(svc))
                    .cloned()
                    .unwrap_or_default();
                for (k, val) in own {
                    let (writable, ty) = match k.as_str() {
                        "PlcProtectionAccessLevel" => (true, Ty::Enum(ACCESS_LEVELS)),
                        _ => (false, Ty::Str),
                    };
                    v.push(def(&k, val, writable, ty));
                }
                v
            }
            Target::Subnet(s) => {
                let sn = &self.subnets[*s];
                vec![
                    def("Name", json!(sn.name), false, Ty::Str),
                    def("TypeIdentifier", json!(sn.type_identifier), false, Ty::Str),
                    def("NetType", json!(net_type(&sn.type_identifier)), false, Ty::Str),
                ]
            }
            Target::IoSystem(s, io) => {
                let sys = &self.subnets[*s].io_systems[*io];
                vec![
                    def("Name", json!(sys.name), false, Ty::Str),
                    def("Number", json!(sys.number), true, Ty::Int),
                ]
            }
            Target::Address(d, c, i) => self.address_defs(*d, c, *i),
            Target::Channel(d, c, i) => self.channel_defs(*d, c, *i),
        }
    }

    /// Write one (converted, writable) attribute; semantic checks like real TIA's setters.
    fn store(&mut self, t: &Target, name: &str, value: Value) -> FakeResult<()> {
        let rejected = |why: &str| {
            FakeError::validation(format!("TIA rejected `{name}` = {value}: {why}"))
                .with_hint("earlier values of this call were restored")
                .with_details(json!({ "attribute": name, "restored": [] }))
        };
        match t {
            Target::Device(d) => {
                self.devices[*d].attrs.insert(name.into(), value);
            }
            Target::Item(d, c) => {
                self.hw_item_mut(*d, c)
                    .hw
                    .get_or_insert_with(HwItem::default)
                    .attrs
                    .insert(name.into(), value);
            }
            Target::Node(d, c) => {
                match name {
                    "Address" | "SubnetMask" => {
                        let ok = value.as_str().is_some_and(|s| parse_ipv4(s).is_some());
                        if !ok {
                            return Err(rejected("is not a valid IP address"));
                        }
                    }
                    "PnDeviceName" if value.as_str().is_none_or(str::is_empty) => {
                        return Err(rejected("the PROFINET device name must not be empty"));
                    }
                    _ => {}
                }
                self.iface_mut(*d, c).node.insert(name.into(), value);
            }
            Target::Connector(d, c) => {
                if let Some(m) = self.iface_mut(*d, c).connector.as_mut() {
                    m.insert(name.into(), value);
                }
            }
            Target::Controller(d, c) => {
                if let Some(m) = self.iface_mut(*d, c).controller.as_mut() {
                    m.insert(name.into(), value);
                }
            }
            Target::Service(d, c, svc) => {
                let hw = self.hw_item_mut(*d, c).hw.get_or_insert_with(HwItem::default);
                match hw.services.get_mut(svc) {
                    Some(m) if m.contains_key(name) => {
                        m.insert(name.into(), value);
                    }
                    _ => {
                        hw.attrs.insert(name.into(), value);
                    }
                }
            }
            Target::IoSystem(s, io) => {
                let n = value.as_i64().unwrap_or(0);
                if n < 1 {
                    return Err(rejected("the IO system number must be positive"));
                }
                self.subnets[*s].io_systems[*io].number = n;
            }
            Target::Address(d, c, i) => {
                let (d, c, i) = (*d, c.clone(), *i);
                self.store_address(d, &c, i, name, &value)?;
            }
            Target::Channel(d, c, i) => {
                let (d, c, i) = (*d, c.clone(), *i);
                self.store_channel(d, &c, i, name, &value)?;
            }
            Target::Iface(..) | Target::Subnet(_) => {
                return Err(rejected("not writable"));
            }
        }
        Ok(())
    }

    /// `PlcMasterSecretConfigurator.MasterSecretConfiguration` of a CPU device item (ADR-0023), e.g.
    /// `WithoutPassword`; `UNSUPPORTED_BY_API` when the item has no such service.
    pub fn master_secret(&self, path: &ObjectPath) -> FakeResult<String> {
        match self.target(path, HwScope::Service, 0, Some(MASTER_SECRET_SERVICE)) {
            Ok(Target::Service(d, c, svc)) => Ok(self
                .hw_item(d, &c)
                .hw
                .as_ref()
                .and_then(|h| h.services.get(&svc))
                .and_then(|m| m.get("MasterSecretConfiguration"))
                .and_then(Value::as_str)
                .unwrap_or("None")
                .to_owned()),
            Ok(_) => Err(FakeError::new(ErrorCode::Internal, "unexpected target")),
            Err(e) if e.code == ErrorCode::NotFound && self.resolve_hw(path).is_ok() => Err(FakeError::new(
                ErrorCode::UnsupportedByApi,
                format!("`{path}` offers no PlcMasterSecretConfigurator"),
            )),
            Err(e) => Err(e),
        }
    }

    /// Sets `MasterSecretConfiguration` (the fake's `Protect` / `ProtectAllPlcConfigurationWithPassword`).
    pub fn set_master_secret(&mut self, path: &ObjectPath, value: &str) -> FakeResult<()> {
        if let Target::Service(d, c, svc) =
            self.target(path, HwScope::Service, 0, Some(MASTER_SECRET_SERVICE))?
        {
            let hw = self.hw_item_mut(d, &c).hw.get_or_insert_with(HwItem::default);
            hw.services
                .entry(svc)
                .or_default()
                .insert("MasterSecretConfiguration".into(), json!(value));
        }
        Ok(())
    }

    /// `hw.get_attributes`.
    pub fn hw_get_attributes(&self, p: &HwGetAttributesParams) -> FakeResult<HwGetAttributesResult> {
        let t = self.target(&p.path, p.scope, p.index, p.service.as_deref())?;
        let defs = self.defs(&t);
        let mut values = BTreeMap::new();
        match &p.names {
            None => {
                for d in defs {
                    values.insert(d.name, d.value);
                }
            }
            Some(names) => {
                for n in names {
                    let d = defs.iter().find(|d| &d.name == n).ok_or_else(|| {
                        FakeError::new(
                            ErrorCode::NotFound,
                            format!(
                                "attribute `{n}` not found at `{}` (scope {})",
                                p.path,
                                p.scope.as_str()
                            ),
                        )
                        .with_details(
                            json!({ "path": p.path.to_string(), "scope": p.scope.as_str(), "attribute": n }),
                        )
                    })?;
                    values.insert(n.clone(), d.value.clone());
                }
            }
        }
        Ok(HwGetAttributesResult { values })
    }

    /// `hw.set_attributes`: values in order, dynamic writability, read-back (see §6.2).
    pub fn hw_set_attributes(&mut self, p: &HwSetAttributesParams) -> FakeResult<HwSetAttributesResult> {
        let t = self.target(&p.path, p.scope, p.index, p.service.as_deref())?;
        let defs = self.defs(&t);
        let mut plan: Vec<(&HwAttributeValue, Value, Value, bool)> = Vec::new();
        let mut earlier_change = false;
        for v in &p.values {
            let d = defs.iter().find(|d| d.name == v.name).ok_or_else(|| {
                not_writable(
                    &p.path,
                    p.scope,
                    &v.name,
                    "is not exposed by the Openness API on this object",
                )
            })?;
            if !d.writable && !earlier_change {
                return Err(not_writable(
                    &p.path,
                    p.scope,
                    &v.name,
                    "is read-only in the Openness API in the current configuration",
                ));
            }
            let value = convert(&v.value, &d.ty, &v.name)?;
            let change = value != d.value;
            earlier_change |= change;
            plan.push((v, value, d.value.clone(), change));
        }
        let mut applied = Vec::new();
        let mut readback = BTreeMap::new();
        if p.dry_run {
            for (v, _, before, change) in plan {
                if change {
                    applied.push(v.name.clone());
                }
                readback.insert(v.name.clone(), before);
            }
            return Ok(HwSetAttributesResult {
                changed: !applied.is_empty(),
                applied,
                readback,
            });
        }
        for (v, value, _, _) in &plan {
            let fresh = self.defs(&t);
            let d = fresh.iter().find(|d| d.name == v.name);
            if d.is_some_and(|d| d.value == *value) {
                continue;
            }
            if !d.is_some_and(|d| d.writable) {
                return Err(not_writable(
                    &p.path,
                    p.scope,
                    &v.name,
                    "is read-only in the Openness API in the current configuration",
                ));
            }
            self.store(&t, &v.name, value.clone())?;
            applied.push(v.name.clone());
        }
        let after = self.defs(&t);
        for (v, _, _, _) in &plan {
            let val = after
                .iter()
                .find(|d| d.name == v.name)
                .map_or(Value::Null, |d| d.value.clone());
            readback.insert(v.name.clone(), val);
        }
        Ok(HwSetAttributesResult {
            changed: !applied.is_empty(),
            applied,
            readback,
        })
    }

    // ----------------------------------------------------------------------------------------
    // Devices and modules

    /// `hw.create_device` (the worker discards the clone on dry runs).
    pub fn hw_create_device(&mut self, p: &HwCreateDeviceParams) -> FakeResult<HwCreateDeviceResult> {
        validate_name(&p.name, "device")?;
        if let Some(n) = &p.item_name {
            validate_name(n, "device item")?;
        }
        if p.type_identifier.trim().is_empty() {
            return Err(FakeError::validation("`type_identifier` must not be empty")
                .with_hint("use hw.catalog_search"));
        }
        let path = path_of(&[ROOT_DEVICES, &p.name]);
        if self.devices.iter().any(|d| d.name == p.name) {
            return Err(already_exists("device", &path));
        }
        let rejected = |why: &str| {
            FakeError::validation(format!(
                "creating device `{}` with type identifier `{}` failed: {why}",
                p.name, p.type_identifier
            ))
            .with_hint("take the type identifier from hw.catalog_search (exactly as returned)")
            .with_details(json!({ "type_identifier": p.type_identifier }))
        };
        let device = if p.empty {
            if !p.type_identifier.starts_with("System:Device.") {
                return Err(rejected("not a device type"));
            }
            Device {
                name: p.name.clone(),
                type_identifier: Some(p.type_identifier.clone()),
                ..Device::default()
            }
        } else {
            let Some(e) = catalog_entry(&p.type_identifier) else {
                if p.dry_run {
                    return Err(FakeError::new(
                        ErrorCode::NotFound,
                        format!("the hardware catalog has no entry `{}`", p.type_identifier),
                    )
                    .with_hint("use hw.catalog_search")
                    .with_details(json!({ "type_identifier": p.type_identifier })));
                }
                return Err(rejected("unknown type identifier"));
            };
            let item_name = p.item_name.as_deref().unwrap_or(&p.name);
            match e.kind {
                CatKind::Cpu => cpu_device(&p.name, item_name, e),
                CatKind::Im => et200sp_device(&p.name, item_name, e),
                CatKind::Module => return Err(rejected("a module cannot be the head of a device")),
            }
        };
        // A CPU brings its PLC software (named after the CPU item, as in real V21: M6 golden project).
        let cpu_item = (!p.empty)
            .then(|| catalog_entry(&p.type_identifier))
            .flatten()
            .filter(|e| matches!(e.kind, CatKind::Cpu))
            .map(|_| p.item_name.clone().unwrap_or_else(|| p.name.clone()));
        self.devices.push(device);
        if let Some(item) = cpu_item
            && !self.plcs.iter().any(|x| x.name == item)
        {
            self.plcs.push(crate::model::new_plc_software(
                &item,
                vec![p.name.clone(), item.clone()],
            ));
        }
        let dev = self.devices.len() - 1;
        let mut budget = HW_MAX_ITEMS as usize;
        let mut truncated = false;
        let info = self.device_info(dev, &mut budget, &mut truncated);
        Ok(HwCreateDeviceResult {
            changed: true,
            path,
            device: (!p.dry_run).then_some(info),
        })
    }

    /// Path a module named `name` gets when plugged into `parent` (racks: the device).
    fn plug_target(&self, parent: &ObjectPath, dev: usize, chain: &[usize], name: &str) -> ObjectPath {
        if self.is_rack(dev, chain) {
            join(&path_of(&[ROOT_DEVICES, &self.devices[dev].name]), name)
        } else {
            join(parent, name)
        }
    }

    fn exists(&self, path: &ObjectPath) -> bool {
        self.resolve(path).is_ok()
    }

    fn cannot_plug(
        &self,
        what: String,
        parent: &ObjectPath,
        position: i32,
        slots: &[i32],
        type_id: Option<&str>,
    ) -> FakeError {
        let mut details = json!({
            "parent": parent.to_string(),
            "position": position,
            "plug_locations": Self::plug_locations_json(slots),
        });
        if let Some(t) = type_id {
            details["type_identifier"] = json!(t);
        }
        FakeError::validation(what)
            .with_hint("pick a free position from details.plug_locations, or a compatible module (hw.catalog_search compatible_with)")
            .with_details(details)
    }

    /// `hw.plug_module`.
    pub fn hw_plug_module(
        &mut self,
        parent: &ObjectPath,
        type_identifier: &str,
        name: &str,
        position: i32,
    ) -> FakeResult<PathChangedResult> {
        let (dev, chain) = self.resolve_hw(parent)?;
        validate_name(name, "device item")?;
        let predicted = self.plug_target(parent, dev, &chain, name);
        let siblings = if chain.is_empty() {
            &self.devices[dev].items
        } else {
            &self.hw_item(dev, &chain).items
        };
        if siblings.iter().any(|i| i.name == name) || self.exists(&predicted) {
            return Err(already_exists("device item", &predicted));
        }
        let slots = if self.is_rack(dev, &chain) {
            self.free_slots(dev, chain[0], None)
        } else {
            Vec::new()
        };
        let entry = catalog_entry(type_identifier);
        let rack_type = if chain.is_empty() {
            None
        } else {
            self.hw_item(dev, &chain).type_identifier.clone()
        };
        let can = entry.is_some_and(|e| {
            e.kind == CatKind::Module
                && rack_type
                    .as_deref()
                    .is_some_and(|r| e.compatible.iter().any(|c| c.eq_ignore_ascii_case(r)))
        }) && slots.contains(&position);
        if !can {
            return Err(self.cannot_plug(
                format!("`{type_identifier}` cannot be plugged into `{parent}` at position {position}"),
                parent,
                position,
                &slots,
                Some(type_identifier),
            ));
        }
        let e = entry.expect("checked above");
        let rack_name = self.hw_item(dev, &chain).name.clone();
        let mut sub = builtin(name, 0);
        if let (Some((area, bits)), Some(h)) = (addr::module_address_kind(e), sub.hw.as_mut()) {
            h.addresses.push(FakeAddress {
                io_type: vec![area.to_owned()],
                start: self.free_start(area, (bits + 7) / 8),
                length: bits,
            });
        }
        if let Some(h) = sub.hw.as_mut() {
            h.channels = chan::module_channels(e.type_identifier);
        }
        self.devices[dev].items.push(DeviceItem {
            name: name.into(),
            type_identifier: Some(e.type_identifier.into()),
            items: vec![sub],
            hw: Some(HwItem {
                position: Some(position),
                order_number: Some(e.article.into()),
                firmware_version: Some(e.version.into()),
                rack: Some(rack_name),
                ..HwItem::default()
            }),
        });
        Ok(PathChangedResult {
            changed: true,
            path: predicted,
        })
    }

    /// `hw.move`: device-level modules between rack positions (any rack of any device).
    pub fn hw_move(
        &mut self,
        path: &ObjectPath,
        parent: &ObjectPath,
        position: i32,
    ) -> FakeResult<PathChangedResult> {
        let (sdev, schain) = self.resolve_hw_item(path)?;
        let (pdev, pchain) = self.resolve_hw(parent)?;
        let it = self.hw_item(sdev, &schain).clone();
        let new_path = self.plug_target(parent, pdev, &pchain, &it.name);
        let rack_name = (!pchain.is_empty()).then(|| self.hw_item(pdev, &pchain).name.clone());
        let ih = it.hw.clone().unwrap_or_default();
        let same_parent = sdev == pdev && schain.len() == 1 && rack_name.is_some() && ih.rack == rack_name;
        if same_parent && ih.position == Some(position) {
            return Ok(PathChangedResult {
                changed: false,
                path: path.clone(),
            });
        }
        if !same_parent && new_path != *path && self.exists(&new_path) {
            return Err(already_exists("device item", &new_path));
        }
        let slots = if self.is_rack(pdev, &pchain) {
            let except = (sdev == pdev && schain.len() == 1).then_some(schain[0]);
            self.free_slots(pdev, pchain[0], except)
        } else {
            Vec::new()
        };
        let compatible = it
            .type_identifier
            .as_deref()
            .and_then(catalog_entry)
            .is_some_and(|e| {
                e.kind == CatKind::Module
                    && !ih.built_in
                    && self
                        .hw_item(pdev, &pchain)
                        .type_identifier
                        .as_deref()
                        .is_some_and(|r| {
                            !pchain.is_empty() && e.compatible.iter().any(|c| c.eq_ignore_ascii_case(r))
                        })
            });
        if !compatible || !slots.contains(&position) {
            return Err(self.cannot_plug(
                format!("`{path}` cannot be moved to `{parent}` position {position}"),
                parent,
                position,
                &slots,
                None,
            ));
        }
        // Detach, then re-insert at device level of the target device.
        let mut moved = self.remove_item(sdev, &schain);
        let h = moved.hw.get_or_insert_with(HwItem::default);
        h.rack = rack_name;
        h.position = Some(position);
        self.devices[pdev].items.push(moved);
        Ok(PathChangedResult {
            changed: true,
            path: new_path,
        })
    }

    fn remove_item(&mut self, dev: usize, chain: &[usize]) -> DeviceItem {
        let (last, parent) = chain.split_last().expect("device item chain");
        if parent.is_empty() {
            self.devices[dev].items.remove(*last)
        } else {
            self.hw_item_mut(dev, parent).items.remove(*last)
        }
    }

    /// IO systems whose controller interface no longer exists are deleted with it (and
    /// connectors pointing to missing IO systems are released).
    fn cleanup_networks(&mut self) {
        let owners: Vec<(String, String)> = self
            .ifaces()
            .into_iter()
            .filter_map(|(_, i)| i.subnet.clone().zip(i.io_system.clone()))
            .collect();
        for s in &mut self.subnets {
            let name = s.name.clone();
            s.io_systems
                .retain(|io| owners.iter().any(|(sn, n)| *sn == name && *n == io.name));
        }
        let live: Vec<(String, String)> = self
            .subnets
            .iter()
            .flat_map(|s| s.io_systems.iter().map(|io| (s.name.clone(), io.name.clone())))
            .collect();
        let subnets: Vec<String> = self.subnets.iter().map(|s| s.name.clone()).collect();
        self.for_each_iface(|i| {
            if i.connected.as_ref().is_some_and(|c| !live.contains(c)) {
                i.connected = None;
            }
            if i.subnet.as_ref().is_some_and(|s| !subnets.contains(s)) {
                i.subnet = None;
                i.io_system = None;
            }
            if let (Some(s), Some(io)) = (&i.subnet, &i.io_system)
                && !live.contains(&(s.clone(), io.clone()))
            {
                i.io_system = None;
            }
        });
    }

    fn for_each_iface(&mut self, mut f: impl FnMut(&mut HwIface)) {
        fn rec(items: &mut [DeviceItem], f: &mut dyn FnMut(&mut HwIface)) {
            for it in items {
                if let Some(i) = it.hw.as_mut().and_then(|h| h.iface.as_mut()) {
                    f(i);
                }
                rec(&mut it.items, f);
            }
        }
        for d in &mut self.devices {
            rec(&mut d.items, &mut f);
        }
    }

    /// PLC software whose container lies at or below `prefix` (raw segments below `Devices`).
    fn drop_plcs_below(&mut self, prefix: &[String]) {
        self.plcs.retain(|p| !p.container.starts_with(prefix));
    }

    fn rename_plc_containers(&mut self, prefix: &[String], new_last: &str) {
        for p in &mut self.plcs {
            if p.container.starts_with(prefix) {
                p.container[prefix.len() - 1] = new_last.to_owned();
            }
        }
    }

    /// `hw.unplug`.
    pub fn hw_unplug(&mut self, path: &ObjectPath) -> FakeResult<bool> {
        let (dev, chain) = self.resolve_hw_item(path)?;
        if self.hw_item(dev, &chain).hw.as_ref().is_some_and(|h| h.built_in) {
            return Err(
                FakeError::validation(format!("`{path}` is built in and cannot be unplugged"))
                    .with_hint("delete or unplug its parent module instead")
                    .with_details(json!({ "path": path.to_string() })),
            );
        }
        self.remove_item(dev, &chain);
        self.drop_plcs_below(&path.segments()[1..]);
        self.cleanup_networks();
        Ok(true)
    }

    /// `hw.delete_device`.
    pub fn hw_delete_device(&mut self, path: &ObjectPath) -> FakeResult<bool> {
        let dev = self.resolve_device(path)?;
        self.devices.remove(dev);
        self.drop_plcs_below(&path.segments()[1..]);
        self.cleanup_networks();
        Ok(true)
    }

    /// `hw.rename` (device, device item, subnet or IO system).
    pub fn hw_rename(&mut self, path: &ObjectPath, new_name: &str) -> FakeResult<PathChangedResult> {
        validate_name(new_name, "object")?;
        let parent = path.parent().ok_or_else(|| FakeError::not_found(path))?;
        let new_path = join(&parent, new_name);
        let unchanged = || PathChangedResult {
            changed: false,
            path: path.clone(),
        };
        let changed = PathChangedResult {
            changed: true,
            path: new_path.clone(),
        };
        if is_network_path(path) {
            match self.resolve_net(path)? {
                Net::IoSystem(s, io) => {
                    let old = self.subnets[s].io_systems[io].name.clone();
                    if old == new_name {
                        return Ok(unchanged());
                    }
                    if self.subnets[s].io_systems.iter().any(|x| x.name == new_name) {
                        return Err(already_exists("IO system", &new_path));
                    }
                    let sn = self.subnets[s].name.clone();
                    self.subnets[s].io_systems[io].name = new_name.to_owned();
                    self.for_each_iface(|i| {
                        if i.subnet.as_deref() == Some(sn.as_str())
                            && i.io_system.as_deref() == Some(old.as_str())
                        {
                            i.io_system = Some(new_name.to_owned());
                        }
                        if i.connected.as_ref().is_some_and(|(a, b)| *a == sn && *b == old) {
                            i.connected = Some((sn.clone(), new_name.to_owned()));
                        }
                    });
                }
                Net::Subnet(s) => {
                    let old = self.subnets[s].name.clone();
                    if old == new_name {
                        return Ok(unchanged());
                    }
                    if self.subnets.iter().any(|x| x.name == new_name) {
                        return Err(already_exists("subnet", &new_path));
                    }
                    self.subnets[s].name = new_name.to_owned();
                    self.for_each_iface(|i| {
                        if i.subnet.as_deref() == Some(old.as_str()) {
                            i.subnet = Some(new_name.to_owned());
                        }
                        if let Some((a, _)) = i.connected.as_mut()
                            && *a == old
                        {
                            *a = new_name.to_owned();
                        }
                    });
                }
            }
            return Ok(changed);
        }
        let (dev, chain) = self.resolve_hw(path)?;
        let segs: Vec<String> = path.segments()[1..].to_vec();
        if chain.is_empty() {
            if self.devices[dev].name == new_name {
                return Ok(unchanged());
            }
            if self.devices.iter().any(|d| d.name == new_name) {
                return Err(already_exists("device", &new_path));
            }
            self.devices[dev].name = new_name.to_owned();
        } else {
            if self.hw_item(dev, &chain).name == new_name {
                return Ok(unchanged());
            }
            let (_, parent_chain) = chain.split_last().expect("item chain");
            let siblings = if parent_chain.is_empty() {
                &self.devices[dev].items
            } else {
                &self.hw_item(dev, parent_chain).items
            };
            if siblings.iter().any(|i| i.name == new_name) {
                return Err(already_exists("device item", &new_path));
            }
            let old = self.hw_item(dev, &chain).name.clone();
            self.hw_item_mut(dev, &chain).name = new_name.to_owned();
            // A rack rename keeps its modules plugged.
            for it in &mut self.devices[dev].items {
                if let Some(h) = it.hw.as_mut()
                    && chain.len() == 1
                    && h.rack.as_deref() == Some(old.as_str())
                {
                    h.rack = Some(new_name.to_owned());
                }
            }
        }
        self.rename_plc_containers(&segs, new_name);
        Ok(changed)
    }

    // ----------------------------------------------------------------------------------------
    // Networks

    /// `hw.create_subnet`.
    pub fn hw_create_subnet(&mut self, name: &str, type_identifier: &str) -> FakeResult<PathChangedResult> {
        validate_name(name, "subnet")?;
        let path = subnet_path(name);
        if self.subnets.iter().any(|s| s.name == name) {
            return Err(already_exists("subnet", &path));
        }
        if !matches!(
            type_identifier,
            "System:Subnet.Ethernet" | "System:Subnet.Profibus" | "System:Subnet.Mpi" | "System:Subnet.Asi"
        ) {
            return Err(FakeError::validation(format!(
                "creating subnet `{name}` failed: unknown subnet type `{type_identifier}`"
            ))
            .with_hint("type_identifier must be a subnet type such as System:Subnet.Ethernet")
            .with_details(json!({ "type_identifier": type_identifier })));
        }
        self.subnets.push(Subnet {
            name: name.into(),
            type_identifier: type_identifier.into(),
            io_systems: Vec::new(),
        });
        Ok(PathChangedResult { changed: true, path })
    }

    /// `hw.connect_interface` (assigns the next free IP address when the current one is taken).
    pub fn hw_connect(
        &mut self,
        path: &ObjectPath,
        index: u32,
        subnet: &ObjectPath,
    ) -> FakeResult<PathChangedResult> {
        let (dev, chain) = self.iface_of(path)?;
        Self::element_check(path, index, 1, "node")?;
        let s = match self.resolve_net(subnet)? {
            Net::Subnet(s) => s,
            Net::IoSystem(..) => return Err(FakeError::wrong_kind(subnet, "a subnet", "IoSystem")),
        };
        let name = self.subnets[s].name.clone();
        let spath = subnet_path(&name);
        match self.iface(dev, &chain).subnet.clone() {
            Some(cur) if cur == name => {
                return Ok(PathChangedResult {
                    changed: false,
                    path: spath,
                });
            }
            Some(cur) => {
                return Err(FakeError::validation(format!(
                    "`{path}` is already connected to `{}`",
                    subnet_path(&cur)
                ))
                .with_hint("connect it to that subnet, or disconnect it in TIA Portal first")
                .with_details(json!({ "path": path.to_string(), "subnet": subnet_path(&cur).to_string() })));
            }
            None => {}
        }
        if net_type(&self.subnets[s].type_identifier) != "Ethernet" {
            return Err(FakeError::validation(format!(
                "`{path}` (Ethernet) cannot be connected to `{spath}` ({})",
                net_type(&self.subnets[s].type_identifier)
            ))
            .with_details(json!({ "path": path.to_string(), "subnet": spath.to_string() })));
        }
        let taken: Vec<String> = self
            .ifaces()
            .into_iter()
            .filter(|(_, i)| i.subnet.as_deref() == Some(name.as_str()))
            .filter_map(|(_, i)| i.node.get("Address").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let iface = self.iface_mut(dev, &chain);
        iface.subnet = Some(name);
        let own = iface
            .node
            .get("Address")
            .and_then(Value::as_str)
            .and_then(parse_ipv4)
            .unwrap_or([192, 168, 0, 1]);
        if taken.contains(&format_ipv4(own)) {
            let [a, b, c, _] = own;
            if let Some(free) = (1..=254u8)
                .map(|d| format_ipv4([a, b, c, d]))
                .find(|x| !taken.contains(x))
            {
                iface.node.insert("Address".into(), json!(free));
            }
        }
        Ok(PathChangedResult {
            changed: true,
            path: spath,
        })
    }

    /// `hw.create_io_system` (numbers start at 100).
    pub fn hw_create_io_system(
        &mut self,
        path: &ObjectPath,
        index: u32,
        name: &str,
    ) -> FakeResult<PathChangedResult> {
        validate_name(name, "IO system")?;
        let (dev, chain) = self.iface_of(path)?;
        let iface = self.iface(dev, &chain).clone();
        if iface.controller.is_none() {
            return Err(FakeError::validation(format!("`{path}` has no IO controller"))
                .with_hint("use the PROFINET interface of a CPU")
                .with_details(json!({ "path": path.to_string() })));
        }
        Self::element_check(path, index, 1, "IO controller")?;
        if let (Some(sn), Some(io)) = (&iface.subnet, &iface.io_system) {
            let existing = io_system_path(sn, io);
            return Err(
                FakeError::validation(format!("`{path}` already has the IO system `{existing}`"))
                    .with_details(json!({ "path": path.to_string(), "io_system": existing.to_string() })),
            );
        }
        let Some(sn) = iface.subnet.clone() else {
            return Err(
                FakeError::validation(format!("`{path}` is not connected to a subnet"))
                    .with_hint("call hw.connect_interface first")
                    .with_details(json!({ "path": path.to_string() })),
            );
        };
        let new_path = io_system_path(&sn, name);
        let s = self
            .subnets
            .iter()
            .position(|x| x.name == sn)
            .ok_or_else(|| FakeError::not_found(subnet_path(&sn)))?;
        if self.subnets[s].io_systems.iter().any(|x| x.name == name) {
            return Err(already_exists("IO system", &new_path));
        }
        let number = self
            .subnets
            .iter()
            .flat_map(|x| x.io_systems.iter().map(|io| io.number))
            .max()
            .map_or(100, |n| n + 1);
        self.subnets[s].io_systems.push(IoSystem {
            name: name.into(),
            number,
        });
        self.iface_mut(dev, &chain).io_system = Some(name.into());
        Ok(PathChangedResult {
            changed: true,
            path: new_path,
        })
    }

    /// `hw.assign_to_io_system` (an unconnected node is connected to the IO system's subnet).
    pub fn hw_assign(
        &mut self,
        path: &ObjectPath,
        index: u32,
        io_system: &ObjectPath,
    ) -> FakeResult<ChangedResult> {
        let (dev, chain) = self.iface_of(path)?;
        let iface = self.iface(dev, &chain).clone();
        if iface.connector.is_none() {
            return Err(FakeError::validation(format!(
                "`{path}` has no IO connector (not an IO device interface)"
            ))
            .with_details(json!({ "path": path.to_string() })));
        }
        Self::element_check(path, index, 1, "IO connector")?;
        let (s, io) = match self.resolve_net(io_system)? {
            Net::IoSystem(s, io) => (s, io),
            Net::Subnet(_) => return Err(FakeError::wrong_kind(io_system, "an IO system", "Subnet")),
        };
        let target = (
            self.subnets[s].name.clone(),
            self.subnets[s].io_systems[io].name.clone(),
        );
        match &iface.connected {
            Some(cur) if *cur == target => return Ok(ChangedResult { changed: false }),
            Some((a, b)) => {
                let cur = io_system_path(a, b);
                return Err(
                    FakeError::validation(format!("`{path}` is already assigned to `{cur}`"))
                        .with_details(json!({ "path": path.to_string(), "io_system": cur.to_string() })),
                );
            }
            None => {}
        }
        match &iface.subnet {
            Some(sn) if *sn != target.0 => {
                return Err(FakeError::validation(format!(
                    "`{path}` is connected to `{}`, not to the subnet of `{io_system}`",
                    subnet_path(sn)
                ))
                .with_details(json!({ "path": path.to_string(), "subnet": subnet_path(sn).to_string() })));
            }
            Some(_) => {}
            None => {
                self.hw_connect(path, 0, &subnet_path(&target.0))?;
            }
        }
        let number = self
            .ifaces()
            .into_iter()
            .filter(|(_, i)| i.connected.as_ref() == Some(&target))
            .filter_map(|(_, i)| i.connector.as_ref()?.get("PnDeviceNumber")?.as_i64())
            .max()
            .unwrap_or(0)
            + 1;
        let iface = self.iface_mut(dev, &chain);
        iface.connected = Some(target);
        if let Some(c) = iface.connector.as_mut() {
            c.insert("PnDeviceNumber".into(), json!(number));
        }
        Ok(ChangedResult { changed: true })
    }

    /// `hw.disconnect_interface`: an interface that controls an IO system or is assigned to one is
    /// refused (the caller deletes / unassigns first); not connected ⇒ `changed:false`.
    pub fn hw_disconnect(&mut self, path: &ObjectPath, index: u32) -> FakeResult<ChangedResult> {
        let (dev, chain) = self.iface_of(path)?;
        Self::element_check(path, index, 1, "node")?;
        let iface = self.iface(dev, &chain).clone();
        let Some(sn) = iface.subnet else {
            return Ok(ChangedResult { changed: false });
        };
        let busy = iface
            .io_system
            .as_ref()
            .map(|io| io_system_path(&sn, io))
            .or_else(|| iface.connected.as_ref().map(|(a, b)| io_system_path(a, b)));
        if let Some(io) = busy {
            return Err(
                FakeError::validation(format!("`{path}` takes part in the IO system `{io}`"))
                    .with_hint("delete the IO system (controller) or unassign the IO device first")
                    .with_details(json!({ "path": path.to_string(), "io_system": io.to_string() })),
            );
        }
        self.iface_mut(dev, &chain).subnet = None;
        Ok(ChangedResult { changed: true })
    }

    /// `hw.unassign_from_io_system`: not assigned ⇒ `changed:false`.
    pub fn hw_unassign(&mut self, path: &ObjectPath, index: u32) -> FakeResult<ChangedResult> {
        let (dev, chain) = self.iface_of(path)?;
        if self.iface(dev, &chain).connector.is_none() {
            return Err(FakeError::validation(format!(
                "`{path}` has no IO connector (not an IO device interface)"
            ))
            .with_details(json!({ "path": path.to_string() })));
        }
        Self::element_check(path, index, 1, "IO connector")?;
        let iface = self.iface_mut(dev, &chain);
        if iface.connected.take().is_none() {
            return Ok(ChangedResult { changed: false });
        }
        if let Some(c) = iface.connector.as_mut() {
            c.insert("PnDeviceNumber".into(), json!(0));
        }
        Ok(ChangedResult { changed: true })
    }

    /// `hw.delete_network` (subnet or IO system).
    pub fn hw_delete_network(&mut self, path: &ObjectPath) -> FakeResult<bool> {
        match self.resolve_net(path)? {
            Net::Subnet(s) => {
                self.subnets.remove(s);
            }
            Net::IoSystem(s, io) => {
                self.subnets[s].io_systems.remove(io);
            }
        }
        // Owners of a deleted IO system lose it; connectors are released.
        let live: Vec<(String, String)> = self
            .subnets
            .iter()
            .flat_map(|s| s.io_systems.iter().map(|io| (s.name.clone(), io.name.clone())))
            .collect();
        let subnets: Vec<String> = self.subnets.iter().map(|s| s.name.clone()).collect();
        self.for_each_iface(|i| {
            if i.subnet.as_ref().is_some_and(|s| !subnets.contains(s)) {
                i.subnet = None;
            }
            if let Some(io) = &i.io_system
                && !i
                    .subnet
                    .as_ref()
                    .is_some_and(|s| live.contains(&(s.clone(), io.clone())))
            {
                i.io_system = None;
            }
            if i.connected.as_ref().is_some_and(|c| !live.contains(c)) {
                i.connected = None;
                if let Some(c) = i.connector.as_mut() {
                    c.insert("PnDeviceNumber".into(), json!(0));
                }
            }
        });
        Ok(true)
    }

    // ----------------------------------------------------------------------------------------
    // Compile

    /// `hw.compile` (FAKE diagnostics shaped like real V21: a CPU 1511-1 PN FW V2.9 needs the
    /// confidential-data password (3 errors), FW V2.8 compiles with 2 warnings; an IO device that is
    /// not assigned to an IO system has an error).
    pub fn hw_compile(&self, path: &ObjectPath, fail_compile: bool) -> FakeResult<CompileResult> {
        let (dev, _) = self.resolve_hw(path)?;
        let dpath = path_of(&[ROOT_DEVICES, &self.devices[dev].name]).to_string();
        let mut messages = Vec::new();
        let msg = |severity: Severity, description: &str| CompileMessage {
            path: dpath.clone(),
            severity,
            description: description.into(),
            line: None,
        };
        for (_, d, c) in self.hw_walk() {
            if d != dev {
                continue;
            }
            let it = self.hw_item(d, &c);
            let Some(h) = it.hw.as_ref() else { continue };
            if h.classification.as_deref() == Some("CPU") {
                if h.firmware_version.as_deref() == Some("V2.9") {
                    // ADR-0023: protected with a password (hw.protect_plc_configuration) clears the first error.
                    let protected = h
                        .services
                        .get(MASTER_SECRET_SERVICE)
                        .and_then(|m| m.get("MasterSecretConfiguration"))
                        .and_then(Value::as_str)
                        .is_some_and(|v| v.starts_with("WithPassword"));
                    if !protected {
                        messages.push(msg(
                            Severity::Error,
                            "No password configured for the protection of confidential PLC configuration data (FAKE message)",
                        ));
                    }
                    // Like real V21 (T4 run 20261209-102933-f04941-t4): the access-level error goes away with
                    // PlcProtectionAccessLevel FullAccess (no protection), the certificate error once the
                    // confidential configuration data is protected with a password.
                    let full_access = h
                        .services
                        .get(ACCESS_LEVEL_SERVICE)
                        .and_then(|m| m.get("PlcProtectionAccessLevel"))
                        .and_then(Value::as_str)
                        == Some("FullAccess");
                    if !full_access {
                        messages.push(msg(
                            Severity::Error,
                            "No password configured for the access level (FAKE message)",
                        ));
                    }
                    if !protected {
                        messages.push(msg(
                            Severity::Error,
                            "No communication certificate configured (FAKE message)",
                        ));
                    }
                } else {
                    messages.push(msg(
                        Severity::Warning,
                        "No protection level configured (FAKE message)",
                    ));
                    messages.push(msg(
                        Severity::Warning,
                        "The display has no password (FAKE message)",
                    ));
                }
            }
            if let Some(i) = h.iface.as_ref()
                && i.connector.is_some()
                && i.connected.is_none()
            {
                messages.push(msg(
                    Severity::Error,
                    "The IO device contains a submodule that is not assigned to an IO controller (FAKE message)",
                ));
            }
        }
        if fail_compile {
            messages.push(msg(Severity::Error, "compile failure injected by --fail-compile"));
        }
        let errors = messages.iter().filter(|m| m.severity == Severity::Error).count();
        let warnings = messages
            .iter()
            .filter(|m| m.severity == Severity::Warning)
            .count();
        let state = if errors > 0 {
            CompileState::Error
        } else if warnings > 0 {
            CompileState::Warning
        } else {
            CompileState::Success
        };
        Ok(CompileResult {
            state,
            errors: u32::try_from(errors).unwrap_or(u32::MAX),
            warnings: u32::try_from(warnings).unwrap_or(u32::MAX),
            messages,
            listing: None,
        })
    }

    // ----------------------------------------------------------------------------------------
    // AML

    /// `hw.export_aml`: one device (its IO system assignment is lost, like real CAx) or the project.
    pub fn render_aml(&self, path: Option<&ObjectPath>) -> FakeResult<RenderedExport> {
        let (stem, doc) = match path {
            Some(p) => {
                let dev = self.resolve_device(p)?;
                let mut single = FakeProject::empty("aml", "aml");
                single.devices.push(self.devices[dev].clone());
                single.for_each_iface(|i| {
                    i.connected = None;
                    i.io_system = None;
                    if let Some(c) = i.connector.as_mut() {
                        c.insert("PnDeviceNumber".into(), json!(0));
                    }
                });
                let used: Vec<String> = single
                    .ifaces()
                    .into_iter()
                    .filter_map(|(_, i)| i.subnet.clone())
                    .collect();
                let d = single.devices.remove(0);
                let subnets = self
                    .subnets
                    .iter()
                    .filter(|s| used.contains(&s.name))
                    .map(|s| Subnet {
                        io_systems: Vec::new(),
                        ..s.clone()
                    })
                    .collect();
                (
                    d.name.clone(),
                    FakeAml {
                        fake_aml: 1,
                        devices: vec![d],
                        subnets,
                    },
                )
            }
            None => (
                self.name.clone(),
                FakeAml {
                    fake_aml: 1,
                    devices: self.devices.clone(),
                    subnets: self.subnets.clone(),
                },
            ),
        };
        let body = serde_json::to_string(&doc)
            .expect("aml serializes")
            .replace(AML_END, "]]]]><![CDATA[>");
        let file_name = format!("{}.aml", file_safe(&stem));
        let content = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<CAEXFile FileName=\"{file_name}\" SchemaVersion=\"2.15\">\n  <!-- FAKE AutomationML written by tia-fake-worker: not importable by TIA Portal -->\n  <AdditionalInformation>{AML_START}{body}{AML_END}</AdditionalInformation>\n</CAEXFile>\n"
        );
        Ok(RenderedExport {
            file_name,
            media_type: "application/automationml+xml",
            content,
        })
    }

    /// `hw.import_aml` of a document written by [`render_aml`](Self::render_aml).
    pub fn hw_import_aml(
        &mut self,
        content: &str,
        mode: AmlImportMode,
    ) -> FakeResult<tia_protocol::HwImportAmlResult> {
        let start = content.find(AML_START);
        let end = content.rfind(AML_END);
        let doc: FakeAml = match (start, end) {
            (Some(s), Some(e)) if s + AML_START.len() <= e => {
                let body = content[s + AML_START.len()..e].replace("]]]]><![CDATA[>", AML_END);
                serde_json::from_str(&body).map_err(|e| {
                    FakeError::new(ErrorCode::ImportFailed, format!("AML import failed: {e}"))
                        .with_details(json!({ "messages": [format!("ERROR: not a fake AML document: {e}")] }))
                })?
            }
            _ => {
                return Err(FakeError::new(ErrorCode::ImportFailed, "AML import failed")
                    .with_hint("see details.messages (CAx log)")
                    .with_details(json!({ "messages": ["ERROR: the file is not an AML document written by the fake worker"] })));
            }
        };
        let mut messages = Vec::new();
        let mut warnings = 0u32;
        for s in doc.subnets {
            if let Some(cur) = self.subnets.iter_mut().find(|x| x.name == s.name) {
                messages.push(format!(
                    "WARN: The subnet {} of type {} already exists",
                    s.name,
                    net_type(&s.type_identifier)
                ));
                warnings += 1;
                for io in s.io_systems {
                    if !cur.io_systems.iter().any(|x| x.name == io.name) {
                        cur.io_systems.push(io);
                    }
                }
            } else {
                messages.push(format!("INFO: Subnet {} imported", s.name));
                self.subnets.push(s);
            }
        }
        let mut created = Vec::new();
        for d in doc.devices {
            match self.devices.iter().position(|x| x.name == d.name) {
                Some(i) if mode == AmlImportMode::OverwriteTiaDevice => {
                    messages.push(format!("INFO: Device {} overwritten", d.name));
                    self.devices[i] = d;
                }
                Some(_) => {
                    messages.push(format!("WARN: Device {} already exists and was retained", d.name));
                    warnings += 1;
                }
                None => {
                    messages.push(format!("INFO: Device {} imported", d.name));
                    created.push(path_of(&[ROOT_DEVICES, &d.name]));
                    self.devices.push(d);
                }
            }
        }
        self.cleanup_networks();
        messages.push(format!(
            "INFO: Importing of the CAx data is completed (errors: 0, warnings: {warnings})"
        ));
        created.sort_by_cached_key(ToString::to_string);
        Ok(tia_protocol::HwImportAmlResult {
            changed: true,
            state: if warnings > 0 { "warning" } else { "success" }.into(),
            errors: 0,
            warnings,
            messages,
            devices: created,
        })
    }
}

fn net_type(type_identifier: &str) -> &'static str {
    match type_identifier {
        "System:Subnet.Profibus" => "Profibus",
        "System:Subnet.Mpi" => "Mpi",
        "System:Subnet.Asi" => "Asi",
        _ => "Ethernet",
    }
}

/// Dotted-quad IPv4 text to octets with plain string handling (the no-network source scan bans the
/// standard network module in src).
fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut parts = s.split('.');
    for o in out.iter_mut() {
        let p = parts.next()?;
        if p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *o = p.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

fn format_ipv4(o: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", o[0], o[1], o[2], o[3])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> ObjectPath {
        ObjectPath::parse(s).unwrap()
    }

    fn station() -> FakeProject {
        let mut m = FakeProject::empty("T", "T");
        for (t, n, i) in [
            ("OrderNumber:6ES7 511-1AK02-0AB0/V2.8", "PLC_1", "CPU_1"),
            (IM_TYPE, "ET_1", "IM_1"),
        ] {
            m.hw_create_device(&HwCreateDeviceParams {
                type_identifier: t.into(),
                name: n.into(),
                item_name: Some(i.into()),
                empty: false,
                dry_run: false,
            })
            .unwrap();
        }
        m.hw_create_subnet("PN_1", "System:Subnet.Ethernet").unwrap();
        m.hw_connect(
            &p("Devices/PLC_1/CPU_1/PROFINET interface_1"),
            0,
            &p("Networks/PN_1"),
        )
        .unwrap();
        m.hw_connect(&p("Devices/ET_1/IM_1/PROFINET interface"), 0, &p("Networks/PN_1"))
            .unwrap();
        m.hw_create_io_system(&p("Devices/PLC_1/CPU_1/PROFINET interface_1"), 0, "IO_1")
            .unwrap();
        m.hw_assign(
            &p("Devices/ET_1/IM_1/PROFINET interface"),
            0,
            &p("Networks/PN_1/IO_1"),
        )
        .unwrap();
        m
    }

    #[test]
    fn catalog_filters_and_compatibility() {
        let search = |f: &str, c: Option<&str>| {
            FakeProject::catalog_search(
                None,
                &CatalogSearchParams {
                    filter: f.into(),
                    compatible_with: c.map(Into::into),
                    limit: None,
                },
            )
        };
        assert_eq!(search("6es7 511-1ak", None).unwrap().total, 2);
        // DI, DQ and AQ modules (the IM is not pluggable into the rack).
        assert_eq!(search("6ES7 1", Some(ET200SP_RACK)).unwrap().total, 3);
        assert_eq!(
            search("6ES7 1", Some("OrderNumber:6ES7 511-1AK02-0AB0/V2.8"))
                .unwrap()
                .total,
            0
        );
        assert_eq!(search("  ", None).unwrap_err().code, ErrorCode::ValidationFailed);
        assert_eq!(
            search("x", Some("nonsense")).unwrap_err().code,
            ErrorCode::ValidationFailed
        );
        assert_eq!(
            search("x", Some("Devices/A")).unwrap_err().code,
            ErrorCode::NoProjectOpen
        );
        let sorted = search("6ES7", None).unwrap().entries;
        assert!(
            sorted
                .windows(2)
                .all(|w| w[0].type_identifier < w[1].type_identifier)
        );
    }

    #[test]
    fn network_view_and_renames_keep_references() {
        let mut m = station();
        let s = m.hw_list_subnets();
        let io = &s.subnets[0].io_systems[0];
        assert_eq!(io.number, Some(100));
        assert_eq!(
            io.controller.as_ref().unwrap().to_string(),
            "Devices/PLC_1/CPU_1/PROFINET interface_1"
        );
        assert_eq!(io.devices[0].to_string(), "Devices/ET_1/IM_1/PROFINET interface");
        assert_eq!(s.subnets[0].nodes[0].address.as_deref(), Some("192.168.0.2"));
        m.hw_rename(&p("Networks/PN_1"), "PN_9").unwrap();
        m.hw_rename(&p("Networks/PN_9/IO_1"), "IO_9").unwrap();
        m.hw_rename(&p("Devices/ET_1"), "ET_9").unwrap();
        let s = m.hw_list_subnets();
        let io = &s.subnets[0].io_systems[0];
        assert_eq!(io.path.to_string(), "Networks/PN_9/IO_9");
        assert_eq!(io.devices[0].to_string(), "Devices/ET_9/IM_1/PROFINET interface");
        assert!(io.controller.is_some());
        // Deleting the controller deletes its IO system and releases the IO device.
        m.hw_delete_device(&p("Devices/PLC_1")).unwrap();
        assert!(m.hw_list_subnets().subnets[0].io_systems.is_empty());
        let c = m.iface_of(&p("Devices/ET_9/IM_1/PROFINET interface")).unwrap();
        assert!(m.iface(c.0, &c.1).connected.is_none());
    }

    #[test]
    fn compile_reports_unassigned_io_device_and_v29_cpu() {
        let m = station();
        let r = m.hw_compile(&p("Devices/PLC_1"), false).unwrap();
        assert_eq!((r.errors, r.warnings, r.state), (0, 2, CompileState::Warning));
        assert_eq!(m.hw_compile(&p("Devices/ET_1"), false).unwrap().errors, 0);
        assert_eq!(m.hw_compile(&p("Devices/ET_1"), true).unwrap().errors, 1);
        let mut m = FakeProject::empty("T", "T");
        m.hw_create_device(&HwCreateDeviceParams {
            type_identifier: IM_TYPE.into(),
            name: "ET_1".into(),
            item_name: None,
            empty: false,
            dry_run: false,
        })
        .unwrap();
        assert_eq!(m.hw_compile(&p("Devices/ET_1"), false).unwrap().errors, 1);
    }

    #[test]
    fn aml_round_trip_and_cdata_escape() {
        let mut m = station();
        m.hw_rename(&p("Devices/ET_1/IM_1/PROFINET interface"), "a]]>b")
            .unwrap();
        let aml = m.render_aml(None).unwrap();
        assert!(aml.content.starts_with('<'));
        assert_eq!(aml.content.matches(AML_END).count(), 2, "{}", aml.content);
        let mut fresh = FakeProject::empty("F", "F");
        let r = fresh
            .hw_import_aml(&aml.content, AmlImportMode::RetainTiaDevice)
            .unwrap();
        assert_eq!(r.devices.len(), 2);
        assert_eq!(fresh.devices, m.devices);
        assert_eq!(fresh.subnets, m.subnets);
        // Importing again retains the devices and warns.
        let r = fresh
            .hw_import_aml(&aml.content, AmlImportMode::RetainTiaDevice)
            .unwrap();
        assert!(r.devices.is_empty());
        assert_eq!(r.state, "warning");
        assert_eq!(
            fresh
                .hw_import_aml("<x/>", AmlImportMode::RetainTiaDevice)
                .unwrap_err()
                .code,
            ErrorCode::ImportFailed
        );
        // A single-device export loses the IO system assignment.
        let one = m.render_aml(Some(&p("Devices/ET_1"))).unwrap();
        let mut f2 = FakeProject::empty("F", "F");
        f2.hw_import_aml(&one.content, AmlImportMode::RetainTiaDevice)
            .unwrap();
        assert!(f2.subnets[0].io_systems.is_empty());
    }
}
