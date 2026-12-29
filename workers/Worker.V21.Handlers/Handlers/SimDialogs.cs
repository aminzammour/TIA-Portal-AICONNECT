using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Visible top-level windows of the PLCSIM Advanced instance processes
    /// (<c>Siemens.Simatic.Simulation.Runtime.Instance*.exe</c>). Without a license the instance shows
    /// "Automation License Management - PLCSIM Advanced" and PowerOn times out (verified 2026-12-08). Read only:
    /// nothing is ever clicked.
    /// </summary>
    internal static class SimDialogs
    {
        private const string InstanceProcessPrefix = "Siemens.Simatic.Simulation.Runtime.Instance";

        private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool EnumWindows(EnumWindowsProc callback, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetWindowText(IntPtr hWnd, StringBuilder text, int maxCount);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool IsWindowVisible(IntPtr hWnd);

        /// <summary>Titles of visible, titled windows of the instance processes (empty if none).</summary>
        public static List<string> InstanceWindowTitles()
        {
            var pids = new HashSet<uint>();
            foreach (var p in Process.GetProcesses())
            {
                try
                {
                    if (p.ProcessName.StartsWith(InstanceProcessPrefix, StringComparison.OrdinalIgnoreCase))
                        pids.Add((uint)p.Id);
                }
                catch (InvalidOperationException)
                {
                    // exited meanwhile
                }
                finally
                {
                    p.Dispose();
                }
            }
            var titles = new List<string>();
            if (pids.Count == 0)
                return titles;
            EnumWindows((h, l) =>
            {
                GetWindowThreadProcessId(h, out var pid);
                if (pids.Contains(pid) && IsWindowVisible(h))
                {
                    var sb = new StringBuilder(512);
                    GetWindowText(h, sb, sb.Capacity);
                    var t = sb.ToString();
                    if (t.Length > 0 && !titles.Contains(t))
                        titles.Add(t);
                }
                return true;
            }, IntPtr.Zero);
            return titles;
        }
    }
}
