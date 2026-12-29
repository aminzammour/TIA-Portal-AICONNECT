using System;
using System.Collections.Generic;
using System.Linq;
using Newtonsoft.Json.Linq;
using Siemens.Engineering.SW.Tags;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Tag table, tag and user-constant writes (docs/worker-protocol.md sections 6 and 6.1). Openness members:
    /// <c>PlcTagTableComposition.Create(String)</c>, <c>PlcTagTable.Name</c> (set), <c>PlcTagTable.Delete()</c>,
    /// <c>PlcTagTable.IsDefault</c>, <c>PlcTagComposition.Create(String)</c> / <c>Create(String, String, String)</c>,
    /// <c>PlcTag.Name/DataTypeName/LogicalAddress/ExternalAccessible/ExternalVisible/ExternalWritable</c> (set),
    /// <c>PlcTag.Comment</c> (editing-language item text), <c>PlcTag.Delete()</c>,
    /// <c>PlcUserConstantComposition.Create(String, String, String)</c>, <c>PlcUserConstant.Name/DataTypeName/Value/Comment</c>,
    /// <c>PlcUserConstant.Delete()</c>. With <c>dry_run</c> everything is validated and resolved; nothing is written.
    /// </summary>
    internal static class TagWriteHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            ProjectModel M(RequestContext ctx) => ProjectHandlers.Model(session, ctx);
            g.Register<CreateTableParams, ChangedTableResult>("tags.create_table", "tags.table.create", (p, ctx) => CreateTable(M(ctx), p));
            g.Register<RenameTableParams, ChangedTableResult>("tags.rename_table", "tags.table.rename", (p, ctx) => RenameTable(M(ctx), p));
            g.Register<TableWriteParams, ChangedResult>("tags.delete_table", "tags.table.delete", (p, ctx) => DeleteTable(M(ctx), p));
            g.Register<CreateTagParams, ChangedTagResult>("tags.create_tag", "tags.create", (p, ctx) => CreateTag(M(ctx), p));
            g.Register<DeleteTagParams, ChangedResult>("tags.delete_tag", "tags.delete", (p, ctx) => DeleteTag(M(ctx), p));
            g.Register<SetTagParams, ChangedTagResult>("tags.set_tag", "tags.set", (p, ctx) => SetTag(M(ctx), p));
            g.Register<RenameTagParams, ChangedTagResult>("tags.rename_tag", "tags.rename", (p, ctx) => RenameTag(M(ctx), p));
            g.Register<CreateTagsBulkParams, CreateTagsBulkResult>("tags.create_tags_bulk", "tags.bulk", (p, ctx) => CreateBulk(M(ctx), session.Log, p));
            g.Register<DeleteTagsBulkParams, DeleteTagsBulkResult>("tags.delete_tags_bulk", "tags.bulk", (p, ctx) => DeleteBulk(M(ctx), session.Log, p));
            g.Register<ListConstantsParams, ListConstantsResult>("tags.list_constants", "tags.constants", (p, ctx) => ListConstants(M(ctx), p));
            g.Register<CreateConstantParams, ChangedResult>("tags.create_constant", "tags.constants", (p, ctx) => CreateConstant(M(ctx), session.Log, p));
            g.Register<DeleteConstantParams, ChangedResult>("tags.delete_constant", "tags.constants", (p, ctx) => DeleteConstant(M(ctx), p));
        }

        // --------------------------------------------------------------------------------------------
        // Tables

        private static ChangedTableResult CreateTable(ProjectModel m, CreateTableParams p)
        {
            var plc = m.FindPlc(p.Plc);
            WriteSupport.ValidateName(p.Name, "tag table");
            var group = WriteSupport.ResolveTagGroup(m, plc, p.Group, out var groupPath);
            var existing = WriteSupport.FindTable(plc, p.Name);
            if (existing != null)
                throw WriteSupport.AlreadyExists("tag table", existing.ToString());
            var path = groupPath.Join(p.Name);
            if (!p.DryRun)
                group.TagTables.Create(p.Name);
            return new ChangedTableResult { Changed = true, Table = path };
        }

        private static ChangedTableResult RenameTable(ProjectModel m, RenameTableParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out var node);
            WriteSupport.ValidateName(p.NewName, "tag table");
            var newPath = WriteSupport.Parent(p.Table).Join(p.NewName);
            if (table.Name == p.NewName)
                return new ChangedTableResult { Changed = false, Table = newPath };
            var existing = WriteSupport.FindTable(node.Plc, p.NewName);
            // A case-only rename of the same table is allowed.
            if (existing != null && !existing.Equals(p.Table))
                throw WriteSupport.AlreadyExists("tag table", existing.ToString());
            if (!p.DryRun)
                table.Name = p.NewName;
            return new ChangedTableResult { Changed = true, Table = newPath };
        }

        private static ChangedResult DeleteTable(ProjectModel m, TableWriteParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out _);
            if (table.IsDefault)
                throw WorkerException.Validation("`" + p.Table + "` is the default tag table, which cannot be deleted", null,
                    new JObject { ["path"] = p.Table.ToString() });
            if (!p.DryRun)
                table.Delete();
            return new ChangedResult { Changed = true };
        }

        // --------------------------------------------------------------------------------------------
        // Single tags

        private static void ValidateNewTag(PlcEntry plc, string name, string datatype, HashSet<string> taken = null)
        {
            WriteSupport.ValidateName(name, "tag");
            if (string.IsNullOrWhiteSpace(datatype))
                throw WorkerException.Validation("datatype of tag `" + name + "` must not be empty", null, new JObject { ["name"] = name });
            var existing = taken == null ? WriteSupport.FindSymbol(plc, name) : null;
            if (existing != null)
                throw WriteSupport.AlreadyExists("tag", existing.ToString());
            if (taken != null && taken.Contains(name))
                throw new WorkerException(TiaCodes.AlreadyExists, "tag `" + name + "` already exists", details: new JObject { ["name"] = name });
        }

        /// <summary>
        /// <c>Create(name, datatype, address)</c> when an address is given, else <c>Create(name)</c> followed by
        /// <c>DataTypeName</c>; then the comment (editing language). The address syntax is left to TIA.
        /// </summary>
        private static PlcTag NewTag(ProjectModel m, PlcTagTable table, string name, string datatype, string address, string comment)
        {
            PlcTag tag;
            if (!string.IsNullOrEmpty(address))
                tag = table.Tags.Create(name, datatype, address);
            else
            {
                tag = table.Tags.Create(name);
                tag.DataTypeName = datatype;
            }
            if (!string.IsNullOrEmpty(comment))
                m.SetEditingText(tag.Comment, comment, "comment of tag `" + name + "`");
            return tag;
        }

        private static ChangedTagResult CreateTag(ProjectModel m, CreateTagParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out var node);
            ValidateNewTag(node.Plc, p.Name, p.Datatype);
            if (p.DryRun)
            {
                return new ChangedTagResult
                {
                    Changed = true,
                    Tag = new TagInfo { Name = p.Name, Datatype = p.Datatype, Address = p.Address ?? "", Comment = string.IsNullOrEmpty(p.Comment) ? null : p.Comment },
                };
            }
            PlcTag tag;
            try
            {
                tag = NewTag(m, table, p.Name, p.Datatype, p.Address, p.Comment);
            }
            catch (Exception e) when (e is WorkerException || SessionState.IsOpenness(e))
            {
                // Create() may have succeeded before a later step (datatype, comment) failed: no half-made tag.
                DeletePartial(table, p.Name);
                throw;
            }
            return new ChangedTagResult { Changed = true, Tag = WriteSupport.TagInfoOf(m, tag) };
        }

        /// <summary>Deletes a tag this call created but could not finish (it did not exist before: validated). Returns it if deletion failed.</summary>
        private static string DeletePartial(PlcTagTable table, string name)
        {
            try
            {
                var partial = table.Tags.Find(name);
                partial?.Delete();
                return null;
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                return name;
            }
        }

        private static PlcTag FindTag(PlcTagTable table, ObjectPath tablePath, string name) =>
            table.Tags.Find(name) ?? throw WorkerException.NotFound(tablePath.Join(name).ToString());

        private static ChangedResult DeleteTag(ProjectModel m, DeleteTagParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out _);
            var tag = FindTag(table, p.Table, p.Name);
            if (!p.DryRun)
                tag.Delete();
            return new ChangedResult { Changed = true };
        }

        /// <summary>
        /// Only the given fields change. <c>retain</c>: the V21 Openness API has no retain member on <c>PlcTag</c>
        /// (retentivity of PLC tags is a memory-area setting) -> UNSUPPORTED_BY_API.
        /// </summary>
        private static ChangedTagResult SetTag(ProjectModel m, SetTagParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out _);
            var tag = FindTag(table, p.Table, p.Name);
            if (p.Retain.HasValue)
                throw new WorkerException(TiaCodes.UnsupportedByApi,
                    "PLC tag retentivity is not exposed by the TIA Portal Openness API (no retain member on PlcTag)",
                    "set the retentive memory area in TIA Portal, or omit `retain`");
            // Section 6.9: comments of further languages and the read-back with flags / all comments.
            var changes = TagFileHandlers.PlanUpdate(m, tag, p.Name, p.Datatype, p.Address, p.Comment, p.Comments,
                p.Accessible, p.Visible, p.Writable);

            if (!p.DryRun)
                foreach (var apply in changes)
                    apply();
            var info = TagFileHandlers.FullInfo(m, tag);
            if (p.DryRun)
                info = TagFileHandlers.Overlay(info, p.Datatype, p.Address, p.Comment, p.Comments, p.Accessible, p.Visible, p.Writable);
            return new ChangedTagResult { Changed = changes.Count > 0, Tag = info };
        }

        private static ChangedTagResult RenameTag(ProjectModel m, RenameTagParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out var node);
            var tag = FindTag(table, p.Table, p.Name);
            WriteSupport.ValidateName(p.NewName, "tag");
            if (tag.Name == p.NewName)
                return new ChangedTagResult { Changed = false, Tag = WriteSupport.TagInfoOf(m, tag) };
            var existing = WriteSupport.FindSymbol(node.Plc, p.NewName);
            if (existing != null && !existing.Equals(p.Table.Join(tag.Name)))
                throw WriteSupport.AlreadyExists("tag", existing.ToString());
            if (!p.DryRun)
                tag.Name = p.NewName;
            var info = WriteSupport.TagInfoOf(m, tag);
            info.Name = p.NewName;
            return new ChangedTagResult { Changed = true, Tag = info };
        }

        // --------------------------------------------------------------------------------------------
        // Bulk

        /// <summary>
        /// All-or-nothing. Validation first (names valid and unique in the batch and in the PLC, datatype non-empty);
        /// any validation error -> <c>{changed:false, created:[], errors:[...]}</c>, nothing written. If Openness fails
        /// while creating, the tags created by this call are deleted again and the failure is reported in
        /// <c>errors</c> (<c>changed:false</c>); if that rollback itself fails the call fails with OPENNESS_EXCEPTION
        /// listing the leftovers.
        /// </summary>
        private static CreateTagsBulkResult CreateBulk(ProjectModel m, WorkerLog log, CreateTagsBulkParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out var node);
            var tags = p.Tags ?? new List<NewTag>();
            if (tags.Count == 0)
                throw WorkerException.Validation("`tags` must not be empty");
            var result = new CreateTagsBulkResult();
            var taken = WriteSupport.SymbolNames(node.Plc);
            var batch = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var t in tags)
            {
                try
                {
                    ValidateNewTag(node.Plc, t.Name, t.Datatype, taken);
                    TagFileHandlers.CheckCultures(m, t.Comments, t.Name);
                    if (!batch.Add(t.Name))
                        throw WorkerException.Validation("tag `" + t.Name + "` appears more than once in the batch");
                }
                catch (WorkerException e)
                {
                    result.Errors.Add(new BulkError { Name = t.Name, Code = e.TiaCode, Message = e.Message });
                }
            }
            if (result.Errors.Count > 0 || p.DryRun)
            {
                result.Changed = result.Errors.Count == 0;
                if (result.Errors.Count == 0)
                    result.Created = tags.Select(t => t.Name).ToList();
                return result;
            }

            var created = new List<PlcTag>();
            string failedName = null;
            try
            {
                foreach (var t in tags)
                {
                    failedName = t.Name;
                    var tag = NewTag(m, table, t.Name, t.Datatype, t.Address, t.Comment);
                    // Section 6.9: comments of further languages and external flags; on failure DeletePartial removes the
                    // half-made tag (it is not in `created` yet, so the rollback does not touch it twice).
                    TagFileHandlers.ApplyNewTagExtras(m, tag, t);
                    created.Add(tag);
                }
            }
            catch (Exception e) when (e is WorkerException || SessionState.IsOpenness(e))
            {
                // The failing tag may exist half-made (Create succeeded, comment failed).
                var leftovers = new List<string>();
                var partial = DeletePartial(table, failedName);
                if (partial != null)
                    leftovers.Add(partial);
                foreach (var tag in Enumerable.Reverse(created))
                {
                    string name = null;
                    try
                    {
                        name = tag.Name;
                        tag.Delete();
                    }
                    catch (Exception x) when (SessionState.IsOpenness(x))
                    {
                        leftovers.Add(name ?? "?");
                        log.Warn("bulk rollback: deleting tag `" + name + "` failed: " + x.Message);
                    }
                }
                if (leftovers.Count > 0)
                    throw new WorkerException(TiaCodes.OpennessException,
                        "creating tag `" + failedName + "` failed and the rollback left " + leftovers.Count + " tag(s) behind: " + e.Message,
                        "delete the listed tags (or restore a snapshot)",
                        new JObject { ["failed"] = failedName, ["leftovers"] = new JArray(leftovers) }, inner: e);
                var code = e is WorkerException we ? we.TiaCode : TiaCodes.OpennessException;
                log.Warn("bulk create rolled back after failure on `" + failedName + "`: " + e.Message);
                result.Errors.Add(new BulkError { Name = failedName, Code = code, Message = FirstLine(e.Message) });
                result.Changed = false;
                return result;
            }
            result.Changed = true;
            result.Created = tags.Select(t => t.Name).ToList();
            return result;
        }

        /// <summary>
        /// All-or-nothing: every name must exist (NOT_FOUND listing the missing ones otherwise). Before deleting, each
        /// tag's name, datatype, address, editing-language comment and external flags are captured; if Openness fails
        /// half-way the deleted tags are re-created from that capture (best effort, failures reported).
        /// </summary>
        private static DeleteTagsBulkResult DeleteBulk(ProjectModel m, WorkerLog log, DeleteTagsBulkParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out _);
            var names = p.Names ?? new List<string>();
            if (names.Count == 0)
                throw WorkerException.Validation("`names` must not be empty");
            var dup = names.GroupBy(n => n, StringComparer.Ordinal).FirstOrDefault(g => g.Count() > 1);
            if (dup != null)
                throw WorkerException.Validation("tag `" + dup.Key + "` appears more than once in `names`");
            var tags = new List<PlcTag>();
            var missing = new List<string>();
            foreach (var n in names)
            {
                var t = table.Tags.Find(n);
                if (t == null)
                    missing.Add(n);
                else
                    tags.Add(t);
            }
            if (missing.Count > 0)
                throw new WorkerException(TiaCodes.NotFound, "tag(s) not found in `" + p.Table + "`: " + string.Join(", ", missing),
                    details: new JObject { ["path"] = p.Table.Join(missing[0]).ToString(), ["missing"] = new JArray(missing) });
            var result = new DeleteTagsBulkResult { Changed = true, Deleted = names.ToList() };
            if (p.DryRun)
                return result;

            var captured = tags.Select(t => new
            {
                Name = t.Name,
                Datatype = t.DataTypeName,
                Address = t.LogicalAddress,
                Comment = m.EditingText(t.Comment),
                t.ExternalAccessible,
                t.ExternalVisible,
                t.ExternalWritable,
            }).ToList();
            var deleted = 0;
            try
            {
                foreach (var t in tags)
                {
                    t.Delete();
                    deleted++;
                }
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                var notRestored = new List<string>();
                for (var i = 0; i < deleted; i++)
                {
                    var c = captured[i];
                    try
                    {
                        var tag = NewTag(m, table, c.Name, c.Datatype, c.Address, c.Comment);
                        tag.ExternalAccessible = c.ExternalAccessible;
                        tag.ExternalVisible = c.ExternalVisible;
                        tag.ExternalWritable = c.ExternalWritable;
                    }
                    catch (Exception x) when (SessionState.IsOpenness(x) || x is WorkerException)
                    {
                        notRestored.Add(c.Name);
                        log.Warn("bulk delete rollback: re-creating `" + c.Name + "` failed: " + x.Message);
                    }
                }
                throw new WorkerException(TiaCodes.OpennessException,
                    "deleting tag `" + captured[deleted].Name + "` failed: " + FirstLine(e.Message) +
                    (notRestored.Count > 0 ? " (rollback could not re-create " + notRestored.Count + " tag(s))" : " (deleted tags were re-created)"),
                    notRestored.Count > 0 ? "restore a snapshot to recover the deleted tags" : null,
                    new JObject { ["failed"] = captured[deleted].Name, ["not_restored"] = new JArray(notRestored) }, inner: e);
            }
            return result;
        }

        // --------------------------------------------------------------------------------------------
        // User constants

        private static ListConstantsResult ListConstants(ProjectModel m, ListConstantsParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out _);
            var list = new List<ConstantInfo>();
            foreach (var c in table.UserConstants)
            {
                string comment = null;
                try { comment = m.PickText(c.Comment); }
                catch (Exception e) when (SessionState.IsOpenness(e)) { }
                list.Add(new ConstantInfo
                {
                    Name = c.Name,
                    Datatype = c.DataTypeName ?? "",
                    Value = c.Value ?? "",
                    Comment = string.IsNullOrEmpty(comment) ? null : comment,
                });
            }
            return new ListConstantsResult { Constants = Sorting.ByKey(list, x => x.Name) };
        }

        private static ChangedResult CreateConstant(ProjectModel m, WorkerLog log, CreateConstantParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out var node);
            WriteSupport.ValidateName(p.Name, "constant");
            if (string.IsNullOrWhiteSpace(p.Datatype))
                throw WorkerException.Validation("datatype must not be empty");
            if (string.IsNullOrWhiteSpace(p.Value))
                throw WorkerException.Validation("value must not be empty");
            var existing = WriteSupport.FindSymbol(node.Plc, p.Name);
            if (existing != null)
                throw WriteSupport.AlreadyExists("tag or constant", existing.ToString());
            if (p.DryRun)
                return new ChangedResult { Changed = true };
            var constant = table.UserConstants.Create(p.Name, p.Datatype, p.Value);
            if (!string.IsNullOrEmpty(p.Comment))
            {
                try
                {
                    m.SetEditingText(constant.Comment, p.Comment, "comment of constant `" + p.Name + "`");
                }
                catch (Exception e) when (SessionState.IsOpenness(e) || e is WorkerException)
                {
                    try { constant.Delete(); }
                    catch (Exception x) when (SessionState.IsOpenness(x)) { log.Warn("rollback of constant `" + p.Name + "` failed: " + x.Message); }
                    throw;
                }
            }
            return new ChangedResult { Changed = true };
        }

        private static ChangedResult DeleteConstant(ProjectModel m, DeleteConstantParams p)
        {
            var table = WriteSupport.ResolveTable(m, p.Table, out _);
            var constant = table.UserConstants.Find(p.Name) ?? throw WorkerException.NotFound(p.Table.Join(p.Name).ToString());
            if (!p.DryRun)
                constant.Delete();
            return new ChangedResult { Changed = true };
        }

        private static string FirstLine(string s)
        {
            if (string.IsNullOrEmpty(s)) return s;
            var i = s.IndexOfAny(new[] { '\r', '\n' });
            return i < 0 ? s : s.Substring(0, i);
        }
    }
}
