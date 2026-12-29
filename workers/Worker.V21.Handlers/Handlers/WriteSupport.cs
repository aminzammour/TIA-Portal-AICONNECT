using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text.RegularExpressions;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Siemens.Engineering.Compiler;
using Siemens.Engineering.SW.Blocks;
using Siemens.Engineering.SW.Tags;
using Siemens.Engineering.SW.Types;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Shared pieces of the M2 write handlers (docs/worker-protocol.md section 6.1): name checks, resolution of
    /// tables/groups, PLC-wide name lookups, compile result flattening. Every Openness member used here is listed
    /// in coverage/V21.json.
    /// </summary>
    internal static class WriteSupport
    {
        /// <summary>Upper bound for listed compile messages (bounded output; <see cref="CompileMessageSelector"/>).</summary>
        public const uint MaxCompileMessages = CompileMessageSelector.MaxMessages;

        // --------------------------------------------------------------------------------------------
        // Names

        /// <summary>
        /// Minimal, version-independent name check (TIA applies its own rules on top): non-empty, no leading or
        /// trailing white space, no control characters, no path separator. VALIDATION_FAILED.
        /// </summary>
        public static void ValidateName(string name, string what)
        {
            if (string.IsNullOrEmpty(name) || name.Trim().Length != name.Length || name.Any(char.IsControl) ||
                name.IndexOf('/') >= 0 || name.IndexOf('\\') >= 0)
                throw WorkerException.Validation("invalid " + what + " name `" + name + "`", null, new JObject { ["name"] = name });
        }

        public static WorkerException AlreadyExists(string what, string path) =>
            new WorkerException(TiaCodes.AlreadyExists, what + " `" + path + "` already exists", details: new JObject { ["path"] = path });

        // --------------------------------------------------------------------------------------------
        // Resolution

        public static PlcTagTable ResolveTable(ProjectModel m, ObjectPath path, out Node node)
        {
            node = m.Resolve(path);
            if (node.Kind != NodeKind.TagTable)
                throw WorkerException.WrongKind(path.ToString(), "a tag table", node.ProtocolKind);
            return (PlcTagTable)node.Obj;
        }

        public static PlcType ResolveUdt(ProjectModel m, ObjectPath path, out Node node)
        {
            node = m.Resolve(path);
            if (node.Kind != NodeKind.Udt)
                throw WorkerException.WrongKind(path.ToString(), "a PLC data type", node.ProtocolKind);
            return (PlcType)node.Obj;
        }

        /// <summary>The PLC's Program blocks group or a user block group of it (<paramref name="group"/>).</summary>
        public static PlcBlockGroup ResolveBlockGroup(ProjectModel m, PlcEntry plc, ObjectPath group, out ObjectPath groupPath)
        {
            if (group == null)
            {
                groupPath = ObjectPath.FromSegments(plc.Name, ProjectModel.ProgramBlocks);
                return plc.Software.BlockGroup;
            }
            var node = m.Resolve(group);
            if (node.Kind != NodeKind.BlockGroup || node.Plc == null || node.Plc.Name != plc.Name)
                throw WorkerException.WrongKind(group.ToString(), "a block group of PLC `" + plc.Name + "`", node.ProtocolKind);
            groupPath = group;
            return (PlcBlockGroup)node.Obj;
        }

        /// <summary>The PLC's PLC tags group or a user tag table group of it.</summary>
        public static PlcTagTableGroup ResolveTagGroup(ProjectModel m, PlcEntry plc, ObjectPath group, out ObjectPath groupPath)
        {
            if (group == null)
            {
                groupPath = ObjectPath.FromSegments(plc.Name, ProjectModel.PlcTags);
                return plc.Software.TagTableGroup;
            }
            var node = m.Resolve(group);
            if (node.Kind != NodeKind.TagGroup || node.Plc == null || node.Plc.Name != plc.Name)
                throw WorkerException.WrongKind(group.ToString(), "a tag table group of PLC `" + plc.Name + "`", node.ProtocolKind);
            groupPath = group;
            return (PlcTagTableGroup)node.Obj;
        }

        /// <summary>Path of the tag table group that holds a table path (its parent path).</summary>
        public static ObjectPath Parent(ObjectPath p) =>
            ObjectPath.FromSegments(p.Segments.Take(p.Count - 1).ToArray());

        // --------------------------------------------------------------------------------------------
        // PLC-wide lookups (TIA symbol names are unique per PLC; compared case-insensitively to be conservative)

        public static ObjectPath FindTable(PlcEntry plc, string name) =>
            TagHandlers.WalkTables(plc.Software.TagTableGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcTags))
                .Where(x => string.Equals(x.Table.Name, name, StringComparison.OrdinalIgnoreCase))
                .Select(x => x.Path).FirstOrDefault();

        /// <summary>Existing PLC tag or user constant of any table with this name (case-insensitive), or null.</summary>
        public static ObjectPath FindSymbol(PlcEntry plc, string name)
        {
            foreach (var (path, table) in TagHandlers.WalkTables(plc.Software.TagTableGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcTags)))
            {
                foreach (var t in table.Tags)
                    if (string.Equals(t.Name, name, StringComparison.OrdinalIgnoreCase))
                        return path.Join(t.Name);
                foreach (var c in table.UserConstants)
                    if (string.Equals(c.Name, name, StringComparison.OrdinalIgnoreCase))
                        return path.Join(c.Name);
            }
            return null;
        }

        /// <summary>All symbol names (tags and user constants) of a PLC, case-insensitive set.</summary>
        public static HashSet<string> SymbolNames(PlcEntry plc)
        {
            var set = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var (_, table) in TagHandlers.WalkTables(plc.Software.TagTableGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcTags)))
            {
                foreach (var t in table.Tags)
                    set.Add(t.Name);
                foreach (var c in table.UserConstants)
                    set.Add(c.Name);
            }
            return set;
        }

        /// <summary>Existing block or PLC data type with this name (case-insensitive), or null.</summary>
        public static ObjectPath FindBlockOrType(PlcEntry plc, string name)
        {
            foreach (var (path, block) in BlockHandlers.WalkBlocks(plc.Software.BlockGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.ProgramBlocks)))
                if (string.Equals(block.Name, name, StringComparison.OrdinalIgnoreCase))
                    return path;
            foreach (var (path, type) in TagHandlers.WalkTypes(plc.Software.TypeGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcDataTypes)))
                if (string.Equals(type.Name, name, StringComparison.OrdinalIgnoreCase))
                    return path;
            return null;
        }

        /// <summary>Stable path of a block or PLC data type of <paramref name="plc"/> (Openness object equality), or null.</summary>
        public static ObjectPath PathOf(PlcEntry plc, IEngineeringObject o)
        {
            switch (o)
            {
                case PlcBlock b:
                    foreach (var (path, block) in BlockHandlers.WalkBlocks(plc.Software.BlockGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.ProgramBlocks)))
                        if (block.Equals(b))
                            return path;
                    return null;
                case PlcType t:
                    foreach (var (path, type) in TagHandlers.WalkTypes(plc.Software.TypeGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcDataTypes)))
                        if (type.Equals(t))
                            return path;
                    return null;
                default:
                    return null;
            }
        }

        // --------------------------------------------------------------------------------------------
        // Tags

        public static TagInfo TagInfoOf(ProjectModel m, PlcTag t)
        {
            string comment = null;
            try { comment = m.PickText(t.Comment); }
            catch (Exception e) when (SessionState.IsOpenness(e)) { }
            return new TagInfo
            {
                Name = t.Name,
                Datatype = t.DataTypeName ?? "",
                Address = t.LogicalAddress ?? "",
                Comment = string.IsNullOrEmpty(comment) ? null : comment,
            };
        }

        // --------------------------------------------------------------------------------------------
        // Compile

        /// <summary>
        /// <c>GetService&lt;ICompilable&gt;().Compile()</c> on <paramref name="target"/> (PlcSoftware, block group,
        /// block or PLC data type). UNSUPPORTED_BY_API if the object offers no ICompilable service.
        /// </summary>
        public static CompileResult Compile(IEngineeringServiceProvider target, string what, uint? maxMessages = null, string severity = null)
        {
            // A compile is not allowed inside an Openness transaction (ADR-0020): commit what the call changed so far.
            EditTransactions.LeaveForNonTransactional("compiling " + what);
            var compilable = target.GetService<ICompilable>()
                ?? throw new WorkerException(TiaCodes.UnsupportedByApi, what + " is not compilable (no ICompilable service)");
            return ToResult(compilable.Compile(), maxMessages, severity);
        }

        /// <summary>Nesting depth of the compile result tree read by <see cref="Flatten"/>.</summary>
        private const int MaxCompileDepth = 16;

        /// <summary>
        /// CompilerResult -> CompileResult. Nested messages are flattened depth-first; each message's path is the
        /// '/'-joined non-empty <c>Path</c> texts of its ancestors and itself (the top-level PLC message has an empty
        /// Path, verified at T3). Messages with a blank description (grouping nodes) are skipped. Every message is
        /// counted; the listed ones are chosen by <see cref="CompileMessageSelector"/> (errors first when they do not
        /// all fit, explicit <c>listing</c>).
        /// </summary>
        public static CompileResult ToResult(CompilerResult r, uint? maxMessages = null, string severity = null)
        {
            var result = new CompileResult
            {
                State = StateOf(r.State),
                Errors = (uint)Math.Max(0, r.ErrorCount),
                Warnings = (uint)Math.Max(0, r.WarningCount),
            };
            var selector = new CompileMessageSelector(maxMessages, severity);
            Flatten(r.Messages, new List<string>(), selector, 0);
            result.Messages = selector.Finish(out var listing);
            result.Listing = listing;
            // The overall state follows the counts when TIA reports a milder state than the counts imply.
            if (result.Errors > 0)
                result.State = CompileStates.Error;
            else if (result.Warnings > 0 && result.State == CompileStates.Success)
                result.State = CompileStates.Warning;
            return result;
        }

        private static void Flatten(CompilerResultMessageComposition messages, List<string> prefix, CompileMessageSelector into, int depth)
        {
            if (messages == null)
                return;
            if (depth > MaxCompileDepth)
            {
                // Not read: say so instead of dropping the subtree silently (same enumeration as below, no other member).
                foreach (CompilerResultMessage _ in messages)
                {
                    into.MarkDepthLimited();
                    break;
                }
                return;
            }
            foreach (CompilerResultMessage msg in messages)
            {
                var segment = msg.Path ?? "";
                var path = new List<string>(prefix);
                if (segment.Length > 0)
                    path.Add(segment);
                var description = msg.Description ?? "";
                // Grouping nodes of the result tree (station, rail, module) carry a blank description (" ", seen on real V21
                // hardware compiles): their path is kept as the prefix of the real messages below them, they are not messages.
                if (!string.IsNullOrWhiteSpace(description))
                {
                    into.Add(new CompileMessage
                    {
                        Path = string.Join("/", path),
                        Severity = SeverityOf(msg.State),
                        Description = description,
                    });
                }
                Flatten(msg.Messages, path, into, depth + 1);
            }
        }

        public static string StateOf(CompilerResultState s)
        {
            switch (s)
            {
                case CompilerResultState.Error: return CompileStates.Error;
                case CompilerResultState.Warning: return CompileStates.Warning;
                default: return CompileStates.Success;
            }
        }

        public static string SeverityOf(CompilerResultState s)
        {
            switch (s)
            {
                case CompilerResultState.Error: return Severities.Error;
                case CompilerResultState.Warning: return Severities.Warning;
                default: return Severities.Info;
            }
        }

        /// <summary>
        /// Combines several compile results (worst state, summed counts, messages selected again across all of them:
        /// errors first when they do not all fit; messages the parts already left out are counted, not listed).
        /// </summary>
        public static CompileResult Merge(IEnumerable<CompileResult> results)
        {
            var merged = new CompileResult { State = CompileStates.Success };
            var selector = new CompileMessageSelector(MaxCompileMessages);
            foreach (var r in results)
            {
                merged.Errors += r.Errors;
                merged.Warnings += r.Warnings;
                foreach (var msg in r.Messages)
                    selector.Add(msg);
                if (r.Listing != null)
                {
                    foreach (var s in new[] { Severities.Error, Severities.Warning, Severities.Info })
                    {
                        var listed = (uint)r.Messages.Count(m => m.Severity == s);
                        var total = r.Listing.Total.Get(s);
                        if (total > listed)
                            selector.AddUnlisted(s, total - listed);
                    }
                    if (r.Listing.DepthLimited)
                        selector.MarkDepthLimited();
                }
                if (r.State == CompileStates.Error || (r.State == CompileStates.Warning && merged.State == CompileStates.Success))
                    merged.State = r.State;
            }
            merged.Messages = selector.Finish(out var listing);
            merged.Listing = listing;
            return merged;
        }

        // --------------------------------------------------------------------------------------------
        // Source generation diagnostics

        private static readonly Regex RowRegex = new Regex(@"\bRow\s+0*(\d{1,9})\b", RegexOptions.CultureInvariant);

        /// <summary>Row number named in a TIA source-generation message (<c>Row 000005: ...</c>, verified at T3), or null.</summary>
        public static uint? ParseRow(string text)
        {
            if (string.IsNullOrEmpty(text))
                return null;
            var match = RowRegex.Match(text);
            if (!match.Success)
                return null;
            return uint.TryParse(match.Groups[1].Value, NumberStyles.None, CultureInfo.InvariantCulture, out var row) ? row : (uint?)null;
        }

        /// <summary>
        /// Error lines of an Openness exception: the message split into lines plus <c>MessageData</c> and
        /// <c>DetailMessageData</c> texts, de-duplicated, in order.
        /// </summary>
        public static List<string> ExceptionLines(EngineeringException e)
        {
            var lines = new List<string>();
            void Add(string s)
            {
                if (string.IsNullOrEmpty(s))
                    return;
                foreach (var l in s.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries))
                {
                    var t = l.Trim();
                    if (t.Length > 0 && !lines.Contains(t))
                        lines.Add(t);
                }
            }
            Add(e.Message);
            try
            {
                Add(e.MessageData.Text);
                Add(e.MessageData.DetailText);
                if (e.DetailMessageData != null)
                    foreach (var d in e.DetailMessageData)
                    {
                        Add(d.Text);
                        Add(d.DetailText);
                    }
            }
            catch (Exception x) when (SessionState.IsOpenness(x))
            {
                // MessageData is best effort; the message text is already there.
            }
            return lines.Take(200).ToList();
        }
    }
}
