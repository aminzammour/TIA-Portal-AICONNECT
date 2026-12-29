using System.Collections.Generic;
using Newtonsoft.Json;

namespace Tia.Worker.Common
{
    // xref.references (ADR-0028, docs/worker-protocol.md section 6.8): TIA's cross-references of one block,
    // PLC data type or tag, nearly as TIA reports them. Mirrors crates/tia-protocol/src/xref.rs.

    public static class XrefTargetKinds
    {
        public const string Block = "block";
        public const string Udt = "udt";
        public const string Tag = "tag";
    }

    public sealed class XrefParams
    {
        [JsonProperty("plc", Required = Required.Always)]
        public string Plc { get; set; }

        /// <summary><c>block</c>, <c>udt</c> or <c>tag</c> (<see cref="XrefTargetKinds"/>).</summary>
        [JsonProperty("kind", Required = Required.Always)]
        public string Kind { get; set; }

        [JsonProperty("name", Required = Required.Always)]
        public string Name { get; set; }

        [JsonProperty("table")]
        public ObjectPath Table { get; set; }

        [JsonProperty("member")]
        public string Member { get; set; }

        [JsonProperty("depth")]
        public int? Depth { get; set; }

        [JsonProperty("max_items")]
        public int? MaxItems { get; set; }
    }

    public sealed class XrefObject
    {
        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("type_name", NullValueHandling = NullValueHandling.Ignore)]
        public string TypeName { get; set; }

        [JsonProperty("address", NullValueHandling = NullValueHandling.Ignore)]
        public string Address { get; set; }

        [JsonProperty("tia_path", NullValueHandling = NullValueHandling.Ignore)]
        public string TiaPath { get; set; }

        [JsonProperty("device", NullValueHandling = NullValueHandling.Ignore)]
        public string Device { get; set; }
    }

    public sealed class XrefItem
    {
        [JsonProperty("member", NullValueHandling = NullValueHandling.Ignore)]
        public string Member { get; set; }

        [JsonProperty("member_address", NullValueHandling = NullValueHandling.Ignore)]
        public string MemberAddress { get; set; }

        /// <summary>Stable path of the referencing object when it maps to one.</summary>
        [JsonProperty("object", NullValueHandling = NullValueHandling.Ignore)]
        public string Object { get; set; }

        [JsonProperty("name")]
        public string Name { get; set; }

        [JsonProperty("type_name", NullValueHandling = NullValueHandling.Ignore)]
        public string TypeName { get; set; }

        [JsonProperty("tia_path", NullValueHandling = NullValueHandling.Ignore)]
        public string TiaPath { get; set; }

        [JsonProperty("object_address", NullValueHandling = NullValueHandling.Ignore)]
        public string ObjectAddress { get; set; }

        [JsonProperty("device", NullValueHandling = NullValueHandling.Ignore)]
        public string Device { get; set; }

        [JsonProperty("location", NullValueHandling = NullValueHandling.Ignore)]
        public string Location { get; set; }

        [JsonProperty("location_name", NullValueHandling = NullValueHandling.Ignore)]
        public string LocationName { get; set; }

        [JsonProperty("access", NullValueHandling = NullValueHandling.Ignore)]
        public string Access { get; set; }

        [JsonProperty("reference_type", NullValueHandling = NullValueHandling.Ignore)]
        public string ReferenceType { get; set; }

        [JsonProperty("referenced_as", NullValueHandling = NullValueHandling.Ignore)]
        public string ReferencedAs { get; set; }

        [JsonProperty("address", NullValueHandling = NullValueHandling.Ignore)]
        public string Address { get; set; }

        [JsonProperty("location_type", NullValueHandling = NullValueHandling.Ignore)]
        public string LocationType { get; set; }
    }

    public sealed class XrefResult
    {
        [JsonProperty("source")]
        public string Source { get; set; }

        [JsonProperty("path")]
        public string Path { get; set; }

        [JsonProperty("object", NullValueHandling = NullValueHandling.Ignore)]
        public XrefObject Object { get; set; }

        /// <summary><c>OB</c>, <c>FB</c>, <c>FC</c>, <c>GlobalDB</c>, <c>InstanceDB</c>, <c>ArrayDB</c> (blocks only).</summary>
        [JsonProperty("block_kind", NullValueHandling = NullValueHandling.Ignore)]
        public string BlockKind { get; set; }

        [JsonProperty("instance_of", NullValueHandling = NullValueHandling.Ignore)]
        public string InstanceOf { get; set; }

        [JsonProperty("items")]
        public List<XrefItem> Items { get; set; } = new List<XrefItem>();

        [JsonProperty("total")]
        public int Total { get; set; }

        [JsonProperty("truncated")]
        public bool Truncated { get; set; }

        [JsonProperty("unmatched_member", NullValueHandling = NullValueHandling.Ignore)]
        public string UnmatchedMember { get; set; }

        [JsonProperty("available", NullValueHandling = NullValueHandling.Ignore)]
        public List<string> Available { get; set; }
    }
}
