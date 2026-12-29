using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Newtonsoft.Json;

namespace Tia.Tools.Fixtures
{
    /// <summary>
    /// tests/fixtures/sample.v21.json. No Siemens type here. Unknown members are rejected so a typo in the spec
    /// fails loudly instead of silently producing a different fixture.
    /// </summary>
    [JsonObject(MissingMemberHandling = MissingMemberHandling.Error)]
    internal sealed class FixtureSpec
    {
        [JsonProperty("$comment")] public string Comment { get; set; }
        [JsonProperty("spec_version", Required = Required.Always)] public int SpecVersion { get; set; }
        [JsonProperty("tia_version", Required = Required.Always)] public string TiaVersion { get; set; }
        [JsonProperty("project_name", Required = Required.Always)] public string ProjectName { get; set; }
        [JsonProperty("cpu", Required = Required.Always)] public CpuSpec Cpu { get; set; }
        [JsonProperty("block_groups")] public List<string> BlockGroups { get; set; } = new List<string>();
        [JsonProperty("sources", Required = Required.Always)] public List<SourceSpec> Sources { get; set; }
        [JsonProperty("delete_sources_after_generate")] public bool DeleteSourcesAfterGenerate { get; set; } = true;
        [JsonProperty("tag_table", Required = Required.Always)] public TagTableSpec TagTable { get; set; }
        [JsonProperty("expect", Required = Required.Always)] public ExpectSpec Expect { get; set; }
        [JsonProperty("compile")] public CompileSpec Compile { get; set; } = new CompileSpec();

        /// <summary>Absolute path of the spec file (set by <see cref="Load"/>).</summary>
        [JsonIgnore] public string SpecPath { get; set; }

        public static FixtureSpec Load(string path)
        {
            var text = File.ReadAllText(path);
            var spec = JsonConvert.DeserializeObject<FixtureSpec>(text, new JsonSerializerSettings
            {
                MissingMemberHandling = MissingMemberHandling.Error,
            }) ?? throw new FixtureException("spec " + path + " is empty");
            spec.SpecPath = Path.GetFullPath(path);
            spec.Validate();
            return spec;
        }

        /// <summary>Absolute path of a source file named relative to the spec.</summary>
        public string Resolve(string relative) =>
            Path.GetFullPath(Path.Combine(Path.GetDirectoryName(SpecPath) ?? ".", relative));

        private void Validate()
        {
            if (SpecVersion != 1)
                throw new FixtureException("unsupported spec_version " + SpecVersion + " (expected 1)");
            if (TiaVersion != "V21")
                throw new FixtureException("spec is for " + TiaVersion + "; this tool builds V21 fixtures only");
            if (string.IsNullOrWhiteSpace(ProjectName) || ProjectName.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0)
                throw new FixtureException("invalid project_name `" + ProjectName + "`");
            if (Cpu.CatalogFilters == null || Cpu.CatalogFilters.Count == 0 || Cpu.CatalogFilters.Any(string.IsNullOrWhiteSpace))
                throw new FixtureException("cpu.catalog_filters must list at least one non-empty filter");
            foreach (var s in Sources)
            {
                if (s.Kind != "blocks" && s.Kind != "types")
                    throw new FixtureException("source " + s.File + ": kind must be `blocks` or `types`");
                if (s.Kind == "types" && s.Group != null)
                    throw new FixtureException("source " + s.File + ": type sources are generated into PLC data types (no group)");
                if (s.Group != null && !BlockGroups.Contains(s.Group))
                    throw new FixtureException("source " + s.File + ": group `" + s.Group + "` is not listed in block_groups");
                var full = Resolve(s.File);
                if (!File.Exists(full))
                    throw new FixtureException("source file not found: " + full);
                // Openness generates blocks from ASCII sources only (docs/verified-facts.md section 5).
                var bytes = File.ReadAllBytes(full);
                if (bytes.Any(b => b > 0x7F))
                    throw new FixtureException("source " + full + " is not pure ASCII");
            }
        }
    }

    internal sealed class CpuSpec
    {
        /// <summary>HardwareCatalog.Find filters, tried in order; the first one with OrderNumber candidates wins.</summary>
        [JsonProperty("catalog_filters", Required = Required.Always)] public List<string> CatalogFilters { get; set; }
        [JsonProperty("device_name", Required = Required.Always)] public string DeviceName { get; set; }
        [JsonProperty("item_name", Required = Required.Always)] public string ItemName { get; set; }
    }

    internal sealed class SourceSpec
    {
        [JsonProperty("file", Required = Required.Always)] public string File { get; set; }
        /// <summary><c>blocks</c> (FB/FC/OB/DB) or <c>types</c> (UDT).</summary>
        [JsonProperty("kind", Required = Required.Always)] public string Kind { get; set; }
        /// <summary>Block user group (below Program blocks) to generate into; null = Program blocks root.</summary>
        [JsonProperty("group")] public string Group { get; set; }
    }

    internal sealed class TagTableSpec
    {
        /// <summary>Use the PLC's default tag table (IsDefault) instead of creating one.</summary>
        [JsonProperty("use_default")] public bool UseDefault { get; set; } = true;
        /// <summary>Name the contract cases address; a mismatch is reported as an error.</summary>
        [JsonProperty("expected_name", Required = Required.Always)] public string ExpectedName { get; set; }
        [JsonProperty("tags", Required = Required.Always)] public List<TagSpec> Tags { get; set; }
    }

    internal sealed class TagSpec
    {
        [JsonProperty("name", Required = Required.Always)] public string Name { get; set; }
        [JsonProperty("datatype", Required = Required.Always)] public string DataType { get; set; }
        [JsonProperty("address", Required = Required.Always)] public string Address { get; set; }
    }

    internal sealed class ExpectSpec
    {
        [JsonProperty("plc_software_name", Required = Required.Always)] public string PlcSoftwareName { get; set; }
        /// <summary>Blocks that must exist after generation (path below Program blocks).</summary>
        [JsonProperty("blocks", Required = Required.Always)] public List<ExpectedBlock> Blocks { get; set; }
        [JsonProperty("udts", Required = Required.Always)] public List<string> Udts { get; set; }
        /// <summary>Blocks TIA creates itself (e.g. OB Main with the CPU); missing ones are warnings, not errors.</summary>
        [JsonProperty("created_by_tia")] public List<ExpectedBlock> CreatedByTia { get; set; } = new List<ExpectedBlock>();
    }

    internal sealed class ExpectedBlock
    {
        [JsonProperty("path", Required = Required.Always)] public string Path { get; set; }
        [JsonProperty("kind", Required = Required.Always)] public string Kind { get; set; }
        /// <summary>Expected ProgrammingLanguage as a string; null = not checked.</summary>
        [JsonProperty("language")] public string Language { get; set; }
    }

    internal sealed class CompileSpec
    {
        [JsonProperty("max_errors")] public int MaxErrors { get; set; }
    }

    /// <summary>A fixture build error with a clear message (exit code 1).</summary>
    internal sealed class FixtureException : Exception
    {
        public FixtureException(string message) : base(message) { }

        public FixtureException(string message, Exception inner) : base(message, inner) { }
    }
}
