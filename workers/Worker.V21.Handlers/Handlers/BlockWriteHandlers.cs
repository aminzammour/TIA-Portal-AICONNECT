using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using System.Xml;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Siemens.Engineering.SW;
using Siemens.Engineering.SW.Blocks;
using Siemens.Engineering.SW.Blocks.Interface;
using Siemens.Engineering.SW.ExternalSources;
using Siemens.Engineering.SW.Types;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Block / UDT / DB writes and compile (docs/worker-protocol.md sections 6 and 6.1). Openness members used:
    /// <list type="bullet">
    /// <item>create_from_source: <c>PlcExternalSourceComposition.Find/CreateFromFile(String, String)</c>,
    /// <c>PlcExternalSource.GenerateBlocksFromSource(GenerateBlockOption)</c> and the <c>(PlcBlockUserGroup, ...)</c> /
    /// <c>(PlcTypeUserGroup, ...)</c> overloads, <c>PlcExternalSource.Delete()</c>,
    /// <c>EngineeringException.Message/MessageData/DetailMessageData</c>;</item>
    /// <item>import_xml: <c>PlcBlockComposition.Import(FileInfo, ImportOptions.None|Override)</c>;</item>
    /// <item>import_sd: <c>PlcBlockComposition.ImportFromDocuments(DirectoryInfo, String, ImportDocumentOptions.None|Override)</c>
    /// -> <c>DocumentImportResultForBlocks.State/Messages/ImportedPlcBlocks</c>, <c>DocumentResultMessage.Message</c>;</item>
    /// <item>delete / rename: <c>PlcBlock.Delete()</c>, <c>PlcBlock.Name</c> (set; V21 has no rename method), <c>PlcType.Delete()</c>;</item>
    /// <item>udt.export: <c>PlcType.Export(FileInfo, ExportOptions.WithDefaults, DocumentInfoOptions.None)</c>,
    /// <c>PlcExternalSourceSystemGroup.GenerateSource(IEnumerable&lt;IGenerateSource&gt;, FileInfo, GenerateOptions.None)</c>;</item>
    /// <item>db.create_instance: <c>PlcBlockComposition.CreateInstanceDB(String name, Boolean isAutoNumber, Int32 number, String instanceOfName)</c>;</item>
    /// <item>db.set_start_values: <c>DataBlock.Interface</c> -> <c>PlcBlockInterface.Members.Find(String)</c> (dotted member
    /// paths, help "Accessing DB value parameter without export") -> <c>Member.GetAttribute/SetAttribute("StartValue")</c>;</item>
    /// <item>plc.compile: <c>GetService&lt;ICompilable&gt;().Compile()</c>.</item>
    /// </list>
    /// </summary>
    internal static class BlockWriteHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            ProjectModel M(RequestContext ctx) => ProjectHandlers.Model(session, ctx);
            g.Register<CreateFromSourceParams, CreateFromSourceResult>("blocks.create_from_source", "block.import.scl_source",
                (p, ctx) => CreateFromSource(session, M(ctx), p));
            g.Register<ImportXmlParams, ImportXmlResult>("blocks.import_xml", "block.import.xml", (p, ctx) => ImportXml(session, M(ctx), p));
            g.Register<ImportSdParams, ImportSdResult>("blocks.import_sd", "block.import.simatic_sd", (p, ctx) => ImportSd(session, M(ctx), p));
            g.Register<PathWriteParams, ChangedResult>("blocks.delete", "block.delete", (p, ctx) => DeleteBlock(M(ctx), p));
            g.Register<RenameParams, ChangedPathResult>("blocks.rename", "block.rename", (p, ctx) => RenameBlock(M(ctx), p));
            g.Register<UdtExportParams, ExportRef>("udt.export", "udt.export", (p, ctx) => ExportUdt(session, M(ctx), p));
            g.Register<PathWriteParams, ChangedResult>("udt.delete", "udt.delete", (p, ctx) => DeleteUdt(M(ctx), p));
            g.Register<CreateInstanceParams, CreateInstanceResult>("db.create_instance", "db.create_instance", (p, ctx) => CreateInstance(M(ctx), p));
            g.Register<SetStartValuesParams, SetStartValuesResult>("db.set_start_values", "db.set_start_values", (p, ctx) => SetStartValues(session.Log, M(ctx), p));
            g.Register<CompileParams, CompileResult>("plc.compile", "block.compile", (p, ctx) => Compile(M(ctx), p));
        }

        // --------------------------------------------------------------------------------------------
        // blocks.create_from_source

        private static readonly Regex FileNameRegex = new Regex(@"^[A-Za-z0-9_][A-Za-z0-9_.\-]{0,99}\.(scl|awl|db|udt)$",
            RegexOptions.CultureInvariant | RegexOptions.IgnoreCase);

        /// <summary>
        /// Declarations at the start of a line: <c>FUNCTION_BLOCK|FUNCTION|ORGANIZATION_BLOCK|DATA_BLOCK|TYPE</c>
        /// followed by a quoted or plain name (the keywords of the SCL/STL sources TIA generates; END_* lines do not match).
        /// </summary>
        private static readonly Regex HeaderRegex = new Regex(
            @"^\s*(FUNCTION_BLOCK|FUNCTION|ORGANIZATION_BLOCK|DATA_BLOCK|TYPE)\s+(?:""([^""]+)""|([A-Za-z_][A-Za-z0-9_]*))",
            RegexOptions.CultureInvariant | RegexOptions.IgnoreCase | RegexOptions.Multiline);

        /// <summary>Start of a TIA row reference (<c>Row 000005: ...</c>, verified at T3) inside a message line.</summary>
        private static readonly Regex RowStart = new Regex(@"\bRow\s+\d", RegexOptions.CultureInvariant);

        /// <summary>
        /// Names declared by a source (comments <c>//</c>, <c>(* *)</c> and <c>/* */</c> and string literals removed first).
        /// Conservative: used only to detect collisions before generation.
        /// </summary>
        internal static List<(string Keyword, string Name)> ScanDeclarations(string text)
        {
            var sb = new StringBuilder(text.Length);
            var i = 0;
            while (i < text.Length)
            {
                var c = text[i];
                var d = i + 1 < text.Length ? text[i + 1] : '\0';
                if (c == '/' && d == '/')
                {
                    while (i < text.Length && text[i] != '\n') i++;
                }
                else if ((c == '(' && d == '*') || (c == '/' && d == '*'))
                {
                    var close = c == '(' ? ")" : "/";
                    i += 2;
                    while (i < text.Length && !(text[i] == '*' && i + 1 < text.Length && text[i + 1].ToString() == close))
                    {
                        if (text[i] == '\n') sb.Append('\n');
                        i++;
                    }
                    i += 2;
                }
                else if (c == '\'')
                {
                    i++;
                    while (i < text.Length && text[i] != '\'' && text[i] != '\n') i++;
                    i++;
                    sb.Append("''");
                }
                else
                {
                    sb.Append(c);
                    i++;
                }
            }
            var list = new List<(string, string)>();
            foreach (Match match in HeaderRegex.Matches(sb.ToString()))
            {
                var name = match.Groups[2].Success ? match.Groups[2].Value : match.Groups[3].Value;
                list.Add((match.Groups[1].Value.ToUpperInvariant(), name));
            }
            return list;
        }

        /// <summary>
        /// Generates blocks/UDTs from an external source:
        /// <list type="number">
        /// <item>validation: <c>file_name</c> is a plain file name with a source extension (.scl/.awl/.db/.udt); the text
        /// is ASCII only (TIA reads external sources as ASCII; verified-facts section 5) -> VALIDATION_FAILED; no
        /// external source of that name exists (ALREADY_EXISTS; user sources are never touched);</item>
        /// <item>collision check: the declared block/type names are scanned from the source text; without
        /// <c>overwrite</c> any name that already exists as a block or PLC data type of the PLC (case-insensitive) is
        /// ALREADY_EXISTS, and a source without any recognisable declaration is refused (VALIDATION_FAILED), because
        /// generation silently overwrites existing blocks;</item>
        /// <item>the text is written to a scratch file in the export folder, <c>CreateFromFile</c>,
        /// <c>GenerateBlocksFromSource(group?, GenerateBlockOption.None)</c> (on error TIA resets the generation), and
        /// the external source and scratch file are always deleted afterwards;</item>
        /// <item><c>EngineeringTargetInvocationException</c> -> COMPILE_FAILED with <c>details.messages</c> (one per error
        /// line, <c>line</c> parsed from <c>Row NNNNNN</c>; the top-level message quotes the first line naming a row);</item>
        /// <item>the generated objects are compiled one by one (<c>ICompilable</c>) and the merged result is returned;
        /// with compile errors the newly created objects are deleted again and COMPILE_FAILED is returned
        /// (<see cref="RollBackNew"/>; real TIA generates a source whose body does not compile).</item>
        /// </list>
        /// </summary>
        private static CreateFromSourceResult CreateFromSource(SessionState session, ProjectModel m, CreateFromSourceParams p)
        {
            var plc = m.FindPlc(p.Plc);
            if (p.FileName == null || !FileNameRegex.IsMatch(p.FileName))
                throw WorkerException.Validation("invalid source file name `" + p.FileName + "` (plain name with extension .scl, .awl, .db or .udt)",
                    null, new JObject { ["file_name"] = p.FileName });
            var text = p.SourceText ?? "";
            if (text.Trim().Length == 0)
                throw WorkerException.Validation("source_text is empty");
            for (var i = 0; i < text.Length; i++)
            {
                if (text[i] > 127)
                {
                    var line = 1 + text.Take(i).Count(ch => ch == '\n');
                    throw WorkerException.Validation("source_text contains a non-ASCII character at line " + line +
                                                     " (TIA Portal external sources must be ASCII)",
                        "replace the character (e.g. write umlauts as ASCII) or use blocks.import_xml",
                        new JObject { ["line"] = line, ["char"] = ((int)text[i]).ToString("X4", CultureInfo.InvariantCulture) });
                }
            }

            // Target group: block user group, type user group, or the system groups (null).
            PlcBlockUserGroup blockGroup = null;
            PlcTypeUserGroup typeGroup = null;
            if (p.Group != null)
            {
                var gnode = m.Resolve(p.Group);
                if (gnode.Plc == null || gnode.Plc.Name != plc.Name)
                    throw WorkerException.WrongKind(p.Group.ToString(), "a block or PLC data type group of PLC `" + plc.Name + "`", gnode.ProtocolKind);
                if (gnode.Obj is PlcBlockUserGroup bg)
                    blockGroup = bg;
                else if (gnode.Obj is PlcTypeUserGroup tg)
                    typeGroup = tg;
                else if (!(gnode.Obj is PlcBlockSystemGroup) && !(gnode.Obj is PlcTypeSystemGroup))
                    throw WorkerException.WrongKind(p.Group.ToString(), "a block or PLC data type group", gnode.ProtocolKind);
            }

            var sources = plc.Software.ExternalSourceGroup.ExternalSources;
            if (sources.Find(p.FileName) != null)
                throw WriteSupport.AlreadyExists("external source",
                    ObjectPath.FromSegments(plc.Name, "External source files", p.FileName).ToString());

            var declared = ScanDeclarations(text);
            if (!p.Overwrite)
            {
                if (declared.Count == 0)
                    throw WorkerException.Validation("no block or type declaration found in the source; cannot check for name collisions",
                        "declare blocks with FUNCTION_BLOCK/FUNCTION/ORGANIZATION_BLOCK/DATA_BLOCK/TYPE \"Name\", or pass overwrite:true");
                foreach (var (_, name) in declared)
                {
                    var existing = WriteSupport.FindBlockOrType(plc, name);
                    if (existing != null)
                        throw new WorkerException(TiaCodes.AlreadyExists, "`" + existing + "` already exists",
                            "pass overwrite:true to replace it", new JObject { ["path"] = existing.ToString(), ["name"] = name });
                }
            }
            if (p.DryRun)
                return new CreateFromSourceResult { Changed = true };

            // Names before generation: what is generated under another name is new and is deleted again if the
            // compile fails (atomic for new blocks; overwritten ones keep the generated version).
            var existedBefore = BlockAndTypeNames(plc);
            var dir = session.RequireExportDir();
            var scratch = Path.Combine(dir, ".src-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(scratch);
            var file = Path.Combine(scratch, p.FileName);
            PlcExternalSource source = null;
            IList<IEngineeringObject> generated;
            try
            {
                File.WriteAllText(file, text, new ASCIIEncoding());
                source = sources.CreateFromFile(p.FileName, file);
                try
                {
                    if (blockGroup != null)
                        generated = source.GenerateBlocksFromSource(blockGroup, GenerateBlockOption.None);
                    else if (typeGroup != null)
                        generated = source.GenerateBlocksFromSource(typeGroup, GenerateBlockOption.None);
                    else
                        generated = source.GenerateBlocksFromSource(GenerateBlockOption.None);
                }
                catch (EngineeringTargetInvocationException e)
                {
                    var lines = WriteSupport.ExceptionLines(e);
                    var messages = new JArray(lines.Select(l =>
                    {
                        var row = WriteSupport.ParseRow(l);
                        var o = new JObject
                        {
                            ["path"] = p.FileName,
                            ["severity"] = Severities.Error,
                            ["description"] = l,
                        };
                        if (row.HasValue)
                            o["line"] = row.Value;
                        return o;
                    }));
                    // Top-level message: the first TIA line naming a row (from "Row NNN" on), else the first line.
                    var rowLine = lines.FirstOrDefault(l => WriteSupport.ParseRow(l).HasValue);
                    var headline = rowLine != null ? rowLine.Substring(RowStart.Match(rowLine).Index) : lines.FirstOrDefault();
                    throw new WorkerException(TiaCodes.CompileFailed,
                        "generating blocks from `" + p.FileName + "` failed: " + (headline ?? e.GetType().Name),
                        "fix the source (see details.messages; line = source row) and retry; nothing was generated",
                        new JObject { ["file_name"] = p.FileName, ["messages"] = messages }, inner: e);
                }
            }
            finally
            {
                if (source != null)
                {
                    try { source.Delete(); }
                    catch (Exception e) when (SessionState.IsOpenness(e)) { session.Log.Warn("deleting external source `" + p.FileName + "` failed: " + e.Message); }
                }
                try { Directory.Delete(scratch, true); }
                catch (Exception e) when (e is IOException || e is UnauthorizedAccessException) { session.Log.Warn("cannot remove " + scratch + ": " + e.Message); }
            }

            var result = new CreateFromSourceResult { Changed = true };
            var compiles = new List<CompileResult>();
            var objects = new List<(IEngineeringObject Obj, string Name, ObjectPath Path)>();
            foreach (var o in generated ?? new List<IEngineeringObject>())
            {
                var path = WriteSupport.PathOf(plc, o);
                if (path != null)
                    result.Generated.Add(path);
                else
                    session.Log.Warn("generated object of type " + o.GetType().Name + " not found below the PLC (not a block or type?)");
                var name = o is PlcBlock b ? b.Name : o is PlcType t ? t.Name : null;
                if (name != null)
                    objects.Add((o, name, path));
                if (o is IEngineeringServiceProvider sp && (o is PlcBlock || o is PlcType))
                    compiles.Add(WriteSupport.Compile(sp, "`" + (path?.ToString() ?? "generated object") + "`"));
            }
            result.Generated = Sorting.ByPath(result.Generated, x => x);
            if (compiles.Count > 0)
                result.Compile = WriteSupport.Merge(compiles);
            if (result.Compile != null && result.Compile.Errors > 0)
                throw RollBackNew(session.Log, p.FileName, result.Compile, objects, existedBefore,
                    "blocks generated from `" + p.FileName + "`", "fix the source and retry; newly generated blocks were deleted again (details.rolled_back)");
            return result;
        }

        /// <summary>All block and PLC data type names of a PLC (case-insensitive).</summary>
        private static HashSet<string> BlockAndTypeNames(PlcEntry plc)
        {
            var set = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var (_, block) in BlockHandlers.WalkBlocks(plc.Software.BlockGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.ProgramBlocks)))
                set.Add(block.Name);
            foreach (var (_, type) in TagHandlers.WalkTypes(plc.Software.TypeGroup, ObjectPath.FromSegments(plc.Name, ProjectModel.PlcDataTypes)))
                set.Add(type.Name);
            return set;
        }

        /// <summary>
        /// Compile after generation failed (real TIA generates a source whose body does not compile, T3 run
        /// 20261208-085724-t3m2a): the objects that did not exist before this call are deleted (blocks first, then
        /// types; <c>PlcBlock.Delete()</c> / <c>PlcType.Delete()</c>), overwritten ones are kept as generated (the MCP
        /// layer's snapshot covers them). Returns COMPILE_FAILED with <c>details.messages</c> (compile messages),
        /// <c>rolled_back</c>, <c>kept</c> and <c>not_rolled_back</c> (deletes that failed).
        /// </summary>
        private static WorkerException RollBackNew(WorkerLog log, string fileName, CompileResult compile,
            List<(IEngineeringObject Obj, string Name, ObjectPath Path)> objects, HashSet<string> existedBefore, string subject, string hint)
        {
            var rolledBack = new List<ObjectPath>();
            var kept = new List<ObjectPath>();
            var failed = new List<string>();
            foreach (var x in objects.Where(x => x.Obj is PlcBlock).Concat(objects.Where(x => x.Obj is PlcType)))
            {
                var label = x.Path?.ToString() ?? x.Name;
                if (existedBefore.Contains(x.Name))
                {
                    if (x.Path != null)
                        kept.Add(x.Path);
                    continue;
                }
                try
                {
                    if (x.Obj is PlcBlock b)
                        b.Delete();
                    else
                        ((PlcType)x.Obj).Delete();
                    if (x.Path != null)
                        rolledBack.Add(x.Path);
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    failed.Add(label);
                    log.Warn("rollback of generated `" + label + "` failed: " + e.Message);
                }
            }
            var first = compile.Messages.FirstOrDefault(msg => msg.Severity == Severities.Error && !string.IsNullOrEmpty(msg.Path))
                        ?? compile.Messages.FirstOrDefault(msg => msg.Severity == Severities.Error);
            var details = new JObject
            {
                ["file_name"] = fileName,
                ["messages"] = JArray.FromObject(compile.Messages),
                ["rolled_back"] = new JArray(Sorting.ByPath(rolledBack, x => x).Select(x => x.ToString())),
                ["kept"] = new JArray(Sorting.ByPath(kept, x => x).Select(x => x.ToString())),
                ["not_rolled_back"] = new JArray(failed),
            };
            if (kept.Count > 0)
                details["note"] = "blocks/types that existed before were overwritten and keep the generated version; restore them from the snapshot";
            return new WorkerException(TiaCodes.CompileFailed,
                subject + " do not compile (" + compile.Errors.ToString(CultureInfo.InvariantCulture) + " error(s))" +
                (first != null ? ": " + first.Description : ""),
                hint,
                details);
        }

        // --------------------------------------------------------------------------------------------
        // blocks.import_xml

        /// <summary>
        /// <c>PlcBlockComposition.Import(FileInfo, overwrite ? ImportOptions.Override : ImportOptions.None)</c> into the
        /// Program blocks group or a user block group. The file is an export_id of this session or an absolute path
        /// (the supervisor restricts paths). dry_run checks group, file existence and XML well-formedness only. Any
        /// Openness failure -> IMPORT_FAILED (message lines in details.messages).
        /// </summary>
        private static ImportXmlResult ImportXml(SessionState session, ProjectModel m, ImportXmlParams p)
        {
            var plc = m.FindPlc(p.Plc);
            string file;
            if (!string.IsNullOrEmpty(p.ExportId))
            {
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
            string blockName;
            bool isType;
            try
            {
                blockName = ReadSimaticMlHead(file, out isType);
            }
            catch (XmlException e)
            {
                throw new WorkerException(TiaCodes.ImportFailed, "`" + file + "` is not well-formed XML: " + e.Message,
                    details: new JObject { ["path"] = file, ["line"] = e.LineNumber });
            }
            // M6: a PLC data type document (SW.Types.PlcStruct) goes to a PLC data type group.
            PlcBlockGroup group = null;
            PlcTypeGroup typeGroup = null;
            ObjectPath groupPath;
            if (isType)
                typeGroup = ResolveTypeGroup(m, plc, p.Group, out groupPath);
            else
                group = WriteSupport.ResolveBlockGroup(m, plc, p.Group, out groupPath);
            if (!p.Overwrite && blockName != null)
            {
                var existing = WriteSupport.FindBlockOrType(plc, blockName);
                if (existing != null)
                    throw new WorkerException(TiaCodes.AlreadyExists, "`" + existing + "` already exists",
                        "pass overwrite:true to replace it", new JObject { ["path"] = existing.ToString(), ["name"] = blockName });
            }
            if (p.DryRun)
                return new ImportXmlResult { Changed = true };
            IList<IEngineeringObject> imported;
            try
            {
                var options = p.Overwrite ? ImportOptions.Override : ImportOptions.None;
                imported = isType
                    ? typeGroup.Types.Import(new FileInfo(file), options).Cast<IEngineeringObject>().ToList()
                    : group.Blocks.Import(new FileInfo(file), options).Cast<IEngineeringObject>().ToList();
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                var lines = e is EngineeringException ee ? WriteSupport.ExceptionLines(ee) : new List<string> { e.Message };
                // Fallback for names the pre-check did not see (verified at T3 run 20261208-085724-t3m2a).
                if (!p.Overwrite && lines.Any(l => l.IndexOf("already contains an object with the same values for the identifier",
                        StringComparison.OrdinalIgnoreCase) >= 0))
                    throw new WorkerException(TiaCodes.AlreadyExists,
                        "importing `" + Path.GetFileName(file) + "` failed: the block already exists",
                        "pass overwrite:true to replace it", new JObject { ["path"] = file, ["messages"] = new JArray(lines) }, inner: e);
                throw new WorkerException(TiaCodes.ImportFailed,
                    "importing `" + Path.GetFileName(file) + "` failed: " + (lines.FirstOrDefault() ?? e.GetType().Name),
                    p.Overwrite ? null : "if the block already exists, pass overwrite:true",
                    new JObject { ["path"] = file, ["messages"] = new JArray(lines) }, inner: e);
            }
            var paths = (imported ?? new List<IEngineeringObject>())
                .Select(o => WriteSupport.PathOf(plc, o) ?? groupPath.Join(o is PlcType t ? t.Name : ((PlcBlock)o).Name)).ToList();
            return new ImportXmlResult { Changed = paths.Count > 0, Imported = Sorting.ByPath(paths, x => x) };
        }

        /// <summary>
        /// Reads the whole file (well-formedness check, no DTD) and returns the text of the first
        /// <c>Document/SW.Blocks.*/AttributeList/Name</c> element (the block name of a SimaticML block export), or null
        /// if the document has none. Only this name is read; no other structure is assumed.
        /// </summary>
        internal static string ReadSimaticMlBlockName(string file) => ReadSimaticMlHead(file, out _);

        /// <summary>
        /// As <see cref="ReadSimaticMlBlockName"/>, for <c>SW.Blocks.*</c> and (M6) <c>SW.Types.*</c> documents:
        /// <paramref name="isType"/> is true when the first object element below <c>Document</c> is a
        /// <c>SW.Types.*</c> element (a PLC data type export).
        /// </summary>
        internal static string ReadSimaticMlHead(string file, out bool isType)
        {
            var settings = new XmlReaderSettings { DtdProcessing = DtdProcessing.Prohibit, XmlResolver = null };
            string name = null;
            string kind = null;
            var stack = new List<string>();
            using (var reader = XmlReader.Create(file, settings))
            {
                while (reader.Read())
                {
                    if (reader.NodeType == XmlNodeType.Element)
                    {
                        var depth = reader.Depth;
                        while (stack.Count > depth)
                            stack.RemoveAt(stack.Count - 1);
                        stack.Add(reader.LocalName);
                        if (kind == null && depth == 1 && stack[0] == "Document" &&
                            (reader.LocalName.StartsWith("SW.Blocks.", StringComparison.Ordinal) ||
                             reader.LocalName.StartsWith("SW.Types.", StringComparison.Ordinal)))
                            kind = reader.LocalName;
                        if (name == null && kind != null && depth == 3 && reader.LocalName == "Name" && stack[0] == "Document" &&
                            stack[1] == kind && stack[2] == "AttributeList" && !reader.IsEmptyElement)
                        {
                            var text = reader.ReadElementContentAsString().Trim();
                            stack.RemoveAt(stack.Count - 1);
                            if (text.Length > 0)
                                name = text;
                        }
                    }
                }
            }
            isType = kind != null && kind.StartsWith("SW.Types.", StringComparison.Ordinal);
            return name;
        }

        /// <summary>The PLC's PLC data types group or a user type group of it.</summary>
        private static PlcTypeGroup ResolveTypeGroup(ProjectModel m, PlcEntry plc, ObjectPath group, out ObjectPath groupPath)
        {
            if (group == null)
            {
                groupPath = ObjectPath.FromSegments(plc.Name, ProjectModel.PlcDataTypes);
                return plc.Software.TypeGroup;
            }
            var node = m.Resolve(group);
            if (node.Kind != NodeKind.TypeGroup || node.Plc == null || node.Plc.Name != plc.Name)
                throw WorkerException.WrongKind(group.ToString(), "a PLC data type group of PLC `" + plc.Name + "`", node.ProtocolKind);
            groupPath = group;
            return (PlcTypeGroup)node.Obj;
        }

        // --------------------------------------------------------------------------------------------
        // blocks.import_sd

        /// <summary>At most this many import-result messages are returned, each cut to <see cref="MaxSdMessageChars"/>.</summary>
        private const int MaxSdMessages = 50;

        private const int MaxSdMessageChars = 1000;

        private static readonly Regex LineBreak = new Regex("\r?\n", RegexOptions.CultureInvariant);

        /// <summary>
        /// Imports one SIMATIC SD document (help "Importing program block from document"):
        /// <list type="number">
        /// <item>validation: <c>name</c> is a valid block name usable as a file name; the document declares exactly one
        /// <c>ORGANIZATION_BLOCK|FUNCTION_BLOCK|FUNCTION|DATA_BLOCK</c> whose name equals <c>name</c> (VALIDATION_FAILED);
        /// an existing block or PLC data type of that name without <c>overwrite</c> is ALREADY_EXISTS (a PLC data type
        /// always: it is not replaced by a block import);</item>
        /// <item>dry_run stops here (<c>imported</c> = the path the block would have);</item>
        /// <item>the text is written into a fresh folder under the export folder as <c>&lt;name&gt;.s7dcl</c> (and
        /// <c>&lt;name&gt;.s7res</c>), UTF-8 with BOM and CRLF like TIA's own export, then
        /// <c>PlcBlockComposition.ImportFromDocuments(DirectoryInfo, name, ImportDocumentOptions.None|Override)</c> on the
        /// target group's <c>Blocks</c> (the String parameter is the file name without extension); the folder is always
        /// deleted;</item>
        /// <item>an Openness exception or <c>DocumentResultState.Failure</c> is IMPORT_FAILED with TIA's messages in
        /// <c>details.messages</c> (bounded); blocks this call newly created are deleted again
        /// (<c>details.rolled_back</c>); "already contains an object with the same values for the identifier(s)" without
        /// overwrite is ALREADY_EXISTS;</item>
        /// <item>the imported blocks (<c>DocumentImportResultForBlocks.ImportedPlcBlocks</c>) are compiled; compile errors
        /// delete the new blocks again and return COMPILE_FAILED (same atomic policy as create_from_source).</item>
        /// </list>
        /// </summary>
        private static ImportSdResult ImportSd(SessionState session, ProjectModel m, ImportSdParams p)
        {
            var plc = m.FindPlc(p.Plc);
            WriteSupport.ValidateName(p.Name, "block");
            if (p.Name.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0 || p.Name.EndsWith(".", StringComparison.Ordinal) || p.Name.Length > 125)
                throw WorkerException.Validation("block name `" + p.Name + "` cannot be used as a document file name", null,
                    new JObject { ["name"] = p.Name });
            var group = WriteSupport.ResolveBlockGroup(m, plc, p.Group, out var groupPath);
            var text = StripBom(p.Document ?? "");
            if (text.Trim().Length == 0)
                throw WorkerException.Validation("document is empty");
            var declared = ScanDeclarations(text).Where(d => d.Keyword != "TYPE").ToList();
            if (declared.Count != 1)
                throw WorkerException.Validation(
                    "the document must declare exactly one block (ORGANIZATION_BLOCK, FUNCTION_BLOCK, FUNCTION or DATA_BLOCK \"Name\"); found " +
                    declared.Count.ToString(CultureInfo.InvariantCulture),
                    "check the document with tia_blocks(action=lad_check)", new JObject { ["name"] = p.Name });
            if (!string.Equals(declared[0].Name, p.Name, StringComparison.Ordinal))
                throw WorkerException.Validation("the document declares block \"" + declared[0].Name + "\" but name is `" + p.Name + "`",
                    "pass the block name of the document header as name", new JObject { ["name"] = p.Name, ["document_name"] = declared[0].Name });
            var existing = WriteSupport.FindBlockOrType(plc, p.Name);
            if (existing != null)
            {
                var isType = existing.Segments.Count > 1 && existing.Segments[1] == ProjectModel.PlcDataTypes;
                if (isType)
                    throw WriteSupport.AlreadyExists("an object of another kind", existing.ToString());
                if (!p.Overwrite)
                    throw new WorkerException(TiaCodes.AlreadyExists, "`" + existing + "` already exists",
                        "pass overwrite:true to replace it", new JObject { ["path"] = existing.ToString(), ["name"] = p.Name });
            }
            if (p.DryRun)
                return new ImportSdResult { Changed = true, Imported = { existing ?? groupPath.Join(p.Name) } };

            var fileLabel = p.Name + ".s7dcl";
            var existedBefore = BlockAndTypeNames(plc);
            var dir = session.RequireExportDir();
            var scratch = Path.Combine(dir, ".sdimp-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(scratch);
            DocumentImportResultForBlocks result;
            var messages = new List<string>();
            try
            {
                var encoding = new UTF8Encoding(true);
                File.WriteAllText(Path.Combine(scratch, fileLabel), LineBreak.Replace(text, "\r\n"), encoding);
                if (!string.IsNullOrEmpty(p.Resources))
                    File.WriteAllText(Path.Combine(scratch, p.Name + ".s7res"), LineBreak.Replace(StripBom(p.Resources), "\r\n"), encoding);
                try
                {
                    result = group.Blocks.ImportFromDocuments(new DirectoryInfo(scratch), p.Name,
                        p.Overwrite ? ImportDocumentOptions.Override : ImportDocumentOptions.None);
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    var lines = e is EngineeringException ee ? WriteSupport.ExceptionLines(ee) : new List<string> { e.Message };
                    throw ImportSdFailure(p, fileLabel, BoundMessages(lines), new List<ObjectPath>(), e);
                }
                if (result.Messages != null)
                    foreach (var msg in result.Messages)
                        messages.Add(msg.Message);
            }
            finally
            {
                try { Directory.Delete(scratch, true); }
                catch (Exception e) when (e is IOException || e is UnauthorizedAccessException) { session.Log.Warn("cannot remove " + scratch + ": " + e.Message); }
            }
            messages = BoundMessages(messages);

            var objects = new List<(IEngineeringObject Obj, string Name, ObjectPath Path)>();
            if (result.ImportedPlcBlocks != null)
            {
                foreach (var b in result.ImportedPlcBlocks)
                    objects.Add((b, b.Name, WriteSupport.PathOf(plc, b) ?? groupPath.Join(b.Name)));
            }
            if (result.State == DocumentResultState.Failure)
            {
                var rolledBack = new List<ObjectPath>();
                foreach (var x in objects.Where(x => !existedBefore.Contains(x.Name)))
                {
                    try
                    {
                        ((PlcBlock)x.Obj).Delete();
                        rolledBack.Add(x.Path);
                    }
                    catch (Exception e) when (SessionState.IsOpenness(e)) { session.Log.Warn("rollback of imported `" + x.Path + "` failed: " + e.Message); }
                }
                throw ImportSdFailure(p, fileLabel, messages, rolledBack, null);
            }
            if (objects.Count == 0 && !p.DryRun)
            {
                // A document TIA accepts without importing anything is a failure, not "no change" (reported by a peer
                // project for non-ASCII block/network titles; to be confirmed by our own T3 case).
                messages.Insert(0, "TIA Portal reported no imported block for `" + fileLabel + "` (state " + result.State + ")");
                throw ImportSdFailure(p, fileLabel, BoundMessages(messages), new List<ObjectPath>(), null);
            }
            if (result.State == DocumentResultState.PartialSuccess)
                session.Log.Warn("SIMATIC SD import of `" + fileLabel + "` partially succeeded: " + string.Join(" | ", messages.Take(5)));

            var compiles = objects.Select(x => WriteSupport.Compile((PlcBlock)x.Obj, "`" + x.Path + "`")).ToList();
            var output = new ImportSdResult
            {
                Changed = objects.Count > 0,
                Imported = Sorting.ByPath(objects.Select(x => x.Path).ToList(), x => x),
                Compile = compiles.Count > 0 ? WriteSupport.Merge(compiles) : null,
                Messages = messages.Count > 0 ? messages : null,
            };
            if (output.Compile != null && output.Compile.Errors > 0)
                throw RollBackNew(session.Log, fileLabel, output.Compile, objects, existedBefore,
                    "the block(s) imported from `" + fileLabel + "`",
                    "fix the document (check it with tia_blocks lad_check) and retry; a newly imported block was deleted again (details.rolled_back)");
            return output;
        }

        /// <summary>IMPORT_FAILED (or ALREADY_EXISTS for TIA's duplicate-identifier message without overwrite).</summary>
        private static WorkerException ImportSdFailure(ImportSdParams p, string fileLabel, List<string> messages, List<ObjectPath> rolledBack, Exception inner)
        {
            var details = new JObject
            {
                ["name"] = p.Name,
                ["messages"] = new JArray(messages),
                ["rolled_back"] = new JArray(Sorting.ByPath(rolledBack, x => x).Select(x => x.ToString())),
            };
            if (!p.Overwrite && messages.Any(l => l.IndexOf("already contains an object with the same values for the identifier",
                    StringComparison.OrdinalIgnoreCase) >= 0))
                return new WorkerException(TiaCodes.AlreadyExists, "importing `" + fileLabel + "` failed: the block already exists",
                    "pass overwrite:true to replace it", details, inner: inner);
            return new WorkerException(TiaCodes.ImportFailed,
                "importing `" + fileLabel + "` failed: " + (messages.FirstOrDefault() ?? (inner != null ? inner.GetType().Name : "import state Failure")),
                "fix the document (see details.messages; check it with tia_blocks lad_check) and retry", details, inner: inner);
        }

        private static string StripBom(string s) => s.Length > 0 && s[0] == '﻿' ? s.Substring(1) : s;

        private static List<string> BoundMessages(IEnumerable<string> lines) =>
            lines.Where(l => !string.IsNullOrEmpty(l)).Take(MaxSdMessages)
                .Select(l => l.Length <= MaxSdMessageChars ? l : l.Substring(0, MaxSdMessageChars) + "...").ToList();

        // --------------------------------------------------------------------------------------------
        // blocks.delete / blocks.rename

        private static ChangedResult DeleteBlock(ProjectModel m, PathWriteParams p)
        {
            var block = BlockHandlers.ResolveBlock(m, p.Path, out _);
            if (!p.DryRun)
                block.Delete();
            return new ChangedResult { Changed = true };
        }

        /// <summary>V21 renames by setting <c>Name</c> (verified-facts section 8: no dedicated rename method).</summary>
        private static ChangedPathResult RenameBlock(ProjectModel m, RenameParams p)
        {
            var block = BlockHandlers.ResolveBlock(m, p.Path, out var node);
            WriteSupport.ValidateName(p.NewName, "block");
            var newPath = WriteSupport.Parent(p.Path).Join(p.NewName);
            if (block.Name == p.NewName)
                return new ChangedPathResult { Changed = false, Path = newPath };
            var existing = WriteSupport.FindBlockOrType(node.Plc, p.NewName);
            if (existing != null && !existing.Equals(p.Path))
                throw WriteSupport.AlreadyExists("block or type", existing.ToString());
            if (!p.DryRun)
                block.Name = p.NewName;
            return new ChangedPathResult { Changed = true, Path = newPath };
        }

        // --------------------------------------------------------------------------------------------
        // udt.export / udt.delete

        private static ExportRef ExportUdt(SessionState session, ProjectModel m, UdtExportParams p)
        {
            var udt = WriteSupport.ResolveUdt(m, p.Path, out var node);
            var dir = session.RequireExportDir();
            Directory.CreateDirectory(dir);
            var stem = BlockHandlers.UniqueExportStem(session, BlockHandlers.FileSafe(string.Join("_", p.Path.Segments)));
            string target;
            string mediaType;
            if (p.Format == ExportFormats.Xml)
            {
                target = Path.Combine(dir, stem + ".xml");
                BlockHandlers.DeleteIfExists(target);
                try
                {
                    udt.Export(new FileInfo(target), ExportOptions.WithDefaults, DocumentInfoOptions.None);
                }
                catch (Exception e) when (SessionState.IsOpenness(e))
                {
                    // As for blocks: an imported, not compiled type is inconsistent and TIA cannot export it
                    // (M6 T3: PlcStruct.Export threw after udt delete + import).
                    bool? consistent = null;
                    try { consistent = udt.IsConsistent; }
                    catch (Exception x) when (SessionState.IsOpenness(x)) { }
                    if (consistent != false)
                        throw;
                    throw new WorkerException(TiaCodes.OpennessException,
                        "exporting `" + p.Path + "` failed: the PLC data type is inconsistent (not compiled): " + e.Message,
                        "compile the PLC (plc.compile) and retry",
                        new JObject { ["path"] = p.Path.ToString(), ["consistent"] = false, ["exception_type"] = e.GetType().FullName }, inner: e);
                }
                mediaType = "application/xml";
            }
            else
            {
                target = Path.Combine(dir, stem + ".udt");
                BlockHandlers.DeleteIfExists(target);
                node.Plc.Software.ExternalSourceGroup.GenerateSource(new IGenerateSource[] { udt }, new FileInfo(target), GenerateOptions.None);
                mediaType = "text/x-scl";
            }
            if (!File.Exists(target))
                throw new WorkerException(TiaCodes.OpennessException, "the export did not produce `" + target + "`");
            return BlockHandlers.MakeRef(session, target, mediaType);
        }

        private static ChangedResult DeleteUdt(ProjectModel m, PathWriteParams p)
        {
            var udt = WriteSupport.ResolveUdt(m, p.Path, out _);
            if (!p.DryRun)
                udt.Delete();
            return new ChangedResult { Changed = true };
        }

        // --------------------------------------------------------------------------------------------
        // db.create_instance

        /// <summary>
        /// <c>Blocks.CreateInstanceDB(name, true, 1, fbName)</c> (auto number) in the Program blocks group or a user
        /// block group; <c>fb</c> must be an FB of the same PLC. The new DB is compiled (<c>ICompilable</c>) and the result
        /// returned: a new, not compiled block is inconsistent and TIA cannot export it (T3 run 20261208-085724-t3m2a).
        /// </summary>
        private static CreateInstanceResult CreateInstance(ProjectModel m, CreateInstanceParams p)
        {
            var plc = m.FindPlc(p.Plc);
            WriteSupport.ValidateName(p.Name, "instance DB");
            var group = WriteSupport.ResolveBlockGroup(m, plc, p.Group, out var groupPath);
            var fb = BlockHandlers.ResolveBlock(m, p.Fb, out var fbNode);
            if (!(fb is FB) || fbNode.Plc == null || fbNode.Plc.Name != plc.Name)
                throw WorkerException.WrongKind(p.Fb.ToString(), "an FB of PLC `" + plc.Name + "`", fbNode.ProtocolKind);
            var existing = WriteSupport.FindBlockOrType(plc, p.Name);
            if (existing != null)
                throw WriteSupport.AlreadyExists("block or type", existing.ToString());
            var path = groupPath.Join(p.Name);
            var result = new CreateInstanceResult { Changed = true, Path = path };
            if (p.DryRun)
                return result;
            var db = group.Blocks.CreateInstanceDB(p.Name, true, 1, fb.Name);
            result.Compile = WriteSupport.Compile(db, "`" + path + "`");
            return result;
        }

        // --------------------------------------------------------------------------------------------
        // db.set_start_values

        /// <summary>
        /// All-or-nothing: every member is resolved first (<c>Members.Find(path)</c>; NOT_FOUND lists the missing ones),
        /// old values are read (<c>GetAttribute("StartValue")</c>), then the changed ones are written
        /// (<c>SetAttribute("StartValue", literal)</c>). If a write fails the already written members are set back.
        /// <c>applied</c> lists the members whose value changed. After a change the DB is compiled (<c>ICompilable</c>)
        /// and the result returned in <c>compile</c>.
        /// </summary>
        private static SetStartValuesResult SetStartValues(WorkerLog log, ProjectModel m, SetStartValuesParams p)
        {
            var block = BlockHandlers.ResolveBlock(m, p.Path, out var node);
            if (!(block is DataBlock db))
                throw WorkerException.WrongKind(p.Path.ToString(), "a data block", node.ProtocolKind);
            if (p.Values == null || p.Values.Count == 0)
                throw WorkerException.Validation("`values` must not be empty");
            var members = db.Interface.Members;
            var plan = new List<(string Path, Member Member, string Old, string New)>();
            var missing = new List<string>();
            foreach (var kv in p.Values)
            {
                if (string.IsNullOrWhiteSpace(kv.Key))
                    throw WorkerException.Validation("empty member path in `values`");
                if (kv.Value == null)
                    throw WorkerException.Validation("start value of `" + kv.Key + "` must not be null");
                var member = members.Find(kv.Key);
                if (member == null)
                {
                    missing.Add(kv.Key);
                    continue;
                }
                var old = Convert.ToString(member.GetAttribute("StartValue"), CultureInfo.InvariantCulture) ?? "";
                plan.Add((kv.Key, member, old, kv.Value));
            }
            if (missing.Count > 0)
                throw new WorkerException(TiaCodes.NotFound, "member(s) not found in `" + p.Path + "`: " + string.Join(", ", missing),
                    details: new JObject { ["path"] = p.Path.ToString(), ["missing"] = new JArray(missing) });
            var changes = plan.Where(x => !string.Equals(x.Old, x.New, StringComparison.Ordinal)).ToList();
            var result = new SetStartValuesResult { Changed = changes.Count > 0, Applied = changes.Select(x => x.Path).ToList() };
            if (p.DryRun)
                return result;
            var done = new List<(string Path, Member Member, string Old, string New)>();
            try
            {
                foreach (var c in changes)
                {
                    c.Member.SetAttribute("StartValue", c.New);
                    done.Add(c);
                }
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                var failed = changes[done.Count].Path;
                var notRestored = new List<string>();
                foreach (var c in Enumerable.Reverse(done))
                {
                    try { c.Member.SetAttribute("StartValue", c.Old); }
                    catch (Exception x) when (SessionState.IsOpenness(x))
                    {
                        notRestored.Add(c.Path);
                        log.Warn("start value rollback of `" + c.Path + "` failed: " + x.Message);
                    }
                }
                throw new WorkerException(TiaCodes.OpennessException,
                    "setting the start value of `" + failed + "` failed: " + e.Message,
                    "check the literal against the member's data type",
                    new JObject { ["path"] = p.Path.ToString(), ["member"] = failed, ["not_restored"] = new JArray(notRestored) }, inner: e);
            }
            // A changed DB is inconsistent until compiled, and TIA cannot export it (T3 run 20261208-085724-t3m2a).
            if (changes.Count > 0)
                result.Compile = WriteSupport.Compile(db, "`" + p.Path + "`");
            return result;
        }

        // --------------------------------------------------------------------------------------------
        // plc.compile

        /// <summary>
        /// Compiles a PLC software, block group, block or PLC data type (<c>ICompilable</c>). With dry_run nothing is
        /// compiled (compiling changes the project's compiled state): the path and service are checked and a
        /// success result with one info message is returned.
        /// </summary>
        private static CompileResult Compile(ProjectModel m, CompileParams p)
        {
            var node = m.Resolve(p.Path);
            IEngineeringServiceProvider target;
            switch (node.Kind)
            {
                case NodeKind.Plc:
                    target = node.Plc.Software;
                    break;
                case NodeKind.BlockGroup:
                case NodeKind.Block:
                case NodeKind.Udt:
                case NodeKind.TypeGroup:
                    target = node.Obj as IEngineeringServiceProvider;
                    break;
                default:
                    target = null;
                    break;
            }
            if (target == null)
                throw WorkerException.WrongKind(p.Path.ToString(), "a PLC software, block group, block or PLC data type", node.ProtocolKind);
            if (p.DryRun)
            {
                if (target.GetService<Siemens.Engineering.Compiler.ICompilable>() == null)
                    throw new WorkerException(TiaCodes.UnsupportedByApi, "`" + p.Path + "` is not compilable (no ICompilable service)");
                return new CompileResult
                {
                    State = CompileStates.Success,
                    Messages = { new CompileMessage { Path = p.Path.ToString(), Severity = Severities.Info, Description = "dry run: compile not executed" } },
                };
            }
            return WriteSupport.Compile(target, "`" + p.Path + "`", p.MaxMessages, p.Severity);
        }
    }
}
