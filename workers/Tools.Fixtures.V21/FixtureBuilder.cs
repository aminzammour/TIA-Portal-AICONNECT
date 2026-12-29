using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Siemens.Engineering.Compiler;
using Siemens.Engineering.HW;
using Siemens.Engineering.HW.Features;
using Siemens.Engineering.HW.HardwareCatalog;
using Siemens.Engineering.SW;
using Siemens.Engineering.SW.Blocks;
using Siemens.Engineering.SW.ExternalSources;
using Siemens.Engineering.SW.Tags;
using Siemens.Engineering.SW.Types;

namespace Tia.Tools.Fixtures
{
    /// <summary>
    /// Builds the fixture project through Openness V21. Every member used is listed in coverage/V21.json:
    /// <c>new TiaPortal(TiaPortalMode)</c>, <c>TiaPortal.GetCurrentProcess().Id</c>, <c>TiaPortal.Projects.Create(DirectoryInfo, string)</c>,
    /// <c>TiaPortal.HardwareCatalog.Find(string)</c> -> <c>CatalogEntry</c>, <c>Devices.CreateWithItem(typeId, itemName, deviceName)</c>,
    /// <c>DeviceItem.GetService&lt;SoftwareContainer&gt;().Software</c>, <c>PlcBlockUserGroupComposition.Find/Create</c>,
    /// <c>PlcExternalSourceComposition.CreateFromFile(name, path)</c>, <c>PlcExternalSource.GenerateBlocksFromSource(...)</c>,
    /// <c>PlcExternalSource.Delete()</c>, <c>PlcTagComposition.Create(name, dataTypeName, logicalAddress)</c>,
    /// <c>PlcSoftware.GetService&lt;ICompilable&gt;().Compile()</c>, <c>Project.Save()</c>, <c>Project.Close()</c>, <c>TiaPortal.Dispose()</c>.
    /// Only the TIA Portal launched here is ever closed. Nothing in this file has run against TIA yet (T3 pending).
    /// </summary>
    internal static class FixtureBuilder
    {
        public const string ManifestName = "fixtures.manifest.json";
        private const string Launcher = "Tools.Fixtures.V21";

        public static int Run(Options opts, TextWriter stdout, TextWriter stderr)
        {
            var spec = FixtureSpec.Load(opts.SpecPath);
            var projectDir = Path.Combine(opts.OutDir, spec.ProjectName);
            if (Directory.Exists(projectDir))
                throw new FixtureException("project folder " + projectDir + " already exists; remove it first (scripts/make-fixtures.ps1 -Force)");
            Directory.CreateDirectory(opts.OutDir);
            var manifestPath = Path.Combine(opts.OutDir, ManifestName);
            if (File.Exists(manifestPath))
                File.Delete(manifestPath); // never leave a manifest that does not describe the project next to it

            var manifest = new JObject
            {
                ["manifest_version"] = 1,
                ["tool"] = Launcher,
                ["tool_version"] = Program.ToolVersion,
                ["created_utc"] = DateTime.UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ", CultureInfo.InvariantCulture),
                ["tia_version"] = spec.TiaVersion,
                ["openness_base_assembly"] = OpennessVersion(),
                ["spec"] = new JObject
                {
                    ["file"] = Path.GetFileName(spec.SpecPath),
                    ["sha256"] = Sha256File(spec.SpecPath),
                    ["sources"] = new JArray(spec.Sources.Select(s => new JObject
                    {
                        ["file"] = s.File,
                        ["sha256"] = Sha256File(spec.Resolve(s.File)),
                    })),
                },
                ["ui"] = opts.Ui,
            };
            var warnings = new JArray();

            TiaPortal portal = null;
            Project project = null;
            int? tiaPid = null;
            try
            {
                stdout.WriteLine("launching TIA Portal " + (opts.Ui ? "with user interface" : "headless") + " ...");
                portal = new TiaPortal(opts.Ui ? TiaPortalMode.WithUserInterface : TiaPortalMode.WithoutUserInterface);
                tiaPid = portal.GetCurrentProcess().Id;
                PidLog.Record("tia", tiaPid.Value, Launcher, opts.PidFile, stderr);
                stdout.WriteLine("TIA Portal pid " + tiaPid.Value);
                manifest["tia_pid"] = tiaPid.Value;

                stdout.WriteLine("creating project " + spec.ProjectName + " in " + opts.OutDir);
                project = portal.Projects.Create(new DirectoryInfo(opts.OutDir), spec.ProjectName);
                manifest["project"] = new JObject
                {
                    ["name"] = spec.ProjectName,
                    ["folder"] = spec.ProjectName,
                    ["file"] = RelativePath(opts.OutDir, project.Path.FullName),
                };

                // --- CPU from the hardware catalog (never an invented type identifier) ---
                var cpu = ChooseCpu(portal.HardwareCatalog, spec.Cpu.CatalogFilters, stdout);
                manifest["cpu"] = cpu.Json;
                stdout.WriteLine("chosen CPU: " + cpu.TypeIdentifier + " (article " + cpu.ArticleNumber + ", version " + cpu.Version + ")");
                var device = project.Devices.CreateWithItem(cpu.TypeIdentifier, spec.Cpu.ItemName, spec.Cpu.DeviceName);
                var plcPath = new List<string>();
                var plc = FindPlc(device.DeviceItems, plcPath)
                          ?? throw new FixtureException("device " + spec.Cpu.DeviceName + " has no PLC software");
                manifest["device"] = new JObject
                {
                    ["name"] = device.Name,
                    ["type_identifier"] = device.TypeIdentifier,
                    ["items"] = DeviceItemsJson(device.DeviceItems, 0),
                };
                manifest["plc_software"] = new JObject
                {
                    ["name"] = plc.Name,
                    ["device_item_path"] = new JArray(plcPath),
                };
                if (plc.Name != spec.Expect.PlcSoftwareName)
                    throw new FixtureException("PLC software is named `" + plc.Name + "`, the spec expects `" + spec.Expect.PlcSoftwareName + "`");

                // --- block groups ---
                foreach (var g in spec.BlockGroups)
                {
                    if (plc.BlockGroup.Groups.Find(g) == null)
                        plc.BlockGroup.Groups.Create(g);
                    stdout.WriteLine("block group " + g);
                }

                // --- external sources -> blocks / types ---
                var generated = new JArray();
                foreach (var s in spec.Sources)
                {
                    var full = spec.Resolve(s.File);
                    var name = Path.GetFileName(full);
                    stdout.WriteLine("source " + s.File + " -> " + (s.Group == null ? (s.Kind == "types" ? "PLC data types" : "Program blocks") : "Program blocks/" + s.Group));
                    var src = plc.ExternalSourceGroup.ExternalSources.CreateFromFile(name, full);
                    if (s.Group != null)
                        src.GenerateBlocksFromSource(plc.BlockGroup.Groups.Find(s.Group), GenerateBlockOption.None);
                    else
                        src.GenerateBlocksFromSource(GenerateBlockOption.None);
                    var deleted = false;
                    if (spec.DeleteSourcesAfterGenerate)
                    {
                        src.Delete();
                        deleted = true;
                    }
                    generated.Add(new JObject { ["file"] = s.File, ["kind"] = s.Kind, ["group"] = s.Group, ["source_deleted"] = deleted });
                }

                // --- tags ---
                var table = spec.TagTable.UseDefault
                    ? AllTagTables(plc.TagTableGroup).FirstOrDefault(t => t.IsDefault)
                    : AllTagTables(plc.TagTableGroup).FirstOrDefault(t => t.Name == spec.TagTable.ExpectedName)
                      ?? plc.TagTableGroup.TagTables.Create(spec.TagTable.ExpectedName);
                if (table == null)
                    throw new FixtureException("PLC software " + plc.Name + " has no default tag table");
                if (table.Name != spec.TagTable.ExpectedName)
                    throw new FixtureException("default tag table is named `" + table.Name + "`, the spec (and the contract cases) expect `" +
                                               spec.TagTable.ExpectedName + "` (TIA UI/project language?)");
                foreach (var t in spec.TagTable.Tags)
                {
                    table.Tags.Create(t.Name, t.DataType, t.Address);
                    stdout.WriteLine("tag " + t.Name + " : " + t.DataType + " @ " + t.Address);
                }

                // --- verify what was generated against the spec ---
                CheckExpectations(plc, spec.Expect, warnings, stdout);

                // --- compile (0 errors required) ---
                stdout.WriteLine("compiling PLC software " + plc.Name + " ...");
                var compilable = plc.GetService<ICompilable>() ?? throw new FixtureException("PLC software is not compilable (no ICompilable service)");
                var result = compilable.Compile();
                var compileJson = new JObject
                {
                    ["state"] = result.State.ToString(),
                    ["errors"] = result.ErrorCount,
                    ["warnings"] = result.WarningCount,
                    ["messages"] = MessagesJson(result.Messages, 0, stdout),
                };
                manifest["compile"] = compileJson;
                stdout.WriteLine("compile: state " + result.State + ", errors " + result.ErrorCount + ", warnings " + result.WarningCount);
                if (result.ErrorCount > spec.Compile.MaxErrors)
                    throw new FixtureException("compile reported " + result.ErrorCount + " error(s); at most " + spec.Compile.MaxErrors + " allowed (messages above)");

                // --- inventory (what the contract cases can rely on) ---
                manifest["objects"] = new JObject
                {
                    ["block_groups"] = new JArray(spec.BlockGroups),
                    ["generated_from_sources"] = generated,
                    ["blocks"] = BlocksJson(plc),
                    ["udts"] = UdtsJson(plc),
                    ["tag_tables"] = TagTablesJson(plc),
                };

                project.Save();
                stdout.WriteLine("project saved");
                project.Close();
                project = null;
            }
            finally
            {
                if (project != null)
                {
                    try { project.Close(); }
                    catch (Exception e) when (IsOpennessOrInvalid(e)) { stderr.WriteLine("warn: closing the project failed: " + e.Message); }
                }
                if (portal != null)
                {
                    // Disposing the TiaPortal this tool created closes that TIA Portal instance (and only that one).
                    try { portal.Dispose(); }
                    catch (Exception e) when (IsOpennessOrInvalid(e)) { stderr.WriteLine("warn: disposing TIA Portal failed: " + e.Message); }
                }
                if (tiaPid.HasValue)
                    WaitForExit(tiaPid.Value, stdout, stderr);
            }

            // Project closed and TIA gone: hash every file of the project folder.
            manifest["warnings"] = warnings;
            manifest["files"] = HashTree(projectDir);
            WriteJson(manifestPath, manifest);
            stdout.WriteLine("manifest written: " + manifestPath);
            foreach (var w in warnings)
                stdout.WriteLine("WARNING: " + w);
            return 0;
        }

        // ------------------------------------------------------------------------------------------------
        // Hardware

        private sealed class CpuChoice
        {
            public string TypeIdentifier;
            public string ArticleNumber;
            public string Version;
            public JObject Json;
        }

        /// <summary>
        /// Deterministic choice: per filter (in spec order), keep <c>OrderNumber:</c> catalog entries whose article
        /// number starts with the filter (all OrderNumber entries if none does), sort them by TypeIdentifier
        /// (ordinal), take the article number of the first one and, among the entries of that article number, the
        /// highest firmware version (ties: last TypeIdentifier).
        /// </summary>
        private static CpuChoice ChooseCpu(HardwareCatalog catalog, IEnumerable<string> filters, TextWriter stdout)
        {
            var tried = new JArray();
            foreach (var filter in filters)
            {
                var entries = catalog.Find(filter) ?? new List<CatalogEntry>();
                var all = entries
                    .Select(e => new
                    {
                        Type = e.TypeIdentifier ?? "",
                        Article = e.ArticleNumber ?? "",
                        Version = e.Version ?? "",
                        Description = e.Description ?? "",
                        TypeName = e.TypeName ?? "",
                    })
                    .Where(e => e.Type.StartsWith("OrderNumber:", StringComparison.Ordinal))
                    .ToList();
                var prefixed = all.Where(e => e.Article.StartsWith(filter.Trim(), StringComparison.OrdinalIgnoreCase)).ToList();
                var candidates = (prefixed.Count > 0 ? prefixed : all).OrderBy(e => e.Type, StringComparer.Ordinal).ToList();
                stdout.WriteLine("catalog filter `" + filter + "`: " + entries.Count + " entries, " + candidates.Count + " OrderNumber candidates");
                tried.Add(new JObject { ["filter"] = filter, ["entries"] = entries.Count, ["candidates"] = candidates.Count });
                if (candidates.Count == 0)
                    continue;
                // Deterministic: newest article number (ordinal max), then its highest firmware version.
                var article = candidates.Select(c => c.Article).OrderBy(a => a, StringComparer.Ordinal).Last();
                var chosen = candidates
                    .Where(c => c.Article == article)
                    .OrderBy(c => ParseVersion(c.Version))
                    .ThenBy(c => c.Version, StringComparer.Ordinal)
                    .ThenBy(c => c.Type, StringComparer.Ordinal)
                    .Last();
                return new CpuChoice
                {
                    TypeIdentifier = chosen.Type,
                    ArticleNumber = chosen.Article,
                    Version = chosen.Version,
                    Json = new JObject
                    {
                        ["filter"] = filter,
                        ["filters_tried"] = tried,
                        ["type_identifier"] = chosen.Type,
                        ["article_number"] = chosen.Article,
                        ["version"] = chosen.Version,
                        ["type_name"] = chosen.TypeName,
                        ["description"] = chosen.Description,
                        ["candidates"] = new JArray(candidates.Take(100).Select(c => new JObject
                        {
                            ["type_identifier"] = c.Type,
                            ["article_number"] = c.Article,
                            ["version"] = c.Version,
                        })),
                    },
                };
            }
            throw new FixtureException("no OrderNumber CPU found in the hardware catalog for filters: " + string.Join(", ", filters));
        }

        /// <summary>"V2.9" / "2.9.1" -> Version; unparsable -> 0.0 (sorted first).</summary>
        private static Version ParseVersion(string v)
        {
            var s = (v ?? "").Trim().TrimStart('V', 'v');
            return System.Version.TryParse(s, out var parsed) ? parsed : new Version(0, 0);
        }

        private static PlcSoftware FindPlc(DeviceItemComposition items, List<string> path)
        {
            foreach (DeviceItem item in items)
            {
                path.Add(item.Name);
                if (item.GetService<SoftwareContainer>()?.Software is PlcSoftware sw)
                    return sw;
                var below = FindPlc(item.DeviceItems, path);
                if (below != null)
                    return below;
                path.RemoveAt(path.Count - 1);
            }
            return null;
        }

        private static JArray DeviceItemsJson(DeviceItemComposition items, int depth)
        {
            var arr = new JArray();
            if (depth > 3)
                return arr;
            foreach (DeviceItem item in items)
            {
                var o = new JObject { ["name"] = item.Name };
                try { o["type_identifier"] = item.TypeIdentifier; }
                catch (Exception e) when (IsOpennessOrInvalid(e)) { o["type_identifier"] = null; }
                var children = DeviceItemsJson(item.DeviceItems, depth + 1);
                if (children.Count > 0)
                    o["items"] = children;
                arr.Add(o);
            }
            return arr;
        }

        // ------------------------------------------------------------------------------------------------
        // Software inventory

        private static string KindOf(PlcBlock b)
        {
            switch (b)
            {
                case OB _: return "OB";
                case FB _: return "FB";
                case FC _: return "FC";
                case ArrayDB _: return "ArrayDB";
                case InstanceDB _: return "InstanceDB";
                case GlobalDB _: return "GlobalDB";
                default: return b.GetType().Name;
            }
        }

        /// <summary>Language as a string through the generic attribute API (the enum itself is version-sensitive, SPEC 3.4).</summary>
        private static string LanguageOf(PlcBlock b)
        {
            try { return b.GetAttribute("ProgrammingLanguage")?.ToString(); }
            catch (Exception e) when (IsOpennessOrInvalid(e)) { return null; }
        }

        private static IEnumerable<(string Path, PlcBlock Block)> WalkBlocks(PlcBlockGroup group, string prefix)
        {
            foreach (PlcBlock b in group.Blocks)
                yield return (prefix + b.Name, b);
            foreach (PlcBlockUserGroup g in group.Groups)
                foreach (var x in WalkBlocks(g, prefix + g.Name + "/"))
                    yield return x;
        }

        private static JArray BlocksJson(PlcSoftware plc)
        {
            var prefix = plc.Name + "/Program blocks/";
            return new JArray(WalkBlocks(plc.BlockGroup, prefix)
                .OrderBy(x => x.Path, StringComparer.Ordinal)
                .Select(x => new JObject
                {
                    ["path"] = x.Path,
                    ["name"] = x.Block.Name,
                    ["kind"] = KindOf(x.Block),
                    ["number"] = x.Block.Number,
                    ["language"] = LanguageOf(x.Block),
                }));
        }

        private static IEnumerable<(string Path, PlcType Type)> WalkTypes(PlcTypeGroup group, string prefix)
        {
            foreach (PlcType t in group.Types)
                yield return (prefix + t.Name, t);
            foreach (PlcTypeUserGroup g in group.Groups)
                foreach (var x in WalkTypes(g, prefix + g.Name + "/"))
                    yield return x;
        }

        private static JArray UdtsJson(PlcSoftware plc) =>
            new JArray(WalkTypes(plc.TypeGroup, plc.Name + "/PLC data types/")
                .OrderBy(x => x.Path, StringComparer.Ordinal)
                .Select(x => new JObject { ["path"] = x.Path, ["name"] = x.Type.Name }));

        private static IEnumerable<PlcTagTable> AllTagTables(PlcTagTableGroup group)
        {
            foreach (PlcTagTable t in group.TagTables)
                yield return t;
            foreach (PlcTagTableUserGroup g in group.Groups)
                foreach (var t in AllTagTables(g))
                    yield return t;
        }

        private static JArray TagTablesJson(PlcSoftware plc) =>
            new JArray(AllTagTables(plc.TagTableGroup)
                .OrderBy(t => t.Name, StringComparer.Ordinal)
                .Select(t => new JObject
                {
                    ["name"] = t.Name,
                    ["is_default"] = t.IsDefault,
                    ["tags"] = new JArray(t.Tags.Cast<PlcTag>()
                        .OrderBy(x => x.Name, StringComparer.Ordinal)
                        .Select(x => new JObject
                        {
                            ["name"] = x.Name,
                            ["datatype"] = x.DataTypeName,
                            ["address"] = x.LogicalAddress,
                        })),
                }));

        private static PlcBlock FindBlock(PlcSoftware plc, string relPath)
        {
            var segs = relPath.Split('/');
            PlcBlockGroup g = plc.BlockGroup;
            for (var i = 0; i < segs.Length - 1; i++)
            {
                g = g.Groups.Find(segs[i]);
                if (g == null)
                    return null;
            }
            return g.Blocks.Find(segs[segs.Length - 1]);
        }

        private static void CheckExpectations(PlcSoftware plc, ExpectSpec expect, JArray warnings, TextWriter stdout)
        {
            var errors = new List<string>();
            foreach (var e in expect.Blocks)
                CheckBlock(plc, e, errors);
            foreach (var u in expect.Udts)
                if (WalkTypes(plc.TypeGroup, "").All(x => x.Path != u))
                    errors.Add("PLC data type `" + u + "` was not generated");
            foreach (var e in expect.CreatedByTia)
            {
                var problems = new List<string>();
                CheckBlock(plc, e, problems);
                foreach (var p in problems)
                    warnings.Add(p + " (expected to be created by TIA with the CPU; contract cases that use it will fail)");
            }
            if (errors.Count > 0)
                throw new FixtureException("generated project does not match the spec:\n  " + string.Join("\n  ", errors));
            stdout.WriteLine("expectations: " + expect.Blocks.Count + " blocks, " + expect.Udts.Count + " UDTs present");
        }

        private static void CheckBlock(PlcSoftware plc, ExpectedBlock e, List<string> problems)
        {
            var b = FindBlock(plc, e.Path);
            if (b == null)
            {
                problems.Add("block `Program blocks/" + e.Path + "` does not exist");
                return;
            }
            var kind = KindOf(b);
            if (kind != e.Kind)
                problems.Add("block `" + e.Path + "` is " + kind + ", expected " + e.Kind);
            if (e.Language != null)
            {
                var lang = LanguageOf(b);
                if (lang != e.Language)
                    problems.Add("block `" + e.Path + "` language is " + (lang ?? "?") + ", expected " + e.Language);
            }
        }

        // ------------------------------------------------------------------------------------------------
        // Compile messages

        private static JArray MessagesJson(CompilerResultMessageComposition messages, int depth, TextWriter stdout)
        {
            var arr = new JArray();
            if (messages == null || depth > 8)
                return arr;
            foreach (CompilerResultMessage m in messages)
            {
                stdout.WriteLine(new string(' ', 2 + 2 * depth) + "[" + m.State + "] " + m.Path + ": " + m.Description);
                var o = new JObject
                {
                    ["state"] = m.State.ToString(),
                    ["path"] = m.Path,
                    ["description"] = m.Description,
                    ["errors"] = m.ErrorCount,
                    ["warnings"] = m.WarningCount,
                };
                var children = MessagesJson(m.Messages, depth + 1, stdout);
                if (children.Count > 0)
                    o["messages"] = children;
                arr.Add(o);
            }
            return arr;
        }

        // ------------------------------------------------------------------------------------------------
        // Files, hashing, helpers

        private static void WaitForExit(int pid, TextWriter stdout, TextWriter stderr)
        {
            try
            {
                using (var p = Process.GetProcessById(pid))
                {
                    if (!p.WaitForExit(180000))
                    {
                        stderr.WriteLine("warn: TIA Portal pid " + pid + " (launched by this tool) did not exit within 180 s; " +
                                         "scripts/kill-orphans.ps1 can stop it (it is recorded in the pid log)");
                        return;
                    }
                }
                stdout.WriteLine("TIA Portal pid " + pid + " exited");
            }
            catch (ArgumentException)
            {
                // Already gone.
            }
            catch (Exception e) when (e is InvalidOperationException || e is System.ComponentModel.Win32Exception)
            {
                stderr.WriteLine("warn: waiting for TIA Portal pid " + pid + " failed: " + e.Message);
            }
        }

        private static JArray HashTree(string dir)
        {
            var arr = new JArray();
            if (!Directory.Exists(dir))
                return arr;
            var files = Directory.GetFiles(dir, "*", SearchOption.AllDirectories)
                .Select(f => new { Full = f, Rel = RelativePath(Path.GetDirectoryName(dir), f) })
                .OrderBy(f => f.Rel, StringComparer.Ordinal);
            foreach (var f in files)
            {
                var o = new JObject { ["path"] = f.Rel };
                try
                {
                    o["bytes"] = new FileInfo(f.Full).Length;
                    o["sha256"] = Sha256File(f.Full);
                }
                catch (Exception e) when (e is IOException || e is UnauthorizedAccessException)
                {
                    o["sha256"] = null;
                    o["error"] = e.Message;
                }
                arr.Add(o);
            }
            return arr;
        }

        internal static string Sha256File(string path)
        {
            using (var sha = SHA256.Create())
            using (var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
            {
                var hash = sha.ComputeHash(fs);
                var sb = new StringBuilder(hash.Length * 2);
                foreach (var b in hash)
                    sb.Append(b.ToString("x2", CultureInfo.InvariantCulture));
                return sb.ToString();
            }
        }

        /// <summary>Path of <paramref name="full"/> relative to <paramref name="root"/>, with forward slashes.</summary>
        private static string RelativePath(string root, string full)
        {
            var r = Path.GetFullPath(root).TrimEnd('\\', '/') + "\\";
            var f = Path.GetFullPath(full);
            var rel = f.StartsWith(r, StringComparison.OrdinalIgnoreCase) ? f.Substring(r.Length) : f;
            return rel.Replace('\\', '/');
        }

        private static JObject OpennessVersion()
        {
            var asm = typeof(TiaPortal).Assembly;
            string fileVersion = null;
            try { fileVersion = FileVersionInfo.GetVersionInfo(asm.Location).FileVersion; }
            catch (Exception e) when (e is IOException || e is ArgumentException || e is NotSupportedException) { }
            return new JObject
            {
                ["assembly_version"] = asm.GetName().Version.ToString(),
                ["file_version"] = fileVersion,
            };
        }

        private static void WriteJson(string path, JObject obj)
        {
            using (var sw = new StreamWriter(path, false, new UTF8Encoding(false)) { NewLine = "\n" })
            using (var w = new JsonTextWriter(sw) { Formatting = Formatting.Indented, Indentation = 2 })
                obj.WriteTo(w);
        }

        private static bool IsOpennessOrInvalid(Exception e)
        {
            for (var t = e.GetType(); t != null; t = t.BaseType)
                if (t.FullName != null && t.FullName.StartsWith("Siemens.Engineering.", StringComparison.Ordinal))
                    return true;
            return e is InvalidOperationException || e is NotSupportedException;
        }
    }
}
