using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.ExceptionServices;
using System.Threading;
using System.Threading.Tasks;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// session.* (capabilities session.core, session.launch, session.attach, session.list_running, project.open,
    /// project.close). Behaviour and error codes mirror crates/tia-fake-worker/src/worker.rs.
    /// </summary>
    internal static class SessionHandlers
    {
        public static void Register(Guard g, SessionState session)
        {
            g.Register<ConfigureParams, EmptyResult>("session.configure", "session.core", (p, ctx) => Configure(p, session));
            g.Register<EmptyParams, SessionStatus>("session.status", "session.core", (p, ctx) => session.Status());
            g.Register<EmptyParams, DisconnectResult>("session.disconnect", "session.core", (p, ctx) => session.Disconnect());
            g.Register<EmptyParams, ListRunningResult>("session.list_running", "session.list_running", (p, ctx) => ListRunning());
            g.Register<LaunchParams, SessionStatus>("session.launch", "session.launch", (p, ctx) => Launch(p, session));
            g.Register<AttachParams, SessionStatus>("session.attach", "session.attach", (p, ctx) => Attach(p, session, ctx));
            g.Register<OpenProjectParams, SessionStatus>("session.open_project", "project.open", (p, ctx) => OpenProject(p, session));
            g.Register<EmptyParams, CloseProjectResult>("session.close_project", "project.close", (p, ctx) => CloseProject(session));
        }

        private static EmptyResult Configure(ConfigureParams p, SessionState session)
        {
            if (string.IsNullOrWhiteSpace(p.ExportDir) || !IsAbsolute(p.ExportDir))
                throw new WorkerException(TiaCodes.ValidationFailed, "export_dir `" + p.ExportDir + "` must be absolute");
            try
            {
                Directory.CreateDirectory(p.ExportDir);
            }
            catch (Exception e) when (e is IOException || e is UnauthorizedAccessException || e is ArgumentException || e is NotSupportedException)
            {
                throw new WorkerException(TiaCodes.ValidationFailed, "cannot create export_dir `" + p.ExportDir + "`: " + e.Message);
            }
            session.ExportDir = Path.GetFullPath(p.ExportDir);
            session.DefaultTimeoutMs = p.Timeouts?.DefaultMs;
            session.LongTimeoutMs = p.Timeouts?.LongMs;
            session.TransactionsEnabled = p.Transactions == true;
            return EmptyResult.Instance;
        }

        /// <summary>Drive-rooted (<c>C:\..</c>) or UNC; rejects drive-relative <c>C:x</c> and root-relative <c>\x</c>.</summary>
        internal static bool IsAbsolute(string path)
        {
            if (path.StartsWith(@"\\", StringComparison.Ordinal))
                return true;
            return path.Length >= 3 && char.IsLetter(path[0]) && path[1] == ':' && (path[2] == '\\' || path[2] == '/');
        }

        /// <summary>
        /// <c>TiaPortal.GetProcesses()</c>, sorted by pid. The returned <c>TiaPortalProcess</c> objects are never
        /// disposed: <c>TiaPortalProcess.Dispose()</c> closes that TIA instance (verified-facts section 3).
        /// </summary>
        private static ListRunningResult ListRunning()
        {
            var result = new ListRunningResult();
            foreach (var proc in TiaPortal.GetProcesses())
            {
                var projectPath = SafeProjectPath(proc);
                result.Processes.Add(new RunningProcess
                {
                    Pid = (uint)proc.Id,
                    ProjectPath = projectPath,
                    Mode = proc.Mode == TiaPortalMode.WithUserInterface ? ProcessMode.Ui : ProcessMode.Headless,
                });
            }
            result.Processes = result.Processes.OrderBy(x => x.Pid).ToList();
            return result;
        }

        /// <summary>
        /// <c>new TiaPortal(TiaPortalMode)</c>. The first connection of a new worker build shows the Openness
        /// firewall prompt; EngineeringSecurityException maps to AWAITING_USER_APPROVAL (ErrorMapper).
        /// </summary>
        private static SessionStatus Launch(LaunchParams p, SessionState session)
        {
            session.RequireDisconnected();
            // $/probe_ui (AC-021): the new process is unknown until the constructor returns; leave the TIA Portal
            // instances that already run out of the probe.
            UiProbeScope.BeginLaunch();
            TiaPortal portal;
            try
            {
                portal = new TiaPortal(p.Ui ? TiaPortalMode.WithUserInterface : TiaPortalMode.WithoutUserInterface);
            }
            catch
            {
                UiProbeScope.Clear();
                throw;
            }
            uint? pid = null;
            try
            {
                pid = (uint)portal.GetCurrentProcess().Id;
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                session.Log.Warn("GetCurrentProcess failed after launch: " + e.Message);
            }
            session.SetConnected(portal, launchedByUs: true, pid: pid, ui: p.Ui);
            session.Log.Info("launched TIA Portal pid " + (pid?.ToString() ?? "?") + " (ui=" + p.Ui + ")");
            if (pid.HasValue)
                LaunchedPidLog.Record((int)pid.Value, session.Log);
            return session.Status();
        }

        /// <summary>
        /// <c>TiaPortal.GetProcesses()</c> -> <c>TiaPortalProcess.Attach()</c>; adopts an already open project.
        /// With <c>pid</c> only that process is tried (NOT_FOUND if it is not running); without it the processes
        /// with an open project come first, then the others, each by pid. Every <c>Attach()</c> runs on a pool
        /// task and is abandoned after <c>timeout_s</c> (an attach to a hung or orphaned instance can block for
        /// minutes); an abandoned attach that completes later is detached again (<c>TiaPortal.Dispose()</c>,
        /// which only detaches from an instance this worker did not launch). The first
        /// <c>EngineeringSecurityException</c> stops the search at once (AWAITING_USER_APPROVAL through the
        /// ErrorMapper): the next instance would show the same Openness prompt. The <c>TiaPortalProcess</c>
        /// objects are never disposed (that closes the instance, ADR-0005). Threading: the pool threads and the
        /// Openness thread are MTA, so the portal may be used from the Openness thread (verified-facts section 3).
        /// </summary>
        private static SessionStatus Attach(AttachParams p, SessionState session, RequestContext ctx)
        {
            var timeoutS = p.TimeoutS ?? AttachParams.DefaultTimeoutS;
            if (timeoutS < 1 || timeoutS > AttachParams.MaxTimeoutS)
                throw WorkerException.Validation("timeout_s must be 1..=" + AttachParams.MaxTimeoutS + ", got " + timeoutS, null,
                    new JObject { ["timeout_s"] = timeoutS });
            // ADR-0019 amendment 2026-12-14: attaching again to the pid of this (live) session keeps the session: a
            // project closed in TIA Portal was already forgotten (Guard -> Refresh), a project open there is adopted.
            if (p.Pid.HasValue && session.Portal != null && !session.PortalGone && !session.NonRecoverable &&
                session.TiaPid == p.Pid.Value)
            {
                if (session.Project == null)
                    AdoptOpenProject(session.Portal, session);
                session.Log.Info("already connected to TIA Portal pid " + p.Pid.Value + ": session kept");
                return session.Status();
            }
            // Same pid, connection lost (TiaPortal disposed) or session degraded, process still running: connect to it
            // again and keep the ownership; nothing is closed, disposed or terminated. The old session stays until the
            // new Attach() succeeded.
            if (p.Pid.HasValue && session.Portal != null && (session.PortalGone || session.NonRecoverable) &&
                session.TiaPid == p.Pid.Value && session.TiaProcessAlive())
            {
                var same = TiaPortal.GetProcesses().FirstOrDefault(x => x.Id == p.Pid.Value);
                if (same == null)
                    throw new WorkerException(TiaCodes.NotFound, "no TIA Portal process with pid " + p.Pid.Value,
                        details: new JObject { ["pid"] = p.Pid.Value });
                var again = AttachWithTimeout(same, TimeSpan.FromSeconds(timeoutS), session.Log, ctx.Token);
                if (again == null)
                    throw new WorkerException(TiaCodes.Timeout,
                        "attaching to TIA Portal did not complete within " + timeoutS + " s (pid " + p.Pid.Value + ")",
                        "TIA Portal may be busy or showing a dialog; answer it and retry, or raise timeout_s",
                        new JObject { ["pids"] = new JArray(p.Pid.Value), ["timeout_s"] = timeoutS });
                session.Reconnect(again, same.Mode == TiaPortalMode.WithUserInterface);
                AdoptOpenProject(again, session);
                return session.Status();
            }
            session.RequireDisconnected();
            var processes = TiaPortal.GetProcesses();
            List<TiaPortalProcess> candidates;
            if (p.Pid.HasValue)
            {
                var proc = processes.FirstOrDefault(x => x.Id == p.Pid.Value);
                if (proc == null)
                    throw new WorkerException(TiaCodes.NotFound, "no TIA Portal process with pid " + p.Pid.Value,
                        details: new JObject { ["pid"] = p.Pid.Value });
                candidates = new List<TiaPortalProcess> { proc };
            }
            else
            {
                candidates = processes
                    .Select(x => new { Proc = x, HasProject = SafeProjectPath(x) != null })
                    .OrderBy(x => x.HasProject ? 0 : 1)
                    .ThenBy(x => x.Proc.Id)
                    .Select(x => x.Proc)
                    .ToList();
                if (candidates.Count == 0)
                    throw new WorkerException(TiaCodes.NotFound, "no TIA Portal process is running", "call session.launch instead");
            }

            var timedOut = new JArray();
            Exception lastError = null;
            foreach (var proc in candidates)
            {
                ctx.Token.ThrowIfCancellationRequested();
                var pid = (uint)proc.Id;
                TiaPortal portal;
                try
                {
                    UiProbeScope.Target(proc.Id); // $/probe_ui looks at this instance while attaching (AC-021)
                    portal = AttachWithTimeout(proc, TimeSpan.FromSeconds(timeoutS), session.Log, ctx.Token);
                }
                catch (Exception e) when (!p.Pid.HasValue && SessionState.IsOpenness(e) && !IsSecurityRefusal(e))
                {
                    // Automatic choice: an instance that cannot be attached (e.g. it is exiting) is skipped.
                    session.Log.Warn("attach to TIA Portal pid " + pid + " failed, trying the next one: " + e.Message);
                    lastError = e;
                    continue;
                }
                if (portal == null)
                {
                    session.Log.Warn("attach to TIA Portal pid " + pid + " did not complete within " + timeoutS + " s");
                    timedOut.Add(pid);
                    continue;
                }
                var ui = proc.Mode == TiaPortalMode.WithUserInterface;
                session.SetConnected(portal, launchedByUs: false, pid: pid, ui: ui);
                session.Log.Warn("attached to TIA Portal pid " + pid + " (not launched by this worker; it will never be closed by it)");
                AdoptOpenProject(portal, session);
                return session.Status();
            }
            UiProbeScope.Clear(); // not connected
            if (timedOut.Count == 0 && lastError != null)
                ExceptionDispatchInfo.Capture(lastError).Throw();
            throw new WorkerException(TiaCodes.Timeout,
                "attaching to TIA Portal did not complete within " + timeoutS + " s (pid " + string.Join(", ", timedOut) + ")",
                "TIA Portal may be busy, showing a dialog or waiting for the Openness approval prompt; answer it and retry, or raise timeout_s",
                new JObject { ["pids"] = timedOut, ["timeout_s"] = timeoutS });
        }

        /// <summary>
        /// <c>proc.Attach()</c> on a pool task, waited for at most <paramref name="timeout"/>. Returns null on timeout;
        /// rethrows the attach's own exception. An abandoned attach is detached when it completes.
        /// </summary>
        private static TiaPortal AttachWithTimeout(TiaPortalProcess proc, TimeSpan timeout, WorkerLog log, CancellationToken token)
        {
            var task = Task.Run(() => proc.Attach());
            bool done;
            try
            {
                done = task.Wait((int)Math.Min(timeout.TotalMilliseconds, int.MaxValue), token);
            }
            catch (AggregateException ae)
            {
                ExceptionDispatchInfo.Capture(ae.InnerException ?? ae).Throw();
                throw;
            }
            catch (OperationCanceledException)
            {
                Abandon(task, log);
                throw;
            }
            if (done)
                return task.Result;
            Abandon(task, log);
            return null;
        }

        private static void Abandon(Task<TiaPortal> task, WorkerLog log)
        {
            task.ContinueWith(t =>
            {
                if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                {
                    try
                    {
                        t.Result.Dispose();
                        log.Warn("a timed-out attach completed later and was detached again");
                    }
                    catch (Exception e) when (SessionState.IsOpenness(e) || e is ObjectDisposedException)
                    {
                        log.Warn("detaching a late attach failed: " + e.Message);
                    }
                }
                else if (t.Exception != null)
                {
                    log.Warn("a timed-out attach failed later: " + t.Exception.GetBaseException().Message);
                }
            }, CancellationToken.None, TaskContinuationOptions.ExecuteSynchronously, TaskScheduler.Default);
        }

        /// <summary>Tracks the project open in the TIA Portal of the session, if any (attach).</summary>
        private static void AdoptOpenProject(TiaPortal portal, SessionState session)
        {
            try
            {
                var open = portal.Projects.FirstOrDefault();
                if (open != null)
                    session.SetProject(open, open.Path?.FullName);
            }
            catch (Exception e) when (SessionState.IsOpenness(e))
            {
                session.Log.Warn("reading the open project of the attached TIA Portal failed: " + e.Message);
            }
        }

        private static string SafeProjectPath(TiaPortalProcess proc)
        {
            try { return proc.ProjectPath?.FullName; }
            catch (Exception e) when (SessionState.IsOpenness(e)) { return null; }
        }

        /// <summary>True for <c>Siemens.Engineering.EngineeringSecurityException</c> (or a subtype) in the chain.</summary>
        private static bool IsSecurityRefusal(Exception e)
        {
            for (var x = e; x != null; x = x.InnerException)
                for (var t = x.GetType(); t != null; t = t.BaseType)
                    if (t.FullName == "Siemens.Engineering.EngineeringSecurityException")
                        return true;
            return false;
        }

        /// <summary>
        /// <c>Projects.Open(FileInfo)</c>. Checks in the fake's order: connected, no project open, extension
        /// <c>.apNN</c> (VALIDATION_FAILED), <c>.ap21</c> for V21 (UNSUPPORTED_ON_VERSION; upgrades are not done
        /// implicitly), file exists (NOT_FOUND).
        /// </summary>
        private static SessionStatus OpenProject(OpenProjectParams p, SessionState session)
        {
            var portal = session.RequirePortal();
            if (session.Project != null)
                throw WorkerException.Validation("a project is already open", "call session.close_project first");
            var ext = (Path.GetExtension(p.Path ?? "") ?? "").TrimStart('.').ToLowerInvariant();
            var isProjectExt = ext.Length > 2 && ext.StartsWith("ap", StringComparison.Ordinal) && ext.Substring(2).All(char.IsDigit);
            if (!isProjectExt)
                throw WorkerException.Validation("`" + p.Path + "` is not a TIA Portal project file (.apNN)", null,
                    new JObject { ["path"] = p.Path });
            var expected = "ap" + WorkerInfo.TiaVersion.Substring(1);
            if (ext != expected)
                throw new WorkerException(TiaCodes.UnsupportedOnVersion,
                    "project `" + p.Path + "` (." + ext + ") cannot be opened by TIA Portal " + WorkerInfo.TiaVersion,
                    details: new JObject { ["path"] = p.Path, ["tia_version"] = WorkerInfo.TiaVersion });
            if (!IsAbsolute(p.Path) || !File.Exists(p.Path))
                throw WorkerException.NotFound(p.Path);
            // ADR-0019 amendment 2026-12-14: the person may have opened this very project in TIA Portal after closing
            // the one of the session: track it instead of opening it a second time.
            var already = OpenProjectWithPath(portal, p.Path, session.Log);
            if (already != null)
            {
                session.Log.Info("project " + p.Path + " is already open in TIA Portal pid " + session.TiaPid + "; tracking it");
                session.SetProject(already, p.Path);
                return session.Status();
            }
            var project = portal.Projects.Open(new FileInfo(p.Path));
            session.SetProject(project, p.Path);
            return session.Status();
        }

        /// <summary>The project of <paramref name="portal"/> stored at <paramref name="path"/>, or null.</summary>
        private static Project OpenProjectWithPath(TiaPortal portal, string path, WorkerLog log)
        {
            try
            {
                var full = Path.GetFullPath(path);
                foreach (var open in portal.Projects)
                {
                    var p = open?.Path?.FullName;
                    if (p != null && string.Equals(Path.GetFullPath(p), full, StringComparison.OrdinalIgnoreCase))
                        return open;
                }
            }
            catch (Exception e) when (SessionState.IsOpenness(e) || e is ArgumentException || e is IOException || e is NotSupportedException)
            {
                log.Warn("listing the projects open in TIA Portal failed: " + e.Message);
            }
            return null;
        }

        /// <summary>
        /// <c>Project.Close()</c> (unsaved changes are discarded). A project the person already closed in TIA Portal
        /// (ADR-0019 amendment 2026-12-14) is not an error: the result says <c>already_closed</c>.
        /// </summary>
        private static CloseProjectResult CloseProject(SessionState session)
        {
            session.RequirePortal();
            if (session.Project == null && session.ProjectClosedInTia != null)
                return AlreadyClosed(session.TakeProjectClosedInTia());
            var project = session.RequireProject();
            try
            {
                // On failure (e.g. a dialog answered with Cancel) the project stays open and tracked.
                project.Close();
            }
            catch (Exception e) when (SessionState.IsDisposedFailure(e) && !session.PortalGone && session.ProjectDisposed())
            {
                session.ForgetClosedProject();
                return AlreadyClosed(session.TakeProjectClosedInTia());
            }
            session.ClearProject();
            return new CloseProjectResult();
        }

        private static CloseProjectResult AlreadyClosed(string path) => new CloseProjectResult
        {
            AlreadyClosed = true,
            Note = "`" + path + "` was already closed in TIA Portal (not through tia-mcp)",
        };
    }

    /// <summary>
    /// Records every TIA Portal this worker launches so scripts/kill-orphans.ps1 can stop exactly those (never
    /// an instance that was running before or was attached to). Appends one tab-separated line
    /// <c>kind pid start_utc_ticks owner_pid owner_start_utc_ticks launcher recorded_utc</c> to
    /// <c>%LOCALAPPDATA%\tia-mcp\launched-pids.txt</c> and, if set, to <c>%TIA_MCP_PID_FILE%</c> (per T3 run).
    /// The owner is this worker process: an entry whose owner is gone but whose TIA still runs is an orphan.
    /// Same format as workers/Tools.Fixtures.V21/PidLog.cs. Never throws.
    /// </summary>
    internal static class LaunchedPidLog
    {
        public static void Record(int tiaPid, WorkerLog log)
        {
            string line;
            try
            {
                var self = System.Diagnostics.Process.GetCurrentProcess();
                string tiaStart;
                try
                {
                    using (var p = System.Diagnostics.Process.GetProcessById(tiaPid))
                        tiaStart = p.StartTime.ToUniversalTime().Ticks.ToString(System.Globalization.CultureInfo.InvariantCulture);
                }
                catch (Exception e) when (e is ArgumentException || e is InvalidOperationException || e is System.ComponentModel.Win32Exception)
                {
                    tiaStart = "0";
                }
                line = string.Join("\t",
                    "tia",
                    tiaPid.ToString(System.Globalization.CultureInfo.InvariantCulture),
                    tiaStart,
                    self.Id.ToString(System.Globalization.CultureInfo.InvariantCulture),
                    self.StartTime.ToUniversalTime().Ticks.ToString(System.Globalization.CultureInfo.InvariantCulture),
                    WorkerInfo.WorkerName,
                    DateTime.UtcNow.ToString("o", System.Globalization.CultureInfo.InvariantCulture));
            }
            catch (Exception e) when (e is InvalidOperationException || e is System.ComponentModel.Win32Exception || e is NotSupportedException)
            {
                log.Warn("cannot describe launched TIA pid " + tiaPid + " for the pid log: " + e.Message);
                return;
            }
            var global = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "tia-mcp", "launched-pids.txt");
            Append(global, line, log);
            var extra = Environment.GetEnvironmentVariable("TIA_MCP_PID_FILE");
            if (!string.IsNullOrWhiteSpace(extra) && IsAbsolute(extra))
                Append(extra, line, log);
        }

        private static bool IsAbsolute(string path) => SessionHandlers.IsAbsolute(path);

        private static void Append(string file, string line, WorkerLog log)
        {
            for (var attempt = 0; ; attempt++)
            {
                try
                {
                    Directory.CreateDirectory(Path.GetDirectoryName(file));
                    using (var fs = new FileStream(file, FileMode.Append, FileAccess.Write, FileShare.ReadWrite))
                    using (var w = new StreamWriter(fs, new System.Text.UTF8Encoding(false)))
                        w.Write(line + "\r\n");
                    return;
                }
                catch (IOException) when (attempt < 4)
                {
                    System.Threading.Thread.Sleep(50);
                }
                catch (Exception e) when (e is IOException || e is UnauthorizedAccessException || e is ArgumentException || e is NotSupportedException)
                {
                    log.Warn("cannot write pid log " + file + ": " + e.Message);
                    return;
                }
            }
        }
    }
}
