using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;
using System.Threading;
using Siemens.Engineering;
using Siemens.Engineering.HW;
using Siemens.Engineering.HW.Features;
using Siemens.Engineering.SW;
using Siemens.Engineering.SW.Blocks;
using Siemens.Engineering.SW.ExternalSources;
using Siemens.Engineering.SW.Tags;
using Siemens.Engineering.SW.TechnologicalObjects;
using Siemens.Engineering.SW.Types;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    internal enum NodeKind
    {
        Project,
        DevicesFolder,
        Device,
        DeviceItem,
        Plc,
        BlockGroup,
        Block,
        TagGroup,
        TagTable,
        Tag,
        TypeGroup,
        Udt,
        /// <summary>Reached through the generic composition fallback (any named Openness object).</summary>
        Generic,
        /// <summary>A library root (<c>Project library</c>, <c>Global libraries/&lt;name&gt;</c>, M6): children <c>Types</c>, <c>Master copies</c>.</summary>
        Library,
        /// <summary>The virtual <c>Global libraries</c> folder (M6): the open global libraries by name.</summary>
        GlobalLibrariesFolder,
    }

    /// <summary>A resolved object. <see cref="Obj"/> is null only for the virtual <c>Devices</c> folder.</summary>
    internal sealed class Node
    {
        public NodeKind Kind;
        public IEngineeringObject Obj;
        public PlcEntry Plc;

        /// <summary>
        /// Node kind put on the wire (project.tree <c>kind</c>, object.list_children / object.describe <c>type</c>,
        /// WRONG_KIND details): always one of <see cref="NodeKinds.All"/>, see <see cref="NodeKindMap"/>.
        /// </summary>
        public string ProtocolKind => NodeKinds.Checked(NodeKindMap.Of(this));

        /// <summary>Runtime .NET type name, for worker logs only (may be an internal <c>*Impl</c> class): never on the wire.</summary>
        public string DiagnosticTypeName => Kind == NodeKind.DevicesFolder ? NodeKinds.DevicesFolder : Obj?.GetType().Name ?? "null";
    }

    /// <summary>
    /// Explicit map from nodes to the closed node kind vocabulary (docs/worker-protocol.md §4) via <c>is</c> checks
    /// against public Openness types (all listed in coverage/V21.json); anything unmapped is <c>Object</c>.
    /// More derived types are tested first (<c>TechnologicalInstanceDB : InstanceDB</c>).
    /// </summary>
    internal static class NodeKindMap
    {
        public static string Of(Node node)
        {
            if (node.Kind == NodeKind.DevicesFolder)
                return NodeKinds.DevicesFolder;
            return Of(node.Obj);
        }

        public static string Of(object o)
        {
            switch (o)
            {
                case null: return NodeKinds.Object;
                case Siemens.Engineering.Project _: return NodeKinds.Project;
                case Device _: return NodeKinds.Device;
                case DeviceItem _: return NodeKinds.DeviceItem;
                case PlcSoftware _: return NodeKinds.PlcSoftware;
                case PlcBlockSystemGroup _: return NodeKinds.PlcBlockSystemGroup;
                case PlcBlockUserGroup _: return NodeKinds.PlcBlockUserGroup;
                case TechnologicalInstanceDB _: return NodeKinds.TechnologyObject;
                case PlcBlock b: return BlockHandlers.KindOf(b) ?? NodeKinds.Object;
                case PlcTagTableSystemGroup _: return NodeKinds.PlcTagTableSystemGroup;
                case PlcTagTableUserGroup _: return NodeKinds.PlcTagTableUserGroup;
                case PlcTagTable _: return NodeKinds.PlcTagTable;
                case PlcTag _: return NodeKinds.PlcTag;
                case PlcTypeSystemGroup _: return NodeKinds.PlcTypeSystemGroup;
                case PlcTypeUserGroup _: return NodeKinds.PlcTypeUserGroup;
                case PlcType _: return NodeKinds.PlcType;
                case PlcExternalSourceSystemGroup _: return NodeKinds.ExternalSourceGroup;
                case PlcExternalSourceUserGroup _: return NodeKinds.ExternalSourceGroup;
                case PlcExternalSource _: return NodeKinds.ExternalSource;
                case Subnet _: return NodeKinds.Subnet;
                case IoSystem _: return NodeKinds.IoSystem;
                default: return NodeKinds.Object;
            }
        }

        /// <summary>
        /// Element type name for object.describe <c>children[].kind</c>: the declared composition element type if it
        /// is a public Siemens.Engineering type (never an internal <c>*Impl</c>), else <c>Object</c>.
        /// </summary>
        public static string ElementKind(Type t)
        {
            if (t == null)
                return NodeKinds.Object;
            var ok = (t.IsPublic || t.IsNestedPublic)
                && t.Namespace != null
                && (t.Namespace == "Siemens.Engineering" || t.Namespace.StartsWith("Siemens.Engineering.", StringComparison.Ordinal))
                && !t.Name.EndsWith("Impl", StringComparison.Ordinal);
            return ok ? t.Name : NodeKinds.Object;
        }
    }

    internal sealed class Child
    {
        public string Name;
        public Node Node;
        public string Composition;
    }

    internal sealed class PlcEntry
    {
        public string Name;
        public PlcSoftware Software;
        public Device Device;
    }

    /// <summary>
    /// Maps the stable paths of docs/worker-protocol.md section 4 to Openness objects, mirroring the fake
    /// worker's model (crates/tia-fake-worker/src/model.rs):
    /// <list type="bullet">
    /// <item>roots: <c>Project</c>, <c>Devices</c>, then each PLC software by name (first match wins in that order);</item>
    /// <item><c>Devices/&lt;device&gt;/&lt;item&gt;/...</c>: devices of <c>Project.Devices</c>, the ungrouped-devices
    /// group and all device user groups (flattened, first name wins), then <c>DeviceItems</c> by name;</item>
    /// <item><c>&lt;plc&gt;/Program blocks|PLC tags|PLC data types/&lt;group&gt;/.../&lt;object&gt;</c>: system group, user
    /// groups (<c>Groups</c>) first, then blocks / tag tables (/tags) / types;</item>
    /// <item>a segment not found among these model children is looked up in the object's generic Openness
    /// compositions (<c>GetCompositionInfos</c> + <c>GetComposition</c>), matching the element's <c>Name</c> attribute.</item>
    /// </list>
    /// System block/type groups (<c>SystemBlockGroups</c>, <c>SystemTypeGroups</c>) are not part of the model yet.
    /// One instance per request: Openness objects are re-read every time (never cached across requests).
    /// </summary>
    internal sealed class ProjectModel
    {
        public const string Project = "Project";
        public const string Devices = "Devices";
        public const string ProgramBlocks = "Program blocks";
        public const string PlcTags = "PLC tags";
        public const string PlcDataTypes = "PLC data types";
        /// <summary>M6 library roots (resolvable paths only; not listed by <c>project.tree</c>).</summary>
        public const string ProjectLibrary = "Project library";
        public const string GlobalLibraries = "Global libraries";
        public const string LibTypes = "Types";
        public const string LibMasterCopies = "Master copies";

        /// <summary>Upper bound for generic composition enumeration (keeps output bounded).</summary>
        public const int MaxGenericChildren = 5000;

        private readonly Siemens.Engineering.Project _project;
        private readonly CancellationToken _token;
        private readonly WorkerLog _log;
        private List<Device> _devices;
        private List<PlcEntry> _plcs;
        private bool _languagesRead;
        private Language _editing;
        private Language _reference;

        public ProjectModel(Siemens.Engineering.Project project, CancellationToken token, WorkerLog log)
        {
            _project = project;
            _token = token;
            _log = log;
        }

        public Siemens.Engineering.Project ProjectObject => _project;

        /// <summary>The TIA Portal instance (global libraries, M6); null in contexts without a session.</summary>
        public TiaPortal Portal { get; set; }

        // --------------------------------------------------------------------------------------------
        // Devices and PLC software

        public IReadOnlyList<Device> DevicesList
        {
            get
            {
                if (_devices != null)
                    return _devices;
                var list = new List<Device>();
                var seen = new HashSet<string>(StringComparer.Ordinal);
                void Add(DeviceComposition c)
                {
                    foreach (var d in c)
                    {
                        _token.ThrowIfCancellationRequested();
                        var name = d.Name;
                        if (seen.Add(name))
                            list.Add(d);
                    }
                }
                void Groups(DeviceUserGroupComposition groups)
                {
                    foreach (var g in groups)
                    {
                        Add(g.Devices);
                        Groups(g.Groups);
                    }
                }
                Add(_project.Devices);
                try
                {
                    Add(_project.UngroupedDevicesGroup.Devices);
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    _log.Warn("reading UngroupedDevicesGroup failed: " + e.Message);
                }
                Groups(_project.DeviceGroups);
                _devices = list;
                return list;
            }
        }

        /// <summary>Every PLC software (device items with a <c>SoftwareContainer</c> holding a <c>PlcSoftware</c>), first name wins.</summary>
        public IReadOnlyList<PlcEntry> Plcs
        {
            get
            {
                if (_plcs != null)
                    return _plcs;
                var list = new List<PlcEntry>();
                var seen = new HashSet<string>(StringComparer.Ordinal);
                void Walk(Device device, DeviceItemComposition items)
                {
                    foreach (var item in items)
                    {
                        _token.ThrowIfCancellationRequested();
                        var sw = item.GetService<SoftwareContainer>()?.Software as PlcSoftware;
                        if (sw != null)
                        {
                            var name = sw.Name;
                            if (seen.Add(name))
                                list.Add(new PlcEntry { Name = name, Software = sw, Device = device });
                            else
                                _log.Warn("duplicate PLC software name `" + name + "` ignored");
                            continue; // a CPU never hosts another PLC software below it
                        }
                        Walk(device, item.DeviceItems);
                    }
                }
                foreach (var d in DevicesList)
                    Walk(d, d.DeviceItems);
                _plcs = list;
                return list;
            }
        }

        public PlcEntry FindPlc(string name) =>
            Plcs.FirstOrDefault(p => string.Equals(p.Name, name, StringComparison.Ordinal))
            ?? throw WorkerException.NotFound(name);

        // --------------------------------------------------------------------------------------------
        // Navigation

        public Node ProjectNode => new Node { Kind = NodeKind.Project, Obj = _project };

        /// <summary>Objects addressable by a path's first segment.</summary>
        public List<Child> TopChildren(bool withProject)
        {
            var v = new List<Child>();
            if (withProject)
                v.Add(new Child { Name = Project, Node = ProjectNode, Composition = "" });
            v.Add(new Child { Name = Devices, Node = new Node { Kind = NodeKind.DevicesFolder }, Composition = "" });
            foreach (var p in Plcs)
                v.Add(new Child { Name = p.Name, Node = new Node { Kind = NodeKind.Plc, Obj = p.Software, Plc = p }, Composition = "" });
            return v;
        }

        /// <summary>Direct (model) children; for generic nodes the named elements of all compositions.</summary>
        public List<Child> Children(Node node)
        {
            _token.ThrowIfCancellationRequested();
            var v = new List<Child>();
            switch (node.Kind)
            {
                case NodeKind.Project:
                case NodeKind.DevicesFolder:
                    foreach (var d in DevicesList)
                        v.Add(C(d.Name, NodeKind.Device, d, null, "Devices"));
                    break;
                case NodeKind.Device:
                case NodeKind.DeviceItem:
                    foreach (var it in ((HardwareObject)node.Obj).DeviceItems)
                        v.Add(C(it.Name, NodeKind.DeviceItem, it, null, "DeviceItems"));
                    break;
                case NodeKind.Plc:
                {
                    var sw = node.Plc.Software;
                    v.Add(C(ProgramBlocks, NodeKind.BlockGroup, sw.BlockGroup, node.Plc, "BlockGroup"));
                    v.Add(C(PlcTags, NodeKind.TagGroup, sw.TagTableGroup, node.Plc, "TagTableGroup"));
                    v.Add(C(PlcDataTypes, NodeKind.TypeGroup, sw.TypeGroup, node.Plc, "TypeGroup"));
                    break;
                }
                case NodeKind.BlockGroup:
                {
                    var g = (PlcBlockGroup)node.Obj;
                    foreach (var sub in g.Groups)
                        v.Add(C(sub.Name, NodeKind.BlockGroup, sub, node.Plc, "Groups"));
                    foreach (var b in g.Blocks)
                        v.Add(C(b.Name, NodeKind.Block, b, node.Plc, "Blocks"));
                    break;
                }
                case NodeKind.TagGroup:
                {
                    var g = (PlcTagTableGroup)node.Obj;
                    foreach (var sub in g.Groups)
                        v.Add(C(sub.Name, NodeKind.TagGroup, sub, node.Plc, "Groups"));
                    foreach (var t in g.TagTables)
                        v.Add(C(t.Name, NodeKind.TagTable, t, node.Plc, "TagTables"));
                    break;
                }
                case NodeKind.TagTable:
                    foreach (var t in ((PlcTagTable)node.Obj).Tags)
                        v.Add(C(t.Name, NodeKind.Tag, t, node.Plc, "Tags"));
                    break;
                case NodeKind.TypeGroup:
                {
                    var g = (PlcTypeGroup)node.Obj;
                    foreach (var sub in g.Groups)
                        v.Add(C(sub.Name, NodeKind.TypeGroup, sub, node.Plc, "Groups"));
                    foreach (var t in g.Types)
                        v.Add(C(t.Name, NodeKind.Udt, t, node.Plc, "Types"));
                    break;
                }
                case NodeKind.Generic:
                    return GenericChildren(node, null);
                case NodeKind.Library:
                {
                    var lib = (Siemens.Engineering.Library.ILibrary)node.Obj;
                    v.Add(C(LibTypes, NodeKind.Generic, lib.TypeFolder, null, "TypeFolder"));
                    v.Add(C(LibMasterCopies, NodeKind.Generic, lib.MasterCopyFolder, null, "MasterCopyFolder"));
                    break;
                }
                case NodeKind.GlobalLibrariesFolder:
                    if (Portal != null)
                        foreach (var g in Portal.GlobalLibraries)
                            v.Add(C(g.Name, NodeKind.Library, g, null, "GlobalLibraries"));
                    break;
            }
            return v;
        }

        /// <summary>Cheap emptiness check (Count instead of enumerating).</summary>
        public bool HasChildren(Node node)
        {
            switch (node.Kind)
            {
                case NodeKind.Project:
                case NodeKind.DevicesFolder:
                    return DevicesList.Count > 0;
                case NodeKind.Device:
                case NodeKind.DeviceItem:
                    return ((HardwareObject)node.Obj).DeviceItems.Count > 0;
                case NodeKind.Plc:
                    return true;
                case NodeKind.BlockGroup:
                {
                    var g = (PlcBlockGroup)node.Obj;
                    return g.Groups.Count > 0 || g.Blocks.Count > 0;
                }
                case NodeKind.TagGroup:
                {
                    var g = (PlcTagTableGroup)node.Obj;
                    return g.Groups.Count > 0 || g.TagTables.Count > 0;
                }
                case NodeKind.TagTable:
                    return ((PlcTagTable)node.Obj).Tags.Count > 0;
                case NodeKind.TypeGroup:
                {
                    var g = (PlcTypeGroup)node.Obj;
                    return g.Groups.Count > 0 || g.Types.Count > 0;
                }
                default:
                    return false;
            }
        }

        /// <summary>Model compositions of a node: (composition name, element type name).</summary>
        public static IReadOnlyList<(string Name, string Kind)> ModelCompositions(Node node)
        {
            switch (node.Kind)
            {
                case NodeKind.Project:
                case NodeKind.DevicesFolder:
                    return new[] { ("Devices", "Device") };
                case NodeKind.Device:
                case NodeKind.DeviceItem:
                    return new[] { ("DeviceItems", "DeviceItem") };
                case NodeKind.Plc:
                    return new[]
                    {
                        ("BlockGroup", "PlcBlockSystemGroup"),
                        ("TagTableGroup", "PlcTagTableSystemGroup"),
                        ("TypeGroup", "PlcTypeSystemGroup"),
                    };
                case NodeKind.BlockGroup:
                    return new[] { ("Blocks", "PlcBlock"), ("Groups", "PlcBlockUserGroup") };
                case NodeKind.TagGroup:
                    return new[] { ("Groups", "PlcTagTableUserGroup"), ("TagTables", "PlcTagTable") };
                case NodeKind.TagTable:
                    return new[] { ("Tags", "PlcTag") };
                case NodeKind.TypeGroup:
                    return new[] { ("Groups", "PlcTypeUserGroup"), ("Types", "PlcType") };
                case NodeKind.Library:
                    return new[] { ("MasterCopyFolder", "MasterCopySystemFolder"), ("TypeFolder", "LibraryTypeSystemFolder") };
                case NodeKind.GlobalLibrariesFolder:
                    return new[] { ("GlobalLibraries", "GlobalLibrary") };
                default:
                    return Array.Empty<(string, string)>();
            }
        }

        /// <summary>Resolves a path; NOT_FOUND (path in details) if any segment is missing.</summary>
        public Node Resolve(ObjectPath path)
        {
            var segs = path.Segments;
            var first = TopChildren(true).FirstOrDefault(c => c.Name == segs[0]);
            var node = first?.Node ?? LibraryRoot(segs[0]) ?? throw WorkerException.NotFound(path.ToString());
            for (var i = 1; i < segs.Count; i++)
            {
                var seg = segs[i];
                var next = Children(node).FirstOrDefault(c => string.Equals(c.Name, seg, StringComparison.Ordinal));
                if (next == null && node.Kind != NodeKind.Generic && node.Obj != null)
                    next = GenericChildren(node, null).FirstOrDefault(c => string.Equals(c.Name, seg, StringComparison.Ordinal));
                if (next == null)
                    throw WorkerException.NotFound(path.ToString());
                node = next.Node;
            }
            return node;
        }

        /// <summary>M6 library roots: <c>Project library</c> and the virtual <c>Global libraries</c> folder (null otherwise).</summary>
        private Node LibraryRoot(string segment)
        {
            if (segment == ProjectLibrary)
                return new Node { Kind = NodeKind.Library, Obj = _project.ProjectLibrary };
            if (segment == GlobalLibraries)
                return new Node { Kind = NodeKind.GlobalLibrariesFolder };
            return null;
        }

        /// <summary>Stable path of a device, device item, block or PLC data type (best effort, null otherwise).</summary>
        public ObjectPath PathOf(IEngineeringObject o)
        {
            try
            {
                if (o is Device || o is DeviceItem)
                    return HwHandlers.PathOf(o);
                if (o is PlcBlock || o is PlcType)
                    foreach (var p in Plcs)
                    {
                        var path = WriteSupport.PathOf(p, o);
                        if (path != null)
                            return path;
                    }
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                _log.Warn("path of " + o.GetType().Name + " failed: " + e.Message);
            }
            return null;
        }

        // --------------------------------------------------------------------------------------------
        // Generic compositions (Openness reflection API)

        /// <summary>Composition names of an object (GetCompositionInfos), sorted; empty for the virtual folder.</summary>
        public static List<(string Name, string Kind)> GenericCompositions(Node node)
        {
            var list = new List<(string, string)>();
            if (node.Obj == null)
                return list;
            foreach (var info in node.Obj.GetCompositionInfos())
                list.Add((info.Name, ElementTypeName(info.Type)));
            return list.OrderBy(x => x.Item1, StringComparer.Ordinal).ToList();
        }

        /// <summary>Named elements of one composition (or all compositions), as generic nodes.</summary>
        public List<Child> GenericChildren(Node node, string composition)
        {
            var v = new List<Child>();
            if (node.Obj == null)
                return v;
            foreach (var (name, _) in GenericCompositions(node))
            {
                if (composition != null && name != composition)
                    continue;
                IEngineeringCompositionOrObject target;
                try
                {
                    target = node.Obj.GetComposition(name);
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    _log.Warn("GetComposition(`" + name + "`) failed on " + node.DiagnosticTypeName + ": " + e.Message);
                    continue;
                }
                IEnumerable elements = target as IEngineeringComposition;
                if (elements == null && target is IEngineeringObject single)
                    elements = new[] { single };
                if (elements == null)
                    continue;
                foreach (var o in elements)
                {
                    _token.ThrowIfCancellationRequested();
                    if (!(o is IEngineeringObject eo))
                        continue;
                    var childName = TryName(eo) ?? TryVersionName(eo);
                    if (string.IsNullOrEmpty(childName))
                        continue; // not addressable without an index
                    v.Add(new Child { Name = childName, Node = new Node { Kind = NodeKind.Generic, Obj = eo, Plc = node.Plc }, Composition = name });
                    if (v.Count >= MaxGenericChildren)
                    {
                        _log.Warn("generic children of " + node.DiagnosticTypeName + " truncated at " + MaxGenericChildren);
                        return v;
                    }
                }
            }
            return v;
        }

        /// <summary>Name of an unnamed library type version: its <c>VersionNumber</c> (e.g. <c>0.0.1</c>), M6.</summary>
        public static string TryVersionName(IEngineeringObject o)
        {
            try
            {
                return o.GetAttributeInfos().Any(i => i.Name == "VersionNumber") ? o.GetAttribute("VersionNumber")?.ToString() : null;
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                return null;
            }
        }

        /// <summary>The <c>Name</c> attribute, or null if the object has none.</summary>
        public static string TryName(IEngineeringObject o)
        {
            try
            {
                return o.GetAttribute("Name") as string;
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                return null;
            }
        }

        /// <summary>
        /// Element type of a composition type (<c>IEnumerable&lt;T&gt;</c>), else the type itself, as a public
        /// Siemens.Engineering type name or <c>Object</c> (<see cref="NodeKindMap.ElementKind"/>).
        /// </summary>
        public static string ElementTypeName(Type t)
        {
            if (t == null)
                return NodeKinds.Object;
            var en = t.GetInterfaces().FirstOrDefault(i => i.IsGenericType && i.GetGenericTypeDefinition() == typeof(IEnumerable<>));
            return NodeKindMap.ElementKind(en != null ? en.GetGenericArguments()[0] : t);
        }

        private static Child C(string name, NodeKind kind, IEngineeringObject obj, PlcEntry plc, string composition) =>
            new Child { Name = name, Node = new Node { Kind = kind, Obj = obj, Plc = plc }, Composition = composition };

        // --------------------------------------------------------------------------------------------
        // Multilingual texts

        private void ReadLanguages()
        {
            if (_languagesRead)
                return;
            _languagesRead = true;
            try
            {
                var ls = _project.LanguageSettings;
                _editing = ls.EditingLanguage;
                _reference = ls.ReferenceLanguage;
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                _log.Warn("reading project language settings failed: " + e.Message);
            }
        }

        /// <summary>Culture name of the project editing language (e.g. <c>en-US</c>), or null.</summary>
        public string EditingCulture
        {
            get
            {
                ReadLanguages();
                try { return _editing?.Culture?.Name; }
                catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
            }
        }

        /// <summary>Text of the project editing language item (null when there is no such item).</summary>
        public string EditingText(MultilingualText text)
        {
            if (text == null)
                return null;
            ReadLanguages();
            return _editing == null ? null : text.Items.Find(_editing)?.Text;
        }

        /// <summary>
        /// Writes <paramref name="value"/> into the project editing language item of <paramref name="text"/>
        /// (<c>MultilingualText.Items.Find(Language).Text</c>). Other languages are left as they are.
        /// VALIDATION_FAILED when the project has no editing language item for this text.
        /// </summary>
        public void SetEditingText(MultilingualText text, string value, string what)
        {
            var item = EditingItem(text, what);
            item.Text = value ?? "";
        }

        /// <summary>Checks (without writing) that <see cref="SetEditingText"/> can work on <paramref name="text"/>.</summary>
        public void RequireEditingItem(MultilingualText text, string what) => EditingItem(text, what);

        private MultilingualTextItem EditingItem(MultilingualText text, string what)
        {
            ReadLanguages();
            if (text == null || _editing == null)
                throw WorkerException.Validation("cannot write the " + what + ": the project editing language is unknown");
            var item = text.Items.Find(_editing);
            if (item == null)
                throw WorkerException.Validation("cannot write the " + what + ": no text item for the editing language " + (EditingCulture ?? "?"));
            return item;
        }

        /// <summary>Text in the editing language, else the reference language, else the first non-empty text by culture.</summary>
        public string PickText(MultilingualText text)
        {
            if (text == null)
                return null;
            ReadLanguages();
            foreach (var lang in new[] { _editing, _reference })
            {
                if (lang == null)
                    continue;
                var s = text.Items.Find(lang)?.Text;
                if (!string.IsNullOrEmpty(s))
                    return s;
            }
            return text.Items
                .Select(i => new { Culture = i.Language?.Culture?.Name ?? "", i.Text })
                .Where(i => !string.IsNullOrEmpty(i.Text))
                .OrderBy(i => i.Culture, StringComparer.Ordinal)
                .Select(i => i.Text)
                .FirstOrDefault();
        }
    }
}
