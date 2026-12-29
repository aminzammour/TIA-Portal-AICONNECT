using System.Collections.Generic;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace Tia.Worker.Common
{
    // M3 (hardware) DTOs for docs/worker-protocol.md section 6.2; mirror crates/tia-protocol/src/hw.rs. Same
    // conventions as DtosM1/DtosM2: params are strict, optional result members are omitted when null.

    public static class HwScopes
    {
        public const string Item = "item";
        public const string Node = "node";
        public const string IoConnector = "io_connector";
        public const string IoController = "io_controller";
        public const string NetworkInterface = "network_interface";
        public const string Service = "service";
        /// <summary><c>DeviceItem.Addresses[index]</c> (section 6.9).</summary>
        public const string Address = "address";
        /// <summary><c>DeviceItem.Channels[index]</c> (section 6.10).</summary>
        public const string Channel = "channel";

        public static bool IsKnown(string s) =>
            s == Item || s == Node || s == IoConnector || s == IoController || s == NetworkInterface || s == Service || s == Address || s == Channel;
    }

    public static class AmlImportModes
    {
        public const string RetainTiaDevice = "retain_tia_device";
        public const string OverwriteTiaDevice = "overwrite_tia_device";
        public const string MoveToParkingLot = "move_to_parking_lot";

        public static bool IsKnown(string s) => s == RetainTiaDevice || s == OverwriteTiaDevice || s == MoveToParkingLot;
    }

    // ------------------------------------------------------------------------------------------------
    // hw.catalog_search

    public sealed class CatalogSearchParams : IValidatedParams
    {
        public const int DefaultLimit = 50;
        public const int MaxLimit = 500;

        [JsonProperty("filter", Required = Required.Always)]
        public string Filter { get; set; }

        [JsonProperty("compatible_with")]
        public string CompatibleWith { get; set; }

        [JsonProperty("limit")]
        public uint? Limit { get; set; }

        public int EffectiveLimit => (int)System.Math.Min(System.Math.Max(Limit ?? DefaultLimit, 1u), MaxLimit);

        public void Validate()
        {
            if (string.IsNullOrWhiteSpace(Filter))
                throw WorkerException.Validation("`filter` must not be empty");
        }
    }

    public sealed class CatalogEntryInfo
    {
        [JsonProperty("type_identifier")]
        public string TypeIdentifier { get; set; }

        [JsonProperty("article_number", NullValueHandling = NullValueHandling.Ignore)]
        public string ArticleNumber { get; set; }

        [JsonProperty("type_name", NullValueHandling = NullValueHandling.Ignore)]
        public string TypeName { get; set; }

        [JsonProperty("version", NullValueHandling = NullValueHandling.Ignore)]
        public string Version { get; set; }

        [JsonProperty("description", NullValueHandling = NullValueHandling.Ignore)]
        public string Description { get; set; }

        [JsonProperty("catalog_path", NullValueHandling = NullValueHandling.Ignore)]
        public string CatalogPath { get; set; }
    }

    public sealed class CatalogSearchResult
    {
        [JsonProperty("entries")]
        public List<CatalogEntryInfo> Entries { get; set; } = new List<CatalogEntryInfo>();

        [JsonProperty("total")]
        public uint Total { get; set; }

        [JsonProperty("truncated")]
        public bool Truncated { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // hw.list_devices / hw.describe

    public sealed class HwListParams
    {
        [JsonProperty("device")]
        public ObjectPath Device { get; set; }
    }

    public sealed class HwItemInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("position", NullValueHandling = NullValueHandling.Ignore)]
        public int? Position { get; set; }

        [JsonProperty("type_identifier", NullValueHandling = NullValueHandling.Ignore)]
        public string TypeIdentifier { get; set; }

        [JsonProperty("order_number", NullValueHandling = NullValueHandling.Ignore)]
        public string OrderNumber { get; set; }

        [JsonProperty("firmware_version", NullValueHandling = NullValueHandling.Ignore)]
        public string FirmwareVersion { get; set; }

        [JsonProperty("classification", NullValueHandling = NullValueHandling.Ignore)]
        public string Classification { get; set; }

        [JsonProperty("built_in")]
        public bool BuiltIn { get; set; }

        [JsonProperty("network_interface")]
        public bool NetworkInterface { get; set; }
    }

    public sealed class HwDeviceInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("type_identifier", NullValueHandling = NullValueHandling.Ignore)]
        public string TypeIdentifier { get; set; }

        [JsonProperty("order_number", NullValueHandling = NullValueHandling.Ignore)]
        public string OrderNumber { get; set; }

        [JsonProperty("items")]
        public List<HwItemInfo> Items { get; set; } = new List<HwItemInfo>();
    }

    public sealed class HwListResult
    {
        [JsonProperty("devices")]
        public List<HwDeviceInfo> Devices { get; set; } = new List<HwDeviceInfo>();

        [JsonProperty("truncated")]
        public bool Truncated { get; set; }
    }

    public sealed class HwNodeInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("node_type", NullValueHandling = NullValueHandling.Ignore)]
        public string NodeType { get; set; }

        [JsonProperty("subnet", NullValueHandling = NullValueHandling.Ignore)]
        public ObjectPath Subnet { get; set; }

        [JsonProperty("address", NullValueHandling = NullValueHandling.Ignore)]
        public string Address { get; set; }

        [JsonProperty("subnet_mask", NullValueHandling = NullValueHandling.Ignore)]
        public string SubnetMask { get; set; }

        [JsonProperty("pn_device_name", NullValueHandling = NullValueHandling.Ignore)]
        public string PnDeviceName { get; set; }
    }

    public sealed class HwIoEndpointInfo
    {
        [JsonProperty("io_system", NullValueHandling = NullValueHandling.Ignore)]
        public ObjectPath IoSystem { get; set; }
    }

    public sealed class HwInterfaceInfo
    {
        [JsonProperty("nodes")]
        public List<HwNodeInfo> Nodes { get; set; } = new List<HwNodeInfo>();

        [JsonProperty("io_controllers")]
        public List<HwIoEndpointInfo> IoControllers { get; set; } = new List<HwIoEndpointInfo>();

        [JsonProperty("io_connectors")]
        public List<HwIoEndpointInfo> IoConnectors { get; set; } = new List<HwIoEndpointInfo>();
    }

    public sealed class HwPlugLocation
    {
        [JsonProperty("position")]
        public int Position { get; set; }

        [JsonProperty("label", NullValueHandling = NullValueHandling.Ignore)]
        public string Label { get; set; }
    }

    public sealed class HwDescription
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("kind")]
        public string Kind { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("item", NullValueHandling = NullValueHandling.Ignore)]
        public HwItemInfo Item { get; set; }

        [JsonProperty("children")]
        public List<HwItemInfo> Children { get; set; } = new List<HwItemInfo>();

        [JsonProperty("plug_locations")]
        public List<HwPlugLocation> PlugLocations { get; set; } = new List<HwPlugLocation>();

        [JsonProperty("interface", NullValueHandling = NullValueHandling.Ignore)]
        public HwInterfaceInfo Interface { get; set; }

        [JsonProperty("subnet", NullValueHandling = NullValueHandling.Ignore)]
        public HwSubnetInfo Subnet { get; set; }

        [JsonProperty("io_system", NullValueHandling = NullValueHandling.Ignore)]
        public HwIoSystemInfo IoSystem { get; set; }

        /// <summary>The item's own I/O addresses (section 6.9); omitted when empty.</summary>
        [JsonProperty("addresses", NullValueHandling = NullValueHandling.Ignore)]
        public List<HwAddressInfo> Addresses { get; set; }

        /// <summary>The item's own channels (section 6.10); omitted when empty.</summary>
        [JsonProperty("channels", NullValueHandling = NullValueHandling.Ignore)]
        public List<HwChannelInfo> Channels { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // hw.list_addresses (section 6.9)

    public sealed class HwAddressInfo
    {
        [JsonProperty("item")]
        public ObjectPath Item { get; set; }

        [JsonProperty("index")]
        public uint Index { get; set; }

        [JsonProperty("io_type")]
        public List<string> IoType { get; set; } = new List<string>();

        [JsonProperty("start_address", NullValueHandling = NullValueHandling.Ignore)]
        public long? StartAddress { get; set; }

        [JsonProperty("length", NullValueHandling = NullValueHandling.Ignore)]
        public long? Length { get; set; }

        [JsonProperty("controllers", NullValueHandling = NullValueHandling.Ignore)]
        public List<ObjectPath> Controllers { get; set; }

        [JsonProperty("attributes", NullValueHandling = NullValueHandling.Ignore)]
        public SortedDictionary<string, Newtonsoft.Json.Linq.JToken> Attributes { get; set; }
    }

    public sealed class HwListAddressesParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("recursive")]
        public bool Recursive { get; set; } = true;
    }

    public sealed class HwListAddressesResult
    {
        [JsonProperty("addresses")]
        public List<HwAddressInfo> Addresses { get; set; } = new List<HwAddressInfo>();

        [JsonProperty("truncated")]
        public bool Truncated { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // hw.list_channels (section 6.10)

    /// <summary>One attribute as <c>GetAttributeInfos()</c> reports it (<c>infos: true</c>).</summary>
    public sealed class HwAttributeInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        /// <summary><c>read</c>, <c>readwrite</c>, <c>write</c> or <c>none</c>.</summary>
        [JsonProperty("access")]
        public string Access { get; set; }

        /// <summary>The .NET type name of the current value (else of the first supported type).</summary>
        [JsonProperty("type", NullValueHandling = NullValueHandling.Ignore)]
        public string Type { get; set; }

        /// <summary>Integral code attribute: the public HW enum that lists its possible values (section 6.10).</summary>
        [JsonProperty("value_enum", NullValueHandling = NullValueHandling.Ignore)]
        public string ValueEnum { get; set; }

        /// <summary>For an enum type: every member of the enum (stable strings / member names), sorted.</summary>
        [JsonProperty("enum_values", NullValueHandling = NullValueHandling.Ignore)]
        public List<string> EnumValues { get; set; }
    }

    public sealed class HwChannelInfo
    {
        [JsonProperty("item")]
        public ObjectPath Item { get; set; }

        [JsonProperty("index")]
        public uint Index { get; set; }

        [JsonProperty("number", NullValueHandling = NullValueHandling.Ignore)]
        public long? Number { get; set; }

        [JsonProperty("io_type")]
        public string IoType { get; set; }

        [JsonProperty("type")]
        public string Type { get; set; }

        [JsonProperty("attributes", NullValueHandling = NullValueHandling.Ignore)]
        public SortedDictionary<string, Newtonsoft.Json.Linq.JToken> Attributes { get; set; }

        [JsonProperty("infos", NullValueHandling = NullValueHandling.Ignore)]
        public List<HwAttributeInfo> Infos { get; set; }
    }

    public sealed class HwListChannelsParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("recursive")]
        public bool Recursive { get; set; } = true;

        [JsonProperty("infos")]
        public bool Infos { get; set; }
    }

    public sealed class HwListChannelsResult
    {
        [JsonProperty("channels")]
        public List<HwChannelInfo> Channels { get; set; } = new List<HwChannelInfo>();

        [JsonProperty("truncated")]
        public bool Truncated { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // Attributes

    public sealed class HwGetAttributesParams : IValidatedParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("scope")]
        public string Scope { get; set; } = HwScopes.Item;

        [JsonProperty("index")]
        public uint Index { get; set; }

        [JsonProperty("service")]
        public string Service { get; set; }

        [JsonProperty("names")]
        public List<string> Names { get; set; }

        public void Validate() => HwParamChecks.Scope(Scope, Service);
    }

    public sealed class HwGetAttributesResult
    {
        [JsonProperty("values")]
        public SortedDictionary<string, JToken> Values { get; set; } =
            new SortedDictionary<string, JToken>(System.StringComparer.Ordinal);
    }

    public sealed class HwAttributeValue
    {
        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("value", Required = Required.AllowNull)]
        public JToken Value { get; set; }
    }

    public sealed class HwSetAttributesParams : IValidatedParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("scope")]
        public string Scope { get; set; } = HwScopes.Item;

        [JsonProperty("index")]
        public uint Index { get; set; }

        [JsonProperty("service")]
        public string Service { get; set; }

        [JsonProperty("values", Required = Required.Always)]
        public List<HwAttributeValue> Values { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate()
        {
            HwParamChecks.Scope(Scope, Service);
            if (Values == null || Values.Count == 0)
                throw WorkerException.Validation("`values` must not be empty");
            var seen = new HashSet<string>(System.StringComparer.Ordinal);
            foreach (var v in Values)
            {
                if (string.IsNullOrEmpty(v?.Name))
                    throw WorkerException.Validation("every value needs a `name`");
                if (!seen.Add(v.Name))
                    throw WorkerException.Validation("attribute `" + v.Name + "` is given twice");
            }
        }
    }

    public sealed class HwSetAttributesResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("applied")]
        public List<string> Applied { get; set; } = new List<string>();

        [JsonProperty("readback")]
        public SortedDictionary<string, JToken> Readback { get; set; } =
            new SortedDictionary<string, JToken>(System.StringComparer.Ordinal);
    }

    internal static class HwParamChecks
    {
        public static void Scope(string scope, string service)
        {
            if (!HwScopes.IsKnown(scope))
                throw WorkerException.InvalidParams("invalid params: unknown scope `" + scope + "`");
            if ((scope == HwScopes.Service) != !string.IsNullOrEmpty(service))
                throw WorkerException.Validation("`service` is required with scope `service` and only allowed there");
        }
    }

    // ------------------------------------------------------------------------------------------------
    // Devices and modules

    public sealed class HwCreateDeviceParams
    {
        [JsonProperty("type_identifier", Required = Required.Always)]
        public string TypeIdentifier { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("item_name")]
        public string ItemName { get; set; }

        [JsonProperty("empty")]
        public bool Empty { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class HwCreateDeviceResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("device", NullValueHandling = NullValueHandling.Ignore)]
        public HwDeviceInfo Device { get; set; }
    }

    public sealed class HwPlugModuleParams
    {
        [JsonProperty("parent", Required = Required.Always)]
        public ObjectPath Parent { get; set; }

        [JsonProperty("type_identifier", Required = Required.Always)]
        public string TypeIdentifier { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("position", Required = Required.Always)]
        public int Position { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class HwMoveParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("parent", Required = Required.Always)]
        public ObjectPath Parent { get; set; }

        [JsonProperty("position", Required = Required.Always)]
        public int Position { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class HwRenameParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("new_name", Required = Required.Always)]
        public string NewName { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // Networks

    public sealed class HwSubnetNode
    {
        [JsonProperty("interface")]
        public ObjectPath Interface { get; set; }

        [JsonProperty("node")]
        public string Node { get; set; }

        [JsonProperty("address", NullValueHandling = NullValueHandling.Ignore)]
        public string Address { get; set; }
    }

    public sealed class HwIoSystemInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("number", NullValueHandling = NullValueHandling.Ignore)]
        public int? Number { get; set; }

        [JsonProperty("controller", NullValueHandling = NullValueHandling.Ignore)]
        public ObjectPath Controller { get; set; }

        [JsonProperty("devices")]
        public List<ObjectPath> Devices { get; set; } = new List<ObjectPath>();
    }

    public sealed class HwSubnetInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("type_identifier", NullValueHandling = NullValueHandling.Ignore)]
        public string TypeIdentifier { get; set; }

        [JsonProperty("net_type", NullValueHandling = NullValueHandling.Ignore)]
        public string NetType { get; set; }

        [JsonProperty("nodes")]
        public List<HwSubnetNode> Nodes { get; set; } = new List<HwSubnetNode>();

        [JsonProperty("io_systems")]
        public List<HwIoSystemInfo> IoSystems { get; set; } = new List<HwIoSystemInfo>();
    }

    public sealed class HwListSubnetsResult
    {
        [JsonProperty("subnets")]
        public List<HwSubnetInfo> Subnets { get; set; } = new List<HwSubnetInfo>();
    }

    public sealed class HwCreateSubnetParams
    {
        public const string DefaultType = "System:Subnet.Ethernet";

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("type_identifier")]
        public string TypeIdentifier { get; set; } = DefaultType;

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class HwConnectParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("index")]
        public uint Index { get; set; }

        [JsonProperty("subnet", Required = Required.Always)]
        public ObjectPath Subnet { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class HwCreateIoSystemParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("index")]
        public uint Index { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class HwAssignIoSystemParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("index")]
        public uint Index { get; set; }

        [JsonProperty("io_system", Required = Required.Always)]
        public ObjectPath IoSystem { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    /// <summary><c>hw.disconnect_interface</c> / <c>hw.unassign_from_io_system</c> params.</summary>
    public sealed class HwInterfaceWriteParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("index")]
        public uint Index { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // AML (CAx) and HWD YAML

    public sealed class HwExportParams
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }
    }

    public sealed class HwImportAmlParams : IValidatedParams
    {
        [JsonProperty("export_id")]
        public string ExportId { get; set; }

        [JsonProperty("path")]
        public string Path { get; set; }

        [JsonProperty("mode")]
        public string Mode { get; set; } = AmlImportModes.RetainTiaDevice;

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate()
        {
            if (string.IsNullOrEmpty(ExportId) == string.IsNullOrEmpty(Path))
                throw WorkerException.InvalidParams("invalid params: exactly one of `export_id` and `path` is required");
            if (!AmlImportModes.IsKnown(Mode))
                throw WorkerException.InvalidParams("invalid params: unknown mode `" + Mode + "`");
        }
    }

    public sealed class HwImportFileParams : IValidatedParams
    {
        [JsonProperty("export_id")]
        public string ExportId { get; set; }

        [JsonProperty("path")]
        public string Path { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate()
        {
            if (string.IsNullOrEmpty(ExportId) == string.IsNullOrEmpty(Path))
                throw WorkerException.InvalidParams("invalid params: exactly one of `export_id` and `path` is required");
        }
    }

    public sealed class HwImportAmlResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("state")]
        public string State { get; set; }

        [JsonProperty("errors")]
        public uint Errors { get; set; }

        [JsonProperty("warnings")]
        public uint Warnings { get; set; }

        [JsonProperty("messages")]
        public List<string> Messages { get; set; } = new List<string>();

        [JsonProperty("devices")]
        public List<ObjectPath> Devices { get; set; } = new List<ObjectPath>();
    }
}
