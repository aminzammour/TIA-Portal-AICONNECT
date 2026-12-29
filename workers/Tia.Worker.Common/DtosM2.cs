using System.Collections.Generic;
using Newtonsoft.Json;

namespace Tia.Worker.Common
{
    // M2 (write) DTOs for docs/worker-protocol.md section 6.1. Same conventions as DtosM1.cs: params are strict
    // (Required.Always for required members, unknown members rejected by the dispatcher); every M2 method takes
    // an optional dry_run (default false); optional result members are omitted when null.

    // ------------------------------------------------------------------------------------------------
    // Shared results

    /// <summary><c>{changed}</c>.</summary>
    public sealed class ChangedResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }
    }

    /// <summary><c>{changed, path}</c> (blocks.rename, db.create_instance).</summary>
    public sealed class ChangedPathResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("path")]
        public ObjectPath Path { get; set; }
    }

    /// <summary><c>{changed, table}</c> (tags.create_table, tags.rename_table).</summary>
    public sealed class ChangedTableResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("table")]
        public ObjectPath Table { get; set; }
    }

    /// <summary><c>{changed, tag}</c> (tags.create_tag, tags.set_tag, tags.rename_tag).</summary>
    public sealed class ChangedTagResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("tag")]
        public TagInfo Tag { get; set; }
    }

    /// <summary>Path + dry_run (blocks.delete, udt.delete).</summary>
    public sealed class PathWriteParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // Compile results (section 6 plc.compile)

    public static class CompileStates
    {
        public const string Success = "success";
        public const string Warning = "warning";
        public const string Error = "error";
    }

    public static class Severities
    {
        public const string Error = "error";
        public const string Warning = "warning";
        public const string Info = "info";
    }

    public sealed class CompileMessage
    {
        /// <summary>Raw location text (TIA may report non-addressable locations).</summary>
        [JsonProperty("path")]
        public string Path { get; set; }

        [JsonProperty("severity")]
        public string Severity { get; set; }

        [JsonProperty("description")]
        public string Description { get; set; }

        /// <summary>Null from the real compiler (ADR-0004); set for source-generation errors that name a row.</summary>
        [JsonProperty("line", NullValueHandling = NullValueHandling.Ignore)]
        public uint? Line { get; set; }
    }

    public sealed class CompileResult
    {
        [JsonProperty("state")]
        public string State { get; set; }

        [JsonProperty("errors")]
        public uint Errors { get; set; }

        [JsonProperty("warnings")]
        public uint Warnings { get; set; }

        [JsonProperty("messages")]
        public List<CompileMessage> Messages { get; set; } = new List<CompileMessage>();

        /// <summary>How complete <see cref="Messages"/> is (null for results built from source-generation errors).</summary>
        [JsonProperty("listing", NullValueHandling = NullValueHandling.Ignore)]
        public CompileListing Listing { get; set; }
    }

    /// <summary>Message counts per severity (<c>SeverityCounts</c> in tia-protocol).</summary>
    public sealed class SeverityCounts
    {
        [JsonProperty("error")]
        public uint Error { get; set; }

        [JsonProperty("warning")]
        public uint Warning { get; set; }

        [JsonProperty("info")]
        public uint Info { get; set; }

        public uint Get(string severity) =>
            severity == Severities.Error ? Error : severity == Severities.Warning ? Warning : Info;

        public void Add(string severity, uint n)
        {
            if (severity == Severities.Error)
                Error += n;
            else if (severity == Severities.Warning)
                Warning += n;
            else
                Info += n;
        }
    }

    /// <summary>How complete the messages of a compile result are (<c>CompileListing</c> in tia-protocol).</summary>
    public sealed class CompileListing
    {
        /// <summary>The list omits messages the filter admits, or nesting deeper than the worker reads was not looked at.</summary>
        [JsonProperty("truncated")]
        public bool Truncated { get; set; }

        [JsonProperty("max")]
        public uint Max { get; set; }

        [JsonProperty("filter")]
        public string Filter { get; set; }

        [JsonProperty("listed")]
        public SeverityCounts Listed { get; set; } = new SeverityCounts();

        /// <summary>Messages found in TIA's result tree (TIA's own error / warning counts may differ).</summary>
        [JsonProperty("total")]
        public SeverityCounts Total { get; set; } = new SeverityCounts();

        [JsonProperty("depth_limited", DefaultValueHandling = DefaultValueHandling.Ignore)]
        public bool DepthLimited { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // tags.* (tables)

    public sealed class CreateTableParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        /// <summary>Tag table group path below <c>&lt;plc&gt;/PLC tags</c>; the system group when absent.</summary>
        [JsonProperty("group")]
        public ObjectPath Group { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class RenameTableParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("new_name", Required = Required.Always)]
        public string NewName { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class TableWriteParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // tags.* (tags)

    public sealed class SetTagParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("datatype")]
        public string Datatype { get; set; }

        [JsonProperty("address")]
        public string Address { get; set; }

        [JsonProperty("comment")]
        public string Comment { get; set; }

        [JsonProperty("retain")]
        public bool? Retain { get; set; }

        /// <summary>Comment per culture of further project languages (section 6.9).</summary>
        [JsonProperty("comments")]
        public Dictionary<string, string> Comments { get; set; }

        [JsonProperty("accessible")]
        public bool? Accessible { get; set; }

        [JsonProperty("visible")]
        public bool? Visible { get; set; }

        [JsonProperty("writable")]
        public bool? Writable { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class RenameTagParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("new_name", Required = Required.Always)]
        public string NewName { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class NewTag
    {
        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("datatype", Required = Required.Always)]
        public string Datatype { get; set; }

        [JsonProperty("address")]
        public string Address { get; set; }

        [JsonProperty("comment")]
        public string Comment { get; set; }

        [JsonProperty("comments")]
        public Dictionary<string, string> Comments { get; set; }

        [JsonProperty("accessible")]
        public bool? Accessible { get; set; }

        [JsonProperty("visible")]
        public bool? Visible { get; set; }

        [JsonProperty("writable")]
        public bool? Writable { get; set; }
    }

    public sealed class CreateTagsBulkParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("tags", Required = Required.Always)]
        public List<NewTag> Tags { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class BulkError
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("code")]
        public string Code { get; set; }

        [JsonProperty("message")]
        public string Message { get; set; }
    }

    public sealed class CreateTagsBulkResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("created")]
        public List<string> Created { get; set; } = new List<string>();

        [JsonProperty("errors")]
        public List<BulkError> Errors { get; set; } = new List<BulkError>();
    }

    // tags.set_tags_bulk, tags.import_table (section 6.9)

    public sealed class TagUpdate
    {
        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("datatype")]
        public string Datatype { get; set; }

        [JsonProperty("address")]
        public string Address { get; set; }

        [JsonProperty("comment")]
        public string Comment { get; set; }

        [JsonProperty("comments")]
        public Dictionary<string, string> Comments { get; set; }

        [JsonProperty("accessible")]
        public bool? Accessible { get; set; }

        [JsonProperty("visible")]
        public bool? Visible { get; set; }

        [JsonProperty("writable")]
        public bool? Writable { get; set; }
    }

    public sealed class SetTagsBulkParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("tags", Required = Required.Always)]
        public List<TagUpdate> Tags { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class SetTagsBulkResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("tags")]
        public List<TagInfo> Tags { get; set; } = new List<TagInfo>();

        [JsonProperty("errors")]
        public List<BulkError> Errors { get; set; } = new List<BulkError>();
    }

    /// <summary>Only a tag table path (tags.export_table).</summary>
    public sealed class TableParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }
    }

    public sealed class ImportTableParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        [JsonProperty("group")]
        public ObjectPath Group { get; set; }

        [JsonProperty("export_id")]
        public string ExportId { get; set; }

        [JsonProperty("path")]
        public string Path { get; set; }

        [JsonProperty("overwrite")]
        public bool Overwrite { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class ImportTableResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("tables")]
        public List<ObjectPath> Tables { get; set; } = new List<ObjectPath>();
    }

    public sealed class DeleteTagsBulkParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("names", Required = Required.Always)]
        public List<string> Names { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class DeleteTagsBulkResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("deleted")]
        public List<string> Deleted { get; set; } = new List<string>();
    }

    // ------------------------------------------------------------------------------------------------
    // tags.* (user constants)

    public sealed class ListConstantsParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class ConstantInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("datatype")]
        public string Datatype { get; set; }

        [JsonProperty("value")]
        public string Value { get; set; }

        [JsonProperty("comment", NullValueHandling = NullValueHandling.Ignore)]
        public string Comment { get; set; }
    }

    public sealed class ListConstantsResult
    {
        [JsonProperty("constants")]
        public List<ConstantInfo> Constants { get; set; } = new List<ConstantInfo>();
    }

    public sealed class CreateConstantParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("datatype", Required = Required.Always)]
        public string Datatype { get; set; }

        [JsonProperty("value", Required = Required.Always)]
        public string Value { get; set; }

        [JsonProperty("comment")]
        public string Comment { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class DeleteConstantParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // xref.tag_usages

    public sealed class TagUsagesParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public static class XrefSources
    {
        public const string Openness = "openness_xref";
        public const string Unavailable = "unavailable";
    }

    public sealed class TagUsage
    {
        /// <summary>Stable path of the using object when it maps to one (block, UDT), else TIA's own path text.</summary>
        [JsonProperty("path")]
        public string Path { get; set; }

        [JsonProperty("location", NullValueHandling = NullValueHandling.Ignore)]
        public string Location { get; set; }
    }

    public sealed class TagUsagesResult
    {
        [JsonProperty("usages")]
        public List<TagUsage> Usages { get; set; } = new List<TagUsage>();

        [JsonProperty("source")]
        public string Source { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // blocks.* / udt.* / db.*

    public sealed class CreateFromSourceParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        /// <summary>Block group (or PLC data type group, for UDT sources) path; system groups when absent.</summary>
        [JsonProperty("group")]
        public ObjectPath Group { get; set; }

        [JsonProperty("file_name", Required = Required.Always)]
        public string FileName { get; set; }

        [JsonProperty("source_text", Required = Required.Always)]
        public string SourceText { get; set; }

        [JsonProperty("overwrite")]
        public bool Overwrite { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class CreateFromSourceResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("generated")]
        public List<ObjectPath> Generated { get; set; } = new List<ObjectPath>();

        [JsonProperty("compile", NullValueHandling = NullValueHandling.Ignore)]
        public CompileResult Compile { get; set; }
    }

    public sealed class ImportXmlParams : IValidatedParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        [JsonProperty("group")]
        public ObjectPath Group { get; set; }

        [JsonProperty("export_id")]
        public string ExportId { get; set; }

        [JsonProperty("path")]
        public string Path { get; set; }

        [JsonProperty("overwrite")]
        public bool Overwrite { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate()
        {
            if (string.IsNullOrEmpty(ExportId) == string.IsNullOrEmpty(Path))
                throw WorkerException.InvalidParams("invalid params: exactly one of `export_id` and `path` is required");
        }
    }

    public sealed class ImportXmlResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("imported")]
        public List<ObjectPath> Imported { get; set; } = new List<ObjectPath>();
    }

    /// <summary><c>blocks.import_sd</c> params: one SIMATIC SD document (.s7dcl text, optional .s7res text).</summary>
    public sealed class ImportSdParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        [JsonProperty("group")]
        public ObjectPath Group { get; set; }

        /// <summary>Block name; must equal the name in the document header; also the file name without extension.</summary>
        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("document", Required = Required.Always)]
        public string Document { get; set; }

        [JsonProperty("resources")]
        public string Resources { get; set; }

        [JsonProperty("overwrite")]
        public bool Overwrite { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class ImportSdResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("imported")]
        public List<ObjectPath> Imported { get; set; } = new List<ObjectPath>();

        [JsonProperty("compile", NullValueHandling = NullValueHandling.Ignore)]
        public CompileResult Compile { get; set; }

        /// <summary>Messages of the Openness import result (TIA's text, bounded); omitted when empty.</summary>
        [JsonProperty("messages", NullValueHandling = NullValueHandling.Ignore)]
        public List<string> Messages { get; set; }
    }

    public sealed class RenameParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("new_name", Required = Required.Always)]
        public string NewName { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class UdtExportParams : IValidatedParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("format", Required = Required.Always)]
        public string Format { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        public void Validate()
        {
            if (Format != ExportFormats.Xml && Format != ExportFormats.SclSource)
                throw WorkerException.InvalidParams("invalid params: unknown udt export format `" + Format + "` (xml|scl_source)");
        }
    }

    public sealed class CreateInstanceParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        [JsonProperty("group")]
        public ObjectPath Group { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        /// <summary>Path of the FB the instance DB belongs to.</summary>
        [JsonProperty("fb", Required = Required.Always)]
        public ObjectPath Fb { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class SetStartValuesParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        /// <summary>Member path (dotted, as in the DB interface, e.g. <c>Motor.Speed</c>, <c>Arr[0]</c>) -> literal.</summary>
        [JsonProperty("values", Required = Required.Always)]
        public SortedDictionary<string, string> Values { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class SetStartValuesResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("applied")]
        public List<string> Applied { get; set; } = new List<string>();

        /// <summary>Compile of the DB after the change (absent for dry runs and no-op writes).</summary>
        [JsonProperty("compile", NullValueHandling = NullValueHandling.Ignore)]
        public CompileResult Compile { get; set; }
    }

    /// <summary><c>{changed, path, compile?}</c> (db.create_instance; compile absent for dry runs).</summary>
    public sealed class CreateInstanceResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("compile", NullValueHandling = NullValueHandling.Ignore)]
        public CompileResult Compile { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // snapshot.list

    public sealed class SnapshotListParams
    {
        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class SnapshotInfo
    {
        [JsonProperty("snapshot_id")]
        public string SnapshotId { get; set; }

        [JsonProperty("label")]
        public string Label { get; set; }

        [JsonProperty("hash")]
        public string Hash { get; set; }

        /// <summary>UTC, ISO 8601.</summary>
        [JsonProperty("created_at")]
        public string CreatedAt { get; set; }
    }

    public sealed class SnapshotListResult
    {
        [JsonProperty("snapshots")]
        public List<SnapshotInfo> Snapshots { get; set; } = new List<SnapshotInfo>();
    }

    public sealed class SnapshotCreateResult
    {
        [JsonProperty("snapshot_id")]
        public string SnapshotId { get; set; }

        [JsonProperty("hash")]
        public string Hash { get; set; }
    }

    public sealed class SnapshotRestoreResult
    {
        [JsonProperty("hash")]
        public string Hash { get; set; }
    }
}
