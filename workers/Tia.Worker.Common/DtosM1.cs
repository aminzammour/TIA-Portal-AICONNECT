using System.Collections.Generic;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace Tia.Worker.Common
{
    // M1 DTOs mirroring crates/tia-protocol/src/types.rs (schemas/worker/*.schema.json). Same conventions as
    // Dtos.cs: params are strict (Required.Always for required members, unknown members rejected by the
    // dispatcher); optional result members are omitted when null.

    /// <summary>Params with checks beyond JSON shape (enums as strings); failures are -32602.</summary>
    public interface IValidatedParams
    {
        /// <summary>Throws <see cref="WorkerException.InvalidParams"/> when invalid.</summary>
        void Validate();
    }

    // ------------------------------------------------------------------------------------------------
    // session.*

    public sealed class LaunchParams
    {
        [JsonProperty("ui", Required = Required.Always)]
        public bool Ui { get; set; }
    }

    /// <summary><c>session.attach</c>: <c>pid</c> optional (omitted = choose), <c>timeout_s</c> per attempt (1..=600, default 60).</summary>
    public sealed class AttachParams
    {
        public const uint DefaultTimeoutS = 60;
        public const uint MaxTimeoutS = 600;

        [JsonProperty("pid", NullValueHandling = NullValueHandling.Ignore)]
        public uint? Pid { get; set; }

        [JsonProperty("timeout_s", NullValueHandling = NullValueHandling.Ignore)]
        public uint? TimeoutS { get; set; }
    }

    public sealed class OpenProjectParams
    {
        /// <summary>Absolute path of the <c>.apNN</c> project file.</summary>
        [JsonProperty("path", Required = Required.Always)]
        public string Path { get; set; }
    }

    public sealed class CreateProjectParams
    {
        [JsonProperty("dir", Required = Required.Always)]
        public string Dir { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    /// <summary><c>session.retrieve_archive</c> params (<c>RetrieveArchiveParams.schema.json</c>).</summary>
    public sealed class RetrieveArchiveParams
    {
        /// <summary>Absolute path of the <c>.zapNN</c> archive (never modified).</summary>
        [JsonProperty("archive", Required = Required.Always)]
        public string Archive { get; set; }

        /// <summary>Absolute target directory: must not exist or be empty.</summary>
        [JsonProperty("target_dir", Required = Required.Always)]
        public string TargetDir { get; set; }

        [JsonProperty("upgrade")]
        public bool Upgrade { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    /// <summary>
    /// <c>session.retrieve_archive</c> result (<c>RetrieveArchiveResult.schema.json</c>): the members of
    /// <see cref="SessionStatus"/> (flattened) plus the archive provenance.
    /// </summary>
    public sealed class RetrieveArchiveResult
    {
        [JsonProperty("connected")]
        public bool Connected { get; set; }

        [JsonProperty("mode")]
        public string Mode { get; set; } = SessionMode.None;

        [JsonProperty("tia_pid", NullValueHandling = NullValueHandling.Ignore)]
        public uint? TiaPid { get; set; }

        [JsonProperty("ui", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Ui { get; set; }

        [JsonProperty("project", NullValueHandling = NullValueHandling.Ignore)]
        public ProjectInfo Project { get; set; }

        [JsonProperty("degraded", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Degraded { get; set; }

        [JsonProperty("degraded_reason", NullValueHandling = NullValueHandling.Ignore)]
        public string DegradedReason { get; set; }

        [JsonProperty("retrieved_from")]
        public string RetrievedFrom { get; set; }

        [JsonProperty("upgraded")]
        public bool Upgraded { get; set; }

        /// <summary><c>V19</c>, <c>V21</c>, ... parsed from the archive extension.</summary>
        [JsonProperty("source_version", NullValueHandling = NullValueHandling.Ignore)]
        public string SourceVersion { get; set; }

        public static RetrieveArchiveResult From(SessionStatus s, string retrievedFrom, bool upgraded, string sourceVersion) =>
            new RetrieveArchiveResult
            {
                Connected = s.Connected,
                Mode = s.Mode,
                TiaPid = s.TiaPid,
                Ui = s.Ui,
                Project = s.Project,
                Degraded = s.Degraded,
                DegradedReason = s.DegradedReason,
                RetrievedFrom = retrievedFrom,
                Upgraded = upgraded,
                SourceVersion = sourceVersion,
            };
    }

    public sealed class SaveParams
    {
        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public static class ProcessMode
    {
        public const string Ui = "ui";
        public const string Headless = "headless";
    }

    public sealed class RunningProcess
    {
        [JsonProperty("pid")]
        public uint Pid { get; set; }

        [JsonProperty("project_path", NullValueHandling = NullValueHandling.Ignore)]
        public string ProjectPath { get; set; }

        [JsonProperty("mode")]
        public string Mode { get; set; }
    }

    public sealed class ListRunningResult
    {
        [JsonProperty("processes")]
        public List<RunningProcess> Processes { get; set; } = new List<RunningProcess>();
    }

    // ------------------------------------------------------------------------------------------------
    // project.*

    public sealed class TreeParams
    {
        public const uint DefaultDepth = 2;

        [JsonProperty("root")]
        public ObjectPath Root { get; set; }

        [JsonProperty("depth")]
        public uint? Depth { get; set; }

        [JsonProperty("cursor")]
        public string Cursor { get; set; }

        [JsonProperty("limit")]
        public uint? Limit { get; set; }

        [JsonIgnore]
        public uint EffectiveDepth => Depth ?? DefaultDepth;
    }

    public sealed class TreeNode
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        /// <summary>Openness type name of the node (e.g. <c>Device</c>, <c>PlcBlockUserGroup</c>, <c>FB</c>).</summary>
        [JsonProperty("kind")]
        public string Kind { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("has_children")]
        public bool HasChildren { get; set; }
    }

    public sealed class TreeResult
    {
        [JsonProperty("nodes")]
        public List<TreeNode> Nodes { get; set; }

        [JsonProperty("next_cursor", NullValueHandling = NullValueHandling.Ignore)]
        public string NextCursor { get; set; }
    }

    public sealed class DeviceInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("type_identifier", NullValueHandling = NullValueHandling.Ignore)]
        public string TypeIdentifier { get; set; }

        [JsonProperty("order_number", NullValueHandling = NullValueHandling.Ignore)]
        public string OrderNumber { get; set; }
    }

    public sealed class ListDevicesResult
    {
        [JsonProperty("devices")]
        public List<DeviceInfo> Devices { get; set; }
    }

    public sealed class PlcSoftwareInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("device_path")]
        public ObjectPath DevicePath { get; set; }
    }

    public sealed class ListPlcSoftwareResult
    {
        [JsonProperty("plcs")]
        public List<PlcSoftwareInfo> Plcs { get; set; }
    }

    public sealed class ProjectHashResult
    {
        [JsonProperty("hash")]
        public string Hash { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // blocks.*

    public sealed class BlocksListParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        [JsonProperty("group")]
        public ObjectPath Group { get; set; }

        [JsonProperty("cursor")]
        public string Cursor { get; set; }

        [JsonProperty("limit")]
        public uint? Limit { get; set; }
    }

    /// <summary><c>BlockKind</c> strings.</summary>
    public static class BlockKinds
    {
        public const string Ob = "OB";
        public const string Fb = "FB";
        public const string Fc = "FC";
        public const string GlobalDb = "GlobalDB";
        public const string InstanceDb = "InstanceDB";
        public const string ArrayDb = "ArrayDB";
    }

    public sealed class BlockInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("kind")]
        public string Kind { get; set; }

        [JsonProperty("number")]
        public uint Number { get; set; }

        /// <summary>Stable ProgrammingLanguage string (Compat enum map).</summary>
        [JsonProperty("language")]
        public string Language { get; set; }

        [JsonProperty("consistent", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Consistent { get; set; }

        /// <summary>Change token: <c>PlcBlock.ModifiedDate</c> as UTC ISO 8601 (export cache key); omitted when unreadable.</summary>
        [JsonProperty("modified", NullValueHandling = NullValueHandling.Ignore)]
        public string Modified { get; set; }

        /// <summary>Instance DBs: <c>InstanceDB.InstanceOfName</c> (the FB or system FB); omitted for other blocks.</summary>
        [JsonProperty("instance_of", NullValueHandling = NullValueHandling.Ignore)]
        public string InstanceOf { get; set; }
    }

    public sealed class BlocksListResult
    {
        [JsonProperty("blocks")]
        public List<BlockInfo> Blocks { get; set; }

        [JsonProperty("next_cursor", NullValueHandling = NullValueHandling.Ignore)]
        public string NextCursor { get; set; }
    }

    /// <summary><c>ExportFormat</c> strings and their capability keys.</summary>
    public static class ExportFormats
    {
        public const string Xml = "xml";
        public const string SclSource = "scl_source";
        public const string SimaticSd = "simatic_sd";

        public static bool IsKnown(string f) => f == Xml || f == SclSource || f == SimaticSd;

        public static string CapabilityKey(string f) => "block.export." + f;
    }

    public sealed class BlockExportParams : IValidatedParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("format", Required = Required.Always)]
        public string Format { get; set; }

        public void Validate()
        {
            if (!ExportFormats.IsKnown(Format))
                throw WorkerException.InvalidParams("invalid params: unknown export format `" + Format + "` (xml|scl_source|simatic_sd)");
        }
    }

    public sealed class PathParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }
    }

    /// <summary>Reference to a file written into the session export folder (section 5).</summary>
    public sealed class ExportRef
    {
        [JsonProperty("export_id")]
        public string ExportId { get; set; }

        [JsonProperty("path")]
        public string Path { get; set; }

        [JsonProperty("bytes")]
        public ulong Bytes { get; set; }

        [JsonProperty("sha256")]
        public string Sha256 { get; set; }

        [JsonProperty("media_type")]
        public string MediaType { get; set; }
    }

    public sealed class InterfaceMember
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("datatype")]
        public string Datatype { get; set; }

        [JsonProperty("start_value", NullValueHandling = NullValueHandling.Ignore)]
        public string StartValue { get; set; }

        [JsonProperty("comment", NullValueHandling = NullValueHandling.Ignore)]
        public string Comment { get; set; }

        [JsonProperty("retain", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Retain { get; set; }
    }

    public sealed class InterfaceSection
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("members")]
        public List<InterfaceMember> Members { get; set; } = new List<InterfaceMember>();
    }

    public sealed class BlockInterface
    {
        [JsonProperty("sections")]
        public List<InterfaceSection> Sections { get; set; } = new List<InterfaceSection>();
    }

    // ------------------------------------------------------------------------------------------------
    // tags.* / udt.*

    public sealed class PlcParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }
    }

    public sealed class TagTableInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("tag_count")]
        public uint TagCount { get; set; }

        /// <summary>Change token: <c>PlcTagTable.ModifiedTimeStamp</c> as UTC ISO 8601; omitted when unreadable.</summary>
        [JsonProperty("modified", NullValueHandling = NullValueHandling.Ignore)]
        public string Modified { get; set; }
    }

    public sealed class ListTablesResult
    {
        [JsonProperty("tables")]
        public List<TagTableInfo> Tables { get; set; }
    }

    public sealed class ListTagsParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("cursor")]
        public string Cursor { get; set; }

        [JsonProperty("limit")]
        public uint? Limit { get; set; }
    }

    public sealed class TagInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("datatype")]
        public string Datatype { get; set; }

        /// <summary>Logical address, e.g. <c>%I0.0</c>; empty when none.</summary>
        [JsonProperty("address")]
        public string Address { get; set; }

        [JsonProperty("comment", NullValueHandling = NullValueHandling.Ignore)]
        public string Comment { get; set; }

        [JsonProperty("accessible", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Accessible { get; set; }

        [JsonProperty("visible", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Visible { get; set; }

        [JsonProperty("writable", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Writable { get; set; }

        /// <summary>Comment per culture (tags.set_tag / tags.set_tags_bulk read-back only; section 6.9).</summary>
        [JsonProperty("comments", NullValueHandling = NullValueHandling.Ignore)]
        public SortedDictionary<string, string> Comments { get; set; }
    }

    public sealed class ListTagsResult
    {
        [JsonProperty("tags")]
        public List<TagInfo> Tags { get; set; }

        [JsonProperty("next_cursor", NullValueHandling = NullValueHandling.Ignore)]
        public string NextCursor { get; set; }
    }

    public sealed class CreateTagParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("datatype", Required = Required.Always)]
        public string Datatype { get; set; }

        [JsonProperty("address")]
        public string Address { get; set; }

        [JsonProperty("comment")]
        public string Comment { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class DeleteTagParams
    {
        [JsonProperty("table", Required = Required.Always)]
        public ObjectPath Table { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class UdtInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        /// <summary>Change token: <c>PlcType.ModifiedDate</c> as UTC ISO 8601; omitted when unreadable.</summary>
        [JsonProperty("modified", NullValueHandling = NullValueHandling.Ignore)]
        public string Modified { get; set; }
    }

    public sealed class UdtListResult
    {
        [JsonProperty("udts")]
        public List<UdtInfo> Udts { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // plc.compile / snapshot.* (params only: not implemented by the real worker yet)

    public sealed class CompileParams : IValidatedParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        /// <summary>Most messages listed (1..1000, default 1000); every message is still counted.</summary>
        [JsonProperty("max_messages")]
        public uint? MaxMessages { get; set; }

        /// <summary>Messages listed: <c>error</c>, <c>warning</c> (errors and warnings), <c>all</c> (default).</summary>
        [JsonProperty("severity")]
        public string Severity { get; set; }

        public void Validate()
        {
            if (Severity != null && !CompileMessageSelector.IsFilter(Severity))
                throw WorkerException.InvalidParams("invalid params: unknown severity `" + Severity + "` (error|warning|all)");
        }
    }

    public sealed class SnapshotCreateParams
    {
        [JsonProperty("label", Required = Required.Always)]
        public string Label { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }

        /// <summary>ADR-0020 backups: no content hash (empty <c>hash</c>; restore skips the hash comparison).</summary>
        [JsonProperty("skip_hash")]
        public bool SkipHash { get; set; }
    }

    public sealed class SnapshotRestoreParams
    {
        [JsonProperty("snapshot_id", Required = Required.Always)]
        public string SnapshotId { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // object.*

    /// <summary><c>AttributeAccess</c> strings.</summary>
    public static class AttributeAccess
    {
        public const string Read = "read";
        public const string ReadWrite = "readwrite";
        public const string Write = "write";
    }

    public sealed class AttributeInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("type")]
        public string Type { get; set; }

        [JsonProperty("access")]
        public string Access { get; set; }
    }

    public sealed class ChildKind
    {
        /// <summary>Composition name.</summary>
        [JsonProperty("name")]
        public string Name { get; set; }

        /// <summary>Element type name.</summary>
        [JsonProperty("kind")]
        public string Kind { get; set; }
    }

    public sealed class ParameterInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("type")]
        public string Type { get; set; }
    }

    public sealed class MethodInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("parameters")]
        public List<ParameterInfo> Parameters { get; set; } = new List<ParameterInfo>();

        [JsonProperty("return_type")]
        public string ReturnType { get; set; }
    }

    public sealed class ObjectDescription
    {
        [JsonProperty("type")]
        public string Type { get; set; }

        [JsonProperty("attributes")]
        public List<AttributeInfo> Attributes { get; set; } = new List<AttributeInfo>();

        [JsonProperty("children")]
        public List<ChildKind> Children { get; set; } = new List<ChildKind>();

        [JsonProperty("services")]
        public List<string> Services { get; set; } = new List<string>();

        [JsonProperty("methods")]
        public List<MethodInfo> Methods { get; set; } = new List<MethodInfo>();
    }

    public sealed class GetAttributesParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        /// <summary>Attribute names; all readable attributes when absent.</summary>
        [JsonProperty("names")]
        public List<string> Names { get; set; }

        /// <summary>Read the attributes of this service (M6).</summary>
        [JsonProperty("service")]
        public string Service { get; set; }
    }

    public sealed class GetAttributesResult
    {
        [JsonProperty("values")]
        public SortedDictionary<string, JToken> Values { get; set; } =
            new SortedDictionary<string, JToken>(System.StringComparer.Ordinal);
    }

    public sealed class ListChildrenParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        /// <summary>Only this composition (e.g. <c>DeviceItems</c>, <c>Blocks</c>).</summary>
        [JsonProperty("composition")]
        public string Composition { get; set; }
    }

    public sealed class ChildInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("type")]
        public string Type { get; set; }
    }

    public sealed class ListChildrenResult
    {
        [JsonProperty("children")]
        public List<ChildInfo> Children { get; set; }
    }
}
