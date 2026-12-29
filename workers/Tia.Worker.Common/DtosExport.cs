using System.Collections.Generic;
using Newtonsoft.Json;

namespace Tia.Worker.Common
{
    // ------------------------------------------------------------------------------------------------
    // blocks.export_many (export cache, ADR-0021)

    /// <summary>One block of <c>blocks.export_many</c>: the formats are tried in order, the first that works wins.</summary>
    public sealed class ExportManyItem
    {
        [JsonProperty("path", Required = Required.Always)]
        public ObjectPath Path { get; set; }

        [JsonProperty("formats", Required = Required.Always)]
        public List<string> Formats { get; set; }
    }

    /// <summary><c>blocks.export_many</c> params: 1..=<see cref="MaxItems"/> blocks, each with 1..=3 formats.</summary>
    public sealed class ExportManyParams : IValidatedParams
    {
        public const int MaxItems = 200;

        [JsonProperty("items", Required = Required.Always)]
        public List<ExportManyItem> Items { get; set; }

        public void Validate()
        {
            if (Items == null || Items.Count == 0 || Items.Count > MaxItems)
                throw WorkerException.InvalidParams("invalid params: items must hold 1.." + MaxItems + " blocks");
            foreach (var it in Items)
            {
                if (it.Formats == null || it.Formats.Count == 0 || it.Formats.Count > 3)
                    throw WorkerException.InvalidParams("invalid params: formats must hold 1..3 export formats");
                foreach (var f in it.Formats)
                    if (!ExportFormats.IsKnown(f))
                        throw WorkerException.InvalidParams("invalid params: unknown export format `" + f + "` (xml|scl_source|simatic_sd)");
            }
        }
    }

    /// <summary>Error of one item (the call itself succeeded).</summary>
    public sealed class ItemError
    {
        [JsonProperty("code")]
        public string Code { get; set; }

        [JsonProperty("message")]
        public string Message { get; set; }
    }

    /// <summary>Result of one block: <c>export</c> + <c>format</c> on success, else <c>error</c> (of the last format tried).</summary>
    public sealed class ExportManyResultItem
    {
        [JsonProperty("path")]
        public ObjectPath Path { get; set; }

        [JsonProperty("format", NullValueHandling = NullValueHandling.Ignore)]
        public string Format { get; set; }

        [JsonProperty("export", NullValueHandling = NullValueHandling.Ignore)]
        public ExportRef Export { get; set; }

        [JsonProperty("error", NullValueHandling = NullValueHandling.Ignore)]
        public ItemError Error { get; set; }

        [JsonProperty("consistent", NullValueHandling = NullValueHandling.Ignore)]
        public bool? Consistent { get; set; }

        [JsonProperty("modified", NullValueHandling = NullValueHandling.Ignore)]
        public string Modified { get; set; }

        [JsonProperty("elapsed_ms")]
        public ulong ElapsedMs { get; set; }
    }

    public sealed class ExportManyResult
    {
        [JsonProperty("items")]
        public List<ExportManyResultItem> Items { get; set; }

        [JsonProperty("elapsed_ms")]
        public ulong ElapsedMs { get; set; }
    }
}
