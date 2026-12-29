using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>
    /// Foreground state of the TIA Portal window of the session, with public Win32 only (ADR-0018 amendment
    /// 2026-12-15). Openness V21 has no member to focus TIA Portal or an editor; <c>ShowInEditor()</c> opens the editor
    /// inside the TIA window. This brings that window to the front after <c>ui.show_in_editor</c>: restore when
    /// minimized, <c>SetForegroundWindow</c>, then (when Windows keeps another window in front) the
    /// <c>AttachThreadInput</c> + <c>BringWindowToTop</c> step of the password dialog (PasswordDialog.cs). Never clicks,
    /// types or answers anything; a TIA dialog in front stays as it is (its owner popup is the window brought up).
    /// Windows may refuse the foreground change (foreground lock): then the taskbar button flashes and the result says so.
    /// </summary>
    internal static class TiaWindow
    {
        /// <summary>How long to wait for the foreground to settle after a step (TIA activates its window asynchronously).</summary>
        private const int SettleMs = 400;

        /// <summary>Whether the foreground window belongs to process <paramref name="pid"/>.</summary>
        public static bool IsForeground(uint pid)
        {
            var fg = GetForegroundWindow();
            if (fg == IntPtr.Zero)
                return false;
            GetWindowThreadProcessId(fg, out var owner);
            return owner == pid;
        }

        /// <summary>Waits up to <paramref name="ms"/> for process <paramref name="pid"/> to own the foreground window.</summary>
        public static bool WaitForeground(uint pid, int ms)
        {
            var sw = Stopwatch.StartNew();
            while (true)
            {
                if (IsForeground(pid))
                    return true;
                if (sw.ElapsedMilliseconds >= ms)
                    return false;
                Thread.Sleep(50);
            }
        }

        /// <summary>Brings the main window of TIA Portal process <paramref name="pid"/> (or its active popup) to the
        /// foreground. Fills <see cref="ShowForeground.Focused"/>, <see cref="ShowForeground.Method"/> and
        /// <see cref="ShowForeground.Reason"/>.</summary>
        public static void BringToFront(uint pid, ShowForeground f)
        {
            if (WaitForeground(pid, 0))
            {
                f.Focused = true;
                f.Method = "already";
                return;
            }
            var main = MainWindow(pid);
            if (main == IntPtr.Zero)
            {
                f.Reason = "the TIA Portal process has no main window (exited, or still starting)";
                return;
            }
            if (IsIconic(main))
                ShowWindow(main, SwRestore);
            var target = GetLastActivePopup(main);
            if (target == IntPtr.Zero || !IsWindowVisible(target))
                target = main;

            SetForegroundWindow(target);
            if (WaitForeground(pid, SettleMs))
            {
                f.Focused = true;
                f.Method = "set_foreground";
                return;
            }

            var fgThread = GetWindowThreadProcessId(GetForegroundWindow(), out _);
            var me = GetCurrentThreadId();
            var attached = fgThread != 0 && fgThread != me && AttachThreadInput(me, fgThread, true);
            try
            {
                BringWindowToTop(target);
                SetForegroundWindow(target);
            }
            finally
            {
                if (attached)
                    AttachThreadInput(me, fgThread, false);
            }
            if (WaitForeground(pid, SettleMs))
            {
                f.Focused = true;
                f.Method = "attach_thread_input";
                return;
            }
            var fi = new FlashInfo { Hwnd = main, Flags = FlashwAll | FlashwTimerNoFg, Count = 0, Timeout = 0 };
            fi.Size = (uint)Marshal.SizeOf(fi);
            FlashWindowEx(ref fi);
            f.Reason = "Windows kept another window in the foreground (foreground lock); the TIA Portal taskbar button flashes";
        }

        private static IntPtr MainWindow(uint pid)
        {
            try
            {
                using (var p = Process.GetProcessById((int)pid))
                    return p.MainWindowHandle;
            }
            catch (ArgumentException)
            {
                return IntPtr.Zero; // exited
            }
            catch (InvalidOperationException)
            {
                return IntPtr.Zero;
            }
        }

        [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
        [DllImport("user32.dll")] private static extern bool IsIconic(IntPtr hWnd);
        [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr hWnd);
        [DllImport("user32.dll")] private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
        [DllImport("user32.dll")] private static extern IntPtr GetLastActivePopup(IntPtr hWnd);
        [DllImport("user32.dll")] private static extern bool SetForegroundWindow(IntPtr hWnd);
        [DllImport("user32.dll")] private static extern bool BringWindowToTop(IntPtr hWnd);
        [DllImport("user32.dll")] private static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool fAttach);
        [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();
        [DllImport("user32.dll")] private static extern bool FlashWindowEx(ref FlashInfo info);

        [StructLayout(LayoutKind.Sequential)]
        private struct FlashInfo
        {
            public uint Size;
            public IntPtr Hwnd;
            public uint Flags;
            public uint Count;
            public uint Timeout;
        }

        private const int SwRestore = 9;
        private const uint FlashwAll = 3;
        private const uint FlashwTimerNoFg = 12;
    }
}
