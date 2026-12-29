using System;
using System.Collections.Generic;
using System.Linq;
using Siemens.Engineering.SW.Tags;
using Siemens.Engineering.SW.Types;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>tags.list_tables, tags.list_tags, udt.list.</summary>
    internal static class TagHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            g.Register<PlcParams, ListTablesResult>("tags.list_tables", "tags.list", (p, ctx) => ListTables(ProjectHandlers.Model(session, ctx), p));
            g.Register<ListTagsParams, ListTagsResult>("tags.list_tags", "tags.list", (p, ctx) => ListTags(ProjectHandlers.Model(session, ctx), p));
            g.Register<PlcParams, UdtListResult>("udt.list", "udt.list", (p, ctx) => UdtList(ProjectHandlers.Model(session, ctx), p));
        }

        /// <summary>Tag tables below a tag table group (recursive through user groups), unsorted.</summary>
        public static IEnumerable<(ObjectPath Path, PlcTagTable Table)> WalkTables(PlcTagTableGroup group, ObjectPath basePath)
        {
            foreach (var t in group.TagTables)
                yield return (basePath.Join(t.Name), t);
            foreach (var sub in group.Groups)
                foreach (var x in WalkTables(sub, basePath.Join(sub.Name)))
                    yield return x;
        }

        /// <summary>PLC data types below a type group (recursive through user groups), unsorted.</summary>
        public static IEnumerable<(ObjectPath Path, PlcType Type)> WalkTypes(PlcTypeGroup group, ObjectPath basePath)
        {
            foreach (var t in group.Types)
                yield return (basePath.Join(t.Name), t);
            foreach (var sub in group.Groups)
                foreach (var x in WalkTypes(sub, basePath.Join(sub.Name)))
                    yield return x;
        }

        /// <summary>A timestamp as UTC ISO 8601 (export cache key), null when it cannot be read.</summary>
        private static string Stamp(Func<DateTime> f)
        {
            try { return ProjectHandlers.Iso(f()); }
            catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
        }

        private static ListTablesResult ListTables(ProjectModel m, PlcParams p)
        {
            var plc = m.FindPlc(p.Plc);
            var tables = WalkTables(plc.Software.TagTableGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcTags))
                .Select(x => new TagTableInfo { Path = x.Path, Name = x.Path.Name, TagCount = (uint)Math.Max(0, x.Table.Tags.Count), Modified = Stamp(() => x.Table.ModifiedTimeStamp) });
            return new ListTablesResult { Tables = Sorting.ByPath(tables, t => t.Path) };
        }

        /// <summary>
        /// Tags of one table, sorted by path (= by name), paged; only the page is read in detail:
        /// <c>PlcTag.DataTypeName</c>, <c>LogicalAddress</c> (empty when none), <c>Comment</c> (MultilingualText in the
        /// project editing language, else reference language, else first non-empty).
        /// </summary>
        private static ListTagsResult ListTags(ProjectModel m, ListTagsParams p)
        {
            var node = m.Resolve(p.Table);
            if (node.Kind != NodeKind.TagTable)
                throw WorkerException.WrongKind(p.Table.ToString(), "a tag table", node.ProtocolKind);
            var table = (PlcTagTable)node.Obj;
            var all = new List<(ObjectPath Path, PlcTag Tag)>();
            foreach (var t in table.Tags)
                all.Add((p.Table.Join(t.Name), t));
            var sorted = Sorting.ByPath(all, x => x.Path);
            var page = Paging.Slice(sorted, p.Cursor, p.Limit, out var next);
            var tags = page.Select(x =>
            {
                string comment = null;
                try { comment = m.PickText(x.Tag.Comment); }
                catch (Exception e) when (SessionState.IsOpenness(e)) { }
                return new TagInfo
                {
                    Name = x.Path.Name,
                    Datatype = x.Tag.DataTypeName ?? "",
                    Address = x.Tag.LogicalAddress ?? "",
                    Comment = string.IsNullOrEmpty(comment) ? null : comment,
                };
            }).ToList();
            return new ListTagsResult { Tags = tags, NextCursor = next };
        }

        private static UdtListResult UdtList(ProjectModel m, PlcParams p)
        {
            var plc = m.FindPlc(p.Plc);
            var udts = WalkTypes(plc.Software.TypeGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcDataTypes))
                .Select(x => new UdtInfo { Path = x.Path, Name = x.Path.Name, Modified = Stamp(() => x.Type.ModifiedDate) });
            return new UdtListResult { Udts = Sorting.ByPath(udts, u => u.Path) };
        }
    }
}
