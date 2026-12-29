using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Security.Cryptography;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Siemens.Engineering.SW;
using Siemens.Engineering.SW.Blocks;
using Siemens.Engineering.SW.ExternalSources;
using Tia.Worker.Common;
using Tia.Worker.Handlers.Compat;

namespace Tia.Worker.Handlers
{
    /// <summary>blocks.list, blocks.export, blocks.get_interface.</summary>
    internal static class BlockHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            g.Register<BlocksListParams, BlocksListResult>("blocks.list", "block.list", (p, ctx) => List(ProjectHandlers.Model(session, ctx), p));
            // The capability depends on the format (ExportFormat::capability_key), checked inside.
            g.Register<BlockExportParams, ExportRef>("blocks.export", null, (p, ctx) => Export(session, ctx, p));
            // One request for many blocks (export cache, ADR-0021): one project model, one walk of the block tree.
            g.Register<ExportManyParams, ExportManyResult>("blocks.export_many", "block.export.xml", (p, ctx) => ExportMany(session, ctx, p));
            g.Register<PathParams, BlockInterface>("blocks.get_interface", "block.interface", (p, ctx) => GetInterface(session, ctx, p));
        }

        // --------------------------------------------------------------------------------------------
        // Shared helpers

        /// <summary>Block kind from the block's .NET type (TechnologicalInstanceDB is an InstanceDB); null if unknown.</summary>
        public static string KindOf(PlcBlock b)
        {
            switch (b)
            {
                case OB _: return BlockKinds.Ob;
                case FB _: return BlockKinds.Fb;
                case FC _: return BlockKinds.Fc;
                case ArrayDB _: return BlockKinds.ArrayDb;
                case InstanceDB _: return BlockKinds.InstanceDb;
                case GlobalDB _: return BlockKinds.GlobalDb;
                default: return null;
            }
        }

        /// <summary>Stable ProgrammingLanguage string via Compat/ (never the raw enum).</summary>
        public static string Language(PlcBlock b) => CompatLayer.Current.BlockLanguage.GetLanguage(b);

        internal static bool IsDb(string kind) =>
            kind == BlockKinds.GlobalDb || kind == BlockKinds.InstanceDb || kind == BlockKinds.ArrayDb;

        /// <summary>All blocks below a group (recursive), with their paths, unsorted.</summary>
        public static IEnumerable<(ObjectPath Path, PlcBlock Block)> WalkBlocks(PlcBlockGroup group, ObjectPath basePath)
        {
            foreach (var b in group.Blocks)
                yield return (basePath.Join(b.Name), b);
            foreach (var sub in group.Groups)
                foreach (var x in WalkBlocks(sub, basePath.Join(sub.Name)))
                    yield return x;
        }

        internal static PlcBlock ResolveBlock(ProjectModel m, ObjectPath path, out Node node)
        {
            node = m.Resolve(path);
            if (node.Kind != NodeKind.Block)
                throw WorkerException.WrongKind(path.ToString(), "a block", node.ProtocolKind);
            return (PlcBlock)node.Obj;
        }

        // --------------------------------------------------------------------------------------------
        // blocks.list

        /// <summary>
        /// Blocks below the PLC's Program blocks (or <c>group</c>), recursive, sorted by path, paged. Only the page
        /// is read in detail (Number, ProgrammingLanguage via Compat, IsConsistent). Blocks of an unknown .NET
        /// type are skipped (logged).
        /// </summary>
        private static BlocksListResult List(ProjectModel m, BlocksListParams p)
        {
            var plc = m.FindPlc(p.Plc);
            PlcBlockGroup group;
            ObjectPath basePath;
            if (p.Group != null)
            {
                var node = m.Resolve(p.Group);
                if (node.Kind != NodeKind.BlockGroup || node.Plc == null || node.Plc.Name != plc.Name)
                    throw WorkerException.WrongKind(p.Group.ToString(), "a block group of this PLC", node.ProtocolKind);
                group = (PlcBlockGroup)node.Obj;
                basePath = p.Group;
            }
            else
            {
                group = plc.Software.BlockGroup;
                basePath = ObjectPath.FromSegments(plc.Name, ProjectModel.ProgramBlocks);
            }
            var all = new List<(ObjectPath Path, PlcBlock Block, string Kind)>();
            foreach (var (path, block) in WalkBlocks(group, basePath))
            {
                var kind = KindOf(block);
                if (kind != null)
                    all.Add((path, block, kind));
            }
            var sorted = Sorting.ByPath(all, x => x.Path);
            var page = Paging.Slice(sorted, p.Cursor, p.Limit, out var next);
            var blocks = page.Select(x =>
            {
                bool? consistent = null;
                try { consistent = x.Block.IsConsistent; }
                catch (Exception e) when (SessionState.IsOpenness(e)) { }
                return new BlockInfo
                {
                    Path = x.Path,
                    Name = x.Path.Name,
                    Kind = x.Kind,
                    Number = (uint)Math.Max(0, x.Block.Number),
                    Language = Language(x.Block),
                    Consistent = consistent,
                    Modified = ModifiedOf(x.Block),
                    InstanceOf = InstanceOfOf(x.Block),
                };
            }).ToList();
            return new BlocksListResult { Blocks = blocks, NextCursor = next };
        }

        // --------------------------------------------------------------------------------------------
        // blocks.export

        /// <summary>
        /// Writes the export into the session export folder and returns an ExportRef. Order of checks as in the
        /// fake: capability of the format, connection/project, path (NOT_FOUND / wrong kind), export folder.
        /// <list type="bullet">
        /// <item><c>xml</c>: <c>PlcBlock.Export(FileInfo, ExportOptions.WithDefaults, DocumentInfoOptions.None)</c>
        /// (no DocumentInfo with timestamps/installed products, so repeated exports are byte-identical);
        /// <c>&lt;stem&gt;.xml</c>, <c>application/xml</c>.</item>
        /// <item><c>scl_source</c>: <c>PlcExternalSourceSystemGroup.GenerateSource([block], FileInfo, GenerateOptions.None)</c>;
        /// code blocks only in SCL (others UNSUPPORTED_BY_API, as the fake), DBs as <c>.db</c>; <c>text/x-scl</c>.</item>
        /// <item><c>simatic_sd</c>: <c>PlcBlock.ExportAsDocuments(DirectoryInfo, stem)</c> into a scratch folder; exactly one
        /// produced file is moved to <c>&lt;stem&gt;&lt;ext&gt;</c> (<c>text/plain</c>); several files (e.g. a document plus
        /// resource files) are packed into <c>&lt;stem&gt;.s7dcl.zip</c> (<c>application/zip</c>, entries sorted, fixed
        /// timestamps). GRAPH and STL are not covered by SIMATIC SD in V21 (UNSUPPORTED_BY_API).</item>
        /// </list>
        /// The file name carries the export number (<c>&lt;stem&gt;-&lt;n&gt;</c>, <see cref="UniqueExportStem"/>): a later
        /// export of the same block never overwrites the file an earlier export_id points to. A leftover file of the
        /// same name (failed earlier attempt) is replaced (Openness refuses to overwrite).
        /// </summary>
        private static ExportRef Export(SessionState session, RequestContext ctx, BlockExportParams p)
        {
            Guard.RequireCapability(ExportFormats.CapabilityKey(p.Format));
            var m = ProjectHandlers.Model(session, ctx);
            var block = ResolveBlock(m, p.Path, out var node);
            return ExportOne(session, m, node.Plc.Name, node.Plc.Software, block, p.Path, p.Format);
        }

        /// <summary>
        /// Export of one resolved block (body of <c>blocks.export</c>, shared with <c>blocks.export_many</c>). An Openness
        /// failure while PLC <paramref name="plc"/> is online (its <c>OnlineProvider.State</c>, or the "not supported in
        /// online mode" text) becomes PLC_ONLINE (ADR-0026; verified on V21: TIA does not export blocks online).
        /// </summary>
        private static ExportRef ExportOne(SessionState session, ProjectModel m, string plc, PlcSoftware software, PlcBlock block,
            ObjectPath path, string format)
        {
            try
            {
                return ExportOneCore(session, software, block, path, format);
            }
            catch (Exception e) when (SessionState.IsOpenness(e) && !IsNonRecoverable(e) &&
                                      (OnlineModeFailure.Matches(e) || OnlineHandlers.IsPlcOnline(m, plc, session.Log)))
            {
                throw OnlineModeFailure.Create(plc, "block export", e);
            }
        }

        private static ExportRef ExportOneCore(SessionState session, PlcSoftware software, PlcBlock block, ObjectPath path, string format)
        {
            var p = new BlockExportParams { Path = path, Format = format };
            var dir = session.RequireExportDir();
            Directory.CreateDirectory(dir);
            var stem = FileSafe(string.Join("_", p.Path.Segments));
            var fileStem = UniqueExportStem(session, stem);
            var kind = KindOf(block) ?? block.GetType().Name;
            string target;
            string mediaType;
            switch (p.Format)
            {
                case ExportFormats.Xml:
                    target = Path.Combine(dir, fileStem + ".xml");
                    DeleteIfExists(target);
                    ExportXml(block, p.Path, target);
                    mediaType = "application/xml";
                    break;
                case ExportFormats.SclSource:
                {
                    var language = Language(block);
                    var isDb = IsDb(kind);
                    if (!isDb && language != "SCL")
                        throw new WorkerException(TiaCodes.UnsupportedByApi,
                            "source generation is not available for " + language + " blocks (`" + p.Path + "`)",
                            details: new JObject { ["path"] = p.Path.ToString(), ["language"] = language });
                    target = Path.Combine(dir, fileStem + (isDb ? ".db" : ".scl"));
                    DeleteIfExists(target);
                    software.ExternalSourceGroup.GenerateSource(new IGenerateSource[] { block }, new FileInfo(target), GenerateOptions.None);
                    mediaType = "text/x-scl";
                    break;
                }
                case ExportFormats.SimaticSd:
                    target = ExportDocuments(session, block, p.Path, dir, stem, fileStem, out mediaType);
                    break;
                default:
                    throw WorkerException.InvalidParams("unknown export format `" + p.Format + "`");
            }
            if (!File.Exists(target))
                throw new WorkerException(TiaCodes.OpennessException, "the export did not produce `" + target + "`");
            return MakeRef(session, target, mediaType);
        }

        /// <summary><c>PlcBlock.ModifiedDate</c> as UTC ISO 8601, null when it cannot be read.</summary>
        internal static string ModifiedOf(PlcBlock b)
        {
            try { return ProjectHandlers.Iso(b.ModifiedDate); }
            catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
        }

        /// <summary><c>InstanceDB.InstanceOfName</c> of an instance DB (also a TechnologicalInstanceDB); null otherwise
        /// or when it cannot be read.</summary>
        internal static string InstanceOfOf(PlcBlock b)
        {
            if (!(b is InstanceDB idb))
                return null;
            try { return string.IsNullOrEmpty(idb.InstanceOfName) ? null : idb.InstanceOfName; }
            catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
        }

        // --------------------------------------------------------------------------------------------
        // blocks.export_many

        /// <summary>
        /// Exports up to <see cref="ExportManyParams.MaxItems"/> blocks in one request: one project model, the block
        /// tree of each PLC walked once (path -> block), then per block the formats in order (same code as
        /// <c>blocks.export</c>). A failing block does not fail the call: its item carries the error of the last format
        /// tried (and <c>consistent</c>); a NonRecoverableException, a dialog or cancellation still fails the call. A PLC
        /// that is online gets PLC_ONLINE on each of its items without an export attempt (ADR-0026).
        /// </summary>
        private static ExportManyResult ExportMany(SessionState session, RequestContext ctx, ExportManyParams p)
        {
            var total = Stopwatch.StartNew();
            var m = ProjectHandlers.Model(session, ctx);
            var byPlc = new Dictionary<string, Dictionary<string, PlcBlock>>(StringComparer.Ordinal);
            var online = new Dictionary<string, bool>(StringComparer.Ordinal);
            var items = new List<ExportManyResultItem>(p.Items.Count);
            foreach (var it in p.Items)
            {
                ctx.Token.ThrowIfCancellationRequested();
                var sw = Stopwatch.StartNew();
                var r = new ExportManyResultItem { Path = it.Path };
                PlcBlock block = null;
                PlcSoftware software = null;
                var plcName = it.Path.Segments.Count > 0 ? it.Path.Segments[0] : "";
                try
                {
                    var plc = m.FindPlc(plcName);
                    plcName = plc.Name;
                    // ADR-0026: TIA does not export blocks while the project is online with the PLC; checked once per PLC
                    // and request, so a batch fails in milliseconds instead of trying every block.
                    if (!online.TryGetValue(plc.Name, out var isOnline))
                        online[plc.Name] = isOnline = OnlineHandlers.IsPlcOnline(m, plc.Name, session.Log);
                    if (isOnline)
                        throw OnlineModeFailure.Create(plc.Name, "block export", null);
                    software = plc.Software;
                    if (!byPlc.TryGetValue(plc.Name, out var blocks))
                    {
                        blocks = new Dictionary<string, PlcBlock>(StringComparer.Ordinal);
                        foreach (var (bp, b) in WalkBlocks(plc.Software.BlockGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.ProgramBlocks)))
                            blocks[bp.ToString()] = b;
                        byPlc[plc.Name] = blocks;
                    }
                    if (!blocks.TryGetValue(it.Path.ToString(), out block))
                        block = ResolveBlock(m, it.Path, out _);
                }
                catch (WorkerException e)
                {
                    r.Error = new ItemError { Code = e.TiaCode, Message = e.Message };
                }
                if (block != null)
                {
                    r.Modified = ModifiedOf(block);
                    foreach (var format in it.Formats)
                    {
                        try
                        {
                            Guard.RequireCapability(ExportFormats.CapabilityKey(format));
                            r.Export = ExportOne(session, m, plcName, software, block, it.Path, format);
                            r.Format = format;
                            r.Error = null;
                            break;
                        }
                        catch (WorkerException e)
                        {
                            r.Error = new ItemError { Code = e.TiaCode, Message = e.Message };
                        }
                        catch (Exception e) when (SessionState.IsOpenness(e) && !IsNonRecoverable(e))
                        {
                            r.Error = new ItemError { Code = TiaCodes.OpennessException, Message = e.Message };
                        }
                    }
                    if (r.Export == null)
                    {
                        try { r.Consistent = block.IsConsistent; }
                        catch (Exception e) when (SessionState.IsOpenness(e)) { }
                    }
                }
                r.ElapsedMs = (ulong)sw.ElapsedMilliseconds;
                items.Add(r);
            }
            return new ExportManyResult { Items = items, ElapsedMs = (ulong)total.ElapsedMilliseconds };
        }

        private static bool IsNonRecoverable(Exception e)
        {
            for (var t = e.GetType(); t != null; t = t.BaseType)
                if (t.FullName == "Siemens.Engineering.NonRecoverableException")
                    return true;
            return false;
        }

        private static readonly HashSet<string> SdUnsupportedLanguages = new HashSet<string>(StringComparer.Ordinal)
        {
            "GRAPH", "STL", "F_STL",
        };

        private static string ExportDocuments(SessionState session, PlcBlock block, ObjectPath path, string dir, string stem, string fileStem, out string mediaType)
        {
            var language = Language(block);
            if (SdUnsupportedLanguages.Contains(language))
                throw new WorkerException(TiaCodes.UnsupportedByApi,
                    "SIMATIC SD (documents) export does not cover " + language + " blocks in V21 (`" + path + "`)",
                    details: new JObject { ["path"] = path.ToString(), ["language"] = language });
            var scratch = Path.Combine(dir, ".sd-" + Process.GetCurrentProcess().Id.ToString(CultureInfo.InvariantCulture) + "-" +
                                            (session.ExportCounter + 1).ToString(CultureInfo.InvariantCulture));
            if (Directory.Exists(scratch))
                Directory.Delete(scratch, true);
            Directory.CreateDirectory(scratch);
            try
            {
                var result = block.ExportAsDocuments(new DirectoryInfo(scratch), stem);
                var messages = new List<string>();
                foreach (var msg in result.Messages)
                    messages.Add(msg.Message);
                if (result.State == DocumentResultState.Failure)
                    throw new WorkerException(TiaCodes.OpennessException,
                        "SIMATIC SD export of `" + path + "` failed" + (messages.Count > 0 ? ": " + messages[0] : ""),
                        details: new JObject { ["path"] = path.ToString(), ["messages"] = new JArray(messages.Take(20)) });
                if (result.State == DocumentResultState.PartialSuccess)
                    session.Log.Warn("SIMATIC SD export of `" + path + "` partially succeeded: " + string.Join(" | ", messages.Take(5)));
                var files = Directory.GetFiles(scratch, "*", SearchOption.AllDirectories)
                    .OrderBy(f => f, CodePointComparer.Instance).ToList();
                if (files.Count == 0)
                    throw new WorkerException(TiaCodes.OpennessException, "SIMATIC SD export of `" + path + "` produced no file");
                if (files.Count == 1)
                {
                    var target = Path.Combine(dir, fileStem + Path.GetExtension(files[0]));
                    DeleteIfExists(target);
                    File.Move(files[0], target);
                    mediaType = "text/plain";
                    return target;
                }
                var zip = Path.Combine(dir, fileStem + ".s7dcl.zip");
                DeleteIfExists(zip);
                WriteDeterministicZip(zip, scratch, files);
                mediaType = "application/zip";
                return zip;
            }
            finally
            {
                try { Directory.Delete(scratch, true); }
                catch (Exception e) when (e is IOException || e is UnauthorizedAccessException) { session.Log.Warn("cannot remove " + scratch + ": " + e.Message); }
            }
        }

        private static void WriteDeterministicZip(string zipPath, string root, IReadOnlyList<string> files)
        {
            var stamp = new DateTimeOffset(1980, 1, 1, 0, 0, 0, TimeSpan.Zero);
            using (var fs = new FileStream(zipPath, FileMode.CreateNew, FileAccess.Write))
            using (var archive = new ZipArchive(fs, ZipArchiveMode.Create))
            {
                foreach (var f in files)
                {
                    var rel = f.Substring(root.Length).TrimStart('\\', '/').Replace('\\', '/');
                    var entry = archive.CreateEntry(rel, CompressionLevel.Optimal);
                    entry.LastWriteTime = stamp;
                    using (var src = File.OpenRead(f))
                    using (var dst = entry.Open())
                        src.CopyTo(dst);
                }
            }
        }

        /// <summary>Builds the ExportRef (sha256 over the file bytes; export_id = 16 hex + "-" + per-session counter).</summary>
        public static ExportRef MakeRef(SessionState session, string file, string mediaType)
        {
            string sha;
            long length;
            using (var stream = File.OpenRead(file))
            using (var hasher = SHA256.Create())
            {
                sha = ProjectHandlers.Hex(hasher.ComputeHash(stream));
                length = stream.Length;
            }
            session.ExportCounter++;
            var id = sha.Substring(0, 16) + "-" + session.ExportCounter.ToString(CultureInfo.InvariantCulture);
            session.RegisterExport(id, Path.GetFullPath(file));
            return new ExportRef
            {
                ExportId = id,
                Path = Path.GetFullPath(file),
                Bytes = (ulong)length,
                Sha256 = sha,
                MediaType = mediaType,
            };
        }

        /// <summary>
        /// <c>PlcBlock.Export(FileInfo, ExportOptions.WithDefaults, DocumentInfoOptions.None)</c>. TIA cannot export an
        /// inconsistent (not compiled) block (T3 run 20261208-085724-t3m2a: <c>GlobalDB.Export</c> threw
        /// <c>EngineeringTargetInvocationException</c> after a start value change): when the block reports
        /// <c>IsConsistent == false</c> the failure becomes OPENNESS_EXCEPTION with <c>details.consistent = false</c> and
        /// the hint to compile first; any other failure is rethrown unchanged.
        /// </summary>
        internal static void ExportXml(PlcBlock block, ObjectPath path, string file)
        {
            try
            {
                block.Export(new FileInfo(file), ExportOptions.WithDefaults, DocumentInfoOptions.None);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                bool? consistent = null;
                try { consistent = block.IsConsistent; }
                catch (Exception x) when (SessionState.IsOpenness(x)) { }
                if (consistent != false)
                    throw;
                throw new WorkerException(TiaCodes.OpennessException,
                    "exporting `" + path + "` failed: the block is inconsistent (not compiled): " + e.Message,
                    "compile the block (plc.compile) and retry",
                    new JObject { ["path"] = path.ToString(), ["consistent"] = false, ["exception_type"] = e.GetType().FullName }, inner: e);
            }
        }

        internal static void DeleteIfExists(string file)
        {
            if (File.Exists(file))
                File.Delete(file);
        }

        /// <summary>Same mapping as the fake: ASCII letters, digits, '-' and '_' kept, everything else '_'.</summary>
        public static string FileSafe(string s) =>
            new string(s.Select(c => (c < 128 && char.IsLetterOrDigit(c)) || c == '-' || c == '_' ? c : '_').ToArray());

        /// <summary>
        /// File stem of the next export (same rule as the fake): <c>&lt;stem&gt;-&lt;n&gt;</c> with n = the per-session
        /// counter the export_id of this export gets in <see cref="MakeRef"/>, so a later export of the same object never
        /// overwrites the file an earlier export_id points to.
        /// </summary>
        public static string UniqueExportStem(SessionState session, string stem) =>
            stem + "-" + (session.ExportCounter + 1).ToString(CultureInfo.InvariantCulture);

        // --------------------------------------------------------------------------------------------
        // blocks.get_interface

        /// <summary>
        /// Exports the block as SimaticML into a scratch file (session export folder, else %TEMP%) and parses the
        /// Interface sections (see <see cref="SimaticMlInterface"/>). Comments in the project editing language.
        /// </summary>
        private static BlockInterface GetInterface(SessionState session, RequestContext ctx, PathParams p)
        {
            var m = ProjectHandlers.Model(session, ctx);
            var block = ResolveBlock(m, p.Path, out _);
            var dir = !string.IsNullOrEmpty(session.ExportDir)
                ? session.ExportDir
                : Path.Combine(Path.GetTempPath(), "tia-mcp-worker-" + Process.GetCurrentProcess().Id.ToString(CultureInfo.InvariantCulture));
            Directory.CreateDirectory(dir);
            var file = Path.Combine(dir, ".iface-" + Guid.NewGuid().ToString("N") + ".xml");
            try
            {
                ExportXml(block, p.Path, file);
                return SimaticMlInterface.Parse(file, m.EditingCulture);
            }
            finally
            {
                try { DeleteIfExists(file); }
                catch (Exception e) when (e is IOException || e is UnauthorizedAccessException) { session.Log.Warn("cannot remove " + file + ": " + e.Message); }
            }
        }
    }
}
