using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Xml;
using System.Xml.Linq;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Siemens.Engineering.SW.Tags;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Section 6.9 tag methods: <c>tags.set_tags_bulk</c>, <c>tags.export_table</c>, <c>tags.import_table</c>, and the
    /// multilingual comments / external flags shared with <c>tags.set_tag</c> and <c>tags.create_tags_bulk</c>.
    /// Openness members (coverage/raw/V21.inventory.json): <c>PlcTagTable.Export(FileInfo, ExportOptions)</c>,
    /// <c>PlcTagTableComposition.Import(FileInfo, ImportOptions)</c> (returns <c>IList&lt;PlcTagTable&gt;</c>),
    /// <c>MultilingualText.Items</c>, <c>MultilingualTextItem.Language/Text</c>, <c>Language.Culture</c>,
    /// <c>PlcTag.DataTypeName/LogicalAddress/ExternalAccessible/ExternalVisible/ExternalWritable</c>.
    /// The conflict report (names, overlapping addresses) is computed by the server in Rust before these run.
    /// </summary>
    internal static class TagFileHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            ProjectModel M(RequestContext ctx) => ProjectHandlers.Model(session, ctx);
            g.Register<SetTagsBulkParams, SetTagsBulkResult>("tags.set_tags_bulk", "tags.bulk", (p, ctx) => SetBulk(M(ctx), session.Log, p));
            g.Register<TableParams, ExportRef>("tags.export_table", "tags.table.export", (p, ctx) => ExportTable(session, M(ctx), p));
            g.Register<ImportTableParams, ImportTableResult>("tags.import_table", "tags.table.import", (p, ctx) => ImportTable(session, M(ctx), p));
        }

        // --------------------------------------------------------------------------------------------
        // Multilingual comments and flags

        /// <summary>Text items of a multilingual text by culture name (project languages only: TIA keeps one per language).</summary>
        private static Dictionary<string, MultilingualTextItem> ItemsByCulture(MultilingualText text)
        {
            var d = new Dictionary<string, MultilingualTextItem>(StringComparer.OrdinalIgnoreCase);
            if (text == null)
                return d;
            foreach (var i in text.Items)
            {
                string culture = null;
                try { culture = i.Language?.Culture?.Name; }
                catch (Exception e) when (SessionState.IsOpenness(e)) { }
                if (!string.IsNullOrEmpty(culture) && !d.ContainsKey(culture))
                    d[culture] = i;
            }
            return d;
        }

        /// <summary>Non-empty comment texts by culture; null when there are none.</summary>
        public static SortedDictionary<string, string> Comments(MultilingualText text)
        {
            var d = new SortedDictionary<string, string>(StringComparer.Ordinal);
            try
            {
                foreach (var kv in ItemsByCulture(text))
                    if (!string.IsNullOrEmpty(kv.Value.Text))
                        d[kv.Key] = kv.Value.Text;
            }
            catch (Exception e) when (SessionState.IsOpenness(e)) { }
            return d.Count == 0 ? null : d;
        }

        /// <summary>Tag info with the external flags and every language's comment (read-back of the section 6.9 writes).</summary>
        public static TagInfo FullInfo(ProjectModel m, PlcTag tag)
        {
            var info = WriteSupport.TagInfoOf(m, tag);
            try
            {
                info.Accessible = tag.ExternalAccessible;
                info.Visible = tag.ExternalVisible;
                info.Writable = tag.ExternalWritable;
            }
            catch (Exception e) when (SessionState.IsOpenness(e)) { }
            info.Comments = Comments(tag.Comment);
            return info;
        }

        /// <summary>
        /// The changes one tag update needs (nothing is written here). Validation errors (empty datatype, a culture that
        /// is not a project language, <c>comment</c> and <c>comments[editing culture]</c> disagreeing) throw
        /// VALIDATION_FAILED before any change.
        /// </summary>
        public static List<Action> PlanUpdate(ProjectModel m, PlcTag tag, string name, string datatype, string address, string comment,
            IDictionary<string, string> comments, bool? accessible, bool? visible, bool? writable)
        {
            if (datatype != null && string.IsNullOrWhiteSpace(datatype))
                throw WorkerException.Validation("datatype of tag `" + name + "` must not be empty", null, new JObject { ["name"] = name });
            var what = "comment of tag `" + name + "`";
            var changes = new List<Action>();
            if (datatype != null && datatype != tag.DataTypeName)
                changes.Add(() => tag.DataTypeName = datatype);
            if (address != null && address != (tag.LogicalAddress ?? ""))
                changes.Add(() => tag.LogicalAddress = address);
            if (comment != null)
            {
                m.RequireEditingItem(tag.Comment, what);
                if ((m.EditingText(tag.Comment) ?? "") != comment)
                    changes.Add(() => m.SetEditingText(tag.Comment, comment, what));
            }
            if (comments != null && comments.Count > 0)
            {
                var items = ItemsByCulture(tag.Comment);
                var editing = m.EditingCulture;
                foreach (var kv in comments)
                {
                    if (!items.TryGetValue(kv.Key, out var item))
                        throw WorkerException.Validation("`" + kv.Key + "` is not a language of the project (" + what + ")",
                            "project languages: " + string.Join(", ", items.Keys.OrderBy(k => k, StringComparer.Ordinal)),
                            new JObject { ["name"] = name, ["culture"] = kv.Key });
                    if (comment != null && editing != null && string.Equals(kv.Key, editing, StringComparison.OrdinalIgnoreCase)
                        && (kv.Value ?? "") != comment)
                        throw WorkerException.Validation("`comment` and `comments[" + kv.Key + "]` differ for tag `" + name + "`", null,
                            new JObject { ["name"] = name, ["culture"] = kv.Key });
                    var value = kv.Value ?? "";
                    if ((item.Text ?? "") != value)
                        changes.Add(() => item.Text = value);
                }
            }
            if (accessible.HasValue && accessible.Value != tag.ExternalAccessible)
                changes.Add(() => tag.ExternalAccessible = accessible.Value);
            if (visible.HasValue && visible.Value != tag.ExternalVisible)
                changes.Add(() => tag.ExternalVisible = visible.Value);
            if (writable.HasValue && writable.Value != tag.ExternalWritable)
                changes.Add(() => tag.ExternalWritable = writable.Value);
            return changes;
        }

        /// <summary>The planned values over the current read-back (dry run).</summary>
        public static TagInfo Overlay(TagInfo info, string datatype, string address, string comment, IDictionary<string, string> comments,
            bool? accessible, bool? visible, bool? writable)
        {
            if (datatype != null) info.Datatype = datatype;
            if (address != null) info.Address = address;
            if (comment != null) info.Comment = comment.Length == 0 ? null : comment;
            if (comments != null && comments.Count > 0)
            {
                var d = info.Comments ?? new SortedDictionary<string, string>(StringComparer.Ordinal);
                foreach (var kv in comments)
                {
                    if (string.IsNullOrEmpty(kv.Value)) d.Remove(kv.Key);
                    else d[kv.Key] = kv.Value;
                }
                info.Comments = d.Count == 0 ? null : d;
            }
            if (accessible.HasValue) info.Accessible = accessible;
            if (visible.HasValue) info.Visible = visible;
            if (writable.HasValue) info.Writable = writable;
            return info;
        }

        /// <summary>
        /// Validation phase of <c>tags.create_tags_bulk</c> (the tag does not exist yet): every culture of
        /// <paramref name="comments"/> must be one of <c>Project.LanguageSettings.ActiveLanguages</c>; VALIDATION_FAILED otherwise.
        /// </summary>
        public static void CheckCultures(ProjectModel m, IDictionary<string, string> comments, string name)
        {
            if (comments == null || comments.Count == 0)
                return;
            var active = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var l in m.ProjectObject.LanguageSettings.ActiveLanguages)
            {
                string c = null;
                try { c = l.Culture?.Name; }
                catch (Exception e) when (SessionState.IsOpenness(e)) { }
                if (!string.IsNullOrEmpty(c))
                    active.Add(c);
            }
            foreach (var k in comments.Keys)
                if (!active.Contains(k))
                    throw WorkerException.Validation("`" + k + "` is not a language of the project (comment of tag `" + name + "`)",
                        "project languages: " + string.Join(", ", active.OrderBy(x => x, StringComparer.Ordinal)),
                        new JObject { ["name"] = name, ["culture"] = k });
        }

        /// <summary>After <c>Create</c> of a bulk tag: further-language comments and flags (rolled back with the tag on failure).</summary>
        public static void ApplyNewTagExtras(ProjectModel m, PlcTag tag, NewTag t)
        {
            foreach (var apply in PlanUpdate(m, tag, t.Name, null, null, null, t.Comments, t.Accessible, t.Visible, t.Writable))
                apply();
        }

        // --------------------------------------------------------------------------------------------
        // tags.set_tags_bulk

        private sealed class Captured
        {
            public PlcTag Tag;
            public string Name;
            public string Datatype;
            public string Address;
            public Dictionary<MultilingualTextItem, string> Texts;
            public bool Accessible;
            public bool Visible;
            public bool Writable;
        }

        /// <summary>
        /// All-or-nothing. Every update is resolved and planned first (tag exists, no name twice, valid datatype and
        /// cultures); any error -> <c>{changed:false, tags:[], errors}</c>, nothing written. If Openness fails while
        /// applying, every touched tag is restored from its captured state and the failure is reported in
        /// <c>errors</c>; if the restore itself fails the call fails with OPENNESS_EXCEPTION.
        /// </summary>
        private static SetTagsBulkResult SetBulk(ProjectModel m, WorkerLog log, SetTagsBulkParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out _);
            var updates = p.Tags ?? new List<TagUpdate>();
            if (updates.Count == 0)
                throw WorkerException.Validation("`tags` must not be empty");
            var result = new SetTagsBulkResult();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var plans = new List<(TagUpdate U, PlcTag Tag, List<Action> Changes)>();
            foreach (var u in updates)
            {
                try
                {
                    if (!seen.Add(u.Name ?? ""))
                        throw WorkerException.Validation("tag `" + u.Name + "` appears more than once in the batch");
                    var tag = table.Tags.Find(u.Name) ?? throw WorkerException.NotFound(p.Table.Join(u.Name).ToString());
                    plans.Add((u, tag, PlanUpdate(m, tag, u.Name, u.Datatype, u.Address, u.Comment, u.Comments, u.Accessible, u.Visible, u.Writable)));
                }
                catch (WorkerException e)
                {
                    result.Errors.Add(new BulkError { Name = u.Name, Code = e.TiaCode, Message = e.Message });
                }
            }
            if (result.Errors.Count > 0)
                return result;
            if (p.DryRun)
            {
                result.Changed = plans.Any(x => x.Changes.Count > 0);
                result.Tags = plans.Select(x => Overlay(FullInfo(m, x.Tag), x.U.Datatype, x.U.Address, x.U.Comment, x.U.Comments,
                    x.U.Accessible, x.U.Visible, x.U.Writable)).ToList();
                return result;
            }

            var captured = new List<Captured>();
            string failed = null;
            try
            {
                foreach (var x in plans.Where(x => x.Changes.Count > 0))
                {
                    failed = x.U.Name;
                    captured.Add(Capture(x.Tag));
                    foreach (var apply in x.Changes)
                        apply();
                }
            }
            catch (Exception e) when (e is WorkerException || SessionState.IsOpenness(e))
            {
                var notRestored = new List<string>();
                foreach (var c in Enumerable.Reverse(captured))
                {
                    try { Restore(c); }
                    catch (Exception x) when (SessionState.IsOpenness(x))
                    {
                        notRestored.Add(c.Name);
                        log.Warn("bulk update rollback: restoring tag `" + c.Name + "` failed: " + x.Message);
                    }
                }
                if (notRestored.Count > 0)
                    throw new WorkerException(TiaCodes.OpennessException,
                        "updating tag `" + failed + "` failed and the rollback could not restore " + notRestored.Count + " tag(s): " + e.Message,
                        "check the listed tags (or restore a snapshot)",
                        new JObject { ["failed"] = failed, ["not_restored"] = new JArray(notRestored) }, inner: e);
                log.Warn("bulk update rolled back after failure on `" + failed + "`: " + e.Message);
                var code = e is WorkerException we ? we.TiaCode : TiaCodes.OpennessException;
                result.Errors.Add(new BulkError { Name = failed, Code = code, Message = FirstLine(e.Message) });
                return result;
            }
            result.Changed = captured.Count > 0;
            result.Tags = plans.Select(x => FullInfo(m, x.Tag)).ToList();
            return result;
        }

        private static Captured Capture(PlcTag t) => new Captured
        {
            Tag = t,
            Name = t.Name,
            Datatype = t.DataTypeName,
            Address = t.LogicalAddress ?? "",
            Texts = t.Comment == null ? new Dictionary<MultilingualTextItem, string>() : t.Comment.Items.ToDictionary(i => i, i => i.Text ?? ""),
            Accessible = t.ExternalAccessible,
            Visible = t.ExternalVisible,
            Writable = t.ExternalWritable,
        };

        private static void Restore(Captured c)
        {
            var t = c.Tag;
            if (t.DataTypeName != c.Datatype) t.DataTypeName = c.Datatype;
            if ((t.LogicalAddress ?? "") != c.Address) t.LogicalAddress = c.Address;
            foreach (var kv in c.Texts)
                if ((kv.Key.Text ?? "") != kv.Value) kv.Key.Text = kv.Value;
            if (t.ExternalAccessible != c.Accessible) t.ExternalAccessible = c.Accessible;
            if (t.ExternalVisible != c.Visible) t.ExternalVisible = c.Visible;
            if (t.ExternalWritable != c.Writable) t.ExternalWritable = c.Writable;
        }

        // --------------------------------------------------------------------------------------------
        // tags.export_table / tags.import_table

        /// <summary>
        /// <c>PlcTagTable.Export(FileInfo, ExportOptions.WithDefaults)</c> into the session export folder. An Openness
        /// failure while the PLC is online becomes PLC_ONLINE (as blocks.export, ADR-0026) [VERIFY at T3 for tag tables].
        /// </summary>
        private static ExportRef ExportTable(SessionState session, ProjectModel m, TableParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out var node);
            var dir = session.RequireExportDir();
            Directory.CreateDirectory(dir);
            var stem = BlockHandlers.UniqueExportStem(session, BlockHandlers.FileSafe(string.Join("_", p.Table.Segments)));
            var target = Path.Combine(dir, stem + ".xml");
            BlockHandlers.DeleteIfExists(target);
            try
            {
                table.Export(new FileInfo(target), ExportOptions.WithDefaults);
            }
            catch (Exception e) when (SessionState.IsOpenness(e) &&
                                      (OnlineModeFailure.Matches(e) || OnlineHandlers.IsPlcOnline(m, node.Plc.Name, session.Log)))
            {
                throw OnlineModeFailure.Create(node.Plc.Name, "tag table export", e);
            }
            return BlockHandlers.MakeRef(session, target, "application/xml");
        }

        /// <summary>
        /// <c>PlcTagTableComposition.Import(FileInfo, overwrite ? ImportOptions.Override : ImportOptions.None)</c> into the
        /// PLC tags group or a user group. The file is an export of this session or an absolute path (the server checks
        /// the allowed roots and copies the file into the export folder). The document must hold exactly one
        /// <c>SW.Tags.PlcTagTable</c>; its <c>Name</c> is checked against the PLC's tables first. Any Openness failure ->
        /// IMPORT_FAILED with TIA's message lines.
        /// </summary>
        private static ImportTableResult ImportTable(SessionState session, ProjectModel m, ImportTableParams p)
        {
            var plc = m.FindPlc(p.Plc);
            string file;
            if (!string.IsNullOrEmpty(p.ExportId))
            {
                if (!string.IsNullOrEmpty(p.Path))
                    throw WorkerException.Validation("pass either export_id or path, not both");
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
            var name = ReadTableName(file);
            var group = WriteSupport.ResolveTagGroup(m, plc, p.Group, out var groupPath);
            var target = groupPath.Join(name);
            var existing = WriteSupport.FindTable(plc, name);
            if (existing != null && !p.Overwrite)
                throw new WorkerException(TiaCodes.AlreadyExists, "tag table `" + existing + "` already exists",
                    "pass overwrite:true to replace it", new JObject { ["path"] = existing.ToString(), ["name"] = name });
            if (existing != null && !WriteSupport.Parent(existing).Equals(groupPath))
                throw WorkerException.Validation("tag table `" + name + "` exists in another group (`" + existing + "`)",
                    "import into that group, or rename the table in the document", new JObject { ["path"] = existing.ToString() });
            if (p.DryRun)
                return new ImportTableResult { Changed = true, Tables = new List<ObjectPath> { target } };
            IList<PlcTagTable> imported;
            try
            {
                imported = group.TagTables.Import(new FileInfo(file), p.Overwrite ? ImportOptions.Override : ImportOptions.None);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                var lines = e is EngineeringException ee ? WriteSupport.ExceptionLines(ee) : new List<string> { e.Message };
                throw new WorkerException(TiaCodes.ImportFailed,
                    "importing tag table `" + name + "` failed: " + (lines.FirstOrDefault() ?? e.GetType().Name), null,
                    new JObject { ["path"] = file, ["messages"] = new JArray(lines) }, inner: e);
            }
            var paths = (imported ?? new List<PlcTagTable>()).Select(t => groupPath.Join(t.Name)).ToList();
            return new ImportTableResult { Changed = paths.Count > 0, Tables = Sorting.ByPath(paths, x => x) };
        }

        /// <summary>The <c>Name</c> of the document's only <c>SW.Tags.PlcTagTable</c>; IMPORT_FAILED otherwise.</summary>
        private static string ReadTableName(string file)
        {
            XDocument doc;
            try
            {
                doc = XDocument.Load(file);
            }
            catch (XmlException e)
            {
                throw new WorkerException(TiaCodes.ImportFailed, "`" + file + "` is not well-formed XML: " + e.Message,
                    details: new JObject { ["path"] = file, ["line"] = e.LineNumber });
            }
            var tables = doc.Root?.Elements().Where(e => e.Name.LocalName == "SW.Tags.PlcTagTable").ToList() ?? new List<XElement>();
            if (tables.Count != 1)
                throw new WorkerException(TiaCodes.ImportFailed,
                    "`" + Path.GetFileName(file) + "` must hold exactly one SW.Tags.PlcTagTable (found " + tables.Count + ")",
                    details: new JObject { ["path"] = file });
            var name = tables[0].Elements().FirstOrDefault(e => e.Name.LocalName == "AttributeList")?
                .Elements().FirstOrDefault(e => e.Name.LocalName == "Name")?.Value;
            if (string.IsNullOrWhiteSpace(name))
                throw new WorkerException(TiaCodes.ImportFailed, "the tag table in `" + Path.GetFileName(file) + "` has no Name",
                    details: new JObject { ["path"] = file });
            return name.Trim();
        }

        private static string FirstLine(string s)
        {
            if (string.IsNullOrEmpty(s)) return s;
            var i = s.IndexOfAny(new[] { '\r', '\n' });
            return i < 0 ? s : s.Substring(0, i);
        }
    }
}
