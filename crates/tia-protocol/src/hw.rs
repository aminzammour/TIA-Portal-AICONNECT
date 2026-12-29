//! M3 hardware methods (`docs/worker-protocol.md` §6.2): catalog search, devices and device items,
//! attributes (device items, network nodes, IO connectors / controllers, subnets, IO systems),
//! subnets and IO systems, hardware compile, AML (CAx) export / import.
//!
//! Type identifiers always come from `hw.catalog_search` (or from an existing device): the protocol
//! never invents them. Attribute values cross as JSON; enum values as their stable member names.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::path::ObjectPath;

/// Default and maximum number of catalog entries returned by `hw.catalog_search`.
pub const CATALOG_DEFAULT_LIMIT: u32 = 50;
pub const CATALOG_MAX_LIMIT: u32 = 500;
/// Maximum number of device items reported by `hw.list_devices` (then `truncated: true`).
pub const HW_MAX_ITEMS: u32 = 5000;
/// Default subnet type identifier of `hw.create_subnet` (documented Openness system type).
pub const DEFAULT_SUBNET_TYPE: &str = "System:Subnet.Ethernet";

fn default_subnet_type() -> String {
    DEFAULT_SUBNET_TYPE.to_owned()
}

// ---------------------------------------------------------------------------------------------
// hw.catalog_search

/// `hw.catalog_search` params: `HardwareCatalog.Find(filter[, compatible_with])`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogSearchParams {
    /// Search text (article number, part of a type identifier or type name), e.g. `6ES7 511-1AK`.
    pub filter: String,
    /// Only entries compatible with this type identifier (`HardwareCatalog.Find(filter, type_identifier)`); a
    /// `Devices/...` path is accepted and replaced by that item's type identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatible_with: Option<String>,
    /// Maximum entries returned (default 50, at most 500).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl CatalogSearchParams {
    pub fn effective_limit(&self) -> u32 {
        self.limit
            .unwrap_or(CATALOG_DEFAULT_LIMIT)
            .clamp(1, CATALOG_MAX_LIMIT)
    }
}

/// One hardware catalog entry, exactly as the catalog reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CatalogEntryInfo {
    pub type_identifier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub article_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_path: Option<String>,
}

/// `hw.catalog_search` result: entries sorted by `type_identifier` (ordinal), then `catalog_path`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CatalogSearchResult {
    pub entries: Vec<CatalogEntryInfo>,
    /// Number of entries the catalog returned before the limit.
    pub total: u32,
    pub truncated: bool,
}

// ---------------------------------------------------------------------------------------------
// hw.list_devices / hw.describe

/// `hw.list_devices` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwListParams {
    /// Only this device (`Devices/<device>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<ObjectPath>,
}

/// One device item (flattened, path order).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwItemInfo {
    pub path: ObjectPath,
    pub name: String,
    /// `DeviceItem.PositionNumber` (slot / position in the parent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware_version: Option<String>,
    /// `DeviceItem.Classification` as a stable string (`CPU`, `HM`, `None`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classification: Option<String>,
    /// Built-in (cannot be unplugged), e.g. a CPU's PROFINET interface.
    #[serde(default)]
    pub built_in: bool,
    /// The item offers the `NetworkInterface` service (nodes, IO connectors / controllers).
    #[serde(default)]
    pub network_interface: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwDeviceInfo {
    pub path: ObjectPath,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_number: Option<String>,
    /// Every device item below the device, sorted by path.
    pub items: Vec<HwItemInfo>,
}

/// `hw.list_devices` result: devices sorted by path; `truncated` when more than
/// [`HW_MAX_ITEMS`] items exist (the rest are omitted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwListResult {
    pub devices: Vec<HwDeviceInfo>,
    pub truncated: bool,
}

/// Network node of an interface (Ethernet / PROFIBUS / MPI ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwNodeInfo {
    pub name: String,
    /// `Node.NodeType` as a stable string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subnet: Option<ObjectPath>,
    /// Ethernet `Address` attribute (IPv4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subnet_mask: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pn_device_name: Option<String>,
}

/// IO controller / IO connector of an interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwIoEndpointInfo {
    /// `Networks/<subnet>/<io system>` the endpoint belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io_system: Option<ObjectPath>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwInterfaceInfo {
    pub nodes: Vec<HwNodeInfo>,
    pub io_controllers: Vec<HwIoEndpointInfo>,
    pub io_connectors: Vec<HwIoEndpointInfo>,
}

/// A free or occupied plug location (`HardwareObject.GetPlugLocations()`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwPlugLocation {
    pub position: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// `hw.describe` result for a device or device item (`kind` `Device` / `DeviceItem`), a subnet
/// (`Subnet`, with `subnet`) or an IO system (`IoSystem`, with `io_system`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwDescription {
    pub path: ObjectPath,
    /// Node kind (§4.1).
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<HwItemInfo>,
    /// Direct device items (devices and device items), sorted by path.
    #[serde(default)]
    pub children: Vec<HwItemInfo>,
    /// Free plug locations below the object (empty when none or not applicable).
    #[serde(default)]
    pub plug_locations: Vec<HwPlugLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<HwInterfaceInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subnet: Option<HwSubnetInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io_system: Option<HwIoSystemInfo>,
    /// I/O addresses of a device item itself (`DeviceItem.Addresses`; empty when it has none and for
    /// other kinds). The addresses of the items below it: `hw.list_addresses`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<HwAddressInfo>,
    /// Channels of a device item itself (`DeviceItem.Channels` with their attributes; empty when it
    /// has none and for other kinds). The channels of the items below it: `hw.list_channels`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<HwChannelInfo>,
}

// ---------------------------------------------------------------------------------------------
// hw.list_addresses

/// Maximum number of addresses reported by `hw.list_addresses` (then `truncated: true`).
pub const HW_MAX_ADDRESSES: u32 = 5000;

/// One `Address` of `DeviceItem.Addresses`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwAddressInfo {
    /// The device item that owns the address.
    pub item: ObjectPath,
    /// Position in `DeviceItem.Addresses` (the `index` of `scope: address` in `hw.get_attributes` /
    /// `hw.set_attributes`).
    pub index: u32,
    /// `Address.IoType` as stable strings: the flags that are set (`input`, `output`, `diagnosis`,
    /// `substitute`), sorted; empty for `None`; an unknown flag as `other:<value>`.
    pub io_type: Vec<String>,
    /// `Address.StartAddress`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_address: Option<i64>,
    /// `Address.Length`, as Openness reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<i64>,
    /// Device items owning the `AddressController`s of `Address.AddressControllers` (e.g. the CPU).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controllers: Vec<ObjectPath>,
    /// Every other readable attribute that `Address.GetAttributeInfos()` reports, names exactly as
    /// TIA reports them (reads that fail are skipped).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, Value>,
}

/// `hw.list_addresses` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwListAddressesParams {
    /// Device (`Devices/<device>`) or device item.
    pub path: ObjectPath,
    /// Also every device item below `path` (default true).
    #[serde(default = "default_true")]
    pub recursive: bool,
}

fn default_true() -> bool {
    true
}

/// `hw.list_addresses` result: addresses sorted by item path, then index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwListAddressesResult {
    pub addresses: Vec<HwAddressInfo>,
    pub truncated: bool,
}

// ---------------------------------------------------------------------------------------------
// hw.list_channels

/// Maximum number of channels reported by `hw.list_channels` (then `truncated: true`).
pub const HW_MAX_CHANNELS: u32 = 5000;

/// One attribute as `GetAttributeInfos()` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwAttributeInfo {
    /// Attribute name exactly as TIA reports it.
    pub name: String,
    /// `read`, `readwrite`, `write` or `none` (access modes are dynamic: they can depend on other
    /// attributes).
    pub access: String,
    /// .NET type name of the current value (else of the first supported type).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    /// For an integral code attribute (e.g. `OperatingRange`, `UInt64`): the public
    /// `Siemens.Engineering.HW` enum of the same name that lists its possible values; the value
    /// crosses as that enum's member name (T3 2026-12-14: 16 = `Value4To20mA`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_enum: Option<String>,
    /// For an enum type or a value enum: every member of that enum type, sorted. The enum is shared
    /// by many module types: a member listed here can still be refused by a given module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enum_values: Option<Vec<String>>,
}

/// One `Channel` of `DeviceItem.Channels`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwChannelInfo {
    /// The device item that owns the channel.
    pub item: ObjectPath,
    /// Position in `DeviceItem.Channels` (the `index` of `scope: channel` in `hw.get_attributes` /
    /// `hw.set_attributes`).
    pub index: u32,
    /// `Channel.Number`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<i64>,
    /// `Channel.IoType` as a stable string: `none`, `input`, `output`, `complex` (unknown values
    /// `other:<value>`).
    pub io_type: String,
    /// `Channel.Type` as a stable string: `none`, `analog`, `digital`, `technology` (unknown values
    /// `other:<value>`).
    pub r#type: String,
    /// Every readable attribute that `Channel.GetAttributeInfos()` reports, names exactly as TIA
    /// reports them, enum values as member names, integral codes with a value enum (`infos`
    /// `value_enum`) as that enum's member name (reads that fail are skipped).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, Value>,
    /// With `infos: true`: `GetAttributeInfos()` (access, type, enum members), sorted by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub infos: Option<Vec<HwAttributeInfo>>,
}

/// `hw.list_channels` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwListChannelsParams {
    /// Device (`Devices/<device>`) or device item.
    pub path: ObjectPath,
    /// Also every device item below `path` (default true).
    #[serde(default = "default_true")]
    pub recursive: bool,
    /// Also report `GetAttributeInfos()` per channel (access mode, type, enum members).
    #[serde(default)]
    pub infos: bool,
}

/// `hw.list_channels` result: channels sorted by item path, then index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwListChannelsResult {
    pub channels: Vec<HwChannelInfo>,
    pub truncated: bool,
}

// ---------------------------------------------------------------------------------------------
// Attributes

/// Which object at `path` an attribute call addresses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HwScope {
    /// The object at `path` itself (device, device item, subnet, IO system).
    #[default]
    Item,
    /// `NetworkInterface.Nodes[index]` of the device item at `path` (IP address, PROFINET name, ...).
    Node,
    /// `NetworkInterface.IoConnectors[index]` (IO device side: device number, ...).
    IoConnector,
    /// `NetworkInterface.IoControllers[index]`.
    IoController,
    /// The `NetworkInterface` service itself.
    NetworkInterface,
    /// The service named by `service` of the object at `path` (a type name listed by `object.describe`
    /// `services`, e.g. `PlcAccessLevelProvider`, `PlcMasterSecretConfigurator`).
    Service,
    /// `DeviceItem.Addresses[index]` of the device item at `path` (`StartAddress`, `Length`, ...; list
    /// them with `hw.list_addresses`).
    Address,
    /// `DeviceItem.Channels[index]` of the device item at `path` (channel parameters; list them with
    /// `hw.list_channels`).
    Channel,
}

impl HwScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            HwScope::Item => "item",
            HwScope::Node => "node",
            HwScope::IoConnector => "io_connector",
            HwScope::IoController => "io_controller",
            HwScope::NetworkInterface => "network_interface",
            HwScope::Service => "service",
            HwScope::Address => "address",
            HwScope::Channel => "channel",
        }
    }
}

/// `hw.get_attributes` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwGetAttributesParams {
    pub path: ObjectPath,
    #[serde(default)]
    pub scope: HwScope,
    /// Element of the scope's list (nodes / IO connectors / IO controllers / addresses); default 0.
    #[serde(default)]
    pub index: u32,
    /// Service type name for `scope: service`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Attribute names; all readable attributes when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
}

/// `hw.get_attributes` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HwGetAttributesResult {
    pub values: BTreeMap<String, Value>,
}

/// One attribute assignment (order matters: e.g. switch off `PnDeviceNameAutoGeneration` before
/// writing `PnDeviceName`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwAttributeValue {
    pub name: String,
    pub value: Value,
}

/// `hw.set_attributes` params: applied in order, then read back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwSetAttributesParams {
    pub path: ObjectPath,
    #[serde(default)]
    pub scope: HwScope,
    #[serde(default)]
    pub index: u32,
    /// Service type name for `scope: service`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    pub values: Vec<HwAttributeValue>,
    #[serde(default)]
    pub dry_run: bool,
}

/// `hw.set_attributes` result. `applied`: names whose value changed (in request order);
/// `readback`: every requested attribute as read back after the write (for a dry run: the current
/// values).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HwSetAttributesResult {
    pub changed: bool,
    pub applied: Vec<String>,
    pub readback: BTreeMap<String, Value>,
}

// ---------------------------------------------------------------------------------------------
// Devices and modules

/// `hw.create_device` params. Without `empty`: `Devices.CreateWithItem(type_identifier,
/// item_name ?? name, name)`; with `empty: true`: `Devices.Create(type_identifier, name)` (a device
/// container such as `System:Device.S71500`, modules are plugged afterwards).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwCreateDeviceParams {
    pub type_identifier: String,
    /// Device name.
    pub name: String,
    /// Name of the head device item (CPU / interface module); default `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_name: Option<String>,
    #[serde(default)]
    pub empty: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// `hw.create_device` result: the device path; `device` (absent for dry runs) lists what TIA
/// created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwCreateDeviceResult {
    pub changed: bool,
    pub path: ObjectPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<HwDeviceInfo>,
}

/// `hw.plug_module` params: `parent.PlugNew(type_identifier, name, position)` after
/// `CanPlugNew`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwPlugModuleParams {
    /// Device or device item that receives the module (e.g. the rack).
    pub parent: ObjectPath,
    pub type_identifier: String,
    pub name: String,
    pub position: i32,
    #[serde(default)]
    pub dry_run: bool,
}

/// `hw.move` params: `parent.PlugMove(item, position)` after `CanPlugMove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwMoveParams {
    pub path: ObjectPath,
    pub parent: ObjectPath,
    pub position: i32,
    #[serde(default)]
    pub dry_run: bool,
}

/// `hw.rename` params (device, device item, subnet or IO system).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwRenameParams {
    pub path: ObjectPath,
    pub new_name: String,
    #[serde(default)]
    pub dry_run: bool,
}

// ---------------------------------------------------------------------------------------------
// Networks

/// A node connected to a subnet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwSubnetNode {
    /// Device item that owns the interface.
    pub interface: ObjectPath,
    pub node: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwIoSystemInfo {
    /// `Networks/<subnet>/<io system>`.
    pub path: ObjectPath,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<i32>,
    /// Interface (device item) of the IO controller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<ObjectPath>,
    /// Interfaces (device items) of the connected IO devices, sorted.
    pub devices: Vec<ObjectPath>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwSubnetInfo {
    /// `Networks/<subnet>`.
    pub path: ObjectPath,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_identifier: Option<String>,
    /// `Subnet.NetType` as a stable string (`Ethernet`, `Profibus`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_type: Option<String>,
    /// Sorted by interface path.
    pub nodes: Vec<HwSubnetNode>,
    /// Sorted by path.
    pub io_systems: Vec<HwIoSystemInfo>,
}

/// `hw.list_subnets` result (sorted by path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwListSubnetsResult {
    pub subnets: Vec<HwSubnetInfo>,
}

/// `hw.create_subnet` params: `Project.Subnets.Create(type_identifier, name)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwCreateSubnetParams {
    pub name: String,
    /// `System:Subnet.Ethernet` (default), `System:Subnet.Profibus`, `System:Subnet.Mpi`, `System:Subnet.Asi`.
    #[serde(default = "default_subnet_type")]
    pub type_identifier: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// `hw.connect_interface` params: `Nodes[index].ConnectToSubnet(subnet)` of the interface at `path`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwConnectParams {
    pub path: ObjectPath,
    #[serde(default)]
    pub index: u32,
    /// `Networks/<subnet>`.
    pub subnet: ObjectPath,
    #[serde(default)]
    pub dry_run: bool,
}

/// `hw.create_io_system` params: `IoControllers[index].CreateIoSystem(name)` of the interface at
/// `path` (the interface must be connected to a subnet).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwCreateIoSystemParams {
    pub path: ObjectPath,
    #[serde(default)]
    pub index: u32,
    pub name: String,
    #[serde(default)]
    pub dry_run: bool,
}

/// `hw.assign_to_io_system` params: `IoConnectors[index].ConnectToIoSystem(io_system)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwAssignIoSystemParams {
    pub path: ObjectPath,
    #[serde(default)]
    pub index: u32,
    /// `Networks/<subnet>/<io system>`.
    pub io_system: ObjectPath,
    #[serde(default)]
    pub dry_run: bool,
}

/// `hw.disconnect_interface` params (`Nodes[index].DisconnectFromSubnet()`) and
/// `hw.unassign_from_io_system` params (`IoConnectors[index].DisconnectFromIoSystem()`) of the
/// interface (device item) at `path`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwInterfaceWriteParams {
    pub path: ObjectPath,
    #[serde(default)]
    pub index: u32,
    #[serde(default)]
    pub dry_run: bool,
}

// ---------------------------------------------------------------------------------------------
// AML (CAx) and HWD YAML

/// `hw.export_aml` params: one device, or the whole project when `path` is absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwExportParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<ObjectPath>,
}

/// What a CAx import does with devices that already exist (`CaxImportOptions`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AmlImportMode {
    /// Keep the existing TIA device (`RetainTiaDevice`).
    #[default]
    RetainTiaDevice,
    /// Replace it (`OverwriteTiaDevice`).
    OverwriteTiaDevice,
    /// Move conflicting objects to the parking lot (`MoveToParkingLot`).
    MoveToParkingLot,
}

/// `hw.import_aml` params: exactly one of `export_id` / `path` (an `.aml` file inside the session
/// export folder).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwImportAmlParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub mode: AmlImportMode,
    #[serde(default)]
    pub dry_run: bool,
}

/// `hw.import_aml` result. `state`: `success|warning|error|information` (CAx `TransferResultState`);
/// `devices`: devices that did not exist before the import (sorted); `messages`: at most 200.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HwImportAmlResult {
    pub changed: bool,
    pub state: String,
    pub errors: u32,
    pub warnings: u32,
    pub messages: Vec<String>,
    pub devices: Vec<ObjectPath>,
}

/// `hw.import_hwd_yaml` params: exactly one of `export_id` / `path`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HwImportFileParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scope_and_mode_strings() {
        assert_eq!(
            serde_json::to_value(HwScope::IoConnector).unwrap(),
            json!("io_connector")
        );
        assert_eq!(HwScope::NetworkInterface.as_str(), "network_interface");
        assert_eq!(serde_json::to_value(HwScope::Address).unwrap(), json!("address"));
        let l: HwListAddressesParams = serde_json::from_value(json!({"path": "Devices/ET_1"})).unwrap();
        assert!(l.recursive);
        assert_eq!(serde_json::to_value(HwScope::Channel).unwrap(), json!("channel"));
        assert_eq!(HwScope::Channel.as_str(), "channel");
        let c: HwListChannelsParams = serde_json::from_value(json!({"path": "Devices/ET_1"})).unwrap();
        assert!(c.recursive && !c.infos);
        assert!(
            serde_json::from_value::<HwListChannelsParams>(json!({"path": "Devices/ET_1", "x": 1})).is_err()
        );
        assert_eq!(HwScope::default(), HwScope::Item);
        assert_eq!(
            serde_json::to_value(AmlImportMode::MoveToParkingLot).unwrap(),
            json!("move_to_parking_lot")
        );
    }

    #[test]
    fn defaults_apply() {
        let p: HwCreateSubnetParams = serde_json::from_value(json!({"name": "PN_1"})).unwrap();
        assert_eq!(p.type_identifier, DEFAULT_SUBNET_TYPE);
        assert!(!p.dry_run);
        let g: HwGetAttributesParams = serde_json::from_value(json!({"path": "Devices/PLC_1"})).unwrap();
        assert_eq!(g.scope, HwScope::Item);
        assert_eq!(g.index, 0);
        let c = CatalogSearchParams {
            filter: "x".into(),
            compatible_with: None,
            limit: Some(10_000),
        };
        assert_eq!(c.effective_limit(), CATALOG_MAX_LIMIT);
        assert!(
            serde_json::from_value::<HwPlugModuleParams>(
                json!({"parent":"Devices/A","type_identifier":"t","name":"n","position":1,"bogus":1})
            )
            .is_err()
        );
    }

    #[test]
    fn set_attributes_keeps_order() {
        let p: HwSetAttributesParams = serde_json::from_value(json!({
            "path": "Devices/PLC_1/PLC_1/PROFINET interface_1", "scope": "node",
            "values": [{"name": "PnDeviceNameAutoGeneration", "value": false}, {"name": "PnDeviceName", "value": "plc-1"}]
        }))
        .unwrap();
        assert_eq!(p.values[0].name, "PnDeviceNameAutoGeneration");
        assert_eq!(p.values[1].value, json!("plc-1"));
    }
}
