using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Siemens.Engineering.Library;
using Siemens.Engineering.Library.MasterCopies;
using Siemens.Engineering.Library.Types;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// M6 libraries (docs/worker-protocol.md section 6.4): project library (<c>Project.ProjectLibrary</c>) and the open
    /// global libraries (<c>TiaPortal.GlobalLibraries</c>), addressed as <c>Project library/...</c> and
    /// <c>Global libraries/&lt;name&gt;/...</c> (<c>Types</c> = <c>TypeFolder</c>, <c>Master copies</c> =
    /// <c>MasterCopyFolder</c>, then folders, types, versions (named by <c>VersionNumber</c>) and master copies by name).
    /// Global libraries are only ever opened read-only. Everything else of the library API is reachable through
    /// <c>object.*</c> on these paths.
    /// </summary>
    internal static class LibraryHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            g.Register<EmptyParams, LibListResult>("lib.list", "lib.read", (p, ctx) => List(session, M(session, ctx)));
            g.Register<LibOpenGlobalParams, LibraryInfo>("lib.open_global", "lib.read", (p, ctx) => OpenGlobal(session, p));
            g.Register<LibraryParams, LibTypesResult>("lib.list_types", "lib.read", (p, ctx) => ListTypes(M(session, ctx), p));
            g.Register<LibraryParams, LibMasterCopiesResult>("lib.list_master_copies", "lib.read", (p, ctx) => ListMasterCopies(M(session, ctx), p));
            g.Register<LibCreateMasterCopyParams, ChangedPathResult>("lib.create_master_copy", "lib.write", (p, ctx) => CreateMasterCopy(M(session, ctx), p));
            g.Register<LibInstantiateParams, LibInstantiateResult>("lib.instantiate", "lib.write", (p, ctx) => Instantiate(M(session, ctx), p));
        }

        private static ProjectModel M(SessionState session, RequestContext ctx) => ProjectHandlers.Model(session, ctx);

        // --------------------------------------------------------------------------------------------
        // lib.list / lib.open_global

        private static LibListResult List(SessionState session, ProjectModel m)
        {
            var r = new LibListResult();
            r.Libraries.Add(new LibraryInfo
            {
                Name = ProjectModel.ProjectLibrary,
                Kind = LibraryKinds.Project,
                Path = ObjectPath.FromSegments(ProjectModel.ProjectLibrary),
                ReadOnly = false,
            });
            var portal = session.RequirePortal();
            foreach (var g in portal.GlobalLibraries)
                r.Libraries.Add(Info(g));
            r.Libraries = Sorting.ByPath(r.Libraries, l => l.Path);
            foreach (var info in portal.GlobalLibraries.GetGlobalLibraryInfos())
            {
                r.Available.Add(new GlobalLibraryEntry
                {
                    Name = info.Name,
                    File = info.Path?.FullName,
                    System = info.LibraryType == GlobalLibraryType.System,
                    Open = info.IsOpen,
                });
            }
            r.Available = r.Available.OrderBy(a => a.Name, CodePointComparer.Instance).ThenBy(a => a.File ?? "", CodePointComparer.Instance).ToList();
            return r;
        }

        private static LibraryInfo Info(GlobalLibrary g)
        {
            string file = null;
            try { file = g.Path?.FullName; }
            catch (Exception e) when (SessionState.IsOpenness(e)) { }
            return new LibraryInfo
            {
                Name = g.Name,
                Kind = LibraryKinds.Global,
                Path = ObjectPath.FromSegments(ProjectModel.GlobalLibraries, g.Name),
                File = file,
                ReadOnly = g.IsReadOnly,
            };
        }

        /// <summary>
        /// Opens a global library read-only: by <c>name</c> (an entry of <c>GetGlobalLibraryInfos()</c>, e.g. a system
        /// library) or by <c>file</c> (absolute path; the MCP server checks the allowed roots) with
        /// <c>OpenMode.ReadOnly</c>. An already open library of that name / file is returned as it is.
        /// </summary>
        private static LibraryInfo OpenGlobal(SessionState session, LibOpenGlobalParams p)
        {
            if ((p.File == null) == (p.Name == null))
                throw WorkerException.Validation("pass exactly one of file / name");
            var portal = session.RequirePortal();
            var libs = portal.GlobalLibraries;
            if (p.Name != null)
            {
                var open = libs.FirstOrDefault(g => g.Name == p.Name);
                if (open != null)
                    return Info(open);
                var info = libs.GetGlobalLibraryInfos().FirstOrDefault(i => i.Name == p.Name)
                    ?? throw new WorkerException(TiaCodes.NotFound, "no global library `" + p.Name + "` is known to TIA Portal",
                        "see tia_lib list_libraries `available`", new JObject { ["name"] = p.Name });
                if (!info.IsReadOnly && info.LibraryType != GlobalLibraryType.System)
                    throw WorkerException.Validation("global library `" + p.Name + "` would open writable; open it by file (read-only) instead",
                        null, new JObject { ["name"] = p.Name, ["file"] = info.Path?.FullName });
                return Info(libs.Open(info));
            }
            if (!SessionHandlers.IsAbsolute(p.File))
                throw WorkerException.Validation("file `" + p.File + "` must be absolute");
            var full = Path.GetFullPath(p.File);
            var already = libs.FirstOrDefault(g =>
            {
                try { return string.Equals(g.Path?.FullName, full, StringComparison.OrdinalIgnoreCase); }
                catch (Exception e) when (SessionState.IsOpenness(e)) { return false; }
            });
            if (already != null)
                return Info(already);
            if (!File.Exists(full))
                throw new WorkerException(TiaCodes.NotFound, "file `" + full + "` not found", details: new JObject { ["file"] = full });
            return Info(libs.Open(new FileInfo(full), OpenMode.ReadOnly));
        }

        // --------------------------------------------------------------------------------------------
        // lib.list_types / lib.list_master_copies

        private static ILibrary Library(ProjectModel m, ObjectPath path)
        {
            var node = m.Resolve(path);
            if (node.Kind != NodeKind.Library || !(node.Obj is ILibrary lib))
                throw WorkerException.WrongKind(path.ToString(), "a library (`Project library` or `Global libraries/<name>`)", node.ProtocolKind);
            return lib;
        }

        private static LibTypesResult ListTypes(ProjectModel m, LibraryParams p)
        {
            var lib = Library(m, p.Library);
            var r = new LibTypesResult();
            void Walk(LibraryTypeFolder folder, ObjectPath at)
            {
                if (folder?.Types == null)
                    return;
                foreach (var t in folder.Types)
                {
                    var tp = at.Join(t.Name);
                    var info = new LibTypeInfo { Path = tp, Name = t.Name, Type = PublicTypeName(t.GetType()) };
                    foreach (var v in t.Versions)
                    {
                        var number = v.VersionNumber?.ToString() ?? "";
                        info.Versions.Add(new LibTypeVersionInfo { Path = tp.Join(number), Version = number, State = v.State.ToString() });
                    }
                    info.Versions = Sorting.ByPath(info.Versions, x => x.Path);
                    r.Types.Add(info);
                }
                foreach (var f in folder.Folders ?? Enumerable.Empty<LibraryTypeUserFolder>())
                {
                    var fp = at.Join(f.Name);
                    r.Folders.Add(fp);
                    Walk(f, fp);
                }
            }
            // A system global library (e.g. "Long Functions", V21) has no type folder content: Types is null there (M6 T3).
            Walk(lib.TypeFolder, p.Library.Join(ProjectModel.LibTypes));
            r.Types = Sorting.ByPath(r.Types, x => x.Path);
            r.Folders = Sorting.ByPath(r.Folders, x => x);
            return r;
        }

        private static LibMasterCopiesResult ListMasterCopies(ProjectModel m, LibraryParams p)
        {
            var lib = Library(m, p.Library);
            var r = new LibMasterCopiesResult();
            void Walk(MasterCopyFolder folder, ObjectPath at)
            {
                foreach (var mc in folder.MasterCopies)
                    r.MasterCopies.Add(new MasterCopyInfo { Path = at.Join(mc.Name), Name = mc.Name });
                foreach (var f in folder.Folders)
                {
                    var fp = at.Join(f.Name);
                    r.Folders.Add(fp);
                    Walk(f, fp);
                }
            }
            Walk(lib.MasterCopyFolder, p.Library.Join(ProjectModel.LibMasterCopies));
            r.MasterCopies = Sorting.ByPath(r.MasterCopies, x => x.Path);
            r.Folders = Sorting.ByPath(r.Folders, x => x);
            return r;
        }

        /// <summary>Public Siemens type name of a runtime library object (walks up from internal <c>*Impl</c> classes).</summary>
        private static string PublicTypeName(Type t)
        {
            for (var c = t; c != null; c = c.BaseType)
                if ((c.IsPublic || c.IsNestedPublic) && c.Namespace != null && c.Namespace.StartsWith("Siemens.Engineering", StringComparison.Ordinal))
                    return c.Name;
            return NodeKinds.Object;
        }

        // --------------------------------------------------------------------------------------------
        // lib.create_master_copy

        /// <summary>
        /// <c>MasterCopyFolder.MasterCopies.Create(IMasterCopySource)</c> in a master copy folder of the project library.
        /// The source must implement <c>IMasterCopySource</c> (blocks, UDTs, tag tables, devices, ...); the name is TIA's
        /// (the source name, made unique by TIA). VALIDATION_FAILED for a folder outside the project library.
        /// </summary>
        private static ChangedPathResult CreateMasterCopy(ProjectModel m, LibCreateMasterCopyParams p)
        {
            var folderPath = p.Folder ?? ObjectPath.FromSegments(ProjectModel.ProjectLibrary, ProjectModel.LibMasterCopies);
            if (folderPath.Segments[0] != ProjectModel.ProjectLibrary)
                throw WorkerException.Validation("master copies are only created in the project library (global libraries are opened read-only)");
            var folder = m.Resolve(folderPath).Obj as MasterCopyFolder
                ?? throw WorkerException.WrongKind(folderPath.ToString(), "a master copy folder", "Object");
            var source = m.Resolve(p.Source).Obj as IMasterCopySource
                ?? throw WorkerException.WrongKind(p.Source.ToString(), "an object that can become a master copy (IMasterCopySource)", m.Resolve(p.Source).ProtocolKind);
            var name = ProjectModel.TryName((IEngineeringObject)source) ?? "MasterCopy";
            if (p.DryRun)
                return new ChangedPathResult { Changed = true, Path = folderPath.Join(name) };
            var mc = folder.MasterCopies.Create(source);
            return new ChangedPathResult { Changed = true, Path = folderPath.Join(mc.Name) };
        }

        // --------------------------------------------------------------------------------------------
        // lib.instantiate

        private static readonly string[] TargetCompositions = { "Blocks", "Types", "TagTables", "Groups", "Devices" };

        /// <summary>
        /// <c>&lt;composition&gt;.CreateFrom(source)</c> on the target group: the first of
        /// Blocks / Types / TagTables / Groups / Devices that has a <c>CreateFrom</c> overload accepting the source
        /// (a <c>MasterCopy</c> or a library type version such as <c>CodeBlockLibraryTypeVersion</c>). The created
        /// object's path is returned when it is a block / UDT / device (else the target path).
        /// </summary>
        private static LibInstantiateResult Instantiate(ProjectModel m, LibInstantiateParams p)
        {
            var source = m.Resolve(p.Source).Obj
                ?? throw WorkerException.WrongKind(p.Source.ToString(), "a master copy or library type version", "Object");
            if (!(source is MasterCopy) && !(source is LibraryTypeVersion))
                throw WorkerException.WrongKind(p.Source.ToString(), "a master copy or library type version", PublicTypeName(source.GetType()));
            var target = m.Resolve(p.Target);
            var obj = target.Obj ?? throw WorkerException.WrongKind(p.Target.ToString(), "a group", target.ProtocolKind);
            foreach (var name in TargetCompositions)
            {
                var prop = obj.GetType().GetProperty(name, BindingFlags.Public | BindingFlags.Instance);
                if (prop == null)
                    continue;
                var comp = prop.GetValue(obj);
                if (comp == null)
                    continue;
                var create = comp.GetType().GetMethods(BindingFlags.Public | BindingFlags.Instance)
                    .FirstOrDefault(mi => mi.Name == "CreateFrom" && mi.GetParameters().Length == 1 &&
                                          mi.GetParameters()[0].ParameterType.IsInstanceOfType(source));
                if (create == null)
                    continue;
                if (p.DryRun)
                    return new LibInstantiateResult { Changed = true };
                object created;
                try
                {
                    created = create.Invoke(comp, new[] { source });
                }
                catch (TargetInvocationException e) when (e.InnerException != null)
                {
                    System.Runtime.ExceptionServices.ExceptionDispatchInfo.Capture(e.InnerException).Throw();
                    throw;
                }
                var r = new LibInstantiateResult { Changed = true };
                var path = created is IEngineeringObject eo ? m.PathOf(eo) : null;
                r.Created.Add(path ?? (created is IEngineeringObject named && ProjectModel.TryName(named) is string n ? p.Target.Join(n) : p.Target));
                return r;
            }
            throw new WorkerException(TiaCodes.UnsupportedByApi,
                "`" + p.Target + "` offers no CreateFrom for a " + PublicTypeName(source.GetType()),
                "instantiate into a block group (blocks), a PLC data type group (UDTs) or a tag table group (tag tables)",
                new JObject { ["source"] = p.Source.ToString(), ["target"] = p.Target.ToString() });
        }
    }
}
