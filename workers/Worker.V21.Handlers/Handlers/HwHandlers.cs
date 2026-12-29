using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Siemens.Engineering.HW;
using Siemens.Engineering.HW.Features;
using Tia.Worker.Common;
using Tia.Worker.Handlers.Compat;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// M3 hardware methods (docs/worker-protocol.md section 6.2). Openness members (all in coverage/V21.json):
    /// <c>DeviceComposition.CreateWithItem/Create/Find</c>, <c>Device.Delete</c>, <c>HardwareObject.Name/TypeIdentifier/
    /// DeviceItems/CanPlugNew/PlugNew/CanPlugMove/PlugMove/GetPlugLocations/GetAttribute/SetAttribute/GetAttributeInfos</c>,
    /// <c>DeviceItem.PositionNumber/Classification/IsBuiltIn/Delete</c>, <c>NetworkInterface</c> service (<c>Nodes</c>,
    /// <c>IoConnectors</c>, <c>IoControllers</c>), <c>Node.ConnectedSubnet/ConnectToSubnet/NodeType</c>,
    /// <c>ProjectBase.Subnets</c> (<c>Create/Find</c>), <c>Subnet.Name/NetType/TypeIdentifier/Nodes/IoSystems/Delete</c>,
    /// <c>Node.DisconnectFromSubnet</c>, <c>IoController.CreateIoSystem/IoSystem</c>,
    /// <c>IoConnector.ConnectToIoSystem/ConnectedToIoSystem/DisconnectFromIoSystem</c>,
    /// <c>IoSystem.Name/Number/ConnectedIoDevices/Delete</c>, <c>ICompilable.Compile</c>. Catalog and CAx go through
    /// <see cref="IHardwareAccess"/> (Compat/).
    /// </summary>
    internal static class HwHandlers
    {
        public const string Networks = "Networks";
        private const int MaxItems = 5000;
        private const int MaxMessages = 200;
        private const int MaxMessageChars = 1000;

        public static void Register(Guard g, SessionState session)
        {
            ProjectModel M(RequestContext ctx) => ProjectHandlers.Model(session, ctx);
            g.Register<CatalogSearchParams, CatalogSearchResult>("hw.catalog_search", "hw.catalog", (p, ctx) => CatalogSearch(session, p, () => M(ctx)));
            g.Register<HwListParams, HwListResult>("hw.list_devices", "hw.read", (p, ctx) => List(M(ctx), session.Log, p));
            g.Register<PathParams, HwDescription>("hw.describe", "hw.read", (p, ctx) => Describe(M(ctx), session.Log, p));
            g.Register<HwListAddressesParams, HwListAddressesResult>("hw.list_addresses", "hw.read", (p, ctx) => ListAddresses(M(ctx), session.Log, p));
            g.Register<HwListChannelsParams, HwListChannelsResult>("hw.list_channels", "hw.read", (p, ctx) => ListChannels(M(ctx), session.Log, p));
            g.Register<HwGetAttributesParams, HwGetAttributesResult>("hw.get_attributes", "hw.read", (p, ctx) => GetAttributes(M(ctx), session.Log, p));
            g.Register<HwSetAttributesParams, HwSetAttributesResult>("hw.set_attributes", "hw.attributes", (p, ctx) => SetAttributes(M(ctx), session.Log, p));
            g.Register<HwCreateDeviceParams, HwCreateDeviceResult>("hw.create_device", "hw.create_device", (p, ctx) => CreateDevice(session, M(ctx), p));
            g.Register<HwPlugModuleParams, ChangedPathResult>("hw.plug_module", "hw.plug", (p, ctx) => Plug(M(ctx), p));
            g.Register<HwMoveParams, ChangedPathResult>("hw.move", "hw.plug", (p, ctx) => Move(M(ctx), p));
            g.Register<PathWriteParams, ChangedResult>("hw.unplug", "hw.delete", (p, ctx) => Unplug(M(ctx), p));
            g.Register<PathWriteParams, ChangedResult>("hw.delete_device", "hw.delete", (p, ctx) => DeleteDevice(M(ctx), p));
            g.Register<HwRenameParams, ChangedPathResult>("hw.rename", "hw.rename", (p, ctx) => Rename(M(ctx), p));
            g.Register<EmptyParams, HwListSubnetsResult>("hw.list_subnets", "hw.read", (p, ctx) => ListSubnets(M(ctx), session.Log));
            g.Register<HwCreateSubnetParams, ChangedPathResult>("hw.create_subnet", "hw.network", (p, ctx) => CreateSubnet(M(ctx), p));
            g.Register<HwConnectParams, ChangedPathResult>("hw.connect_interface", "hw.network", (p, ctx) => Connect(M(ctx), p));
            g.Register<HwCreateIoSystemParams, ChangedPathResult>("hw.create_io_system", "hw.network", (p, ctx) => CreateIoSystem(M(ctx), p));
            g.Register<HwAssignIoSystemParams, ChangedResult>("hw.assign_to_io_system", "hw.network", (p, ctx) => AssignIoSystem(M(ctx), p));
            g.Register<HwInterfaceWriteParams, ChangedResult>("hw.disconnect_interface", "hw.network", (p, ctx) => Disconnect(M(ctx), p));
            g.Register<HwInterfaceWriteParams, ChangedResult>("hw.unassign_from_io_system", "hw.network", (p, ctx) => Unassign(M(ctx), p));
            g.Register<PathWriteParams, ChangedResult>("hw.delete_network", "hw.network", (p, ctx) => DeleteNetwork(M(ctx), p));
            g.Register<CompileParams, CompileResult>("hw.compile", "hw.compile", (p, ctx) => Compile(M(ctx), p));
            g.Register<HwExportParams, ExportRef>("hw.export_aml", "hw.aml_export", (p, ctx) => ExportAml(session, M(ctx), p));
            g.Register<HwImportAmlParams, HwImportAmlResult>("hw.import_aml", "hw.aml_import", (p, ctx) => ImportAml(session, M(ctx), p));
            // ADR-0023: the new password is typed by the person at the PC in the tia-mcp dialog, never passed in.
            g.Register<HwProtectPlcConfigParams, HwProtectPlcConfigResult>("hw.protect_plc_configuration", "hw.protect",
                (p, ctx) => CompatLayer.Current.Hardware.ProtectPlcConfiguration(ResolveItem(M(ctx), p.Path), p));
            // Capability hw.hwd_yaml is unsupported on V21.0 (no HWD YAML member in the installed assemblies): the
            // guard answers UNSUPPORTED_ON_VERSION (min_version V21.1) before these handlers can run.
            g.Register<HwExportParams, ExportRef>("hw.export_hwd_yaml", "hw.hwd_yaml", (p, ctx) => throw HwdYamlMissing());
            g.Register<HwImportFileParams, ChangedResult>("hw.import_hwd_yaml", "hw.hwd_yaml", (p, ctx) => throw HwdYamlMissing());
        }

        private static WorkerException HwdYamlMissing() =>
            new WorkerException(TiaCodes.UnsupportedByApi, "HWD YAML export/import is not in the installed Openness API (needs V21.1)",
                "use hw.export_aml / hw.import_aml (AutomationML) instead");

        // --------------------------------------------------------------------------------------------
        // Resolution helpers

        internal static bool IsNetworkPath(ObjectPath p) => p.Segments.Count > 0 && p.Segments[0] == Networks;

        private static HardwareObject ResolveHardware(ProjectModel m, ObjectPath path, out Node node)
        {
            if (IsNetworkPath(path))
                throw WorkerException.WrongKind(path.ToString(), "a device or device item", "Subnet");
            node = m.Resolve(path);
            if (node.Kind != NodeKind.Device && node.Kind != NodeKind.DeviceItem)
                throw WorkerException.WrongKind(path.ToString(), "a device or device item", node.ProtocolKind);
            return (HardwareObject)node.Obj;
        }

        private static DeviceItem ResolveItem(ProjectModel m, ObjectPath path)
        {
            var hw = ResolveHardware(m, path, out var node);
            if (node.Kind != NodeKind.DeviceItem)
                throw WorkerException.WrongKind(path.ToString(), "a device item", node.ProtocolKind);
            return (DeviceItem)hw;
        }

        private static Device ResolveDevice(ProjectModel m, ObjectPath path)
        {
            var hw = ResolveHardware(m, path, out var node);
            if (node.Kind != NodeKind.Device)
                throw WorkerException.WrongKind(path.ToString(), "a device", node.ProtocolKind);
            return (Device)hw;
        }

        private static Subnet FindSubnet(ProjectModel m, string name) =>
            m.ProjectObject.Subnets.FirstOrDefault(s => string.Equals(s.Name, name, StringComparison.Ordinal));

        /// <summary><c>Networks/&lt;subnet&gt;</c> or <c>Networks/&lt;subnet&gt;/&lt;io system&gt;</c>; NOT_FOUND otherwise.</summary>
        private static IEngineeringObject ResolveNetwork(ProjectModel m, ObjectPath path, out Subnet subnet)
        {
            var segs = path.Segments;
            subnet = null;
            if (!IsNetworkPath(path) || segs.Count < 2 || segs.Count > 3)
                throw WorkerException.NotFound(path.ToString());
            subnet = FindSubnet(m, segs[1]) ?? throw WorkerException.NotFound(path.ToString());
            if (segs.Count == 2)
                return subnet;
            var io = subnet.IoSystems.FirstOrDefault(s => string.Equals(s.Name, segs[2], StringComparison.Ordinal));
            return io ?? throw WorkerException.NotFound(path.ToString());
        }

        private static Subnet ResolveSubnet(ProjectModel m, ObjectPath path)
        {
            var o = ResolveNetwork(m, path, out var subnet);
            if (!(o is Subnet))
                throw WorkerException.WrongKind(path.ToString(), "a subnet", NodeKinds.IoSystem);
            return subnet;
        }

        private static IoSystem ResolveIoSystem(ProjectModel m, ObjectPath path)
        {
            var o = ResolveNetwork(m, path, out _);
            return o as IoSystem ?? throw WorkerException.WrongKind(path.ToString(), "an IO system", NodeKinds.Subnet);
        }

        /// <summary>The object at <paramref name="path"/>: hardware object, subnet or IO system.</summary>
        private static IEngineeringObject ResolveAny(ProjectModel m, ObjectPath path) =>
            IsNetworkPath(path) ? ResolveNetwork(m, path, out _) : ResolveHardware(m, path, out _);

        private static NetworkInterface Interface(ProjectModel m, ObjectPath path)
        {
            var item = ResolveItem(m, path);
            return item.GetService<NetworkInterface>()
                ?? throw WorkerException.Validation("`" + path + "` is not a network interface (no NetworkInterface service)", null,
                    new JObject { ["path"] = path.ToString() });
        }

        private static T Element<T>(IEnumerable<T> list, uint index, ObjectPath path, string what)
        {
            var arr = list.ToList();
            if (index >= arr.Count)
                throw new WorkerException(TiaCodes.NotFound, "`" + path + "` has no " + what + " #" + index + " (it has " + arr.Count + ")",
                    details: new JObject { ["path"] = path.ToString(), ["index"] = index, ["count"] = arr.Count });
            return arr[(int)index];
        }

        /// <summary>The object an attribute call addresses (section 6.2 <c>scope</c>).</summary>
        private static IEngineeringObject Target(ProjectModel m, ObjectPath path, string scope, uint index, string service = null)
        {
            switch (scope)
            {
                case HwScopes.Service: return ServiceOf(ResolveAny(m, path), service, path);
                case HwScopes.Node: return Element(Interface(m, path).Nodes, index, path, "node");
                case HwScopes.IoConnector: return Element(Interface(m, path).IoConnectors, index, path, "IO connector");
                case HwScopes.IoController: return Element(Interface(m, path).IoControllers, index, path, "IO controller");
                case HwScopes.NetworkInterface: return Interface(m, path);
                case HwScopes.Address: return AddressTarget(ResolveItem(m, path), index, path);
                case HwScopes.Channel: return ChannelTarget(ResolveItem(m, path), index, path);
                default: return ResolveAny(m, path);
            }
        }

        /// <summary>
        /// The service <paramref name="service"/> (type name from <c>GetServiceInfos()</c>) of <paramref name="owner"/>, via
        /// <c>GetService&lt;T&gt;()</c> on the matching type; NOT_FOUND if the object offers no such service.
        /// </summary>
        internal static IEngineeringObject ServiceOf(IEngineeringObject owner, string service, ObjectPath path)
        {
            var sp = owner as IEngineeringServiceProvider;
            var info = sp?.GetServiceInfos().FirstOrDefault(i => i.Type != null && string.Equals(i.Type.Name, service, StringComparison.Ordinal));
            if (info == null)
                throw new WorkerException(TiaCodes.NotFound, "`" + path + "` offers no service `" + service + "`", "list services with tia_object describe",
                    new JObject { ["path"] = path.ToString(), ["service"] = service });
            var get = typeof(IEngineeringServiceProvider).GetMethod("GetService");
            object svc;
            try
            {
                svc = get.MakeGenericMethod(info.Type).Invoke(sp, null);
            }
            catch (System.Reflection.TargetInvocationException e) when (e.InnerException != null)
            {
                throw e.InnerException;
            }
            return svc as IEngineeringObject
                ?? throw new WorkerException(TiaCodes.NotFound, "`" + path + "` returned no `" + service + "` service",
                    details: new JObject { ["path"] = path.ToString(), ["service"] = service });
        }

        /// <summary>Path of a device / device item from its parent chain (device groups are not part of the path).</summary>
        internal static ObjectPath PathOf(IEngineeringObject o) =>
            (o is DeviceItem di ? ContainmentPath(di) : null) ?? ParentChainPath(o);

        private static ObjectPath ParentChainPath(IEngineeringObject o)
        {
            var segs = new List<string>();
            var cur = o;
            for (var guard = 0; cur != null && guard < 64; guard++)
            {
                if (cur is Device d)
                {
                    segs.Add(d.Name);
                    segs.Add(ProjectModel.Devices);
                    segs.Reverse();
                    return ObjectPath.FromSegments(segs.ToArray());
                }
                if (cur is DeviceItem it)
                    segs.Add(it.Name);
                cur = (cur as IEngineeringInstance)?.Parent as IEngineeringObject;
            }
            return null;
        }

        /// <summary>The device item that owns a node / IO connector / IO controller / network interface.</summary>
        private static ObjectPath OwnerPath(IEngineeringObject o)
        {
            var cur = o;
            for (var guard = 0; cur != null && guard < 8; guard++)
            {
                if (cur is DeviceItem)
                    return PathOf(cur);
                cur = (cur as IEngineeringInstance)?.Parent as IEngineeringObject;
            }
            return null;
        }

        private static ObjectPath SubnetPath(Subnet s) => s == null ? null : ObjectPath.FromSegments(Networks, s.Name);

        private static ObjectPath IoSystemPath(IoSystem io)
        {
            if (io == null)
                return null;
            var subnet = io.Subnet;
            return subnet == null ? null : ObjectPath.FromSegments(Networks, subnet.Name, io.Name);
        }

        // --------------------------------------------------------------------------------------------
        // Readers

        private static string TryString(IEngineeringObject o, string attribute)
        {
            try
            {
                var v = o.GetAttribute(attribute);
                return v == null ? null : System.Convert.ToString(v, CultureInfo.InvariantCulture);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                return null;
            }
        }

        private static string Nz(string s) => string.IsNullOrEmpty(s) ? null : s;

        internal static HwItemInfo ItemInfo(HardwareObject hw, ObjectPath path)
        {
            var info = new HwItemInfo
            {
                Path = path,
                Name = hw.Name,
                TypeIdentifier = Nz(Safe(() => hw.TypeIdentifier)),
                OrderNumber = Nz(TryString(hw, "OrderNumber")),
                FirmwareVersion = Nz(TryString(hw, "FirmwareVersion")),
            };
            if (info.OrderNumber == null && info.TypeIdentifier != null && info.TypeIdentifier.StartsWith("OrderNumber:", StringComparison.Ordinal))
                info.OrderNumber = info.TypeIdentifier.Substring("OrderNumber:".Length).Split('/')[0];
            if (hw is DeviceItem item)
            {
                info.Position = SafeV(() => item.PositionNumber);
                info.Classification = Safe(() => ObjectHandlers.Marshal(item.Classification, 0).ToString());
                info.BuiltIn = SafeV(() => item.IsBuiltIn) ?? false;
                info.NetworkInterface = Safe(() => item.GetService<NetworkInterface>()) != null;
            }
            return info;
        }

        private static T Safe<T>(Func<T> f) where T : class
        {
            try { return f(); }
            catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
        }

        private static T? SafeV<T>(Func<T> f) where T : struct
        {
            try { return f(); }
            catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
        }

        private static void Walk(HardwareObject hw, ObjectPath path, List<HwItemInfo> into, ref bool truncated)
        {
            foreach (var child in hw.DeviceItems)
            {
                if (into.Count >= MaxItems)
                {
                    truncated = true;
                    return;
                }
                var p = path.Join(child.Name);
                into.Add(ItemInfo(child, p));
                Walk(child, p, into, ref truncated);
            }
        }

        private static HwDeviceInfo DeviceInfo(Device d, ref int budget, ref bool truncated)
        {
            var path = ObjectPath.FromSegments(ProjectModel.Devices, d.Name);
            var head = ItemInfo(d, path);
            var items = new List<HwItemInfo>();
            var t = false;
            Walk(d, path, items, ref t);
            if (items.Count > budget)
            {
                items = items.Take(Math.Max(0, budget)).ToList();
                t = true;
            }
            budget -= items.Count;
            truncated |= t;
            return new HwDeviceInfo
            {
                Path = path,
                Name = d.Name,
                TypeIdentifier = head.TypeIdentifier,
                OrderNumber = head.OrderNumber,
                Items = Sorting.ByPath(items, x => x.Path),
            };
        }

        // --------------------------------------------------------------------------------------------
        // hw.catalog_search

        private static CatalogSearchResult CatalogSearch(SessionState session, CatalogSearchParams p, Func<ProjectModel> model)
        {
            var portal = session.RequirePortal();
            // `compatible_with` is a TYPE IDENTIFIER for Find(String, String) (T3 2026-12-08: a project path makes Find throw);
            // a `Devices/...` path is accepted as a convenience and replaced by that item's TypeIdentifier.
            var compat = p.CompatibleWith;
            if (!string.IsNullOrEmpty(compat) && compat.StartsWith(ProjectModel.Devices + "/", StringComparison.Ordinal))
            {
                var path = ObjectPath.Parse(compat);
                var hw = ResolveHardware(model(), path, out _);
                compat = (hw as DeviceItem)?.TypeIdentifier ?? (hw as Device)?.TypeIdentifier;
                if (string.IsNullOrEmpty(compat))
                    throw WorkerException.Validation("`" + path + "` has no type identifier to filter the catalog by", null, new JObject { ["path"] = path.ToString() });
            }
            IReadOnlyList<CatalogEntryData> found;
            try
            {
                found = CompatLayer.Current.Hardware.FindInCatalog(portal, p.Filter, compat);
            }
            catch (Exception e) when (SessionState.IsOpenness(e) && !string.IsNullOrEmpty(compat))
            {
                throw new WorkerException(TiaCodes.ValidationFailed, "the hardware catalog rejected compatible_with `" + compat + "`: " + e.Message,
                    "compatible_with takes a type identifier (from hw.catalog_search or hw.list_devices) or a Devices/... path",
                    new JObject { ["compatible_with"] = p.CompatibleWith, ["exception_type"] = e.GetType().FullName }, inner: e);
            }
            var sorted = found
                .Where(e => !string.IsNullOrEmpty(e.TypeIdentifier))
                .Select(e => new CatalogEntryInfo
                {
                    TypeIdentifier = e.TypeIdentifier,
                    ArticleNumber = Nz(e.ArticleNumber),
                    TypeName = Nz(e.TypeName),
                    Version = Nz(e.Version),
                    Description = Nz(e.Description),
                    CatalogPath = Nz(e.CatalogPath),
                })
                .OrderBy(e => e.TypeIdentifier, CodePointComparer.Instance)
                .ThenBy(e => e.CatalogPath ?? "", CodePointComparer.Instance)
                .ToList();
            var limit = p.EffectiveLimit;
            return new CatalogSearchResult
            {
                Entries = sorted.Take(limit).ToList(),
                Total = (uint)sorted.Count,
                Truncated = sorted.Count > limit,
            };
        }

        // --------------------------------------------------------------------------------------------
        // hw.list_devices / hw.describe

        private static HwListResult List(ProjectModel m, WorkerLog log, HwListParams p)
        {
            var result = new HwListResult();
            var budget = MaxItems;
            var truncated = false;
            IEnumerable<Device> devices = p.Device != null ? new[] { ResolveDevice(m, p.Device) } : m.DevicesList;
            foreach (var d in devices)
                result.Devices.Add(DeviceInfo(d, ref budget, ref truncated));
            result.Devices = Sorting.ByPath(result.Devices, d => d.Path);
            result.Truncated = truncated;
            return result;
        }

        private static HwDescription Describe(ProjectModel m, WorkerLog log, PathParams p)
        {
            if (IsNetworkPath(p.Path))
            {
                var o = ResolveNetwork(m, p.Path, out var subnet);
                if (o is IoSystem io)
                    return new HwDescription { Path = p.Path, Kind = NodeKinds.IoSystem, Name = io.Name, IoSystem = IoSystemInfo(io, log) };
                return new HwDescription { Path = p.Path, Kind = NodeKinds.Subnet, Name = subnet.Name, Subnet = SubnetInfo(subnet, log) };
            }
            var hw = ResolveHardware(m, p.Path, out var node);
            var d = new HwDescription
            {
                Path = p.Path,
                Kind = node.ProtocolKind,
                Name = hw.Name,
                Item = ItemInfo(hw, p.Path),
            };
            foreach (var child in hw.DeviceItems)
                d.Children.Add(ItemInfo(child, p.Path.Join(child.Name)));
            d.Children = Sorting.ByPath(d.Children, x => x.Path);
            try
            {
                foreach (var loc in hw.GetPlugLocations())
                    d.PlugLocations.Add(new HwPlugLocation { Position = loc.PositionNumber, Label = Nz(loc.Label) });
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                log.Warn("GetPlugLocations on `" + p.Path + "` failed: " + e.Message);
            }
            d.PlugLocations = d.PlugLocations.OrderBy(x => x.Position).ToList();
            if (hw is DeviceItem item)
            {
                var ni = Safe(() => item.GetService<NetworkInterface>());
                if (ni != null)
                    d.Interface = InterfaceInfo(ni);
                var own = AddressInfos(item, p.Path, log);
                if (own.Count > 0)
                    d.Addresses = own;
                var channels = ChannelInfos(item, p.Path, log, false);
                if (channels.Count > 0)
                    d.Channels = channels;
            }
            return d;
        }

        private static HwInterfaceInfo InterfaceInfo(NetworkInterface ni)
        {
            var info = new HwInterfaceInfo();
            foreach (var n in ni.Nodes)
            {
                info.Nodes.Add(new HwNodeInfo
                {
                    Name = n.Name,
                    NodeType = Safe(() => ObjectHandlers.Marshal(n.NodeType, 0).ToString()),
                    Subnet = SubnetPath(Safe(() => n.ConnectedSubnet)),
                    Address = Nz(TryString(n, "Address")),
                    SubnetMask = Nz(TryString(n, "SubnetMask")),
                    PnDeviceName = Nz(TryString(n, "PnDeviceName")),
                });
            }
            foreach (var c in ni.IoControllers)
                info.IoControllers.Add(new HwIoEndpointInfo { IoSystem = IoSystemPath(Safe(() => c.IoSystem)) });
            foreach (var c in ni.IoConnectors)
                info.IoConnectors.Add(new HwIoEndpointInfo { IoSystem = IoSystemPath(Safe(() => c.ConnectedToIoSystem)) });
            return info;
        }

        // --------------------------------------------------------------------------------------------
        // hw.list_addresses (section 6.9): DeviceItem.Addresses through Compat/IAddressAccess

        private const int MaxAddresses = 5000;

        /// <summary><c>DeviceItem.Addresses[index]</c> (attribute target of scope <c>address</c>); NOT_FOUND when out of range.</summary>
        private static IEngineeringObject AddressTarget(DeviceItem item, uint index, ObjectPath path)
        {
            var a = AddressAccess.Current.AddressAt(item, (int)index, out var count);
            return a ?? throw new WorkerException(TiaCodes.NotFound, "`" + path + "` has no address #" + index + " (it has " + count + ")",
                details: new JObject { ["path"] = path.ToString(), ["index"] = index, ["count"] = count });
        }

        /// <summary>
        /// The addresses of one device item: typed members, owners of the address controllers, and every further
        /// attribute <c>Address.GetAttributeInfos()</c> reports (names as TIA reports them; failing reads skipped).
        /// </summary>
        private static List<HwAddressInfo> AddressInfos(DeviceItem item, ObjectPath path, WorkerLog log)
        {
            var list = new List<HwAddressInfo>();
            IReadOnlyList<AddressRecord> records;
            try
            {
                records = AddressAccess.Current.Addresses(item);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                log.Warn("reading the addresses of `" + path + "` failed: " + e.Message);
                return list;
            }
            for (var i = 0; i < records.Count; i++)
            {
                var r = records[i];
                var info = new HwAddressInfo
                {
                    Item = path,
                    Index = (uint)i,
                    IoType = r.IoType,
                    StartAddress = r.StartAddress,
                    Length = r.Length,
                };
                var controllers = r.Controllers.Select(c => Safe(() => PathOf(c))).Where(x => x != null).Distinct().ToList();
                if (controllers.Count > 0)
                    info.Controllers = Sorting.ByPath(controllers, x => x);
                var attrs = new SortedDictionary<string, JToken>(StringComparer.Ordinal);
                try
                {
                    foreach (var ai in r.Object.GetAttributeInfos())
                    {
                        // Typed members (AddressControllers: reported as `controllers`; T3 2026-12-11 it is the only other one).
                        if (ai.Name == "StartAddress" || ai.Name == "Length" || ai.Name == "IoType" || ai.Name == "AddressControllers")
                            continue;
                        try
                        {
                            attrs[ai.Name] = ObjectHandlers.Marshal(r.Object.GetAttribute(ai.Name), 0);
                        }
                        catch (Exception e) when (SessionState.IsOpenness(e)) { }
                    }
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    log.Warn("GetAttributeInfos on an address of `" + path + "` failed: " + e.Message);
                }
                if (attrs.Count > 0)
                    info.Attributes = attrs;
                list.Add(info);
            }
            return list;
        }

        private static HwListAddressesResult ListAddresses(ProjectModel m, WorkerLog log, HwListAddressesParams p)
        {
            var hw = ResolveHardware(m, p.Path, out _);
            var result = new HwListAddressesResult();
            var stack = new Stack<(HardwareObject Obj, ObjectPath Path)>();
            stack.Push((hw, p.Path));
            while (stack.Count > 0 && !result.Truncated)
            {
                var (obj, path) = stack.Pop();
                if (obj is DeviceItem item)
                {
                    foreach (var a in AddressInfos(item, path, log))
                    {
                        if (result.Addresses.Count >= MaxAddresses)
                        {
                            result.Truncated = true;
                            break;
                        }
                        result.Addresses.Add(a);
                    }
                }
                // recursive:false = the addresses of the object at path only (a device has none of its own).
                if (p.Recursive)
                    foreach (var child in obj.DeviceItems)
                        stack.Push((child, path.Join(child.Name)));
            }
            result.Addresses = result.Addresses
                .OrderBy(a => a.Item.ToString(), StringComparer.Ordinal).ThenBy(a => a.Index).ToList();
            return result;
        }

        // --------------------------------------------------------------------------------------------
        // hw.list_channels (section 6.10): DeviceItem.Channels through Compat/IChannelAccess

        private const int MaxChannels = 5000;

        /// <summary><c>DeviceItem.Channels[index]</c> (attribute target of scope <c>channel</c>); NOT_FOUND when out of range.</summary>
        private static IEngineeringObject ChannelTarget(DeviceItem item, uint index, ObjectPath path)
        {
            var c = ChannelAccess.Current.ChannelAt(item, (int)index, out var count);
            return c ?? throw new WorkerException(TiaCodes.NotFound, "`" + path + "` has no channel #" + index + " (it has " + count + ")",
                "list the channels with tia_hw(action=list_channels)",
                new JObject { ["path"] = path.ToString(), ["index"] = index, ["count"] = count });
        }

        private static string AccessName(EngineeringAttributeAccessMode mode)
        {
            switch (mode)
            {
                case EngineeringAttributeAccessMode.Read: return "read";
                case EngineeringAttributeAccessMode.ReadWrite: return "readwrite";
                case EngineeringAttributeAccessMode.Write: return "write";
                default: return "none";
            }
        }

        /// <summary>The members of an enum type as they cross the protocol (Compat stable strings, else member names).</summary>
        internal static List<string> EnumValues(Type type)
        {
            var list = new List<string>();
            foreach (var v in Enum.GetValues(type))
            {
                var s = ObjectHandlers.Marshal(v, 0).ToString();
                if (!list.Contains(s))
                    list.Add(s);
            }
            list.Sort(StringComparer.Ordinal);
            return list;
        }

        private static bool IsIntegral(Type t) =>
            t == typeof(int) || t == typeof(long) || t == typeof(short) || t == typeof(byte) ||
            t == typeof(uint) || t == typeof(ulong) || t == typeof(ushort) || t == typeof(sbyte);

        /// <summary>The members of <paramref name="enumType"/> whose value is <paramref name="code"/>, sorted.</summary>
        private static List<string> MembersWithValue(Type enumType, decimal code) =>
            Enum.GetNames(enumType)
                .Where(n => System.Convert.ToDecimal(Enum.Parse(enumType, n), CultureInfo.InvariantCulture) == code)
                .OrderBy(n => n, StringComparer.Ordinal).ToList();

        /// <summary>
        /// A channel attribute value as it crosses the protocol (section 6.10): an integral code whose value enum
        /// (<see cref="IChannelAccess.ValueEnum"/>) has a member with that value becomes the member name (several: the first
        /// in ordinal order); anything else is marshalled unchanged.
        /// </summary>
        private static JToken ChannelValue(string name, object raw)
        {
            if (raw != null && IsIntegral(raw.GetType()))
            {
                var t = ChannelAccess.Current.ValueEnum(name);
                if (t != null)
                {
                    var names = MembersWithValue(t, System.Convert.ToDecimal(raw, CultureInfo.InvariantCulture));
                    if (names.Count > 0)
                        return names[0];
                }
            }
            return ObjectHandlers.Marshal(raw, 0);
        }

        private static JToken Shown(string scope, string name, object raw) =>
            scope == HwScopes.Channel ? ChannelValue(name, raw) : ObjectHandlers.Marshal(raw, 0);

        /// <summary>
        /// JSON -> a channel attribute value: a member name of the attribute's value enum becomes its integral code;
        /// a name that is not a member ⇒ VALIDATION_FAILED with <c>allowed</c>; everything else as <see cref="ConvertValue"/>.
        /// </summary>
        private static object ConvertChannelValue(JToken value, Type type, string name)
        {
            var t = ChannelAccess.Current.ValueEnum(name);
            if (t != null && IsIntegral(type) && value != null && value.Type == JTokenType.String)
            {
                var member = (string)value;
                if (!Enum.GetNames(t).Contains(member, StringComparer.Ordinal))
                    throw WorkerException.Validation("`" + member + "` is not a member of " + t.Name + " (the possible values of `" + name + "`)",
                        "list the channel's current values with tia_hw(action=list_channels, infos=true)",
                        new JObject { ["attribute"] = name, ["value_enum"] = t.Name, ["allowed"] = new JArray(Enum.GetNames(t).OrderBy(x => x, StringComparer.Ordinal)) });
                var code = System.Convert.ToDecimal(Enum.Parse(t, member), CultureInfo.InvariantCulture);
                try
                {
                    return System.Convert.ChangeType(code, type, CultureInfo.InvariantCulture);
                }
                catch (OverflowException)
                {
                    throw WorkerException.Validation("`" + member + "` does not fit attribute `" + name + "` of type " + ObjectHandlers.TypeName(type));
                }
            }
            return ConvertValue(value, type, name);
        }

        /// <summary>
        /// The channels of one device item: typed members, every readable attribute <c>Channel.GetAttributeInfos()</c>
        /// reports (names as TIA reports them; failing reads skipped) and, with <paramref name="infos"/>, the attribute
        /// infos (access mode, type, enum members).
        /// </summary>
        private static List<HwChannelInfo> ChannelInfos(DeviceItem item, ObjectPath path, WorkerLog log, bool infos)
        {
            var list = new List<HwChannelInfo>();
            IReadOnlyList<ChannelRecord> records;
            try
            {
                records = ChannelAccess.Current.Channels(item);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                log.Warn("reading the channels of `" + path + "` failed: " + e.Message);
                return list;
            }
            for (var i = 0; i < records.Count; i++)
            {
                var r = records[i];
                var info = new HwChannelInfo { Item = path, Index = (uint)i, Number = r.Number, IoType = r.IoType, Type = r.Type };
                var attrs = new SortedDictionary<string, JToken>(StringComparer.Ordinal);
                var infoList = new List<HwAttributeInfo>();
                try
                {
                    foreach (var ai in r.Object.GetAttributeInfos())
                    {
                        object value = null;
                        var readable = ai.AccessMode == EngineeringAttributeAccessMode.Read || ai.AccessMode == EngineeringAttributeAccessMode.ReadWrite;
                        if (readable)
                        {
                            try
                            {
                                value = r.Object.GetAttribute(ai.Name);
                                attrs[ai.Name] = ChannelValue(ai.Name, value);
                            }
                            catch (Exception e) when (SessionState.IsOpenness(e))
                            {
                                log.Warn("GetAttribute(`" + ai.Name + "`) on channel #" + i + " of `" + path + "` failed: " + e.Message);
                            }
                        }
                        if (!infos)
                            continue;
                        var type = value?.GetType() ?? ai.SupportedTypes?.FirstOrDefault();
                        var valueEnum = type != null && IsIntegral(type) ? ChannelAccess.Current.ValueEnum(ai.Name) : null;
                        infoList.Add(new HwAttributeInfo
                        {
                            Name = ai.Name,
                            Access = AccessName(ai.AccessMode),
                            Type = type == null ? null : ObjectHandlers.TypeName(type),
                            ValueEnum = valueEnum?.Name,
                            EnumValues = type != null && type.IsEnum ? EnumValues(type)
                                : valueEnum != null ? Enum.GetNames(valueEnum).OrderBy(x => x, StringComparer.Ordinal).ToList() : null,
                        });
                    }
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    log.Warn("GetAttributeInfos on channel #" + i + " of `" + path + "` failed: " + e.Message);
                }
                if (attrs.Count > 0)
                    info.Attributes = attrs;
                if (infos)
                    info.Infos = infoList.OrderBy(x => x.Name, StringComparer.Ordinal).ToList();
                list.Add(info);
            }
            return list;
        }

        private static HwListChannelsResult ListChannels(ProjectModel m, WorkerLog log, HwListChannelsParams p)
        {
            var hw = ResolveHardware(m, p.Path, out _);
            var result = new HwListChannelsResult();
            var stack = new Stack<(HardwareObject Obj, ObjectPath Path)>();
            stack.Push((hw, p.Path));
            while (stack.Count > 0 && !result.Truncated)
            {
                var (obj, path) = stack.Pop();
                if (obj is DeviceItem item)
                {
                    foreach (var c in ChannelInfos(item, path, log, p.Infos))
                    {
                        if (result.Channels.Count >= MaxChannels)
                        {
                            result.Truncated = true;
                            break;
                        }
                        result.Channels.Add(c);
                    }
                }
                // recursive:false = the channels of the object at path only (a device has none of its own).
                if (p.Recursive)
                    foreach (var child in obj.DeviceItems)
                        stack.Push((child, path.Join(child.Name)));
            }
            result.Channels = result.Channels
                .OrderBy(c => c.Item.ToString(), StringComparer.Ordinal).ThenBy(c => c.Index).ToList();
            return result;
        }

        // --------------------------------------------------------------------------------------------
        // hw.get_attributes / hw.set_attributes

        private static HwGetAttributesResult GetAttributes(ProjectModel m, WorkerLog log, HwGetAttributesParams p)
        {
            var target = Target(m, p.Path, p.Scope, p.Index, p.Service);
            var infos = target.GetAttributeInfos().ToDictionary(i => i.Name, StringComparer.Ordinal);
            var result = new HwGetAttributesResult();
            if (p.Names == null)
            {
                foreach (var info in infos.Values)
                {
                    if (info.AccessMode != EngineeringAttributeAccessMode.Read && info.AccessMode != EngineeringAttributeAccessMode.ReadWrite)
                        continue;
                    try
                    {
                        result.Values[info.Name] = Shown(p.Scope, info.Name, target.GetAttribute(info.Name));
                    }
                    catch (Exception e) when (SessionState.IsOpenness(e))
                    {
                        log.Warn("GetAttribute(`" + info.Name + "`) at `" + p.Path + "` (" + p.Scope + ") failed: " + e.Message);
                    }
                }
                return result;
            }
            foreach (var name in p.Names)
            {
                if (name == null)
                    throw WorkerException.Validation("attribute names must not be null");
                try
                {
                    result.Values[name] = Shown(p.Scope, name, target.GetAttribute(name));
                }
                catch (Exception e) when (!infos.ContainsKey(name) && SessionState.IsOpenness(e))
                {
                    throw new WorkerException(TiaCodes.NotFound, "attribute `" + name + "` not found at `" + p.Path + "` (scope " + p.Scope + ")",
                        details: new JObject { ["path"] = p.Path.ToString(), ["scope"] = p.Scope, ["attribute"] = name });
                }
            }
            return result;
        }

        private static WorkerException NotWritable(ObjectPath path, string scope, string name, string why) =>
            new WorkerException(TiaCodes.UnsupportedByApi,
                "attribute `" + name + "` at `" + path + "` (scope " + scope + ") " + why,
                "Openness only reads/writes attributes listed by GetAttributeInfos (list them with hw.get_attributes); access can depend on other attributes (e.g. PnDeviceName is writable only after PnDeviceNameAutoGeneration=false, given earlier in the same call); " +
                "workarounds: set it in TIA Portal, import an AML file (hw.import_aml) or create the device from a prepared template",
                new JObject { ["path"] = path.ToString(), ["scope"] = scope, ["attribute"] = name });

        /// <summary>JSON -> the .NET type of the attribute (its current value's type, else the first supported type).</summary>
        private static object ConvertValue(JToken value, Type type, string name)
        {
            WorkerException Bad() => WorkerException.Validation(
                "value " + value.ToString(Newtonsoft.Json.Formatting.None) + " does not fit attribute `" + name + "` of type " + ObjectHandlers.TypeName(type),
                null, new JObject { ["attribute"] = name, ["type"] = ObjectHandlers.TypeName(type) });
            if (value == null || value.Type == JTokenType.Null)
            {
                if (type.IsValueType)
                    throw Bad();
                return null;
            }
            try
            {
                if (type == typeof(string))
                {
                    if (value.Type != JTokenType.String)
                        throw Bad();
                    return (string)value;
                }
                if (type == typeof(bool))
                {
                    if (value.Type != JTokenType.Boolean)
                        throw Bad();
                    return (bool)value;
                }
                if (type.IsEnum)
                {
                    if (value.Type != JTokenType.String)
                        throw Bad();
                    var member = (string)value;
                    if (CompatLayer.Current.Enums.TryFromStable(type.Name, member, out var mapped))
                        return mapped;
                    if (Enum.GetNames(type).Contains(member, StringComparer.Ordinal))
                        return Enum.Parse(type, member, false);
                    throw WorkerException.Validation("`" + member + "` is not a member of " + type.Name, null,
                        new JObject { ["attribute"] = name, ["allowed"] = new JArray(Enum.GetNames(type).OrderBy(x => x, StringComparer.Ordinal)) });
                }
                if (type == typeof(int) || type == typeof(long) || type == typeof(short) || type == typeof(byte) ||
                    type == typeof(uint) || type == typeof(ulong) || type == typeof(ushort) || type == typeof(sbyte))
                {
                    if (value.Type != JTokenType.Integer)
                        throw Bad();
                    return System.Convert.ChangeType(value.ToObject<decimal>(), type, CultureInfo.InvariantCulture);
                }
                if (type == typeof(double) || type == typeof(float) || type == typeof(decimal))
                {
                    if (value.Type != JTokenType.Integer && value.Type != JTokenType.Float)
                        throw Bad();
                    return System.Convert.ChangeType(value.ToObject<double>(), type, CultureInfo.InvariantCulture);
                }
            }
            catch (OverflowException)
            {
                throw Bad();
            }
            throw WorkerException.Validation("attribute `" + name + "` has type " + ObjectHandlers.TypeName(type) + ", which hw.set_attributes cannot write",
                "use tia_object for this attribute", new JObject { ["attribute"] = name, ["type"] = ObjectHandlers.TypeName(type) });
        }

        private static bool Writable(EngineeringAttributeInfo info) =>
            info.AccessMode == EngineeringAttributeAccessMode.ReadWrite || info.AccessMode == EngineeringAttributeAccessMode.Write;

        /// <summary>
        /// Applies the values in order. Access modes are dynamic in TIA (T3 2026-12-08: <c>PnDeviceName</c> is read-only
        /// while <c>PnDeviceNameAutoGeneration</c> is true), so writability is checked against a fresh
        /// <c>GetAttributeInfos()</c> right before each write; a dry run checks it against the current state only for
        /// values before the first one that would change something.
        /// </summary>
        private static HwSetAttributesResult SetAttributes(ProjectModel m, WorkerLog log, HwSetAttributesParams p)
        {
            var target = Target(m, p.Path, p.Scope, p.Index, p.Service);
            var infos = target.GetAttributeInfos().ToDictionary(i => i.Name, StringComparer.Ordinal);
            var plan = new List<(string Name, object Value, object Before, bool Change)>();
            var earlierChange = false;
            foreach (var v in p.Values)
            {
                if (!infos.TryGetValue(v.Name, out var info))
                    throw NotWritable(p.Path, p.Scope, v.Name, "is not exposed by the Openness API on this object");
                if (info.AccessMode == EngineeringAttributeAccessMode.None)
                    throw NotWritable(p.Path, p.Scope, v.Name, "is not accessible in the Openness API");
                if (!Writable(info) && !earlierChange)
                    throw NotWritable(p.Path, p.Scope, v.Name, "is read-only in the Openness API in the current configuration");
                object before = null;
                if (info.AccessMode != EngineeringAttributeAccessMode.Write)
                    before = target.GetAttribute(v.Name);
                var type = before?.GetType() ?? info.SupportedTypes?.FirstOrDefault() ?? typeof(string);
                var value = p.Scope == HwScopes.Channel ? ConvertChannelValue(v.Value, type, v.Name) : ConvertValue(v.Value, type, v.Name);
                var change = !Equals(before, value);
                earlierChange |= change;
                plan.Add((v.Name, value, before, change));
            }
            var result = new HwSetAttributesResult();
            if (p.DryRun)
            {
                foreach (var x in plan)
                {
                    if (x.Change)
                        result.Applied.Add(x.Name);
                    result.Readback[x.Name] = Shown(p.Scope, x.Name, x.Before);
                }
                result.Changed = result.Applied.Count > 0;
                return result;
            }
            var written = new List<(string Name, object Before)>();
            foreach (var x in plan)
            {
                // A value an earlier write of this call already produced (cascades) is not written again.
                object now;
                try { now = target.GetAttribute(x.Name); }
                catch (Exception e) when (SessionState.IsOpenness(e)) { now = x.Before; }
                if (Equals(now, x.Value))
                    continue;
                var fresh = target.GetAttributeInfos().FirstOrDefault(i => i.Name == x.Name);
                if (fresh == null || !Writable(fresh))
                {
                    var restored = Restore(target, written, log);
                    var e = NotWritable(p.Path, p.Scope, x.Name, "is read-only in the Openness API in the current configuration");
                    e.Details["restored"] = new JArray(restored);
                    throw e;
                }
                try
                {
                    target.SetAttribute(x.Name, x.Value);
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    var restored = Restore(target, written, log);
                    var details = new JObject { ["attribute"] = x.Name, ["restored"] = new JArray(restored), ["exception_type"] = e.GetType().FullName };
                    var hint = "earlier values of this call were restored";
                    var valueEnum = x.Value is Enum ? x.Value.GetType()
                        : p.Scope == HwScopes.Channel ? ChannelAccess.Current.ValueEnum(x.Name) : null;
                    if (valueEnum != null)
                    {
                        // The enum lists every member of its type; which of them this object accepts is not exposed by
                        // Openness (section 6.10): the module refused this one.
                        details["value_enum"] = valueEnum.Name;
                        details["current"] = Shown(p.Scope, x.Name, now);
                        hint = "the value is a member of " + valueEnum.Name + " but this module does not accept it in its current configuration " +
                               "(the enum is shared by every module type and Openness does not report the subset a module accepts; use a value " +
                               "TIA Portal offers for this module, or change a related attribute first, e.g. OperatingType before " +
                               "OperatingRange); " + hint;
                    }
                    throw new WorkerException(TiaCodes.ValidationFailed,
                        "TIA rejected `" + x.Name + "` = " + Shown(p.Scope, x.Name, x.Value).ToString(Newtonsoft.Json.Formatting.None) +
                        " at `" + p.Path + "`: " + e.Message, hint, details, inner: e);
                }
                written.Add((x.Name, now));
                result.Applied.Add(x.Name);
            }
            // Read-back verification: every requested attribute must now hold the requested value.
            var mismatches = new JArray();
            foreach (var x in plan)
            {
                var actual = ObjectHandlers.Marshal(target.GetAttribute(x.Name), 0);
                result.Readback[x.Name] = Shown(p.Scope, x.Name, target.GetAttribute(x.Name));
                var wanted = ObjectHandlers.Marshal(x.Value, 0);
                if (!JToken.DeepEquals(actual, wanted))
                    mismatches.Add(new JObject { ["attribute"] = x.Name, ["requested"] = wanted, ["actual"] = actual });
            }
            if (mismatches.Count > 0)
            {
                var restored = Restore(target, written, log);
                throw new WorkerException(TiaCodes.ValidationFailed,
                    "read-back after writing at `" + p.Path + "` differs from the requested value(s)", "the values written by this call were restored",
                    new JObject { ["mismatches"] = mismatches, ["restored"] = new JArray(restored) });
            }
            result.Changed = result.Applied.Count > 0;
            return result;
        }

        /// <summary>Writes the previous values back in reverse order (best effort); returns the restored names.</summary>
        private static List<string> Restore(IEngineeringObject target, List<(string Name, object Before)> written, WorkerLog log)
        {
            var restored = new List<string>();
            for (var i = written.Count - 1; i >= 0; i--)
            {
                try
                {
                    target.SetAttribute(written[i].Name, written[i].Before);
                    restored.Add(written[i].Name);
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    log.Warn("restoring `" + written[i].Name + "` failed: " + e.Message);
                }
            }
            return restored;
        }

        // --------------------------------------------------------------------------------------------
        // Devices and modules

        private static bool CatalogHas(SessionState session, string typeId)
        {
            // Search by the identifier body (article number / GSD / System id) and compare the full identifier.
            var colon = typeId.IndexOf(':');
            var body = colon >= 0 ? typeId.Substring(colon + 1) : typeId;
            var slash = body.IndexOf('/');
            var filter = slash > 0 ? body.Substring(0, slash) : body;
            var found = CompatLayer.Current.Hardware.FindInCatalog(session.RequirePortal(), filter, null);
            return found.Any(e => string.Equals(e.TypeIdentifier, typeId, StringComparison.OrdinalIgnoreCase));
        }

        private static WorkerException Rejected(string what, string typeId, Exception e) =>
            new WorkerException(TiaCodes.ValidationFailed, what + " with type identifier `" + typeId + "` failed: " + e.Message,
                "take the type identifier from hw.catalog_search (exactly as returned) and check where it can be plugged (hw.describe plug_locations)",
                new JObject { ["type_identifier"] = typeId, ["exception_type"] = e.GetType().FullName }, inner: e);

        private static HwCreateDeviceResult CreateDevice(SessionState session, ProjectModel m, HwCreateDeviceParams p)
        {
            WriteSupport.ValidateName(p.Name, "device");
            if (p.ItemName != null)
                WriteSupport.ValidateName(p.ItemName, "device item");
            if (string.IsNullOrWhiteSpace(p.TypeIdentifier))
                throw WorkerException.Validation("`type_identifier` must not be empty", "use hw.catalog_search");
            var path = ObjectPath.FromSegments(ProjectModel.Devices, p.Name);
            if (m.DevicesList.Any(d => string.Equals(d.Name, p.Name, StringComparison.Ordinal)))
                throw WriteSupport.AlreadyExists("device", path.ToString());
            if (p.DryRun)
            {
                if (!p.Empty && !CatalogHas(session, p.TypeIdentifier))
                    throw new WorkerException(TiaCodes.NotFound, "the hardware catalog has no entry `" + p.TypeIdentifier + "`", "use hw.catalog_search",
                        new JObject { ["type_identifier"] = p.TypeIdentifier });
                return new HwCreateDeviceResult { Changed = true, Path = path };
            }
            Device device;
            try
            {
                device = p.Empty
                    ? m.ProjectObject.Devices.Create(p.TypeIdentifier, p.Name)
                    : m.ProjectObject.Devices.CreateWithItem(p.TypeIdentifier, p.ItemName ?? p.Name, p.Name);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                throw Rejected("creating device `" + p.Name + "`", p.TypeIdentifier, e);
            }
            var budget = MaxItems;
            var truncated = false;
            var info = DeviceInfo(device, ref budget, ref truncated);
            return new HwCreateDeviceResult { Changed = true, Path = info.Path, Device = info };
        }

        private static JArray FreeLocations(HardwareObject hw)
        {
            var arr = new JArray();
            try
            {
                foreach (var loc in hw.GetPlugLocations().OrderBy(l => l.PositionNumber))
                    arr.Add(new JObject { ["position"] = loc.PositionNumber, ["label"] = loc.Label });
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                // informational only
            }
            return arr;
        }

        /// <summary>
        /// Path a module plugged into <paramref name="parent"/> will have. Paths follow the <c>DeviceItems</c> composition,
        /// not the plug parent: a module plugged into a rack / rail (ET 200SP <c>Rack_0</c>, S7-1500 <c>Rail_0</c>) is
        /// listed by the DEVICE (T3 2026-12-08: <c>PlugNew</c> on <c>Devices/ET_1/Rack_0</c> gives <c>Devices/ET_1/DI_1</c>).
        /// The real call reports the actual path (<see cref="ContainmentPath"/>); this prediction serves dry runs and conflicts.
        /// </summary>
        private static ObjectPath PlugTargetPath(HardwareObject parent, ObjectPath parentPath, string name)
        {
            if (parent is DeviceItem rack && parentPath.Segments.Count == 3 && IsRack(rack))
                return WriteSupport.Parent(parentPath).Join(name);
            return parentPath.Join(name);
        }

        /// <summary>A rack / rail: a device-level item without a module classification (racks report <c>None</c>).</summary>
        private static bool IsRack(DeviceItem item)
        {
            var c = SafeV(() => item.Classification);
            return c == null || c.Value.ToString() == "None";
        }

        private static bool Exists(ProjectModel m, ObjectPath path)
        {
            try { m.Resolve(path); return true; }
            catch (WorkerException e) when (e.TiaCode == TiaCodes.NotFound) { return false; }
        }

        /// <summary>Path of <paramref name="item"/> along the <c>DeviceItems</c> composition of its device (what paths resolve).</summary>
        private static ObjectPath ContainmentPath(DeviceItem item)
        {
            IEngineeringObject cur = item;
            Device dev = null;
            for (var guard = 0; cur != null && guard < 64 && dev == null; guard++)
            {
                dev = cur as Device;
                cur = (cur as IEngineeringInstance)?.Parent as IEngineeringObject;
            }
            if (dev == null)
                return null;
            var stack = new List<string> { ProjectModel.Devices, dev.Name };
            return Find(dev.DeviceItems, item, stack, 0) ? ObjectPath.FromSegments(stack.ToArray()) : null;
        }

        private static bool Find(DeviceItemComposition items, DeviceItem target, List<string> stack, int depth)
        {
            if (depth > 32)
                return false;
            foreach (var it in items)
            {
                stack.Add(it.Name);
                if (Equals(it, target) || Find(it.DeviceItems, target, stack, depth + 1))
                    return true;
                stack.RemoveAt(stack.Count - 1);
            }
            return false;
        }

        private static ChangedPathResult Plug(ProjectModel m, HwPlugModuleParams p)
        {
            var parent = ResolveHardware(m, p.Parent, out _);
            WriteSupport.ValidateName(p.Name, "device item");
            var predicted = PlugTargetPath(parent, p.Parent, p.Name);
            if (parent.DeviceItems.Any(i => string.Equals(i.Name, p.Name, StringComparison.Ordinal)) || Exists(m, predicted))
                throw WriteSupport.AlreadyExists("device item", predicted.ToString());
            bool can;
            try
            {
                can = parent.CanPlugNew(p.TypeIdentifier, p.Name, p.Position);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                throw Rejected("CanPlugNew at `" + p.Parent + "` position " + p.Position, p.TypeIdentifier, e);
            }
            if (!can)
                throw WorkerException.Validation(
                    "`" + p.TypeIdentifier + "` cannot be plugged into `" + p.Parent + "` at position " + p.Position,
                    "pick a free position from details.plug_locations, or a compatible module (hw.catalog_search compatible_with)",
                    new JObject { ["parent"] = p.Parent.ToString(), ["position"] = p.Position, ["type_identifier"] = p.TypeIdentifier, ["plug_locations"] = FreeLocations(parent) });
            if (p.DryRun)
                return new ChangedPathResult { Changed = true, Path = predicted };
            DeviceItem item;
            try
            {
                item = parent.PlugNew(p.TypeIdentifier, p.Name, p.Position);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                throw Rejected("PlugNew at `" + p.Parent + "` position " + p.Position, p.TypeIdentifier, e);
            }
            return new ChangedPathResult { Changed = true, Path = ContainmentPath(item) ?? predicted };
        }

        private static ChangedPathResult Move(ProjectModel m, HwMoveParams p)
        {
            var item = ResolveItem(m, p.Path);
            var parent = ResolveHardware(m, p.Parent, out _);
            var newPath = PlugTargetPath(parent, p.Parent, item.Name);
            var sameParent = Equals(item.Parent, parent);
            if (sameParent && SafeV(() => item.PositionNumber) == p.Position)
                return new ChangedPathResult { Changed = false, Path = p.Path };
            if (!sameParent && !newPath.Equals(p.Path) && (parent.DeviceItems.Any(i => string.Equals(i.Name, item.Name, StringComparison.Ordinal)) || Exists(m, newPath)))
                throw WriteSupport.AlreadyExists("device item", newPath.ToString());
            if (!parent.CanPlugMove(item, p.Position))
                throw WorkerException.Validation("`" + p.Path + "` cannot be moved to `" + p.Parent + "` position " + p.Position,
                    "pick a free position from details.plug_locations",
                    new JObject { ["parent"] = p.Parent.ToString(), ["position"] = p.Position, ["plug_locations"] = FreeLocations(parent) });
            if (p.DryRun)
                return new ChangedPathResult { Changed = true, Path = newPath };
            var moved = parent.PlugMove(item, p.Position);
            return new ChangedPathResult { Changed = true, Path = ContainmentPath(moved ?? item) ?? newPath };
        }

        private static ChangedResult Unplug(ProjectModel m, PathWriteParams p)
        {
            var item = ResolveItem(m, p.Path);
            if (SafeV(() => item.IsBuiltIn) == true)
                throw WorkerException.Validation("`" + p.Path + "` is built in and cannot be unplugged", "delete or unplug its parent module instead",
                    new JObject { ["path"] = p.Path.ToString() });
            if (!p.DryRun)
                item.Delete();
            return new ChangedResult { Changed = true };
        }

        private static ChangedResult DeleteDevice(ProjectModel m, PathWriteParams p)
        {
            var device = ResolveDevice(m, p.Path);
            if (!p.DryRun)
                device.Delete();
            return new ChangedResult { Changed = true };
        }

        private static ChangedPathResult Rename(ProjectModel m, HwRenameParams p)
        {
            WriteSupport.ValidateName(p.NewName, "object");
            var newPath = WriteSupport.Parent(p.Path).Join(p.NewName);
            if (IsNetworkPath(p.Path))
            {
                var o = ResolveNetwork(m, p.Path, out var subnet);
                if (o is IoSystem io)
                {
                    if (io.Name == p.NewName)
                        return new ChangedPathResult { Changed = false, Path = p.Path };
                    if (subnet.IoSystems.Any(x => x.Name == p.NewName))
                        throw WriteSupport.AlreadyExists("IO system", newPath.ToString());
                    if (!p.DryRun)
                        io.Name = p.NewName;
                    return new ChangedPathResult { Changed = true, Path = newPath };
                }
                if (subnet.Name == p.NewName)
                    return new ChangedPathResult { Changed = false, Path = p.Path };
                if (FindSubnet(m, p.NewName) != null)
                    throw WriteSupport.AlreadyExists("subnet", newPath.ToString());
                if (!p.DryRun)
                    subnet.Name = p.NewName;
                return new ChangedPathResult { Changed = true, Path = newPath };
            }
            var hw = ResolveHardware(m, p.Path, out var node);
            if (hw.Name == p.NewName)
                return new ChangedPathResult { Changed = false, Path = p.Path };
            var siblings = node.Kind == NodeKind.Device
                ? m.DevicesList.Select(d => d.Name)
                : (((IEngineeringInstance)hw).Parent as HardwareObject)?.DeviceItems.Select(i => i.Name) ?? Enumerable.Empty<string>();
            if (siblings.Any(n => string.Equals(n, p.NewName, StringComparison.Ordinal)))
                throw WriteSupport.AlreadyExists(node.Kind == NodeKind.Device ? "device" : "device item", newPath.ToString());
            if (!p.DryRun)
                hw.Name = p.NewName;
            return new ChangedPathResult { Changed = true, Path = newPath };
        }

        // --------------------------------------------------------------------------------------------
        // Networks

        private static HwIoSystemInfo IoSystemInfo(IoSystem io, WorkerLog log)
        {
            var info = new HwIoSystemInfo
            {
                Path = IoSystemPath(io),
                Name = io.Name,
                Number = SafeV(() => io.Number),
            };
            try
            {
                foreach (var c in io.ConnectedIoDevices)
                {
                    var owner = OwnerPath(c);
                    if (owner != null)
                        info.Devices.Add(owner);
                }
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                log.Warn("ConnectedIoDevices of `" + io.Name + "`: " + e.Message);
            }
            info.Devices = Sorting.ByPath(info.Devices.Distinct().ToList(), x => x);
            // The controller: the interface on the subnet whose IoController owns this IO system.
            try
            {
                var subnet = io.Subnet;
                if (subnet != null)
                {
                    foreach (var n in subnet.Nodes)
                    {
                        var ni = (n as IEngineeringInstance)?.Parent as NetworkInterface;
                        if (ni == null)
                            continue;
                        if (ni.IoControllers.Any(c => Equals(Safe(() => c.IoSystem), io)))
                        {
                            info.Controller = OwnerPath(ni);
                            break;
                        }
                    }
                }
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                log.Warn("controller of IO system `" + io.Name + "`: " + e.Message);
            }
            return info;
        }

        private static HwSubnetInfo SubnetInfo(Subnet s, WorkerLog log)
        {
            var info = new HwSubnetInfo
            {
                Path = SubnetPath(s),
                Name = s.Name,
                TypeIdentifier = Nz(Safe(() => s.TypeIdentifier)),
                NetType = Safe(() => ObjectHandlers.Marshal(s.NetType, 0).ToString()),
            };
            foreach (var n in s.Nodes)
            {
                var owner = OwnerPath(n);
                if (owner == null)
                    continue;
                info.Nodes.Add(new HwSubnetNode { Interface = owner, Node = n.Name, Address = Nz(TryString(n, "Address")) });
            }
            info.Nodes = info.Nodes.OrderBy(x => x.Interface.ToString(), CodePointComparer.Instance).ThenBy(x => x.Node, CodePointComparer.Instance).ToList();
            foreach (var io in s.IoSystems)
                info.IoSystems.Add(IoSystemInfo(io, log));
            info.IoSystems = Sorting.ByPath(info.IoSystems, x => x.Path);
            return info;
        }

        private static HwListSubnetsResult ListSubnets(ProjectModel m, WorkerLog log)
        {
            var r = new HwListSubnetsResult();
            foreach (var s in m.ProjectObject.Subnets)
                r.Subnets.Add(SubnetInfo(s, log));
            r.Subnets = Sorting.ByPath(r.Subnets, x => x.Path);
            return r;
        }

        private static ChangedPathResult CreateSubnet(ProjectModel m, HwCreateSubnetParams p)
        {
            WriteSupport.ValidateName(p.Name, "subnet");
            var path = ObjectPath.FromSegments(Networks, p.Name);
            if (FindSubnet(m, p.Name) != null)
                throw WriteSupport.AlreadyExists("subnet", path.ToString());
            if (string.IsNullOrWhiteSpace(p.TypeIdentifier))
                throw WorkerException.Validation("`type_identifier` must not be empty");
            if (p.DryRun)
                return new ChangedPathResult { Changed = true, Path = path };
            Subnet s;
            try
            {
                s = m.ProjectObject.Subnets.Create(p.TypeIdentifier, p.Name);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                throw new WorkerException(TiaCodes.ValidationFailed, "creating subnet `" + p.Name + "` failed: " + e.Message,
                    "type_identifier must be a subnet type such as System:Subnet.Ethernet",
                    new JObject { ["type_identifier"] = p.TypeIdentifier }, inner: e);
            }
            return new ChangedPathResult { Changed = true, Path = SubnetPath(s) };
        }

        private static ChangedPathResult Connect(ProjectModel m, HwConnectParams p)
        {
            var node = Element(Interface(m, p.Path).Nodes, p.Index, p.Path, "node");
            var subnet = ResolveSubnet(m, p.Subnet);
            var current = node.ConnectedSubnet;
            if (current != null && Equals(current, subnet))
                return new ChangedPathResult { Changed = false, Path = SubnetPath(subnet) };
            if (current != null)
                throw WorkerException.Validation("`" + p.Path + "` is already connected to `" + SubnetPath(current) + "`",
                    "connect it to that subnet, or disconnect it in TIA Portal first",
                    new JObject { ["path"] = p.Path.ToString(), ["subnet"] = SubnetPath(current).ToString() });
            if (!p.DryRun)
                node.ConnectToSubnet(subnet);
            return new ChangedPathResult { Changed = true, Path = SubnetPath(subnet) };
        }

        private static ChangedPathResult CreateIoSystem(ProjectModel m, HwCreateIoSystemParams p)
        {
            WriteSupport.ValidateName(p.Name, "IO system");
            var ni = Interface(m, p.Path);
            if (ni.IoControllers.Count == 0)
                throw WorkerException.Validation("`" + p.Path + "` has no IO controller", "use the PROFINET interface of a CPU",
                    new JObject { ["path"] = p.Path.ToString() });
            var ctrl = Element(ni.IoControllers, p.Index, p.Path, "IO controller");
            var existing = ctrl.IoSystem;
            if (existing != null)
                throw WorkerException.Validation("`" + p.Path + "` already has the IO system `" + IoSystemPath(existing) + "`", null,
                    new JObject { ["path"] = p.Path.ToString(), ["io_system"] = IoSystemPath(existing)?.ToString() });
            var subnet = ni.Nodes.Select(n => n.ConnectedSubnet).FirstOrDefault(s => s != null)
                ?? throw WorkerException.Validation("`" + p.Path + "` is not connected to a subnet", "call hw.connect_interface first",
                    new JObject { ["path"] = p.Path.ToString() });
            if (subnet.IoSystems.Any(x => x.Name == p.Name))
                throw WriteSupport.AlreadyExists("IO system", ObjectPath.FromSegments(Networks, subnet.Name, p.Name).ToString());
            if (p.DryRun)
                return new ChangedPathResult { Changed = true, Path = ObjectPath.FromSegments(Networks, subnet.Name, p.Name) };
            var io = ctrl.CreateIoSystem(p.Name);
            return new ChangedPathResult { Changed = true, Path = IoSystemPath(io) ?? ObjectPath.FromSegments(Networks, subnet.Name, io.Name) };
        }

        private static ChangedResult AssignIoSystem(ProjectModel m, HwAssignIoSystemParams p)
        {
            var ni = Interface(m, p.Path);
            if (ni.IoConnectors.Count == 0)
                throw WorkerException.Validation("`" + p.Path + "` has no IO connector (not an IO device interface)", null,
                    new JObject { ["path"] = p.Path.ToString() });
            var conn = Element(ni.IoConnectors, p.Index, p.Path, "IO connector");
            var target = ResolveIoSystem(m, p.IoSystem);
            var current = conn.ConnectedToIoSystem;
            if (current != null && Equals(current, target))
                return new ChangedResult { Changed = false };
            if (current != null)
                throw WorkerException.Validation("`" + p.Path + "` is already assigned to `" + IoSystemPath(current) + "`", null,
                    new JObject { ["path"] = p.Path.ToString(), ["io_system"] = IoSystemPath(current)?.ToString() });
            if (!p.DryRun)
                conn.ConnectToIoSystem(target);
            return new ChangedResult { Changed = true };
        }

        private static ChangedResult Disconnect(ProjectModel m, HwInterfaceWriteParams p)
        {
            var ni = Interface(m, p.Path);
            var node = Element(ni.Nodes, p.Index, p.Path, "node");
            var current = node.ConnectedSubnet;
            if (current == null)
                return new ChangedResult { Changed = false };
            // Never rely on TIA cascading the disconnect into IO systems (ADR-0011): refuse instead.
            var owned = ni.IoControllers.Select(c => c.IoSystem).FirstOrDefault(x => x != null);
            var member = ni.IoConnectors.Select(c => c.ConnectedToIoSystem).FirstOrDefault(x => x != null);
            var busy = owned ?? member;
            if (busy != null)
                throw WorkerException.Validation("`" + p.Path + "` takes part in the IO system `" + IoSystemPath(busy) + "`",
                    "delete the IO system (controller) or unassign the IO device first",
                    new JObject { ["path"] = p.Path.ToString(), ["io_system"] = IoSystemPath(busy)?.ToString() });
            if (!p.DryRun)
                node.DisconnectFromSubnet();
            return new ChangedResult { Changed = true };
        }

        private static ChangedResult Unassign(ProjectModel m, HwInterfaceWriteParams p)
        {
            var ni = Interface(m, p.Path);
            if (ni.IoConnectors.Count == 0)
                throw WorkerException.Validation("`" + p.Path + "` has no IO connector (not an IO device interface)", null,
                    new JObject { ["path"] = p.Path.ToString() });
            var conn = Element(ni.IoConnectors, p.Index, p.Path, "IO connector");
            if (conn.ConnectedToIoSystem == null)
                return new ChangedResult { Changed = false };
            if (!p.DryRun)
                conn.DisconnectFromIoSystem();
            return new ChangedResult { Changed = true };
        }

        private static ChangedResult DeleteNetwork(ProjectModel m, PathWriteParams p)
        {
            var o = ResolveNetwork(m, p.Path, out var subnet);
            if (!p.DryRun)
            {
                if (o is IoSystem io)
                    io.Delete();
                else
                    subnet.Delete();
            }
            return new ChangedResult { Changed = true };
        }

        private static CompileResult Compile(ProjectModel m, CompileParams p)
        {
            var hw = ResolveHardware(m, p.Path, out _);
            if (p.DryRun)
                return new CompileResult { State = CompileStates.Success };
            return WriteSupport.Compile(hw, "`" + p.Path + "`", p.MaxMessages, p.Severity);
        }

        // --------------------------------------------------------------------------------------------
        // AML (CAx)

        private static List<string> LogLines(string logFile)
        {
            var lines = new List<string>();
            if (logFile == null || !File.Exists(logFile))
                return lines;
            foreach (var raw in File.ReadAllLines(logFile))
            {
                var l = raw.Trim();
                if (l.Length == 0)
                    continue;
                lines.Add(l.Length > MaxMessageChars ? l.Substring(0, MaxMessageChars) : l);
                if (lines.Count >= MaxMessages)
                    break;
            }
            return lines;
        }

        private static ExportRef ExportAml(SessionState session, ProjectModel m, HwExportParams p)
        {
            Device device = p.Path != null ? ResolveDevice(m, p.Path) : null;
            var dir = session.RequireExportDir();
            var stem = BlockHandlers.UniqueExportStem(session, BlockHandlers.FileSafe(device?.Name ?? m.ProjectObject.Name));
            var file = Path.Combine(dir, stem + ".aml");
            var log = Path.Combine(dir, stem + ".aml.log");
            BlockHandlers.DeleteIfExists(file);
            BlockHandlers.DeleteIfExists(log);
            var outcome = CompatLayer.Current.Hardware.ExportAml(m.ProjectObject, device, file, log);
            if (!outcome.Succeeded || !File.Exists(file))
                throw new WorkerException(TiaCodes.OpennessException, "AML export of `" + (p.Path?.ToString() ?? "Project") + "` failed",
                    "see details.messages (CAx log); CAx cannot export some device kinds (HMI, drives, some SCALANCE)",
                    new JObject { ["messages"] = new JArray(LogLines(log)) });
            return BlockHandlers.MakeRef(session, file, "application/automationml+xml");
        }

        private static HwImportAmlResult ImportAml(SessionState session, ProjectModel m, HwImportAmlParams p)
        {
            string file;
            if (!string.IsNullOrEmpty(p.ExportId))
            {
                file = session.ExportPath(p.ExportId)
                    ?? throw new WorkerException(TiaCodes.NotFound, "export `" + p.ExportId + "` is unknown in this session",
                        details: new JObject { ["export_id"] = p.ExportId });
            }
            else
            {
                if (!SessionHandlers.IsAbsolute(p.Path))
                    throw WorkerException.Validation("path `" + p.Path + "` must be absolute");
                file = p.Path;
            }
            if (!File.Exists(file))
                throw new WorkerException(TiaCodes.NotFound, "file `" + file + "` not found", details: new JObject { ["path"] = file });
            if (p.DryRun)
                return new HwImportAmlResult { Changed = true, State = "success" };
            var before = new HashSet<string>(m.DevicesList.Select(d => d.Name), StringComparer.Ordinal);
            var dir = session.RequireExportDir();
            var log = Path.Combine(dir, BlockHandlers.FileSafe(Path.GetFileNameWithoutExtension(file)) + ".import." +
                                        session.ExportCounter.ToString(CultureInfo.InvariantCulture) + ".log");
            BlockHandlers.DeleteIfExists(log);
            CaxOutcome outcome;
            try
            {
                outcome = CompatLayer.Current.Hardware.ImportAml(m.ProjectObject, file, log, p.Mode);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                throw new WorkerException(TiaCodes.ImportFailed, "AML import of `" + file + "` failed: " + e.Message, null,
                    new JObject { ["messages"] = new JArray(LogLines(log)), ["exception_type"] = e.GetType().FullName }, inner: e);
            }
            var messages = LogLines(log);
            if (!outcome.Succeeded)
                throw new WorkerException(TiaCodes.ImportFailed, "AML import of `" + file + "` failed", "see details.messages (CAx log)",
                    new JObject { ["messages"] = new JArray(messages) });
            // A fresh model: the import added devices.
            var after = new ProjectModel(m.ProjectObject, System.Threading.CancellationToken.None, session.Log);
            var created = after.DevicesList.Where(d => !before.Contains(d.Name))
                .Select(d => ObjectPath.FromSegments(ProjectModel.Devices, d.Name)).ToList();
            var warnings = messages.Count(l => l.IndexOf("warning", StringComparison.OrdinalIgnoreCase) >= 0);
            return new HwImportAmlResult
            {
                Changed = true,
                State = warnings > 0 ? "warning" : "success",
                Errors = 0,
                Warnings = (uint)warnings,
                Messages = messages,
                Devices = Sorting.ByPath(created, x => x),
            };
        }
    }
}
