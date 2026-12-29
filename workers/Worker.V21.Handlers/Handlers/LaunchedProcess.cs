using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.Runtime.InteropServices;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Identity of a process: pid plus start time, so a reused pid is never mistaken for it.
    /// </summary>
    internal sealed class ProcessIdentity
    {
        /// <summary>Start times are compared with this tolerance (same rule as scripts/kill-orphans.ps1).</summary>
        private static readonly TimeSpan Tolerance = TimeSpan.FromSeconds(1);

        public ProcessIdentity(int pid, DateTime startUtc, string image)
        {
            Pid = pid;
            StartUtc = startUtc;
            Image = image;
        }

        public int Pid { get; }

        public DateTime StartUtc { get; }

        public string Image { get; }

        /// <summary>The identity of the running process <paramref name="pid"/>, or null (gone / not readable).</summary>
        public static ProcessIdentity Of(int pid)
        {
            try
            {
                using (var p = Process.GetProcessById(pid))
                    return new ProcessIdentity(pid, p.StartTime.ToUniversalTime(), p.ProcessName);
            }
            catch (Exception e) when (e is ArgumentException || e is InvalidOperationException || e is Win32Exception || e is NotSupportedException)
            {
                return null;
            }
        }

        /// <summary>True while a process with this pid AND start time runs.</summary>
        public bool IsAlive()
        {
            var now = Of(Pid);
            return now != null && (now.StartUtc - StartUtc).Duration() <= Tolerance;
        }

        public override string ToString() =>
            Pid.ToString(CultureInfo.InvariantCulture) + " (" + Image + ", started " + StartUtc.ToString("o", CultureInfo.InvariantCulture) + ")";
    }

    /// <summary>
    /// Makes sure a TIA Portal that this worker LAUNCHED is really gone after disconnect (T3 run
    /// 20261208-121419-t3c: a UI instance stayed alive for 20 minutes after <c>TiaPortal.Dispose()</c>).
    /// Only ever acts on the recorded launched pid (verified by start time) and on its direct children
    /// whose image is <c>Siemens.Automation.Portal</c> (e.g. <c>-Name=SearchReplaceBackgroundProcess</c>).
    /// Never used for an attached instance (ADR-0005) or any other process. Windows-only (kernel32).
    /// </summary>
    internal static class LaunchedTiaGuard
    {
        public const string TiaImage = "Siemens.Automation.Portal";

        /// <summary>How long a launched TIA Portal may take to exit after Dispose before it is terminated.</summary>
        public static readonly TimeSpan ExitGrace = TimeSpan.FromSeconds(30);

        /// <summary>How long to wait for a terminated process to disappear.</summary>
        private static readonly TimeSpan KillWait = TimeSpan.FromSeconds(10);

        /// <summary>
        /// Direct children of <paramref name="parent"/> with the TIA Portal image, started after it (a child
        /// record whose parent pid was reused by another process is excluded by the start-time rule).
        /// </summary>
        public static List<ProcessIdentity> TiaChildren(ProcessIdentity parent, WorkerLog log)
        {
            var result = new List<ProcessIdentity>();
            foreach (var entry in Toolhelp.Snapshot(log))
            {
                if (entry.ParentPid != parent.Pid || entry.Pid == parent.Pid)
                    continue;
                if (!string.Equals(StripExe(entry.Image), TiaImage, StringComparison.OrdinalIgnoreCase))
                    continue;
                var child = ProcessIdentity.Of(entry.Pid);
                if (child == null || child.StartUtc < parent.StartUtc)
                    continue;
                result.Add(child);
            }
            return result;
        }

        /// <summary>
        /// Waits up to <see cref="ExitGrace"/> for <paramref name="tia"/> and <paramref name="children"/> (taken
        /// before Dispose, plus any found now) to exit; terminates what is left. Returns a
        /// <see cref="DisconnectClose"/> string: clean, forced or failed. Never throws.
        /// </summary>
        public static string WaitOrTerminate(ProcessIdentity tia, List<ProcessIdentity> children, WorkerLog log)
        {
            var all = new List<ProcessIdentity>(children ?? new List<ProcessIdentity>());
            if (tia.IsAlive())
                foreach (var c in TiaChildren(tia, log))
                    if (!all.Exists(x => x.Pid == c.Pid))
                        all.Add(c);
            var sw = Stopwatch.StartNew();
            var windowCloseAsked = false;
            while (sw.Elapsed < ExitGrace)
            {
                if (!tia.IsAlive() && !all.Exists(c => c.IsAlive()))
                {
                    log.Info("TIA Portal pid " + tia.Pid + " exited " + (int)sw.Elapsed.TotalMilliseconds + " ms after the disconnect" +
                             (windowCloseAsked ? " (after its main window was asked to close)" : ""));
                    return windowCloseAsked ? DisconnectClose.WindowClosed : DisconnectClose.Clean;
                }
                // Verified on V21 (2026-12-08): Dispose() does not end an instance launched WITH UI. Its project is
                // already closed without saving, so ask its main window to close (same as the user clicking X);
                // termination stays the last resort below.
                if (!windowCloseAsked && sw.Elapsed > UiCloseDelay && tia.IsAlive())
                    windowCloseAsked = AskMainWindowToClose(tia, log);
                System.Threading.Thread.Sleep(250);
            }
            var failed = false;
            // The parent first (it may restart its helpers), then its own TIA children.
            if (tia.IsAlive())
            {
                log.Warn("TIA Portal pid " + tia + " launched by this worker is still running " + (int)ExitGrace.TotalSeconds +
                         " s after its project was closed and it was disposed; terminating exactly that process");
                failed |= !Terminate(tia, log);
            }
            foreach (var c in all)
            {
                if (!c.IsAlive())
                    continue;
                log.Warn("terminating child TIA Portal process " + c + " of launched pid " + tia.Pid);
                failed |= !Terminate(c, log);
            }
            return failed ? DisconnectClose.Failed : DisconnectClose.Forced;
        }

        private static readonly TimeSpan UiCloseDelay = TimeSpan.FromSeconds(5);

        /// <summary>Posts a close request to the main window of exactly the recorded process. True if one was sent.</summary>
        private static bool AskMainWindowToClose(ProcessIdentity target, WorkerLog log)
        {
            try
            {
                using (var p = Process.GetProcessById(target.Pid))
                {
                    if ((p.StartTime.ToUniversalTime() - target.StartUtc).Duration() > TimeSpan.FromSeconds(1) ||
                        !string.Equals(p.ProcessName, TiaImage, StringComparison.OrdinalIgnoreCase))
                        return false;
                    if (p.MainWindowHandle == IntPtr.Zero)
                        return false;
                    var sent = p.CloseMainWindow();
                    log.Info("TIA Portal pid " + target.Pid + " (launched with UI) still running after Dispose; asked its main window to close: " + sent);
                    return sent;
                }
            }
            catch (Exception e) when (e is ArgumentException || e is InvalidOperationException || e is Win32Exception || e is NotSupportedException)
            {
                return false;
            }
        }

        private static bool Terminate(ProcessIdentity target, WorkerLog log)
        {
            try
            {
                using (var p = Process.GetProcessById(target.Pid))
                {
                    // Re-check identity on the handle we kill through (pid reuse between check and kill).
                    if ((p.StartTime.ToUniversalTime() - target.StartUtc).Duration() > TimeSpan.FromSeconds(1) ||
                        !string.Equals(p.ProcessName, TiaImage, StringComparison.OrdinalIgnoreCase))
                    {
                        log.Warn("pid " + target.Pid + " is no longer the recorded TIA Portal process; not terminated");
                        return true;
                    }
                    p.Kill();
                    if (p.WaitForExit((int)KillWait.TotalMilliseconds))
                        return true;
                    log.Error("TIA Portal pid " + target.Pid + " did not exit within " + (int)KillWait.TotalSeconds + " s of being terminated");
                    return false;
                }
            }
            catch (ArgumentException)
            {
                return true; // already gone
            }
            catch (Exception e) when (e is InvalidOperationException || e is Win32Exception || e is NotSupportedException)
            {
                if (!target.IsAlive())
                    return true;
                log.Error("terminating TIA Portal pid " + target.Pid + " failed: " + e.Message);
                return false;
            }
        }

        private static string StripExe(string image) =>
            image != null && image.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) ? image.Substring(0, image.Length - 4) : image;

        /// <summary>CreateToolhelp32Snapshot: pid, parent pid and image of every process (no WMI dependency).</summary>
        private static class Toolhelp
        {
            public struct Entry
            {
                public int Pid;
                public int ParentPid;
                public string Image;
            }

            private const uint Th32CsSnapProcess = 0x00000002;
            private static readonly IntPtr InvalidHandle = new IntPtr(-1);

            [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
            private struct ProcessEntry32
            {
                public uint dwSize;
                public uint cntUsage;
                public uint th32ProcessID;
                public IntPtr th32DefaultHeapID;
                public uint th32ModuleID;
                public uint cntThreads;
                public uint th32ParentProcessID;
                public int pcPriClassBase;
                public uint dwFlags;
                [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
                public string szExeFile;
            }

            [DllImport("kernel32.dll", SetLastError = true)]
            private static extern IntPtr CreateToolhelp32Snapshot(uint dwFlags, uint th32ProcessID);

            [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode, EntryPoint = "Process32FirstW")]
            private static extern bool Process32First(IntPtr hSnapshot, ref ProcessEntry32 lppe);

            [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode, EntryPoint = "Process32NextW")]
            private static extern bool Process32Next(IntPtr hSnapshot, ref ProcessEntry32 lppe);

            [DllImport("kernel32.dll", SetLastError = true)]
            private static extern bool CloseHandle(IntPtr hObject);

            public static List<Entry> Snapshot(WorkerLog log)
            {
                var list = new List<Entry>();
                var snap = CreateToolhelp32Snapshot(Th32CsSnapProcess, 0);
                if (snap == InvalidHandle || snap == IntPtr.Zero)
                {
                    log.Warn("CreateToolhelp32Snapshot failed (error " + Marshal.GetLastWin32Error() + "); child TIA processes not listed");
                    return list;
                }
                try
                {
                    var e = new ProcessEntry32 { dwSize = (uint)Marshal.SizeOf(typeof(ProcessEntry32)) };
                    if (!Process32First(snap, ref e))
                        return list;
                    do
                    {
                        list.Add(new Entry { Pid = (int)e.th32ProcessID, ParentPid = (int)e.th32ParentProcessID, Image = e.szExeFile });
                        e.dwSize = (uint)Marshal.SizeOf(typeof(ProcessEntry32));
                    }
                    while (Process32Next(snap, ref e));
                }
                finally
                {
                    CloseHandle(snap);
                }
                return list;
            }
        }
    }

    /// <summary>
    /// Ties every TIA Portal this worker LAUNCHES to the worker's lifetime: the process is put into a job object
    /// with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE whose only handle is held (non-inheritable) by this worker. If the
    /// worker exits without a clean disconnect (killed by the supervisor after a request timeout, while the
    /// Openness thread is still busy and worker.shutdown cannot run; crash; stdin EOF), Windows terminates the
    /// launched TIA and the processes it starts after the assignment. A clean disconnect has already closed it.
    /// Never used for attached instances. Windows 8+ allows nested jobs; a failed assignment is logged only.
    /// </summary>
    internal static class LaunchedTiaJob
    {
        private const int JobObjectExtendedLimitInformation = 9;
        private const uint JobObjectLimitKillOnJobClose = 0x00002000;
        private static readonly object Gate = new object();
        private static IntPtr _job = IntPtr.Zero;

        [StructLayout(LayoutKind.Sequential)]
        private struct BasicLimitInformation
        {
            public long PerProcessUserTimeLimit;
            public long PerJobUserTimeLimit;
            public uint LimitFlags;
            public UIntPtr MinimumWorkingSetSize;
            public UIntPtr MaximumWorkingSetSize;
            public uint ActiveProcessLimit;
            public UIntPtr Affinity;
            public uint PriorityClass;
            public uint SchedulingClass;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct IoCounters
        {
            public ulong ReadOperationCount;
            public ulong WriteOperationCount;
            public ulong OtherOperationCount;
            public ulong ReadTransferCount;
            public ulong WriteTransferCount;
            public ulong OtherTransferCount;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct ExtendedLimitInformation
        {
            public BasicLimitInformation BasicLimitInformation;
            public IoCounters IoInfo;
            public UIntPtr ProcessMemoryLimit;
            public UIntPtr JobMemoryLimit;
            public UIntPtr PeakProcessMemoryUsed;
            public UIntPtr PeakJobMemoryUsed;
        }

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern IntPtr CreateJobObject(IntPtr lpJobAttributes, string lpName);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool SetInformationJobObject(IntPtr hJob, int infoClass, ref ExtendedLimitInformation info, uint cbInfo);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool AssignProcessToJobObject(IntPtr hJob, IntPtr hProcess);

        /// <summary>Creates the kill-on-close job once (under <see cref="Gate"/>). False if that failed (logged).</summary>
        private static bool EnsureJob(WorkerLog log, string what)
        {
            if (_job != IntPtr.Zero)
                return true;
            // Unnamed, default security: the handle is not inheritable.
            var job = CreateJobObject(IntPtr.Zero, null);
            if (job == IntPtr.Zero)
            {
                log.Warn("CreateJobObject failed (error " + Marshal.GetLastWin32Error() + "); " + what + " is not tied to the worker");
                return false;
            }
            var info = new ExtendedLimitInformation();
            info.BasicLimitInformation.LimitFlags = JobObjectLimitKillOnJobClose;
            if (!SetInformationJobObject(job, JobObjectExtendedLimitInformation, ref info, (uint)Marshal.SizeOf(typeof(ExtendedLimitInformation))))
            {
                log.Warn("SetInformationJobObject failed (error " + Marshal.GetLastWin32Error() + "); " + what + " is not tied to the worker");
                return false;
            }
            _job = job; // held until the process exits: closing it is what kills the job
            return true;
        }

        /// <summary>
        /// Puts a helper process this worker started itself (the PLCSIM helper Worker.V21.SimHost) into the same
        /// kill-on-close job, so it never outlives the worker. Never throws.
        /// </summary>
        public static void AdoptChild(Process child, string what, WorkerLog log)
        {
            try
            {
                lock (Gate)
                {
                    if (!EnsureJob(log, what))
                        return;
                    if (AssignProcessToJobObject(_job, child.Handle))
                        log.Info(what + " pid " + child.Id + " is tied to this worker (killed if the worker exits)");
                    else
                        log.Warn("AssignProcessToJobObject for " + what + " pid " + child.Id + " failed (error " + Marshal.GetLastWin32Error() + ")");
                }
            }
            catch (Exception e) when (e is InvalidOperationException || e is Win32Exception || e is NotSupportedException ||
                                      e is DllNotFoundException || e is EntryPointNotFoundException)
            {
                log.Warn("tying " + what + " to the worker failed: " + e.Message);
            }
        }

        /// <summary>
        /// ADR-0027: clears JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, so the processes of the job (the launched TIA with
        /// unsaved changes; the PLCSIM helper is shut down before) outlive the worker. True when there is no job or
        /// the limit was cleared. Never throws.
        /// </summary>
        public static bool Release(WorkerLog log)
        {
            try
            {
                lock (Gate)
                {
                    if (_job == IntPtr.Zero)
                        return true;
                    var info = new ExtendedLimitInformation();
                    info.BasicLimitInformation.LimitFlags = 0;
                    if (!SetInformationJobObject(_job, JobObjectExtendedLimitInformation, ref info, (uint)Marshal.SizeOf(typeof(ExtendedLimitInformation))))
                    {
                        log.Warn("releasing the kill-on-close job failed (error " + Marshal.GetLastWin32Error() + ")");
                        return false;
                    }
                    log.Info("kill-on-close job released: the launched TIA Portal outlives this worker");
                    return true;
                }
            }
            catch (Exception e) when (e is DllNotFoundException || e is EntryPointNotFoundException || e is Win32Exception)
            {
                log.Warn("releasing the kill-on-close job failed: " + e.Message);
                return false;
            }
        }

        /// <summary>Puts the launched TIA (verified by start time) into the kill-on-close job. Never throws.</summary>
        public static void Adopt(ProcessIdentity tia, WorkerLog log)
        {
            if (tia == null)
                return;
            try
            {
                lock (Gate)
                {
                    if (!EnsureJob(log, "launched TIA"))
                        return;
                    using (var p = Process.GetProcessById(tia.Pid))
                    {
                        if ((p.StartTime.ToUniversalTime() - tia.StartUtc).Duration() > TimeSpan.FromSeconds(1))
                            return;
                        if (AssignProcessToJobObject(_job, p.Handle))
                            log.Info("launched TIA Portal pid " + tia.Pid + " is tied to this worker (killed if the worker dies without disconnecting)");
                        else
                            log.Warn("AssignProcessToJobObject for TIA Portal pid " + tia.Pid + " failed (error " + Marshal.GetLastWin32Error() + ")");
                    }
                }
            }
            catch (Exception e) when (e is ArgumentException || e is InvalidOperationException || e is Win32Exception || e is NotSupportedException ||
                                      e is DllNotFoundException || e is EntryPointNotFoundException)
            {
                log.Warn("tying launched TIA Portal pid " + tia.Pid + " to the worker failed: " + e.Message);
            }
        }
    }

    /// <summary>
    /// Clears HANDLE_FLAG_INHERIT on the worker's standard handles at startup. The worker's stdin/stdout/stderr
    /// are the supervisor's pipes; if TIA Portal is started by Openness with handle inheritance, a TIA that
    /// outlives the worker would keep the write end of those pipes open, so whoever reads them (supervisor,
    /// a script redirecting output) never sees EOF. Whether Openness launches TIA with bInheritHandles=TRUE is
    /// not documented [VERIFY]; the startup log line records whether the handles were inheritable. This only
    /// affects processes the worker starts later; the worker's own I/O is unchanged. Windows-only (kernel32).
    /// Lives in the handlers DLL (called from <see cref="Entry.Run"/>): the host exe must not change (ADR-0003).
    /// </summary>
    internal static class StdHandleInheritance
    {
        private const int StdInputHandle = -10;
        private const int StdOutputHandle = -11;
        private const int StdErrorHandle = -12;
        private const uint HandleFlagInherit = 0x00000001;

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr GetStdHandle(int nStdHandle);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool GetHandleInformation(IntPtr hObject, out uint lpdwFlags);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool SetHandleInformation(IntPtr hObject, uint dwMask, uint dwFlags);

        /// <summary>Clears the inherit flag of stdin, stdout and stderr. Never throws.</summary>
        public static void Disable(WorkerLog log)
        {
            var report = new List<string>();
            foreach (var (name, id) in new[] { ("stdin", StdInputHandle), ("stdout", StdOutputHandle), ("stderr", StdErrorHandle) })
            {
                try
                {
                    var h = GetStdHandle(id);
                    if (h == IntPtr.Zero || h == new IntPtr(-1))
                    {
                        report.Add(name + "=none");
                        continue;
                    }
                    if (!GetHandleInformation(h, out var flags))
                    {
                        report.Add(name + "=? (error " + Marshal.GetLastWin32Error() + ")");
                        continue;
                    }
                    if ((flags & HandleFlagInherit) == 0)
                    {
                        report.Add(name + "=not inheritable");
                        continue;
                    }
                    report.Add(SetHandleInformation(h, HandleFlagInherit, 0)
                        ? name + "=inheritable->cleared"
                        : name + "=inheritable, clearing failed (error " + Marshal.GetLastWin32Error() + ")");
                }
                catch (Exception e) when (e is DllNotFoundException || e is EntryPointNotFoundException)
                {
                    report.Add(name + "=? (" + e.GetType().Name + ")");
                }
            }
            log.Info("std handle inheritance: " + string.Join(", ", report));
        }
    }
}
