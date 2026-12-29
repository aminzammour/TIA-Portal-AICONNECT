using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using Siemens.Engineering;
using Siemens.Engineering.HW;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>project.tree, project.list_devices, project.list_plc_software, project.hash.</summary>
    internal static class ProjectHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            g.Register<TreeParams, TreeResult>("project.tree", "project.tree", (p, ctx) => Tree(Model(session, ctx), p));
            g.Register<EmptyParams, ListDevicesResult>("project.list_devices", "project.list_devices", (p, ctx) => ListDevices(Model(session, ctx), session.Log));
            g.Register<EmptyParams, ListPlcSoftwareResult>("project.list_plc_software", "project.list_plc_software", (p, ctx) => ListPlcSoftware(Model(session, ctx)));
            g.Register<EmptyParams, ProjectHashResult>("project.hash", "project.hash", (p, ctx) => new ProjectHashResult { Hash = Hash(Model(session, ctx), session.Log) });
        }

        /// <summary>Connection and project checks (NOT_CONNECTED, NO_PROJECT_OPEN), then a fresh per-request model.</summary>
        public static ProjectModel Model(SessionState session, RequestContext ctx) =>
            new ProjectModel(session.RequireProject(), ctx.Token, session.Log) { Portal = session.Portal };

        /// <summary>Same traversal as the fake: children of the root (or the top objects) up to depth, sorted by path, paged.</summary>
        private static TreeResult Tree(ProjectModel m, TreeParams p)
        {
            var depth = p.EffectiveDepth;
            var stack = new Stack<(ObjectPath Path, Child Child, uint Level)>();
            if (p.Root != null)
            {
                var root = m.Resolve(p.Root);
                foreach (var c in m.Children(root))
                    stack.Push((p.Root.Join(c.Name), c, 1));
            }
            else
            {
                foreach (var c in m.TopChildren(false))
                    stack.Push((ObjectPath.FromSegments(c.Name), c, 1));
            }
            if (depth == 0)
                stack.Clear();
            var nodes = new List<TreeNode>();
            while (stack.Count > 0)
            {
                var (path, child, level) = stack.Pop();
                bool hasChildren;
                if (level < depth)
                {
                    var kids = m.Children(child.Node);
                    hasChildren = kids.Count > 0;
                    foreach (var k in kids)
                        stack.Push((path.Join(k.Name), k, level + 1));
                }
                else
                {
                    hasChildren = m.HasChildren(child.Node);
                }
                nodes.Add(new TreeNode { Path = path, Kind = child.Node.ProtocolKind, Name = child.Name, HasChildren = hasChildren });
            }
            var sorted = Sorting.ByPath(nodes, n => n.Path);
            var page = Paging.Slice(sorted, p.Cursor, p.Limit, out var next);
            return new TreeResult { Nodes = page, NextCursor = next };
        }

        /// <summary>
        /// Devices with <c>HardwareObject.TypeIdentifier</c> and the dynamic <c>OrderNumber</c> attribute
        /// (<c>GetAttribute</c>, absent on many stations: then derived from an <c>OrderNumber:</c> type identifier).
        /// </summary>
        private static ListDevicesResult ListDevices(ProjectModel m, WorkerLog log)
        {
            var devices = new List<DeviceInfo>();
            foreach (var d in m.DevicesList)
            {
                var name = d.Name;
                string typeId = null, order = null;
                try { typeId = d.TypeIdentifier; }
                catch (Exception e) when (SessionState.IsOpenness(e)) { log.Warn("TypeIdentifier of `" + name + "`: " + e.Message); }
                try { order = d.GetAttribute("OrderNumber") as string; }
                catch (Exception e) when (SessionState.IsOpenness(e)) { }
                if (string.IsNullOrEmpty(order) && typeId != null && typeId.StartsWith("OrderNumber:", StringComparison.Ordinal))
                    order = typeId.Substring("OrderNumber:".Length).Split('/')[0];
                devices.Add(new DeviceInfo
                {
                    Path = ObjectPath.FromSegments(ProjectModel.Devices, name),
                    Name = name,
                    TypeIdentifier = string.IsNullOrEmpty(typeId) ? null : typeId,
                    OrderNumber = string.IsNullOrEmpty(order) ? null : order,
                });
            }
            return new ListDevicesResult { Devices = Sorting.ByPath(devices, x => x.Path) };
        }

        private static ListPlcSoftwareResult ListPlcSoftware(ProjectModel m)
        {
            var plcs = m.Plcs.Select(p => new PlcSoftwareInfo
            {
                Name = p.Name,
                DevicePath = ObjectPath.FromSegments(ProjectModel.Devices, p.Device.Name),
            });
            return new ListPlcSoftwareResult { Plcs = Sorting.ByKey(plcs, x => x.Name) };
        }

        /// <summary>
        /// Content hash of the open project (lowercase hex sha256), cheap enough for every dry-run/plan check.
        /// Canonical listing, one tab-separated line per object, lines sorted (code-point ordinal), joined by \n:
        /// <code>
        /// v1
        /// project  name
        /// device   path  TypeIdentifier                       (devices and all device items, recursively)
        /// plc      name  device path
        /// block    path  kind  number  language  ModifiedDate (UTC, ISO 8601)
        /// tagtable path  ModifiedTimeStamp  tag count
        /// udt      path  ModifiedDate
        /// </code>
        /// Tags are covered through their table's ModifiedTimeStamp and count, not per tag ([VERIFY] at T3 that
        /// editing a tag updates the table's ModifiedTimeStamp). Not covered: comments/texts outside these
        /// timestamps, HMI, networks, technology objects.
        /// </summary>
        internal static string Hash(ProjectModel m, WorkerLog log)
        {
            var lines = new List<string> { "v1", L("project", Safe(() => m.ProjectObject.Name, log)) };
            foreach (var d in m.DevicesList)
                AddDeviceLines(lines, ObjectPath.FromSegments(ProjectModel.Devices, d.Name), d, log);
            // Section 6.2: subnets and IO systems (attribute values such as IP addresses are not hashed).
            foreach (var s in m.ProjectObject.Subnets)
            {
                var sp = ObjectPath.FromSegments(HwHandlers.Networks, s.Name);
                lines.Add(L("subnet", sp.ToString(), Safe(() => s.TypeIdentifier, log)));
                foreach (var io in s.IoSystems)
                    lines.Add(L("iosystem", sp.Join(io.Name).ToString(), Safe(() => io.Number.ToString(CultureInfo.InvariantCulture), log)));
            }
            foreach (var plc in m.Plcs)
            {
                lines.Add(L("plc", plc.Name, ObjectPath.FromSegments(ProjectModel.Devices, plc.Device.Name).ToString()));
                foreach (var (path, block) in BlockHandlers.WalkBlocks(plc.Software.BlockGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.ProgramBlocks)))
                {
                    lines.Add(L("block", path.ToString(), BlockHandlers.KindOf(block) ?? block.GetType().Name,
                        Safe(() => block.Number.ToString(CultureInfo.InvariantCulture), log),
                        Safe(() => BlockHandlers.Language(block), log),
                        Safe(() => Iso(block.ModifiedDate), log)));
                }
                foreach (var (path, table) in TagHandlers.WalkTables(plc.Software.TagTableGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcTags)))
                {
                    lines.Add(L("tagtable", path.ToString(), Safe(() => Iso(table.ModifiedTimeStamp), log),
                        Safe(() => table.Tags.Count.ToString(CultureInfo.InvariantCulture), log)));
                }
                foreach (var (path, udt) in TagHandlers.WalkTypes(plc.Software.TypeGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcDataTypes)))
                    lines.Add(L("udt", path.ToString(), Safe(() => Iso(udt.ModifiedDate), log)));
            }
            var canonical = string.Join("\n", lines.OrderBy(x => x, CodePointComparer.Instance));
            using (var sha = SHA256.Create())
                return Hex(sha.ComputeHash(Encoding.UTF8.GetBytes(canonical)));
        }

        private static void AddDeviceLines(List<string> lines, ObjectPath path, HardwareObject hw, WorkerLog log)
        {
            lines.Add(L("device", path.ToString(), Safe(() => hw.TypeIdentifier, log)));
            foreach (var item in hw.DeviceItems)
                AddDeviceLines(lines, path.Join(item.Name), item, log);
        }

        private static string L(params string[] fields) => string.Join("\t", fields.Select(f => (f ?? "").Replace('\t', ' ').Replace('\n', ' ')));

        private static string Safe(Func<string> f, WorkerLog log)
        {
            try { return f(); }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                log.Warn("hash: attribute read failed: " + e.Message);
                return "?";
            }
        }

        internal static string Iso(DateTime t) => t.ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ss.fffffffZ", CultureInfo.InvariantCulture);

        internal static string Hex(byte[] bytes)
        {
            var sb = new StringBuilder(bytes.Length * 2);
            foreach (var b in bytes)
                sb.Append(b.ToString("x2", CultureInfo.InvariantCulture));
            return sb.ToString();
        }
    }
}
