using System;
using System.Globalization;
using System.IO;
using Newtonsoft.Json.Linq;
using Siemens.Engineering;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Per-process session state: the TiaPortal connection, the open project and the export folder.
    /// Openness objects are only touched on the Openness thread; TiaPortal events may arrive on other threads,
    /// so the fields they write are guarded by <see cref="_eventLock"/> / volatile.
    /// </summary>
    internal sealed class SessionState
    {
        private readonly object _eventLock = new object();
        private volatile bool _portalGone;
        /// <summary>While disconnect closes the projects: a "save changes?" prompt is answered No (discard), not Cancel.</summary>
        private volatile bool _closingForDisconnect;
        private DialogInfo _dialog;
        /// <summary>Worker requests in progress (Guard): only then a TIA confirmation is ours to answer.</summary>
        private readonly RequestGate _requests = new RequestGate();

        /// <summary>Hint of every call after the TIA Portal of the session exited (same text as the fake worker).</summary>
        public const string TiaExitedHint =
            "TIA Portal is gone: call session.launch or session.attach again (no session.disconnect needed)";

        /// <summary>Hint of a call after the project was closed in TIA Portal (same text as the fake worker).</summary>
        public const string ProjectClosedHint = "call session.open_project to open it again (or another project)";

        /// <summary>Called by Guard around every request (Openness thread).</summary>
        public void EnterRequest() => _requests.Enter();

        public void LeaveRequest() => _requests.Leave();

        /// <summary>The TiaPortal.Disposed event was raised for the connected instance.</summary>
        public bool PortalGone => _portalGone;

        /// <summary>Path of the project the person closed in TIA Portal (not through tia-mcp); cleared by open / close /
        /// connect / disconnect (ADR-0019 amendment 2026-12-14).</summary>
        public string ProjectClosedInTia { get; private set; }

        /// <summary>The session whose TIA Portal process exited: reported by status until the next launch / attach /
        /// disconnect (ADR-0019 amendment 2026-12-14). Null when there is none.</summary>
        private LostSession _lost;

        private sealed class LostSession
        {
            public uint? Pid;
            public string Mode;
            public bool? Ui;
            public string Reason;
        }

        public SessionState(WorkerLog log)
        {
            Log = log;
        }

        public WorkerLog Log { get; }

        /// <summary>Absolute per-session export folder from <c>session.configure</c>.</summary>
        public string ExportDir { get; set; }

        /// <summary>ADR-0020: wrap transactional write methods in an Openness transaction (session.configure).</summary>
        public bool TransactionsEnabled { get; set; }

        public ulong? DefaultTimeoutMs { get; set; }

        public ulong? LongTimeoutMs { get; set; }

        public bool HelloDone { get; set; }

        /// <summary>Per-session export counter (export_id suffix).</summary>
        public ulong ExportCounter { get; set; }

        private readonly System.Collections.Generic.Dictionary<string, string> _exports =
            new System.Collections.Generic.Dictionary<string, string>(StringComparer.Ordinal);

        /// <summary>Remembers the file of an export_id handed out in this session (blocks.import_xml by export_id).</summary>
        public void RegisterExport(string exportId, string path) => _exports[exportId] = path;

        /// <summary>File of an export_id of this session, or null.</summary>
        public string ExportPath(string exportId) => _exports.TryGetValue(exportId, out var p) ? p : null;

        /// <summary>Snapshot root: <c>&lt;export_dir&gt;/../snapshots</c> (docs/worker-protocol.md section 6.1).</summary>
        public string RequireSnapshotDir()
        {
            var export = RequireExportDir().TrimEnd('\\', '/');
            var parent = Path.GetDirectoryName(export);
            if (string.IsNullOrEmpty(parent))
                throw WorkerException.Validation("the export folder `" + export + "` has no parent folder for snapshots");
            return Path.Combine(parent, "snapshots");
        }

        public TiaPortal Portal { get; private set; }

        /// <summary>True when this worker created the TiaPortal (<c>session.launch</c>); only then may disconnect close TIA.</summary>
        public bool LaunchedByUs { get; private set; }

        public uint? TiaPid { get; private set; }

        public bool? Ui { get; private set; }

        public Project Project { get; private set; }

        /// <summary>Path as requested by <c>session.open_project</c> (reported back unchanged), or the path of a
        /// project that was already open in an attached TIA Portal.</summary>
        public string ProjectPath { get; private set; }

        /// <summary>Set after a non-recoverable failure; cleared by disconnect.</summary>
        public bool NonRecoverable { get; private set; }

        public string DegradedReason { get; private set; }

        public bool Connected => Portal != null;

        public sealed class DialogInfo
        {
            public string Caption;
            public string Text;
            public string DetailText;
            public string AnsweredWith;
        }

        // --------------------------------------------------------------------------------------------
        // Connection lifecycle

        /// <summary>
        /// Pid + start time of the TIA Portal this worker launched (null when attached or not readable). Only
        /// this identity may ever be terminated by <see cref="Disconnect"/> (with its own TIA children).
        /// </summary>
        public ProcessIdentity LaunchedTia { get; private set; }

        public void SetConnected(TiaPortal portal, bool launchedByUs, uint? pid, bool ui)
        {
            Portal = portal;
            LaunchedByUs = launchedByUs;
            TiaPid = pid;
            Ui = ui;
            UiProbeScope.Target(pid.HasValue ? (int)pid.Value : (int?)null);
            LaunchedTia = launchedByUs && pid.HasValue ? ProcessIdentity.Of((int)pid.Value) : null;
            if (launchedByUs && pid.HasValue && LaunchedTia == null)
                Log.Warn("cannot read the start time of launched TIA Portal pid " + pid.Value + "; it will not be terminated if it hangs on disconnect");
            if (LaunchedTia != null)
                LaunchedTiaJob.Adopt(LaunchedTia, Log);
            _portalGone = false;
            NonRecoverable = false;
            DegradedReason = null;
            _lost = null;
            ProjectClosedInTia = null;
            portal.Confirmation += OnConfirmation;
            portal.Notification += OnNotification;
            portal.Disposed += OnPortalDisposed;
        }

        public void SetProject(Project project, string path)
        {
            Project = project;
            ProjectPath = path;
            ProjectClosedInTia = null;
        }

        public void ClearProject()
        {
            Project = null;
            ProjectPath = null;
            ProjectClosedInTia = null;
        }

        /// <summary>Forgets the project marker of <see cref="ProjectClosedInTia"/> (close_project answered it).</summary>
        public string TakeProjectClosedInTia()
        {
            var p = ProjectClosedInTia;
            ProjectClosedInTia = null;
            return p;
        }

        // --------------------------------------------------------------------------------------------
        // Gone project / gone TIA Portal (ADR-0019 amendment 2026-12-14). Openness V21 has no event for a project
        // closed in the user interface (the inventory lists only the TiaPortal events Authentication, Confirmation,
        // Notification, Disposed), so a tracked project is probed: reading Project.Name throws
        // EngineeringObjectDisposedException once the project was closed ("The project or library was closed.").

        /// <summary>True for <c>Siemens.Engineering.EngineeringObjectDisposedException</c> (or <c>ObjectDisposedException</c>)
        /// in the chain.</summary>
        public static bool IsDisposedFailure(Exception e)
        {
            for (var x = e; x != null; x = x.InnerException)
            {
                if (x is ObjectDisposedException)
                    return true;
                for (var t = x.GetType(); t != null; t = t.BaseType)
                    if (t.FullName == "Siemens.Engineering.EngineeringObjectDisposedException")
                        return true;
            }
            return false;
        }

        /// <summary>
        /// Start of every request (Guard, Openness thread): forgets a session whose TIA Portal process has exited and a
        /// project the person closed in TIA Portal, so the request sees "not connected" / "no project" with the reason
        /// instead of an Openness exception on a disposed object. Never terminates or disposes anything.
        /// </summary>
        public void Refresh()
        {
            if (Portal == null)
                return;
            // The process is checked on every request, not only after a Disposed event or a NonRecoverableException:
            // TIA Portal may have ended between two requests before its Disposed event arrived.
            if (!TiaProcessAlive())
            {
                ForgetExited(DegradedReason);
                return;
            }
            if (_portalGone || Project == null)
                return;
            if (ProjectDisposed())
                ForgetClosedProject();
            else if (_portalGone && !TiaProcessAlive())
                ForgetExited(DegradedReason);
        }

        /// <summary>Probes the tracked project; true when it was closed (disposed) while TIA Portal is still there.
        /// A disposed TiaPortal found on the way marks the connection gone.</summary>
        public bool ProjectDisposed()
        {
            var project = Project;
            if (project == null)
                return false;
            try
            {
                var _ = project.Name;
                return false;
            }
            catch (Exception e) when (IsDisposedFailure(e))
            {
                // The project, or the whole TiaPortal? Ask the portal itself.
                try
                {
                    var __ = Portal?.Projects.Count;
                    return true;
                }
                catch (Exception e2) when (IsDisposedFailure(e2) || IsOpenness(e2))
                {
                    _portalGone = true;
                    Log.Warn("TIA Portal pid " + Pid(TiaPid) + " is disposed (found while probing the project): " + FirstLine(e2.Message));
                    return false;
                }
            }
            catch (Exception e) when (IsOpenness(e))
            {
                return false;
            }
        }

        /// <summary>The project was closed in TIA Portal: the session forgets it and remembers its path for the reason
        /// texts and for close_project. Logged once.</summary>
        public void ForgetClosedProject()
        {
            var path = ProjectPath;
            Project = null;
            ProjectPath = null;
            ProjectClosedInTia = path ?? "(unknown path)";
            Log.Warn("the project " + (path ?? "of the session") + " was closed in TIA Portal pid " + Pid(TiaPid) +
                     " (not through tia-mcp); the session forgets it");
        }

        /// <summary>
        /// Whether the TIA Portal process of the session still runs. Launched: its recorded identity (pid + start time);
        /// attached: a process with that pid. Unknown pid: assumed alive (nothing is forgotten without proof).
        /// </summary>
        public bool TiaProcessAlive()
        {
            if (LaunchedTia != null)
                return LaunchedTia.IsAlive();
            if (TiaPid.HasValue)
                return PidRuns(TiaPid.Value);
            return true;
        }

        /// <summary>A process with this pid runs; when that cannot be read (access denied) it counts as running.</summary>
        private static bool PidRuns(uint pid)
        {
            try
            {
                using (var p = System.Diagnostics.Process.GetProcessById((int)pid))
                    return !p.HasExited;
            }
            catch (ArgumentException)
            {
                return false;
            }
            catch (Exception e) when (e is InvalidOperationException || e is System.ComponentModel.Win32Exception || e is NotSupportedException)
            {
                return true;
            }
        }

        /// <summary>
        /// After a failed call that may have been the end of TIA Portal (NonRecoverableException, disposed object): waits
        /// up to <paramref name="maxWait"/> for the TIA Portal process to exit (the Disposed event and the exit may come
        /// a little after the exception). True when it exited; the session is then forgotten.
        /// </summary>
        public bool SettleExit(string method, string message, TimeSpan maxWait)
        {
            if (Portal == null)
                return _lost != null;
            var sw = System.Diagnostics.Stopwatch.StartNew();
            while (true)
            {
                if (!TiaProcessAlive())
                {
                    ForgetExited("during `" + method + "`: " + FirstLine(message));
                    return true;
                }
                if (sw.Elapsed >= maxWait || (!_portalGone && !NonRecoverable))
                    return false;
                System.Threading.Thread.Sleep(200);
            }
        }

        /// <summary>The TIA Portal process of the session has exited (closed by the person or crashed): the session is
        /// dropped without disposing or terminating anything and reported by status until the next connection.</summary>
        private void ForgetExited(string detail)
        {
            var portal = Portal;
            var reason = "TIA Portal pid " + Pid(TiaPid) + " exited (closed or crashed)" +
                         (string.IsNullOrEmpty(detail) ? "" : (detail.StartsWith("during", StringComparison.Ordinal) ? " " : ": ") + detail);
            _lost = new LostSession
            {
                Pid = TiaPid,
                Mode = LaunchedByUs ? SessionMode.Launched : SessionMode.Attached,
                Ui = Ui,
                Reason = reason,
            };
            Unsubscribe(portal);
            TakeDialog();
            Portal = null;
            LaunchedByUs = false;
            TiaPid = null;
            UiProbeScope.Clear();
            Ui = null;
            LaunchedTia = null;
            Project = null;
            ProjectPath = null;
            ProjectClosedInTia = null;
            NonRecoverable = false;
            DegradedReason = null;
            _portalGone = false;
            Log.Warn(reason + "; the session is forgotten (session.launch / session.attach connect again)");
        }

        /// <summary>Removes the event handlers of this worker from a TiaPortal that is no longer used. Never throws.</summary>
        private void Unsubscribe(TiaPortal portal)
        {
            if (portal == null)
                return;
            try
            {
                portal.Confirmation -= OnConfirmation;
                portal.Notification -= OnNotification;
                portal.Disposed -= OnPortalDisposed;
            }
            catch (Exception e) when (IsOpenness(e) || e is ObjectDisposedException)
            {
                // A disposed TiaPortal refuses even the unsubscription; nothing is left to call it.
            }
        }

        /// <summary>
        /// session.attach to the pid of this session after its connection was lost (or the session degraded) while the
        /// TIA Portal process still runs: the dead TiaPortal is dropped without closing a project, disposing or
        /// terminating anything, and the new one takes its place. The ownership stays: a TIA Portal this worker
        /// launched is still the one session.disconnect closes (ADR-0019 amendment 2026-12-14, ADR-0027).
        /// </summary>
        public void Reconnect(TiaPortal portal, bool ui)
        {
            var launched = LaunchedByUs;
            var pid = TiaPid;
            Unsubscribe(Portal);
            TakeDialog();
            Project = null;
            ProjectPath = null;
            ProjectClosedInTia = null;
            SetConnected(portal, launched, pid, ui);
            Log.Warn("connected again to TIA Portal pid " + Pid(pid) + " (" + (launched ? "launched" : "attached") +
                     " by this worker); the lost connection was dropped");
        }

        /// <summary>Hint of a lost connection whose TIA Portal process still runs (same text as the fake worker).</summary>
        public static string ConnectionLostHint(uint? pid) =>
            "call session.attach with pid " + Pid(pid) + " to connect to it again (the session keeps its mode)";

        /// <summary>The connection is lost: waits up to <paramref name="maxWait"/> for the TIA Portal process to exit
        /// (the Disposed event may come a little before the exit). True when it exited; the session is then forgotten.</summary>
        private bool ExitedAfterLoss(TimeSpan maxWait)
        {
            var sw = System.Diagnostics.Stopwatch.StartNew();
            while (TiaProcessAlive())
            {
                if (sw.Elapsed >= maxWait)
                    return false;
                System.Threading.Thread.Sleep(200);
            }
            ForgetExited(DegradedReason);
            return true;
        }

        /// <summary>NOT_CONNECTED naming the exited TIA Portal (details tia_pid, tia_exited).</summary>
        public WorkerException LostError(Exception inner = null)
        {
            var l = _lost;
            if (l == null)
                return new WorkerException(TiaCodes.NotConnected, "not connected to TIA Portal", "call session.launch or session.attach first");
            return new WorkerException(TiaCodes.NotConnected, l.Reason, TiaExitedHint,
                new JObject { ["tia_pid"] = l.Pid, ["tia_exited"] = true }, inner: inner);
        }

        /// <summary>NO_PROJECT_OPEN naming the project closed in TIA Portal, if that is why.</summary>
        public WorkerException NoProjectError(Exception inner = null)
        {
            var p = ProjectClosedInTia;
            if (p == null)
                return new WorkerException(TiaCodes.NoProjectOpen, "no project is open", "call session.open_project first");
            return new WorkerException(TiaCodes.NoProjectOpen,
                "no project is open: `" + p + "` was closed in TIA Portal (not through tia-mcp)", ProjectClosedHint,
                new JObject { ["reason"] = "closed_in_tia", ["path"] = p }, inner: inner);
        }

        private static string FirstLine(string s)
        {
            if (string.IsNullOrEmpty(s))
                return s;
            var i = s.IndexOfAny(new[] { '\r', '\n' });
            return (i < 0 ? s : s.Substring(0, i)).Trim();
        }

        /// <summary>
        /// Drops the connection and reports how it ended (<see cref="DisconnectResult"/>; empty when not connected).
        /// Attached: <c>TiaPortal.Dispose()</c> only detaches; the open project and the instance are left alone
        /// (<c>detached</c>). Launched by this worker: the open project is closed WITHOUT saving, the TiaPortal is
        /// disposed, then the worker waits up to <see cref="LaunchedTiaGuard.ExitGrace"/> for that pid (and the
        /// TIA children it had) to exit (<c>clean</c>); what is still running is terminated (<c>forced</c>, or
        /// <c>failed</c> if that did not work). A UI instance once stayed alive after Dispose (T3 run
        /// 20261208-121419-t3c). Never touches <c>TiaPortalProcess.Dispose()</c> (ADR-0005 item 5) and never
        /// terminates anything but the recorded launched pid and its own Siemens.Automation.Portal children.
        /// </summary>
        public DisconnectResult Disconnect()
        {
            return DisconnectCore();
        }

        /// <summary>
        /// <c>worker.shutdown {keep_unsaved:true}</c> (ADR-0027, server stop): when this worker LAUNCHED TIA Portal and
        /// its open project has unsaved changes (<c>Project.IsModified</c>; unreadable counts as changed), the
        /// instance is left running for the user to save instead of being closed without saving: the kill-on-close
        /// job is released (<see cref="LaunchedTiaJob.Release"/>), the events are unsubscribed and the session is
        /// dropped. A UI instance is disposed (Dispose only detaches from a UI instance on V21, verified-facts
        /// section 3); a headless one is NOT disposed (that closes it) and loses its Openness client when the worker
        /// exits [VERIFY at T3 that it keeps running]. Returns null when there is nothing to keep (attached, not
        /// connected, no project, no changes, or the job could not be released): the caller then disconnects as usual.
        /// </summary>
        /// <param name="unsavedLost">true: launched WITHOUT user interface and the project has unsaved changes. A headless
        /// instance does not outlive its worker (T3 V21 run 20261210-050124-50062f-t3life), so it is not kept: the caller
        /// closes it as usual and reports the changes as lost (ADR-0027 section 4, decision 2026-12-10).</param>
        /// <param name="unknown">true: <c>Project.IsModified</c> could not be read (see <see cref="ReadModified"/>); the
        /// decision above was taken as if the project had changes.</param>
        public DisconnectResult KeepIfUnsaved(out bool unsavedLost, out bool unknown)
        {
            unsavedLost = false;
            unknown = false;
            var portal = Portal;
            if (portal == null || !LaunchedByUs || _portalGone || Project == null)
                return null;
            var modified = ReadModified(out unknown);
            if (!modified)
                return null;
            var pid = TiaPid;
            var path = ProjectPath;
            var ui = Ui == true;
            if (!ui)
            {
                unsavedLost = true;
                Log.Warn("TIA Portal pid " + Pid(pid) + " has no user interface and " +
                         (unknown ? "possibly unsaved changes (state unknown)" : "unsaved changes") + " in " + (path ?? "its project") +
                         ": it cannot stay open after this worker, it is closed and " +
                         (unknown ? "unsaved changes, if any, are LOST (ADR-0027)" : "the unsaved changes are LOST (ADR-0027)"));
                return null;
            }
            var kept = LeaveRunning(portal, pid, path, ui, true, unknown);
            if (kept == null)
                Log.Warn("TIA Portal pid " + Pid(pid) + " stays tied to this worker; it is closed as usual (unsaved changes are lost)");
            return kept;
        }

        /// <summary>
        /// <c>worker.shutdown {keep_ui:true}</c> and stdin EOF without <c>worker.shutdown</c> (ADR-0027 amendment
        /// 2026-12-10, owner decision): a TIA Portal this worker LAUNCHED WITH user interface is never closed when the
        /// server ends, with or without unsaved changes and with or without an open project: the person may be working
        /// in it. The kill-on-close job is released, the events are unsubscribed, the TiaPortal is disposed (on V21
        /// Dispose only detaches from a UI instance, verified-facts section 3) and the session is dropped. Returns null
        /// when there is nothing to keep (not connected, attached, headless, already gone, or the job could not be
        /// released): the caller then goes on as before (KeepIfUnsaved / Disconnect).
        /// [VERIFY at T3: a UI instance without unsaved changes and one without a project keep running.]
        /// </summary>
        public DisconnectResult KeepUiOpen()
        {
            var portal = Portal;
            if (portal == null || !LaunchedByUs || _portalGone || Ui != true)
                return null;
            var modified = false;
            var unknown = false;
            if (Project != null)
                modified = ReadModified(out unknown);
            var kept = LeaveRunning(portal, TiaPid, ProjectPath, true, modified, unknown);
            if (kept == null)
                Log.Warn("TIA Portal pid " + Pid(TiaPid) + " stays tied to this worker; it is closed as usual");
            return kept;
        }

        /// <summary>
        /// <c>Project.IsModified</c> of the open project. Unreadable (e.g. <c>EngineeringObjectDisposedException</c> after the
        /// person or another client closed the project, docs/verified-facts.md 2026-12-14): treated as changed so nothing
        /// that might hold changes is closed silently, and <paramref name="unknown"/> is set so the result does not claim
        /// unsaved changes as a fact.
        /// </summary>
        private bool ReadModified(out bool unknown)
        {
            unknown = false;
            try
            {
                return Project.IsModified;
            }
            catch (Exception e)
            {
                Log.Warn("cannot read IsModified (" + e.Message + "); whether the project has unsaved changes is unknown, treating it as changed");
                unknown = true;
                return true;
            }
        }

        /// <summary>Releases a launched instance from this worker and forgets the session (null: the job could not be
        /// released, nothing changed). A UI instance is disposed (detach); a headless one is not (that closes it).</summary>
        private DisconnectResult LeaveRunning(TiaPortal portal, uint? pid, string path, bool ui, bool modified, bool unknown)
        {
            if (!LaunchedTiaJob.Release(Log))
                return null;
            try
            {
                portal.Confirmation -= OnConfirmation;
                portal.Notification -= OnNotification;
                portal.Disposed -= OnPortalDisposed;
            }
            catch (Exception e)
            {
                Log.Warn("unsubscribing TiaPortal events failed: " + e.Message);
            }
            TakeDialog();
            if (ui)
            {
                try
                {
                    portal.Dispose();
                }
                catch (Exception e)
                {
                    Log.Warn("detaching from TIA Portal pid " + Pid(pid) + " failed: " + e.Message);
                }
            }
            Portal = null;
            LaunchedByUs = false;
            TiaPid = null;
            UiProbeScope.Clear();
            Ui = null;
            LaunchedTia = null;
            ClearProject();
            NonRecoverable = false;
            DegradedReason = null;
            _portalGone = false;
            Log.Info("TIA Portal pid " + Pid(pid) +
                     (unknown ? " (" + (path ?? "its project") + ", unsaved changes unknown)"
                         : modified ? " has unsaved changes in " + (path ?? "its project") : " (" + (path ?? "no project") + ")") +
                     "; left running" + (ui ? "" : " (no user interface: attach to it to save)"));
            return new DisconnectResult
            {
                Closed = DisconnectClose.KeptOpen,
                TiaPid = pid,
                UnsavedChanges = modified && !unknown,
                UnsavedUnknown = unknown,
            };
        }

        private DisconnectResult DisconnectCore()
        {
            var portal = Portal;
            if (portal == null)
            {
                // ADR-0019 amendment 2026-12-14: the TIA Portal of the session had exited; nothing to close.
                var lost = _lost;
                _lost = null;
                ProjectClosedInTia = null;
                return lost == null ? new DisconnectResult() : new DisconnectResult { Closed = DisconnectClose.Exited, TiaPid = lost.Pid };
            }
            var launched = LaunchedByUs;
            var pid = TiaPid;
            var tia = LaunchedTia;
            var project = Project;
            var gone = _portalGone;
            Portal = null;
            LaunchedByUs = false;
            TiaPid = null;
            UiProbeScope.Clear();
            Ui = null;
            LaunchedTia = null;
            ClearProject();
            NonRecoverable = false;
            DegradedReason = null;
            _portalGone = false;
            var result = new DisconnectResult { TiaPid = pid };

            // TIA children of the launched instance, taken while it still runs (they may outlive it).
            var children = new System.Collections.Generic.List<ProcessIdentity>();
            if (launched && tia != null && tia.IsAlive())
                children = LaunchedTiaGuard.TiaChildren(tia, Log);

            // Same sequence for session.disconnect and worker.shutdown: close the projects without saving while
            // the Confirmation handler is still subscribed (a prompt is answered Cancel/No, never left modal),
            // then unsubscribe (Disposed must not mark the next session as gone), then Dispose.
            if (launched && !gone)
            {
                _closingForDisconnect = true;
                try { CloseProjectsWithoutSaving(portal, project, pid); }
                finally { _closingForDisconnect = false; }
            }
            try
            {
                portal.Confirmation -= OnConfirmation;
                portal.Notification -= OnNotification;
                portal.Disposed -= OnPortalDisposed;
            }
            catch (Exception e)
            {
                Log.Warn("unsubscribing TiaPortal events failed: " + e.Message);
            }
            TakeDialog();
            _portalGone = false;

            if (gone)
            {
                Log.Info("TIA Portal pid " + Pid(pid) + " had already exited (or the connection was lost)");
            }
            else
            {
                try
                {
                    portal.Dispose();
                    Log.Info(launched
                        ? "disposed TIA Portal pid " + Pid(pid) + " (launched by this worker)"
                        : "detached from TIA Portal pid " + Pid(pid) + " without closing it");
                }
                catch (Exception e)
                {
                    Log.Incident("disconnect", e);
                }
            }

            if (!launched)
            {
                result.Closed = gone ? DisconnectClose.Exited : DisconnectClose.Detached;
                return result;
            }
            if (tia == null)
            {
                // No verified identity: nothing may be terminated; report honestly whether the pid is gone.
                var still = pid.HasValue && ProcessIdentity.Of((int)pid.Value) != null;
                result.Closed = still ? DisconnectClose.Failed : (gone ? DisconnectClose.Exited : DisconnectClose.Clean);
                if (still)
                    Log.Warn("TIA Portal pid " + Pid(pid) + " may still be running; its identity is unknown, so it is not terminated");
                return result;
            }
            var closed = LaunchedTiaGuard.WaitOrTerminate(tia, children, Log);
            result.Closed = gone && closed == DisconnectClose.Clean ? DisconnectClose.Exited : closed;
            return result;
        }

        /// <summary>
        /// Closes, without saving, the tracked project and any other project open in a TIA Portal this worker
        /// launched (a project the session no longer tracks, e.g. after a failed request between close and reopen).
        /// <c>Project.Close()</c> discards unsaved changes, so Dispose has nothing to ask about; a confirmation
        /// raised meanwhile is answered by <see cref="OnConfirmation"/> (still subscribed at this point).
        /// </summary>
        private void CloseProjectsWithoutSaving(TiaPortal portal, Project tracked, uint? pid)
        {
            var toClose = new System.Collections.Generic.List<Project>();
            if (tracked != null)
                toClose.Add(tracked);
            try
            {
                foreach (var open in portal.Projects)
                    if (open != null && !ReferenceEquals(open, tracked) && !open.Equals(tracked))
                        toClose.Add(open);
            }
            catch (Exception e) when (IsOpenness(e) || e is ObjectDisposedException)
            {
                Log.Warn("listing the open projects of TIA Portal pid " + Pid(pid) + " failed: " + e.Message);
            }
            foreach (var p in toClose)
            {
                try
                {
                    p.Close();
                    Log.Info("closed a project of launched TIA Portal pid " + Pid(pid) + " without saving");
                }
                catch (Exception e) when (IsOpenness(e) || e is ObjectDisposedException)
                {
                    Log.Warn("closing a project before disposing TIA Portal pid " + Pid(pid) + " failed: " + e.Message);
                }
            }
        }

        private static string Pid(uint? pid) => pid?.ToString(CultureInfo.InvariantCulture) ?? "?";

        // --------------------------------------------------------------------------------------------
        // Preconditions (same codes and texts as the fake worker)

        public TiaPortal RequirePortal()
        {
            if (Portal == null)
                throw LostError();
            if (_portalGone)
            {
                if (ExitedAfterLoss(TimeSpan.FromSeconds(3)))
                    throw LostError();
                throw new WorkerException(TiaCodes.NotConnected,
                    "the connection to TIA Portal pid " + Pid(TiaPid) + " was lost, but its process still runs",
                    ConnectionLostHint(TiaPid),
                    new JObject { ["tia_pid"] = TiaPid, ["tia_exited"] = false });
            }
            if (NonRecoverable)
                throw new WorkerException(TiaCodes.OpennessException, "the session is degraded: " + DegradedReason,
                    "call session.disconnect, then session.launch or session.attach again");
            return Portal;
        }

        public Project RequireProject()
        {
            RequirePortal();
            if (Project == null)
                throw NoProjectError();
            return Project;
        }

        /// <summary>
        /// session.launch / session.attach: refuses a second connection. A session whose TIA Portal process exited is
        /// forgotten (waiting up to 10 s for a process that is just exiting); a degraded or lost ATTACHED session is
        /// detached. A TIA Portal this worker launched that still runs is never closed implicitly: session.attach to
        /// its pid connects to it again (<see cref="Reconnect"/>), session.disconnect closes it (ADR-0019 amendment
        /// 2026-12-14, ADR-0027).
        /// </summary>
        public void RequireDisconnected()
        {
            if (Portal != null && (_portalGone || NonRecoverable))
            {
                var sw = System.Diagnostics.Stopwatch.StartNew();
                while (_portalGone && TiaProcessAlive() && sw.Elapsed < TimeSpan.FromSeconds(10))
                    System.Threading.Thread.Sleep(250);
                if (!TiaProcessAlive())
                {
                    ForgetExited(DegradedReason);
                }
                else if (!LaunchedByUs)
                {
                    Log.Warn("detaching from TIA Portal pid " + Pid(TiaPid) + " (" + (_portalGone ? "connection lost" : "session degraded") +
                             ") before connecting again");
                    Disconnect();
                }
            }
            if (Portal != null)
            {
                var pid = Pid(TiaPid);
                var what = _portalGone ? "the connection to TIA Portal pid " + pid + " was lost, but its process still runs"
                    : NonRecoverable ? "the session with TIA Portal pid " + pid + " is degraded (" + DegradedReason + ")"
                    : "already connected to TIA Portal pid " + pid;
                throw WorkerException.Validation(what,
                    LaunchedByUs && (_portalGone || NonRecoverable)
                        ? ConnectionLostHint(TiaPid) + "; session.disconnect closes the TIA Portal pid " + pid + " this worker launched (save there first)"
                        : "call session.disconnect first");
            }
            _lost = null;
            ProjectClosedInTia = null;
        }

        public string RequireExportDir()
        {
            if (string.IsNullOrEmpty(ExportDir))
                throw WorkerException.Validation("no export folder configured", "call session.configure first");
            return ExportDir;
        }

        // --------------------------------------------------------------------------------------------
        // Degradation and dialogs

        public void MarkDegraded(string reason, bool nonRecoverable)
        {
            DegradedReason = reason;
            NonRecoverable |= nonRecoverable;
            Log.Warn("session degraded" + (nonRecoverable ? " (non-recoverable)" : "") + ": " + reason);
        }

        public void ClearRecoverableDegradation()
        {
            if (!NonRecoverable)
                DegradedReason = null;
        }

        /// <summary>Forgets the last dialog (called at the start of every request).</summary>
        public void ResetDialog()
        {
            lock (_eventLock) _dialog = null;
        }

        /// <summary>The dialog TIA raised during the current request, if any.</summary>
        public DialogInfo TakeDialog()
        {
            lock (_eventLock)
            {
                var d = _dialog;
                _dialog = null;
                return d;
            }
        }

        /// <summary>
        /// TIA asks for a confirmation (would be a modal dialog). Who answers is <see cref="ConfirmationPolicy"/>
        /// (ADR-0015 amendment 2026-12-14): during a worker request Cancel (else No), so the request fails with
        /// TIA_DIALOG_BLOCKED carrying caption and text; while disconnect closes the projects of a TIA Portal this
        /// worker launched, "save changes?" is answered No. Outside a request the confirmation belongs to the person
        /// working in the TIA Portal user interface (e.g. closing TIA Portal with unsaved changes): it is left
        /// unhandled, TIA Portal asks the person. Runs on a TiaPortal event thread, not the Openness thread.
        /// </summary>
        private void OnConfirmation(object sender, ConfirmationEventArgs e)
        {
            var inRequest = _requests.Active;
            var closing = _closingForDisconnect;
            var info = new DialogInfo();
            var answer = ConfirmationAnswer.Unhandled;
            try
            {
                info.Caption = e.Caption;
                info.Text = e.Text;
                info.DetailText = e.DetailText;
                answer = ConfirmationPolicy.Decide(inRequest, closing,
                    (e.Choices & ConfirmationChoices.Cancel) != 0, (e.Choices & ConfirmationChoices.No) != 0);
                if (answer == ConfirmationAnswer.Cancel)
                {
                    e.Result = ConfirmationResult.Cancel;
                    e.IsHandled = true;
                    info.AnsweredWith = "Cancel";
                }
                else if (answer == ConfirmationAnswer.No)
                {
                    e.Result = ConfirmationResult.No;
                    e.IsHandled = true;
                    info.AnsweredWith = "No";
                }
            }
            catch (Exception ex)
            {
                Log.Warn("handling a TIA confirmation failed: " + ex.Message);
            }
            if (!inRequest && !closing)
            {
                Log.Info("TIA confirmation `" + info.Caption + "` outside a tia-mcp request: left to the person in TIA Portal");
                return;
            }
            lock (_eventLock) _dialog = info;
            Log.Warn("TIA confirmation `" + info.Caption + "`: " + info.Text + " -> " + (info.AnsweredWith ?? "unhandled"));
        }

        /// <summary>A TIA notification: acknowledged (logged) during a worker request; outside one it belongs to the person
        /// in the TIA Portal user interface and is left unhandled (ADR-0015 amendment 2026-12-14).</summary>
        private void OnNotification(object sender, NotificationEventArgs e)
        {
            try
            {
                if (!_requests.Active && !_closingForDisconnect)
                {
                    Log.Info("TIA notification `" + e.Caption + "` outside a tia-mcp request: left to the person in TIA Portal");
                    return;
                }
                Log.Info("TIA notification `" + e.Caption + "`: " + e.Text);
                e.IsHandled = true;
            }
            catch (Exception ex)
            {
                Log.Warn("handling a TIA notification failed: " + ex.Message);
            }
        }

        private void OnPortalDisposed(object sender, EventArgs e)
        {
            _portalGone = true;
            Log.Warn("TiaPortal disposed (TIA Portal closed or connection lost)");
        }

        public static JObject DialogDetails(DialogInfo d) => new JObject
        {
            ["caption"] = d.Caption,
            ["text"] = d.Text,
            ["detail_text"] = d.DetailText,
            ["answered_with"] = d.AnsweredWith,
        };

        // --------------------------------------------------------------------------------------------
        // Status

        public SessionStatus Status()
        {
            if (Portal == null)
            {
                var lost = _lost;
                if (lost == null)
                    return new SessionStatus { Connected = false, Mode = SessionMode.None, Transactions = EditTransactions.Stats(TransactionsEnabled) };
                // ADR-0019 amendment 2026-12-14: the TIA Portal of the session exited; said until the next connection.
                return new SessionStatus
                {
                    Connected = false,
                    Mode = lost.Mode,
                    TiaPid = lost.Pid,
                    Ui = lost.Ui,
                    Degraded = true,
                    DegradedReason = lost.Reason,
                    TiaExited = true,
                    Transactions = EditTransactions.Stats(TransactionsEnabled),
                };
            }
            var status = new SessionStatus
            {
                Connected = !_portalGone,
                Mode = LaunchedByUs ? SessionMode.Launched : SessionMode.Attached,
                TiaPid = TiaPid,
                Ui = Ui,
            };
            if (Project != null && !_portalGone)
            {
                var info = new ProjectInfo { Path = ProjectPath };
                var gone = false;
                try
                {
                    info.Name = Project.Name;
                    info.Modified = Project.IsModified;
                }
                catch (Exception e) when (IsDisposedFailure(e))
                {
                    gone = true;
                }
                catch (Exception e) when (IsOpenness(e))
                {
                    Log.Warn("reading project name/modified failed: " + e.Message);
                    info.Name = info.Name ?? Path.GetFileNameWithoutExtension(ProjectPath ?? "");
                }
                if (!gone)
                {
                    try
                    {
                        info.EditingCulture = Project.LanguageSettings?.EditingLanguage?.Culture?.Name;
                    }
                    catch (Exception e) when (IsDisposedFailure(e))
                    {
                        gone = true;
                    }
                    catch (Exception e) when (IsOpenness(e))
                    {
                        Log.Warn("reading the project editing language failed: " + e.Message);
                    }
                }
                if (gone && ProjectDisposed())
                    ForgetClosedProject();
                else if (!gone)
                    status.Project = info;
            }
            if (Project == null && !_portalGone)
                status.ProjectClosedInTia = ProjectClosedInTia;
            status.Transactions = EditTransactions.Stats(TransactionsEnabled);
            if (_portalGone)
            {
                status.Degraded = true;
                status.DegradedReason = "the connection to TIA Portal pid " + Pid(TiaPid) + " was lost" +
                                        (TiaProcessAlive() ? ", but its process still runs" : "") +
                                        (DegradedReason != null ? " (" + DegradedReason + ")" : "");
                status.TiaExited = !TiaProcessAlive();
            }
            else if (DegradedReason != null)
            {
                status.Degraded = true;
                status.DegradedReason = DegradedReason;
            }
            return status;
        }

        /// <summary>Openness exceptions are recognised by namespace (also used by handlers for best-effort reads).</summary>
        public static bool IsOpenness(Exception e)
        {
            for (var t = e.GetType(); t != null; t = t.BaseType)
                if (t.FullName != null && t.FullName.StartsWith("Siemens.Engineering.", StringComparison.Ordinal))
                    return true;
            return e is InvalidOperationException || e is NotSupportedException;
        }
    }
}
