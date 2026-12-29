using System.Collections.Generic;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

namespace Tia.Worker.Common
{
    // M6 DTOs (docs/worker-protocol.md section 6.4, crates/tia-protocol/src/m6.rs): generic object writes
    // (object.set_attributes, object.invoke) and libraries (lib.*). Same conventions as DtosM1/M2.

    /// <summary><c>object.describe</c> params: <c>{path, service?}</c>.</summary>
    public sealed class ObjectDescribeParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        /// <summary>Describe this service of the object (type name from <c>services</c>).</summary>
        [JsonProperty("service")]
        public string Service { get; set; }
    }

    public sealed class SetAttributesParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("service")]
        public string Service { get; set; }

        [JsonProperty("values", Required = Required.Always)]
        public SortedDictionary<string, JToken> Values { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class SetAttributesResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("values")]
        public SortedDictionary<string, JToken> Values { get; set; } =
            new SortedDictionary<string, JToken>(System.StringComparer.Ordinal);
    }

    public sealed class InvokeParams
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("service")]
        public string Service { get; set; }

        [JsonProperty("composition")]
        public string Composition { get; set; }

        [JsonProperty("method", Required = Required.Always)]
        public string Method { get; set; }

        [JsonProperty("args")]
        public List<JToken> Args { get; set; } = new List<JToken>();

        [JsonProperty("signature")]
        public List<string> Signature { get; set; }

        [JsonProperty("expect_member")]
        public string ExpectMember { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class InvokeResult
    {
        [JsonProperty("member_id")]
        public string MemberId { get; set; }

        [JsonProperty("method")]
        public string Method { get; set; }

        [JsonProperty("parameters")]
        public List<ParameterInfo> Parameters { get; set; } = new List<ParameterInfo>();

        [JsonProperty("return_type")]
        public string ReturnType { get; set; }

        [JsonProperty("invoked")]
        public bool Invoked { get; set; }

        [JsonProperty("result")]
        public JToken Result { get; set; } = JValue.CreateNull();

        [JsonProperty("exports", NullValueHandling = NullValueHandling.Ignore)]
        public List<ExportRef> Exports { get; set; }
    }

    // ------------------------------------------------------------------------------------------------
    // lib.*

    public static class LibraryKinds
    {
        public const string Project = "project";
        public const string Global = "global";
    }

    public sealed class LibraryInfo
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("kind")]
        public string Kind { get; set; }

        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("file", NullValueHandling = NullValueHandling.Ignore)]
        public string File { get; set; }

        [JsonProperty("read_only")]
        public bool ReadOnly { get; set; }
    }

    public sealed class GlobalLibraryEntry
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("file", NullValueHandling = NullValueHandling.Ignore)]
        public string File { get; set; }

        [JsonProperty("system")]
        public bool System { get; set; }

        [JsonProperty("open")]
        public bool Open { get; set; }
    }

    public sealed class LibListResult
    {
        [JsonProperty("libraries")]
        public List<LibraryInfo> Libraries { get; set; } = new List<LibraryInfo>();

        [JsonProperty("available")]
        public List<GlobalLibraryEntry> Available { get; set; } = new List<GlobalLibraryEntry>();
    }

    public sealed class LibOpenGlobalParams
    {
        [JsonProperty("file")]
        public string File { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }
    }

    public sealed class LibraryParams
    {
        [JsonProperty("library", Required = Required.Always)]
        public ObjectPath Library { get; set; }
    }

    public sealed class LibTypeVersionInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("version")]
        public string Version { get; set; }

        [JsonProperty("state")]
        public string State { get; set; }
    }

    public sealed class LibTypeInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("type")]
        public string Type { get; set; }

        [JsonProperty("versions")]
        public List<LibTypeVersionInfo> Versions { get; set; } = new List<LibTypeVersionInfo>();
    }

    public sealed class LibTypesResult
    {
        [JsonProperty("types")]
        public List<LibTypeInfo> Types { get; set; } = new List<LibTypeInfo>();

        [JsonProperty("folders")]
        public List<ObjectPath> Folders { get; set; } = new List<ObjectPath>();
    }

    public sealed class MasterCopyInfo
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }
    }

    public sealed class LibMasterCopiesResult
    {
        [JsonProperty("master_copies")]
        public List<MasterCopyInfo> MasterCopies { get; set; } = new List<MasterCopyInfo>();

        [JsonProperty("folders")]
        public List<ObjectPath> Folders { get; set; } = new List<ObjectPath>();
    }

    public sealed class LibCreateMasterCopyParams
    {
        [JsonProperty("source", Required = Required.Always)]
        public ObjectPath Source { get; set; }

        [JsonProperty("folder")]
        public ObjectPath Folder { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class LibInstantiateParams
    {
        [JsonProperty("source", Required = Required.Always)]
        public ObjectPath Source { get; set; }

        [JsonProperty("target", Required = Required.Always)]
        public ObjectPath Target { get; set; }

        [JsonProperty("dry_run")]
        public bool DryRun { get; set; }
    }

    public sealed class LibInstantiateResult
    {
        [JsonProperty("changed")]
        public bool Changed { get; set; }

        [JsonProperty("created")]
        public List<ObjectPath> Created { get; set; } = new List<ObjectPath>();
    }
}
