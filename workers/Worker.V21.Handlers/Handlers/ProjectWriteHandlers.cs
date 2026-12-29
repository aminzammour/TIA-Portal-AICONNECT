using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Threading;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// session.save, session.create_project, snapshot.create/restore/list (docs/worker-protocol.md section 6.1).
    /// Openness members: <c>ProjectBase.IsModified</c>, <c>Project.Save()</c>, <c>Project.Close()</c>,
    /// <c>ProjectBase.Path</c>, <c>ProjectComposition.Create(DirectoryInfo, String)</c>, <c>ProjectComposition.Open(FileInfo)</c>.
    /// <para>
    /// Snapshots live in <c>&lt;export_dir&gt;/../snapshots/&lt;id&gt;/</c>: <c>snapshot.json</c> (id, label, hash, created_at,
    /// project folder and file) and <c>project/</c> (a copy of the project folder). Create = save, then copy the
    /// project folder without the transient folders <c>TMP</c> and <c>Logs</c>, reading every file with
    /// <c>FileShare.ReadWrite|Delete</c> so files TIA keeps open can still be read. If a file cannot be read
    /// even so (a sharing violation, i.e. TIA holds it exclusively), the hot copy is discarded and the snapshot is
    /// taken cold: close the project, copy, reopen (the same path). Restore = close, move the project folder aside,
    /// copy the snapshot in, reopen and recompute <c>project.hash</c>; on failure the old folder is moved back and
    /// reopened. [VERIFY at T3]: which files an open V21 project holds exclusively.
    /// </para>
    /// </summary>
    internal static class ProjectWriteHandlers
    {
        /// <summary>Top-level folders of a project that are not copied (recreated by TIA).</summary>
        private static readonly HashSet<string> TransientDirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "TMP", "Logs" };

        private const string MetaFile = "snapshot.json";
        private const string ProjectSubdir = "project";

        public static void Register(Guard g, SessionState session)
        {
            g.Register<SaveParams, ChangedResult>("session.save", "project.save", (p, ctx) => Save(session, p));
            g.Register<CreateProjectParams, SessionStatus>("session.create_project", "project.create", (p, ctx) => CreateProject(session, p));
            g.Register<RetrieveArchiveParams, RetrieveArchiveResult>("session.retrieve_archive", "project.retrieve_archive", (p, ctx) => RetrieveArchive(session, p));
            g.Register<SnapshotCreateParams, SnapshotCreateResult>("snapshot.create", "snapshot", (p, ctx) => SnapshotCreate(session, ctx, p));
            g.Register<SnapshotRestoreParams, SnapshotRestoreResult>("snapshot.restore", "snapshot", (p, ctx) => SnapshotRestore(session, ctx, p));
            g.Register<SnapshotListParams, SnapshotListResult>("snapshot.list", "snapshot", (p, ctx) => SnapshotList(session));
        }

        // --------------------------------------------------------------------------------------------
        // session.save / session.create_project

        /// <summary><c>changed</c> = <c>IsModified</c> before the save; dry_run only reports it.</summary>
        private static ChangedResult Save(SessionState session, SaveParams p)
        {
            var project = session.RequireProject();
            var modified = project.IsModified;
            if (!p.DryRun)
                project.Save();
            return new ChangedResult { Changed = modified };
        }

        /// <summary>
        /// <c>Projects.Create(new DirectoryInfo(dir), name)</c>; TIA creates <c>&lt;dir&gt;/&lt;name&gt;/&lt;name&gt;.ap21</c>.
        /// Checks as in the fake: no project open, valid name, absolute dir, target folder not existing (ALREADY_EXISTS).
        /// </summary>
        private static SessionStatus CreateProject(SessionState session, CreateProjectParams p)
        {
            var portal = session.RequirePortal();
            if (session.Project != null)
                throw WorkerException.Validation("a project is already open", "call session.close_project first");
            if (string.IsNullOrWhiteSpace(p.Name) || p.Name.IndexOfAny(new[] { '/', '\\', ':', '*', '?', '"', '<', '>', '|' }) >= 0 ||
                p.Name.Trim().Length != p.Name.Length)
                throw WorkerException.Validation("invalid project name `" + p.Name + "`", null, new JObject { ["name"] = p.Name });
            if (!SessionHandlers.IsAbsolute(p.Dir ?? ""))
                throw WorkerException.Validation("dir `" + p.Dir + "` must be absolute");
            var folder = Path.Combine(p.Dir, p.Name);
            var file = Path.Combine(folder, p.Name + ".ap" + WorkerInfo.TiaVersion.Substring(1));
            if (Directory.Exists(folder) || File.Exists(file))
                throw new WorkerException(TiaCodes.AlreadyExists, "project `" + file + "` already exists", details: new JObject { ["path"] = file });
            if (p.DryRun)
                return session.Status();
            Directory.CreateDirectory(p.Dir);
            var project = portal.Projects.Create(new DirectoryInfo(p.Dir), p.Name);
            string path = file;
            try { path = project.Path?.FullName ?? file; }
            catch (Exception e) when (SessionState.IsOpenness(e)) { }
            session.SetProject(project, path);
            return session.Status();
        }

        // --------------------------------------------------------------------------------------------
        // session.retrieve_archive

        /// <summary>TIA major version of a <c>.zapNN</c> archive path (case-insensitive), or null.</summary>
        internal static int? ArchiveMajorVersion(string path)
        {
            var ext = (Path.GetExtension(path ?? "") ?? "").TrimStart('.');
            if (ext.Length < 4 || ext.Length > 6 || !ext.StartsWith("zap", StringComparison.OrdinalIgnoreCase))
                return null;
            var digits = ext.Substring(3);
            if (!digits.All(c => c >= '0' && c <= '9'))
                return null;
            return int.Parse(digits, CultureInfo.InvariantCulture);
        }

        /// <summary>
        /// <c>Projects.Retrieve(FileInfo, DirectoryInfo)</c>, or <c>Projects.RetrieveWithUpgrade(FileInfo, DirectoryInfo)</c>
        /// for an archive of an older version with <c>upgrade:true</c>; the retrieved project is opened. Checks as in the
        /// fake: no project open, <c>.zapNN</c> extension not newer than the worker (older only with upgrade), archive
        /// exists, absolute target directory that does not exist or is empty. The archive is only read.
        /// Openness exceptions (dialogs, approval, ...) propagate to the common error mapping, as for open.
        /// [VERIFY at T3]: UMAC-protected archives need the UmacDelegate overloads (not supported yet).
        /// </summary>
        private static RetrieveArchiveResult RetrieveArchive(SessionState session, RetrieveArchiveParams p)
        {
            var portal = session.RequirePortal();
            if (session.Project != null)
                throw WorkerException.Validation("a project is already open", "call session.close_project first");
            var src = ArchiveMajorVersion(p.Archive);
            if (src == null)
                throw WorkerException.Validation("`" + p.Archive + "` is not a TIA Portal project archive (.zapNN)", null,
                    new JObject { ["archive"] = p.Archive });
            var worker = int.Parse(WorkerInfo.TiaVersion.Substring(1), CultureInfo.InvariantCulture);
            var sourceVersion = "V" + src.Value.ToString(CultureInfo.InvariantCulture);
            var details = new JObject { ["archive"] = p.Archive, ["source_version"] = sourceVersion, ["tia_version"] = WorkerInfo.TiaVersion };
            if (src.Value > worker)
                throw WorkerException.Validation("archive `" + p.Archive + "` (" + sourceVersion + ") is newer than TIA Portal " +
                    WorkerInfo.TiaVersion, null, details);
            if (src.Value < worker && !p.Upgrade)
                throw WorkerException.Validation("archive `" + p.Archive + "` (" + sourceVersion + ") is older than TIA Portal " +
                    WorkerInfo.TiaVersion + " and must be upgraded", "pass upgrade:true", details);
            if (!SessionHandlers.IsAbsolute(p.Archive) || !File.Exists(p.Archive))
                throw WorkerException.NotFound(p.Archive);
            var target = (p.TargetDir ?? "").TrimEnd('\\', '/');
            if (!SessionHandlers.IsAbsolute(p.TargetDir ?? "") || target.Length < 3)
                throw WorkerException.Validation("target_dir `" + p.TargetDir + "` must be absolute");
            if (File.Exists(target) || (Directory.Exists(target) && Directory.EnumerateFileSystemEntries(target).Any()))
                throw WorkerException.Validation("target directory `" + p.TargetDir + "` must not exist or be empty",
                    "choose a new or empty target_dir", new JObject { ["target_dir"] = p.TargetDir });
            var upgraded = src.Value < worker;
            if (p.DryRun)
                return RetrieveArchiveResult.From(session.Status(), p.Archive, upgraded, sourceVersion);
            Directory.CreateDirectory(target);
            var archive = new FileInfo(p.Archive);
            var dir = new DirectoryInfo(target);
            var project = upgraded ? portal.Projects.RetrieveWithUpgrade(archive, dir) : portal.Projects.Retrieve(archive, dir);
            string path = null;
            try { path = project.Path?.FullName; }
            catch (Exception e) when (SessionState.IsOpenness(e)) { session.Log.Warn("reading Project.Path failed: " + e.Message); }
            if (string.IsNullOrEmpty(path))
                path = Directory.EnumerateFiles(target, "*.ap" + worker.ToString(CultureInfo.InvariantCulture), SearchOption.AllDirectories)
                    .FirstOrDefault() ?? target;
            session.SetProject(project, path);
            return RetrieveArchiveResult.From(session.Status(), p.Archive, upgraded, sourceVersion);
        }

        // --------------------------------------------------------------------------------------------
        // snapshot metadata

        private sealed class SnapshotMeta
        {
            [JsonProperty("snapshot_id")] public string SnapshotId { get; set; }
            [JsonProperty("label")] public string Label { get; set; }
            [JsonProperty("hash")] public string Hash { get; set; }
            [JsonProperty("created_at")] public string CreatedAt { get; set; }
            /// <summary>Absolute project folder the snapshot was taken from.</summary>
            [JsonProperty("project_dir")] public string ProjectDir { get; set; }
            /// <summary>Project file name (e.g. <c>Sample.ap21</c>).</summary>
            [JsonProperty("project_file")] public string ProjectFile { get; set; }
            [JsonProperty("cold")] public bool Cold { get; set; }
        }

        private static string CurrentProjectFile(SessionState session)
        {
            var project = session.RequireProject();
            string path = null;
            try { path = project.Path?.FullName; }
            catch (Exception e) when (SessionState.IsOpenness(e)) { session.Log.Warn("reading Project.Path failed: " + e.Message); }
            path = path ?? session.ProjectPath;
            if (string.IsNullOrEmpty(path) || !File.Exists(path))
                throw new WorkerException(TiaCodes.OpennessException, "the project file of the open project is unknown (`" + path + "`)");
            return Path.GetFullPath(path);
        }

        private static bool IsSafeId(string id) =>
            !string.IsNullOrEmpty(id) && id.Length <= 64 && id.All(c => (c < 128 && char.IsLetterOrDigit(c)) || c == '-' || c == '_');

        private static SnapshotMeta ReadMeta(string dir)
        {
            var file = Path.Combine(dir, MetaFile);
            if (!File.Exists(file))
                return null;
            try
            {
                return JsonConvert.DeserializeObject<SnapshotMeta>(File.ReadAllText(file));
            }
            catch (Exception e) when (e is JsonException || e is IOException)
            {
                return null;
            }
        }

        // --------------------------------------------------------------------------------------------
        // snapshot.create

        private static SnapshotCreateResult SnapshotCreate(SessionState session, RequestContext ctx, SnapshotCreateParams p)
        {
            var projectFile = CurrentProjectFile(session);
            var root = session.RequireSnapshotDir();
            if (p.DryRun)
            {
                // Nothing saved or copied; the hash is the current in-memory content.
                return new SnapshotCreateResult { SnapshotId = "", Hash = ProjectHandlers.Hash(ProjectHandlers.Model(session, ctx), session.Log) };
            }
            session.RequireProject().Save();
            // ADR-0020 backups skip the content hash (it walks the whole project).
            var hash = p.SkipHash ? "" : ProjectHandlers.Hash(ProjectHandlers.Model(session, ctx), session.Log);
            var id = "snap-" + DateTime.UtcNow.ToString("yyyyMMdd-HHmmss", CultureInfo.InvariantCulture) + "-" + Guid.NewGuid().ToString("N").Substring(0, 6);
            var dir = Path.Combine(root, id);
            var target = Path.Combine(dir, ProjectSubdir);
            var projectDir = Path.GetDirectoryName(projectFile);
            Directory.CreateDirectory(dir);
            var cold = false;
            try
            {
                ctx.Progress("copying project folder", 0.1);
                var locked = CopyTree(projectDir, target, ctx.Token, hot: true);
                if (locked != null)
                {
                    session.Log.Warn("snapshot: `" + locked + "` is held by TIA Portal; taking a cold copy (close, copy, reopen)");
                    Directory.Delete(target, true);
                    cold = true;
                    CloseProject(session);
                    try
                    {
                        CopyTree(projectDir, target, ctx.Token, hot: false);
                    }
                    finally
                    {
                        Reopen(session, projectFile);
                    }
                    var after = p.SkipHash ? "" : ProjectHandlers.Hash(ProjectHandlers.Model(session, ctx), session.Log);
                    if (after != hash)
                        session.Log.Warn("snapshot " + id + ": hash after reopen " + after + " differs from the saved state " + hash);
                }
                var meta = new SnapshotMeta
                {
                    SnapshotId = id,
                    Label = p.Label ?? "",
                    Hash = hash,
                    CreatedAt = DateTime.UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ", CultureInfo.InvariantCulture),
                    ProjectDir = projectDir,
                    ProjectFile = Path.GetFileName(projectFile),
                    Cold = cold,
                };
                File.WriteAllText(Path.Combine(dir, MetaFile), JsonConvert.SerializeObject(meta, Formatting.Indented));
            }
            catch
            {
                TryDeleteDir(dir, session.Log);
                throw;
            }
            session.Log.Info("snapshot " + id + " (" + (cold ? "cold" : "hot") + " copy) of " + projectDir);
            return new SnapshotCreateResult { SnapshotId = id, Hash = hash };
        }

        /// <summary>
        /// Copies <paramref name="from"/> to <paramref name="to"/> (except top-level transient folders). Hot copies
        /// open files with FileShare.ReadWrite|Delete and return the first file that is still locked (nothing else
        /// is thrown for sharing violations); cold copies fail on any error.
        /// </summary>
        private static string CopyTree(string from, string to, CancellationToken token, bool hot)
        {
            Directory.CreateDirectory(to);
            foreach (var dir in Directory.GetDirectories(from, "*", SearchOption.AllDirectories))
            {
                var rel = dir.Substring(from.Length).TrimStart('\\', '/');
                if (IsTransient(rel))
                    continue;
                Directory.CreateDirectory(Path.Combine(to, rel));
            }
            foreach (var file in Directory.GetFiles(from, "*", SearchOption.AllDirectories))
            {
                token.ThrowIfCancellationRequested();
                var rel = file.Substring(from.Length).TrimStart('\\', '/');
                if (IsTransient(rel))
                    continue;
                var dest = Path.Combine(to, rel);
                try
                {
                    using (var src = new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
                    using (var dst = new FileStream(dest, FileMode.Create, FileAccess.Write, FileShare.None))
                        src.CopyTo(dst);
                    File.SetLastWriteTimeUtc(dest, File.GetLastWriteTimeUtc(file));
                }
                catch (IOException) when (hot && IsSharingViolation(file))
                {
                    return rel;
                }
            }
            return null;
        }

        private static bool IsTransient(string rel)
        {
            var first = rel.Split(new[] { '\\', '/' }, 2)[0];
            return rel.IndexOfAny(new[] { '\\', '/' }) >= 0 ? TransientDirs.Contains(first) : TransientDirs.Contains(rel);
        }

        private static bool IsSharingViolation(string file)
        {
            try
            {
                using (new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete)) { }
                return false;
            }
            catch (IOException)
            {
                return true;
            }
            catch (UnauthorizedAccessException)
            {
                return false;
            }
        }

        private static void CloseProject(SessionState session)
        {
            session.RequireProject().Close();
            session.ClearProject();
        }

        private static void Reopen(SessionState session, string projectFile)
        {
            var project = session.RequirePortal().Projects.Open(new FileInfo(projectFile));
            session.SetProject(project, projectFile);
        }

        // --------------------------------------------------------------------------------------------
        // snapshot.restore

        private static SnapshotRestoreResult SnapshotRestore(SessionState session, RequestContext ctx, SnapshotRestoreParams p)
        {
            var projectFile = CurrentProjectFile(session);
            var projectDir = Path.GetDirectoryName(projectFile);
            if (!IsSafeId(p.SnapshotId))
                throw new WorkerException(TiaCodes.NotFound, "snapshot `" + p.SnapshotId + "` not found", details: new JObject { ["snapshot_id"] = p.SnapshotId });
            var dir = Path.Combine(session.RequireSnapshotDir(), p.SnapshotId);
            var meta = ReadMeta(dir);
            var source = Path.Combine(dir, ProjectSubdir);
            if (meta == null || !Directory.Exists(source))
                throw new WorkerException(TiaCodes.NotFound, "snapshot `" + p.SnapshotId + "` not found", details: new JObject { ["snapshot_id"] = p.SnapshotId });
            if (!string.Equals(Path.GetFullPath(meta.ProjectDir ?? ""), projectDir, StringComparison.OrdinalIgnoreCase) ||
                !string.Equals(meta.ProjectFile, Path.GetFileName(projectFile), StringComparison.OrdinalIgnoreCase))
                throw WorkerException.Validation("snapshot `" + p.SnapshotId + "` belongs to `" + Path.Combine(meta.ProjectDir ?? "?", meta.ProjectFile ?? "?") +
                                                 "`, not to the open project `" + projectFile + "`", null,
                    new JObject { ["snapshot_id"] = p.SnapshotId });
            if (!File.Exists(Path.Combine(source, meta.ProjectFile)))
                throw new WorkerException(TiaCodes.Internal, "snapshot `" + p.SnapshotId + "` is incomplete (no project file)");
            if (p.DryRun)
                return new SnapshotRestoreResult { Hash = meta.Hash };

            ctx.Progress("closing project", 0.1);
            CloseProject(session);
            var aside = projectDir.TrimEnd('\\', '/') + ".tia-mcp-restore-" + Guid.NewGuid().ToString("N").Substring(0, 8);
            var moved = false;
            try
            {
                MoveWithRetry(projectDir, aside);
                moved = true;
                ctx.Progress("copying snapshot", 0.4);
                CopyTree(source, projectDir, ctx.Token, hot: false);
                ctx.Progress("reopening project", 0.8);
                Reopen(session, projectFile);
            }
            catch (Exception e)
            {
                session.Log.Warn("snapshot restore failed, putting the previous project folder back: " + e.Message);
                if (moved)
                {
                    try
                    {
                        if (Directory.Exists(projectDir))
                            Directory.Delete(projectDir, true);
                        MoveWithRetry(aside, projectDir);
                        moved = false;
                    }
                    catch (Exception x) when (x is IOException || x is UnauthorizedAccessException)
                    {
                        session.Log.Error("could not put back `" + aside + "` -> `" + projectDir + "`: " + x.Message);
                    }
                }
                if (session.Project == null && !moved)
                {
                    try { Reopen(session, projectFile); }
                    catch (Exception x) when (SessionState.IsOpenness(x) || x is IOException) { session.Log.Warn("reopening after a failed restore failed: " + x.Message); }
                }
                throw;
            }
            TryDeleteDir(aside, session.Log);
            if (string.IsNullOrEmpty(meta.Hash))
                return new SnapshotRestoreResult { Hash = "" };
            var hash = ProjectHandlers.Hash(ProjectHandlers.Model(session, ctx), session.Log);
            if (hash != meta.Hash)
                session.Log.Warn("snapshot " + p.SnapshotId + " restored, but project.hash " + hash + " differs from the snapshot's " + meta.Hash);
            return new SnapshotRestoreResult { Hash = hash };
        }

        /// <summary>Directory.Move with a few retries (TIA may release file handles shortly after Close).</summary>
        private static void MoveWithRetry(string from, string to)
        {
            for (var attempt = 0; ; attempt++)
            {
                try
                {
                    Directory.Move(from, to);
                    return;
                }
                catch (IOException) when (attempt < 10)
                {
                    Thread.Sleep(500);
                }
                catch (UnauthorizedAccessException) when (attempt < 10)
                {
                    Thread.Sleep(500);
                }
            }
        }

        private static void TryDeleteDir(string dir, WorkerLog log)
        {
            try
            {
                if (Directory.Exists(dir))
                    Directory.Delete(dir, true);
            }
            catch (Exception e) when (e is IOException || e is UnauthorizedAccessException)
            {
                log.Warn("cannot remove " + dir + ": " + e.Message);
            }
        }

        // --------------------------------------------------------------------------------------------
        // snapshot.list

        /// <summary>Snapshots of the snapshot folder (all projects of this session's export root), sorted by id (= time).</summary>
        private static SnapshotListResult SnapshotList(SessionState session)
        {
            var root = session.RequireSnapshotDir();
            var result = new SnapshotListResult();
            if (!Directory.Exists(root))
                return result;
            foreach (var dir in Directory.GetDirectories(root))
            {
                var meta = ReadMeta(dir);
                if (meta == null || meta.SnapshotId != Path.GetFileName(dir))
                    continue;
                result.Snapshots.Add(new SnapshotInfo { SnapshotId = meta.SnapshotId, Label = meta.Label, Hash = meta.Hash, CreatedAt = meta.CreatedAt });
            }
            result.Snapshots = Sorting.ByKey(result.Snapshots, s => s.SnapshotId);
            return result;
        }
    }
}
