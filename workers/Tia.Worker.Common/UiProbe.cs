using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using Newtonsoft.Json.Linq;

namespace Tia.Worker.Common
{
    /// <summary>
    /// Which TIA Portal process the session targets, for <see cref="UiProbe"/> (AC-021). Set by the handlers
    /// (connect, attach attempt, launch, disconnect); read by the stdin reader thread, hence the lock.
    /// </summary>
    public static class UiProbeScope
    {
        private static readonly object Lock = new object();
        private static int? _target;
        private static HashSet<int> _exclude = new HashSet<int>();

        /// <summary>The session targets this pid (connected, or an attach attempt in progress).</summary>
        public static void Target(int? pid)
        {
            lock (Lock)
            {
                _target = pid;
                _exclude = new HashSet<int>();
            }
        }

        /// <summary>
        /// A launch is starting: the new process is not known yet, so every TIA Portal process that already runs
        /// (e.g. the user's own instances) is left out of the probe.
        /// </summary>
        public static void BeginLaunch()
        {
            var existing = new HashSet<int>(UiProbe.TiaProcessIds());
            lock (Lock)
            {
                _target = null;
                _exclude = existing;
            }
        }

        /// <summary>No connection: every TIA Portal process is in scope.</summary>
        public static void Clear() => Target(null);

        internal static void Read(out int? target, out HashSet<int> exclude)
        {
            lock (Lock)
            {
                target = _target;
                exclude = _exclude;
            }
        }
    }

    /// <summary>
    /// <c>$/probe_ui</c> (docs/worker-protocol.md section 7, AC-021): the visible top-level windows of the TIA Portal
    /// process(es) in scope and of this worker process, as raw OS facts (title, class, owner state). Runs on the
    /// stdin reader thread, never on the Openness thread (which may be the one blocked by the window) and never
    /// touches an Openness object. Read-only: no window is ever activated, clicked, answered or closed. The
    /// supervisor (Rust) interprets the list. [VERIFY] title/class of the V21 approval prompt: scripts/t3-approval.ps1.
    /// </summary>
    public static class UiProbe
    {
        public const string Method = "$/probe_ui";
        public const string Feature = "ui_probe";
        public const string TiaProcessName = "Siemens.Automation.Portal";
        private const int MaxWindows = 64;
        private const int MaxTitleChars = 512;
        private const uint GwOwner = 4;

        private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool EnumWindows(EnumWindowsProc callback, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool IsWindowVisible(IntPtr hWnd);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool IsWindowEnabled(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern IntPtr GetWindow(IntPtr hWnd, uint cmd);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetWindowTextLength(IntPtr hWnd);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetWindowText(IntPtr hWnd, StringBuilder text, int maxCount);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetClassName(IntPtr hWnd, StringBuilder className, int maxCount);

        /// <summary>Pids of the running TIA Portal processes (process name only; no Openness call).</summary>
        public static int[] TiaProcessIds()
        {
            var procs = Process.GetProcessesByName(TiaProcessName);
            try
            {
                return procs.Select(p => p.Id).ToArray();
            }
            finally
            {
                foreach (var p in procs)
                    p.Dispose();
            }
        }

        /// <summary>The <c>UiProbeResult</c> JSON (schemas/worker/UiProbeResult.schema.json).</summary>
        public static JObject Probe()
        {
            UiProbeScope.Read(out var target, out var exclude);
            var self = Process.GetCurrentProcess().Id;
            // pid -> (process name, main window handle)
            var scope = new Dictionary<int, KeyValuePair<string, IntPtr>>();
            var procs = Process.GetProcessesByName(TiaProcessName);
            try
            {
                foreach (var p in procs)
                {
                    if (target.HasValue ? p.Id != target.Value : exclude.Contains(p.Id))
                        continue;
                    scope[p.Id] = new KeyValuePair<string, IntPtr>(TiaProcessName, SafeMainWindow(p));
                }
            }
            finally
            {
                foreach (var p in procs)
                    p.Dispose();
            }
            using (var me = Process.GetCurrentProcess())
                scope[self] = new KeyValuePair<string, IntPtr>(me.ProcessName, SafeMainWindow(me));

            var windows = new JArray();
            EnumWindows((hWnd, _) =>
            {
                if (windows.Count >= MaxWindows)
                    return false;
                GetWindowThreadProcessId(hWnd, out var pid);
                if (!scope.TryGetValue((int)pid, out var proc) || !IsWindowVisible(hWnd))
                    return true;
                var owner = GetWindow(hWnd, GwOwner);
                windows.Add(new JObject
                {
                    ["pid"] = pid,
                    ["process"] = proc.Key,
                    ["title"] = Title(hWnd),
                    ["class_name"] = ClassName(hWnd),
                    ["owned"] = owner != IntPtr.Zero,
                    ["owner_disabled"] = owner != IntPtr.Zero && !IsWindowEnabled(owner),
                    ["main_window"] = hWnd == proc.Value,
                    ["enabled"] = IsWindowEnabled(hWnd),
                });
                return true;
            }, IntPtr.Zero);

            var result = new JObject { ["windows"] = windows };
            if (target.HasValue)
                result["session_pid"] = target.Value;
            return result;
        }

        private static IntPtr SafeMainWindow(Process p)
        {
            try
            {
                return p.MainWindowHandle;
            }
            catch (InvalidOperationException)
            {
                return IntPtr.Zero; // exited meanwhile
            }
        }

        private static string Title(IntPtr hWnd)
        {
            var len = Math.Min(GetWindowTextLength(hWnd), MaxTitleChars);
            if (len <= 0)
                return "";
            var sb = new StringBuilder(len + 1);
            GetWindowText(hWnd, sb, sb.Capacity);
            return sb.ToString();
        }

        private static string ClassName(IntPtr hWnd)
        {
            var sb = new StringBuilder(256);
            return GetClassName(hWnd, sb, sb.Capacity) > 0 ? sb.ToString() : "";
        }
    }
}
