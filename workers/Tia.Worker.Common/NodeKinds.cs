using System;
using System.Collections.Generic;

namespace Tia.Worker.Common
{
    /// <summary>
    /// Closed node kind vocabulary (docs/worker-protocol.md §4, <c>tia_protocol::NODE_KINDS</c>): the only values
    /// allowed in <c>project.tree</c> <c>kind</c>, <c>object.list_children</c> <c>type</c> and
    /// <c>object.describe</c> <c>type</c>. Stable strings owned by tia-mcp, never runtime .NET type names.
    /// </summary>
    public static class NodeKinds
    {
        public const string Project = "Project";
        public const string DevicesFolder = "DevicesFolder";
        public const string Device = "Device";
        public const string DeviceItem = "DeviceItem";
        public const string PlcSoftware = "PlcSoftware";
        public const string PlcBlockSystemGroup = "PlcBlockSystemGroup";
        public const string PlcBlockUserGroup = "PlcBlockUserGroup";
        public const string PlcTagTableSystemGroup = "PlcTagTableSystemGroup";
        public const string PlcTagTableUserGroup = "PlcTagTableUserGroup";
        public const string PlcTagTable = "PlcTagTable";
        public const string PlcTag = "PlcTag";
        public const string PlcTypeSystemGroup = "PlcTypeSystemGroup";
        public const string PlcTypeUserGroup = "PlcTypeUserGroup";
        public const string PlcType = "PlcType";
        public const string ExternalSourceGroup = "ExternalSourceGroup";
        public const string ExternalSource = "ExternalSource";
        public const string TechnologyObject = "TechnologyObject";
        public const string Subnet = "Subnet";
        public const string IoSystem = "IoSystem";
        public const string Object = "Object";

        /// <summary>Every allowed kind (block kinds included), same order as the protocol doc.</summary>
        public static readonly IReadOnlyCollection<string> All = new HashSet<string>(StringComparer.Ordinal)
        {
            Project, DevicesFolder, Device, DeviceItem, PlcSoftware, PlcBlockSystemGroup, PlcBlockUserGroup,
            BlockKinds.Ob, BlockKinds.Fb, BlockKinds.Fc, BlockKinds.GlobalDb, BlockKinds.InstanceDb, BlockKinds.ArrayDb,
            PlcTagTableSystemGroup, PlcTagTableUserGroup, PlcTagTable, PlcTag, PlcTypeSystemGroup, PlcTypeUserGroup,
            PlcType, ExternalSourceGroup, ExternalSource, TechnologyObject, Subnet, IoSystem, Object,
        };

        public static bool IsAllowed(string kind) => kind != null && ((HashSet<string>)All).Contains(kind);

        /// <summary>
        /// Guard for every kind put on the wire: a value outside the vocabulary is a worker bug. Debug builds
        /// throw (surfaces as INTERNAL in tests); Release builds degrade to <see cref="Object"/>.
        /// </summary>
        public static string Checked(string kind)
        {
            if (IsAllowed(kind))
                return kind;
#if DEBUG
            throw new InvalidOperationException("node kind `" + (kind ?? "<null>") + "` is outside the closed vocabulary (worker-protocol.md §4)");
#else
            return Object;
#endif
        }
    }
}
