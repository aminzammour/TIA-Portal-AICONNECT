using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Tia.Worker.Common;
using Tia.Worker.Handlers;

namespace Tia.Tools.PasswordDialog
{
    /// <summary>
    /// Shows the worker's password dialog (the same source file, linked) without TIA Portal and prints ONE JSON line:
    /// <c>{"outcome":..,"visible_ms":..,"ask_ms":..,"foreground":..,"user_type":..,"user_name_matches":..,"password_set":..}</c>. Never a password, its
    /// length or a user name (user_name_matches: equal to TIA_MCP_CHECK_EXPECTED_USER, null when that is not set).
    /// Options: --kind K --device D --reason R --tia-message M --attempt N --new
    ///          --user-types T1,T2      user credentials mode (ADR-0023 amendment 2026-12-11): offered user types, e.g. project_user,anonymous_user
    ///          --screenshot FILE.png   capture the dialog from the screen once it is visible
    ///          --close-after-ms N      press Cancel (WM_CLOSE) N ms after it became visible (0 = wait for a person / driver)
    ///          --status-dir DIR        set TIA_MCP_STATUS_DIR for the dialog (focus requests of the control app)
    /// The dialog's own log lines (no secret) go to stderr.
    /// </summary>
    internal static class Program
    {
        [DllImport("user32.dll")] private static extern bool EnumWindows(EnumProc cb, IntPtr lParam);
        [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
        [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr h);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr h, StringBuilder s, int n);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
        [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr h, out Rect r);
        [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] private static extern bool PostMessage(IntPtr h, int msg, IntPtr w, IntPtr l);
        [DllImport("user32.dll")] private static extern bool SetProcessDPIAware();

        private delegate bool EnumProc(IntPtr h, IntPtr l);

        [StructLayout(LayoutKind.Sequential)]
        private struct Rect { public int Left, Top, Right, Bottom; }

        private const int WmClose = 0x0010;

        private static int Main(string[] args)
        {
            SetProcessDPIAware();
            var req = new PasswordPromptRequest
            {
                Device = "PLC_1 (plcsim:tia-mcp-sim)",
                Kind = "PlcMasterSecretPassword",
                Reason = "download (hardware and software) of PLC `PLC_1` to plcsim:tia-mcp-sim",
            };
            string shot = null;
            var closeAfter = 0;
            for (var i = 0; i < args.Length; i++)
            {
                string Next() => i + 1 < args.Length ? args[++i] : "";
                switch (args[i])
                {
                    case "--kind": req.Kind = Next(); break;
                    case "--device": req.Device = Next(); break;
                    case "--reason": req.Reason = Next(); break;
                    case "--tia-message": req.TiaMessage = Next(); break;
                    case "--attempt": req.Attempt = int.Parse(Next(), CultureInfo.InvariantCulture); break;
                    case "--new": req.NewPassword = true; break;
                    case "--user-types": req.OfferedUserTypes = Next().Split(new[] { ',' }, StringSplitOptions.RemoveEmptyEntries); break;
                    case "--screenshot": shot = Next(); break;
                    case "--close-after-ms": closeAfter = int.Parse(Next(), CultureInfo.InvariantCulture); break;
                    case "--status-dir": Environment.SetEnvironmentVariable("TIA_MCP_STATUS_DIR", Next()); break;
                    default:
                        Console.Error.WriteLine("unknown option " + args[i]);
                        return 2;
                }
            }
            PasswordPrompt.Attach(new WorkerLog(Console.Error, "[password-dialog-harness]"));

            var sw = Stopwatch.StartNew();
            long visibleMs = -1;
            var foreground = false;
            var watcher = new Thread(() =>
            {
                var me = (uint)Process.GetCurrentProcess().Id;
                var h = IntPtr.Zero;
                while (h == IntPtr.Zero && sw.Elapsed < TimeSpan.FromMinutes(6))
                {
                    h = FindDialog(me);
                    if (h == IntPtr.Zero)
                        Thread.Sleep(5);
                }
                if (h == IntPtr.Zero)
                    return;
                Interlocked.Exchange(ref visibleMs, sw.ElapsedMilliseconds);
                Thread.Sleep(400);
                foreground = GetForegroundWindow() == h;
                if (shot != null)
                    Capture(h, shot);
                if (closeAfter > 0)
                {
                    Thread.Sleep(Math.Max(0, closeAfter - 400));
                    PostMessage(h, WmClose, IntPtr.Zero, IntPtr.Zero);
                }
            }) { IsBackground = true };
            watcher.Start();

            string outcome, userType = null;
            string nameMatches = "null";
            var passwordSet = false;
            using (var a = PasswordPrompt.Ask(req))
            {
                outcome = a.Outcome;
                userType = a.UserType;
                passwordSet = a.Password != null;
                // The user name is never printed: only whether it equals the one the check script expects.
                var expected = Environment.GetEnvironmentVariable("TIA_MCP_CHECK_EXPECTED_USER");
                if (expected != null)
                    nameMatches = string.Equals(a.UserName, expected, StringComparison.Ordinal) ? "true" : "false";
            }
            var askMs = sw.ElapsedMilliseconds;
            watcher.Join(1000);
            Console.Out.WriteLine("{\"outcome\":\"" + outcome + "\",\"visible_ms\":" + Interlocked.Read(ref visibleMs).ToString(CultureInfo.InvariantCulture) +
                                  ",\"ask_ms\":" + askMs.ToString(CultureInfo.InvariantCulture) +
                                  ",\"foreground\":" + (foreground ? "true" : "false") + ",\"user_type\":" + (userType == null ? "null" : "\"" + userType + "\"") + ",\"user_name_matches\":" + nameMatches + ",\"password_set\":" + (passwordSet ? "true" : "false") + "}");
            return 0;
        }

        /// <summary>The visible WinForms top-level window of this process whose title starts with "tia-mcp".</summary>
        private static IntPtr FindDialog(uint me)
        {
            var found = IntPtr.Zero;
            EnumWindows((h, l) =>
            {
                GetWindowThreadProcessId(h, out var pid);
                if (pid != me || !IsWindowVisible(h))
                    return true;
                var c = new StringBuilder(256);
                GetClassName(h, c, c.Capacity);
                var t = new StringBuilder(256);
                GetWindowText(h, t, t.Capacity);
                if (c.ToString().StartsWith("WindowsForms10.Window", StringComparison.Ordinal) &&
                    t.ToString().StartsWith("tia-mcp", StringComparison.Ordinal))
                {
                    found = h;
                    return false;
                }
                return true;
            }, IntPtr.Zero);
            return found;
        }

        [DllImport("user32.dll")] private static extern IntPtr GetDC(IntPtr h);
        [DllImport("user32.dll")] private static extern int ReleaseDC(IntPtr h, IntPtr dc);
        [DllImport("gdi32.dll")] private static extern IntPtr CreateCompatibleDC(IntPtr dc);
        [DllImport("gdi32.dll")] private static extern IntPtr CreateCompatibleBitmap(IntPtr dc, int w, int h);
        [DllImport("gdi32.dll")] private static extern IntPtr SelectObject(IntPtr dc, IntPtr obj);
        [DllImport("gdi32.dll")] private static extern bool BitBlt(IntPtr dst, int x, int y, int w, int h, IntPtr src, int sx, int sy, int rop);
        [DllImport("gdi32.dll")] private static extern bool DeleteDC(IntPtr dc);
        [DllImport("gdi32.dll")] private static extern bool DeleteObject(IntPtr obj);

        /// <summary>Copies the dialog's screen area (GDI BitBlt; what a person sees) into a PNG.</summary>
        private static void Capture(IntPtr h, string path)
        {
            var screen = IntPtr.Zero;
            var mem = IntPtr.Zero;
            var bits = IntPtr.Zero;
            try
            {
                GetWindowRect(h, out var r);
                int w = r.Right - r.Left, hgt = r.Bottom - r.Top;
                screen = GetDC(IntPtr.Zero);
                mem = CreateCompatibleDC(screen);
                bits = CreateCompatibleBitmap(screen, w, hgt);
                var old = SelectObject(mem, bits);
                BitBlt(mem, 0, 0, w, hgt, screen, r.Left, r.Top, 0x00CC0020 /* SRCCOPY */);
                SelectObject(mem, old);
                using (var bmp = Image.FromHbitmap(bits))
                {
                    var dir = Path.GetDirectoryName(Path.GetFullPath(path));
                    if (!string.IsNullOrEmpty(dir))
                        Directory.CreateDirectory(dir);
                    bmp.Save(path, ImageFormat.Png);
                }
            }
            catch (Exception e)
            {
                Console.Error.WriteLine("screenshot failed: " + e.GetType().Name + ": " + e.Message);
            }
            finally
            {
                if (bits != IntPtr.Zero) DeleteObject(bits);
                if (mem != IntPtr.Zero) DeleteDC(mem);
                if (screen != IntPtr.Zero) ReleaseDC(IntPtr.Zero, screen);
            }
        }
    }
}
