using System;
using System.Collections.Generic;
using System.Linq;
using Siemens.Engineering;
using Siemens.Engineering.CrossReference;
using Siemens.Engineering.SW.Blocks;
using Siemens.Engineering.SW.Tags;
using Siemens.Engineering.SW.Types;
using Tia.Worker.Handlers.Compat;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// <c>xref.tag_usages</c> through the Openness cross-reference service (help: "Accessing Cross Reference Service
    /// on Step7", "Getting Cross References for Step7"; PlcTag is listed as supported):
    /// <c>PlcTag.GetService&lt;CrossReferenceService&gt;()</c> -> <c>GetCrossReferences(CrossReferenceFilter.AllObjects)</c>
    /// -> <c>CrossReferenceResult.Sources</c> (one source: the tag) -> <c>SourceObject.References</c>
    /// (<c>ReferenceObject.Path/Name/UnderlyingObject</c>) -> <c>ReferenceObject.Locations</c>
    /// (<c>Location.Name/ReferenceLocation/Access</c>).
    /// One usage per location (a reference without locations yields one usage without location). References whose
    /// underlying object is the tag itself or a tag table, and locations with <c>Access.Declaration</c>, are the
    /// tag's own declaration and are skipped. If the service is not offered (null) the result is
    /// <c>source:"unavailable"</c> with no usages; usages are never invented.
    /// </summary>
    internal static class XrefHandlers
    {
        /// <summary>Upper bound for usages (bounded output).</summary>
        public const int MaxUsages = 2000;

        public static void Register(Guard g, SessionState session)
        {
            g.Register<TagUsagesParams, TagUsagesResult>("xref.tag_usages", "xref.tag_usages",
                (p, ctx) => TagUsages(ProjectHandlers.Model(session, ctx), session.Log, p));
            g.Register<XrefParams, XrefResult>("xref.references", "xref.references",
                (p, ctx) => References(ProjectHandlers.Model(session, ctx), session.Log, p));
        }

        private static TagUsagesResult TagUsages(ProjectModel m, WorkerLog log, TagUsagesParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out var node);
            var tag = table.Tags.Find(p.Name) ?? throw WorkerException.NotFound(p.Table.Join(p.Name).ToString());
            var service = tag.GetService<CrossReferenceService>();
            if (service == null)
            {
                log.Warn("no CrossReferenceService on tag `" + p.Table.Join(p.Name) + "`");
                return new TagUsagesResult { Source = XrefSources.Unavailable };
            }
            var result = service.GetCrossReferences(CrossReferenceFilter.AllObjects);
            var usages = new List<TagUsage>();
            foreach (var source in result.Sources)
            {
                foreach (var reference in source.References)
                {
                    var target = SafeUnderlying(reference);
                    if (target is PlcTag || target is PlcTagTable)
                        continue;
                    var path = target != null ? WriteSupport.PathOf(node.Plc, target)?.ToString() : null;
                    if (path == null)
                        path = reference.Path ?? reference.Name ?? "";
                    var any = false;
                    foreach (var loc in reference.Locations)
                    {
                        if (loc.Access == Access.Declaration)
                            continue;
                        any = true;
                        var where = !string.IsNullOrEmpty(loc.ReferenceLocation) ? loc.ReferenceLocation : loc.Name;
                        usages.Add(new TagUsage { Path = path, Location = string.IsNullOrEmpty(where) ? null : where });
                    }
                    if (!any && reference.Locations.Count == 0)
                        usages.Add(new TagUsage { Path = path });
                    if (usages.Count >= MaxUsages)
                        break;
                }
            }
            var sorted = usages
                .OrderBy(u => u.Path, CodePointComparer.Instance)
                .ThenBy(u => u.Location ?? "", CodePointComparer.Instance)
                .Take(MaxUsages)
                .ToList();
            return new TagUsagesResult { Usages = sorted, Source = XrefSources.Openness };
        }


        // ----------------------------------------------------------------------------------------------------
        // xref.references (ADR-0028)

        /// <summary>Upper bound of <c>xref.references</c> items (bounded output; protocol XREF_MAX_ITEMS).</summary>
        public const int MaxReferenceItems = 5000;

        private static XrefResult References(ProjectModel m, WorkerLog log, XrefParams p)
        {
            var plc = m.FindPlc(p.Plc);
            var max = Math.Max(1, Math.Min(p.MaxItems ?? MaxReferenceItems, MaxReferenceItems));
            var (path, obj, blockKind) = ResolveTarget(m, plc, p);
            var source = CompatLayer.Current.CrossReferences.Get(obj);
            var result = new XrefResult
            {
                Source = XrefSources.Openness,
                Path = path.ToString(),
                BlockKind = blockKind,
                InstanceOf = obj is PlcBlock pb && blockKind == BlockKinds.InstanceDb ? BlockHandlers.InstanceOfOf(pb) : null,
            };
            if (source == null)
            {
                log.Warn("no CrossReferenceService on `" + path + "`");
                result.Source = XrefSources.Unavailable;
                return result;
            }

            // The member asked for: down the children, one name per level.
            var start = source;
            var startMember = (string)null;
            if (!string.IsNullOrWhiteSpace(p.Member))
            {
                foreach (var part in MemberParts(p.Member))
                {
                    var children = start.Children().ToList();
                    var hit = children.FirstOrDefault(c => MemberName(c.Name) == part)
                        ?? children.FirstOrDefault(c => string.Equals(MemberName(c.Name), part, StringComparison.OrdinalIgnoreCase));
                    if (hit == null)
                    {
                        result.UnmatchedMember = part;
                        result.Available = children.Take(50).Select(c => c.Name ?? "").ToList();
                        result.Object = ObjectOf(start);
                        return result;
                    }
                    start = hit;
                    startMember = startMember == null ? MemberName(hit.Name) : startMember + "." + MemberName(hit.Name);
                }
            }
            result.Object = ObjectOf(start);
            var isCodeBlock = blockKind == BlockKinds.Ob || blockKind == BlockKinds.Fb || blockKind == BlockKinds.Fc;
            var depth = p.Depth ?? (isCodeBlock && startMember == null ? 0 : int.MaxValue);

            var paths = new ReferencePaths(plc);
            var items = new List<XrefItem>();
            var seen = 0;
            var truncated = false;

            void Walk(XrefSourceNode node, string member, int level)
            {
                if (truncated)
                    return;
                foreach (var r in node.References())
                {
                    var objPath = paths.Of(r.Underlying, r.Name)?.ToString();
                    XrefItem Item() => new XrefItem
                    {
                        Member = member,
                        MemberAddress = member != null ? Blank(node.Address) : null,
                        Object = objPath,
                        Name = r.Name ?? "",
                        TypeName = Blank(r.TypeName),
                        TiaPath = Blank(r.Path),
                        ObjectAddress = Blank(r.Address),
                        Device = Blank(r.Device),
                    };
                    var locations = r.Locations.Count == 0 ? new List<XrefLocationNode> { null } : r.Locations;
                    foreach (var l in locations)
                    {
                        seen++;
                        if (items.Count >= max)
                        {
                            truncated = true;
                            return;
                        }
                        var it = Item();
                        if (l != null)
                        {
                            it.Location = Blank(l.ReferenceLocation);
                            it.LocationName = Blank(l.Name);
                            it.Access = l.Access;
                            it.ReferenceType = l.ReferenceType;
                            it.ReferencedAs = Blank(l.ReferencedAsName);
                            it.Address = Blank(l.Address);
                            it.LocationType = Blank(l.TypeName);
                        }
                        items.Add(it);
                    }
                }
                if (level >= depth)
                    return;
                foreach (var c in node.Children())
                {
                    var name = MemberName(c.Name);
                    Walk(c, member == null ? name : member + "." + name, level + 1);
                    if (truncated)
                        return;
                }
            }

            Walk(start, startMember, 0);
            result.Items = items
                .OrderBy(i => i.Member ?? "", CodePointComparer.Instance)
                .ThenBy(i => i.Object ?? i.Name ?? "", CodePointComparer.Instance)
                .ThenBy(i => i.Location ?? "", CodePointComparer.Instance)
                .ThenBy(i => i.Access ?? "", CodePointComparer.Instance)
                .ToList();
            result.Total = seen;
            result.Truncated = truncated;
            return result;
        }

        private static (ObjectPath Path, IEngineeringServiceProvider Obj, string BlockKind) ResolveTarget(ProjectModel m, PlcEntry plc, XrefParams p)
        {
            switch (p.Kind)
            {
                case XrefTargetKinds.Block:
                {
                    var all = BlockHandlers.WalkBlocks(plc.Software.BlockGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.ProgramBlocks)).ToList();
                    var hit = all.FirstOrDefault(x => x.Block.Name == p.Name);
                    if (hit.Block == null)
                        hit = all.FirstOrDefault(x => string.Equals(x.Block.Name, p.Name, StringComparison.OrdinalIgnoreCase));
                    if (hit.Block == null)
                        throw WorkerException.NotFound(ObjectPath.FromSegments(plc.Name, ProjectModel.ProgramBlocks, p.Name).ToString());
                    return (hit.Path, hit.Block, BlockHandlers.KindOf(hit.Block));
                }
                case XrefTargetKinds.Udt:
                {
                    var all = TagHandlers.WalkTypes(plc.Software.TypeGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcDataTypes)).ToList();
                    var hit = all.FirstOrDefault(x => x.Type.Name == p.Name);
                    if (hit.Type == null)
                        hit = all.FirstOrDefault(x => string.Equals(x.Type.Name, p.Name, StringComparison.OrdinalIgnoreCase));
                    if (hit.Type == null)
                        throw WorkerException.NotFound(ObjectPath.FromSegments(plc.Name, ProjectModel.PlcDataTypes, p.Name).ToString());
                    return (hit.Path, hit.Type, null);
                }
                case XrefTargetKinds.Tag:
                {
                    var tables = p.Table != null
                        ? new List<(ObjectPath Path, PlcTagTable Table)> { (p.Table, WriteSupport.ResolveTable(m, p.Table, out _)) }
                        : TagHandlers.WalkTables(plc.Software.TagTableGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcTags)).ToList();
                    foreach (var exact in new[] { true, false })
                        foreach (var (tp, table) in tables)
                        {
                            var tag = exact
                                ? table.Tags.Find(p.Name)
                                : table.Tags.FirstOrDefault(t => string.Equals(t.Name, p.Name, StringComparison.OrdinalIgnoreCase));
                            if (tag != null)
                                return (tp.Join(tag.Name), tag, null);
                        }
                    throw WorkerException.NotFound((p.Table ?? ObjectPath.FromSegments(plc.Name, ProjectModel.PlcTags)).Join(p.Name).ToString());
                }
                default:
                    throw new WorkerException(TiaCodes.ValidationFailed, "kind must be block, udt or tag, not `" + p.Kind + "`");
            }
        }

        private static XrefObject ObjectOf(XrefSourceNode s) => new XrefObject
        {
            Name = s.Name ?? "",
            TypeName = Blank(s.TypeName),
            Address = Blank(s.Address),
            TiaPath = Blank(s.Path),
            Device = Blank(s.Device),
        };

        private static string Blank(string s) => string.IsNullOrEmpty(s) ? null : s;

        /// <summary><c>a."b c"[1].d</c> -> <c>a</c>, <c>b c</c>, <c>d</c> (quotes and array indexes dropped).</summary>
        internal static List<string> MemberParts(string member)
        {
            var parts = new List<string>();
            var cur = new System.Text.StringBuilder();
            var quoted = false;
            var depth = 0;
            foreach (var c in member)
            {
                if (c == '"' && depth == 0) { quoted = !quoted; continue; }
                if (!quoted && c == '[') { depth++; continue; }
                if (!quoted && c == ']') { depth = Math.Max(0, depth - 1); continue; }
                if (depth > 0) continue;
                if (!quoted && c == '.') { parts.Add(cur.ToString().Trim()); cur.Clear(); continue; }
                cur.Append(c);
            }
            parts.Add(cur.ToString().Trim());
            return parts.Where(x => x.Length > 0).ToList();
        }

        /// <summary>The member name of a source object: its last part, without quotes and array indexes.</summary>
        internal static string MemberName(string name)
        {
            var parts = MemberParts(name ?? "");
            return parts.Count == 0 ? (name ?? "") : parts[parts.Count - 1];
        }

        /// <summary>Stable paths of referencing objects (blocks, PLC data types, tags), walked once per request.</summary>
        private sealed class ReferencePaths
        {
            private readonly PlcEntry _plc;
            private Dictionary<string, ObjectPath> _blocks;
            private Dictionary<string, ObjectPath> _types;
            private Dictionary<string, ObjectPath> _tags;

            public ReferencePaths(PlcEntry plc) { _plc = plc; }

            public ObjectPath Of(IEngineeringObject underlying, string name)
            {
                if (string.IsNullOrEmpty(name))
                    return null;
                switch (underlying)
                {
                    case PlcBlock _: return Lookup(Blocks(), name);
                    case PlcType _: return Lookup(Types(), name);
                    case PlcTag _: return Lookup(Tags(), name);
                    case null: return Lookup(Blocks(), name) ?? Lookup(Types(), name);
                    default: return null;
                }
            }

            private static ObjectPath Lookup(Dictionary<string, ObjectPath> d, string name) =>
                d.TryGetValue(name, out var p) ? p : null;

            private Dictionary<string, ObjectPath> Blocks() => _blocks ?? (_blocks = Map(
                BlockHandlers.WalkBlocks(_plc.Software.BlockGroup, ObjectPath.FromSegments(_plc.Name, ProjectModel.ProgramBlocks))
                    .Select(x => (x.Block.Name, x.Path))));

            private Dictionary<string, ObjectPath> Types() => _types ?? (_types = Map(
                TagHandlers.WalkTypes(_plc.Software.TypeGroup, ObjectPath.FromSegments(_plc.Name, ProjectModel.PlcDataTypes))
                    .Select(x => (x.Type.Name, x.Path))));

            private Dictionary<string, ObjectPath> Tags() => _tags ?? (_tags = Map(
                TagHandlers.WalkTables(_plc.Software.TagTableGroup, ObjectPath.FromSegments(_plc.Name, ProjectModel.PlcTags))
                    .SelectMany(x => x.Table.Tags.Select(t => (t.Name, x.Path.Join(t.Name))))));

            private static Dictionary<string, ObjectPath> Map(IEnumerable<(string Name, ObjectPath Path)> items)
            {
                var d = new Dictionary<string, ObjectPath>(StringComparer.OrdinalIgnoreCase);
                foreach (var (n, p) in items)
                    if (!d.ContainsKey(n))
                        d[n] = p;
                return d;
            }
        }
        private static IEngineeringObject SafeUnderlying(ReferenceObject r)
        {
            try { return r.UnderlyingObject; }
            catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
        }
    }
}
