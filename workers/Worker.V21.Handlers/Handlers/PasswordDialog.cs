using System;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Security;
using System.Threading;
using System.Windows.Forms;
using Tia.Worker.Common;

namespace Tia.Worker.Handlers
{
    /// <summary>What the password dialog shows (no secret in here).</summary>
    internal sealed class PasswordPromptRequest
    {
        /// <summary>Device / PLC the password is for, e.g. <c>PLC_1 (plcsim:tia-mcp-sim)</c>.</summary>
        public string Device;
        /// <summary>Openness configuration type, e.g. <c>PlcMasterSecretPassword</c>.</summary>
        public string Kind;
        /// <summary>Why TIA asks: the operation tia-mcp runs.</summary>
        public string Reason;
        /// <summary>The configuration's own message from TIA Portal (may be null).</summary>
        public string TiaMessage;
        /// <summary>1-based dialog number of this call (2 and more: TIA asked again, the last password was not accepted).</summary>
        public int Attempt = 1;
        public int MaxAttempts = PasswordOutcomes.MaxPrompts;
        /// <summary>A NEW password (typed twice) instead of an existing one.</summary>
        public bool NewPassword;
        /// <summary>User credentials of a PLC with user management (ADR-0023 amendment 2026-12-11): the user types the PLC
        /// offers (<see cref="UserTypes"/> names, no Siemens type). Null = a plain password question.</summary>
        public string[] OfferedUserTypes;
    }

    /// <summary>The answer: an outcome (<see cref="PasswordOutcomes"/>) and, only for <c>entered</c>, the read-only
    /// <see cref="SecureString"/> (null for a user type without password) and, for user credentials, the chosen user type
    /// and the user name. Dispose right after handing it to TIA Portal. The user name is never logged nor returned.</summary>
    internal sealed class PasswordPromptAnswer : IDisposable
    {
        public string Outcome;
        public SecureString Password;
        public string UserType;
        public string UserName;

        public void Dispose()
        {
            Password?.Dispose();
            Password = null;
            UserName = null;
        }
    }

    /// <summary>
    /// ADR-0023: the native dialog in which a PERSON at this PC types a PLC password that TIA Portal asks for. The
    /// worker is a console process on the user's desktop; the dialog runs on its own STA thread (TopMost, works with a
    /// headless TIA session too) and closes itself after <see cref="PasswordOutcomes.DialogTimeoutSeconds"/>.
    /// The typed characters go one by one into a <see cref="SecureString"/>; the text box only ever holds mask
    /// characters; nothing is logged but "password entered by user: yes/no". There is no test hook in here: tests
    /// drive the dialog through window messages like a person (scripts/password-dialog-driver.ps1, used by scripts/t4.ps1 and,
    /// without TIA, by scripts/password-dialog-check.ps1 on the workers/Tools.PasswordDialog harness); the fake worker simulates it.
    /// </summary>
    internal static class PasswordPrompt
    {
        /// <summary>Window title. scripts/password-dialog-driver.ps1 finds the dialog by it (prefix "tia-mcp", suffix
        /// "requested by TIA Portal"; it also accepts the Italian title of the first version).</summary>
        public const string Title = "tia-mcp — Password requested by TIA Portal";
        /// <summary>Control names (UI Automation AutomationId) the T4 script uses.</summary>
        public const string FormName = "TiaMcpPasswordDialog";
        public const string PasswordBoxName = "TiaMcpPassword";
        public const string ConfirmBoxName = "TiaMcpPasswordConfirm";
        public const string OkName = "TiaMcpOk";
        public const string CancelName = "TiaMcpCancel";
        public const string UserNameBoxName = "TiaMcpUserName";

        /// <summary>Radio button text of each user type (scripts/password-dialog-driver.ps1 picks the type by the start of
        /// this text: "Project user", "Global user", "Access level password", "Anonymous user", "No legitimation").</summary>
        public static string UserTypeLabel(string t)
        {
            switch (t)
            {
                case UserTypes.Project: return "Project user (a user of this TIA project's user management)";
                case UserTypes.Global: return "Global user (UMC)";
                case UserTypes.PasswordOnly: return "Access level password only (no user name)";
                case UserTypes.Anonymous: return "Anonymous user (no credentials; needs rights for anonymous)";
                case UserTypes.None: return "No legitimation (none)";
                case UserTypes.SingleSignOn: return "Single sign-on (not supported by tia-mcp)";
                default: return t;
            }
        }

        /// <summary>The order in which the dialog lists the user types.</summary>
        public static readonly string[] UserTypeOrder =
        {
            UserTypes.Project, UserTypes.Global, UserTypes.PasswordOnly, UserTypes.Anonymous, UserTypes.None, UserTypes.SingleSignOn,
        };

        /// <summary>Set by tia-mcp for its worker (crates/tia-mcp/src/status.rs <c>STATUS_DIR_ENV</c>): the status folder
        /// the control app watches. While the dialog is open it polls <c>&lt;dir&gt;\&lt;worker pid&gt;.password-focus</c>
        /// there: the user clicked the notification or "Show password window", so the window comes to the front.</summary>
        public const string StatusDirEnv = "TIA_MCP_STATUS_DIR";
        public const string FocusSuffix = ".password-focus";

        private static WorkerLog _log;
        private static int _visualStyles;

        public static void Attach(WorkerLog log) => _log = log;

        /// <summary>Human-readable name of a password kind (Openness configuration type).</summary>
        public static string KindLabel(string kind)
        {
            switch (kind)
            {
                case "PlcMasterSecretPassword": return "Protection of confidential PLC configuration data";
                case "PlcMasterSecretConfigurator": return "New password to protect the PLC configuration data";
                case "ModuleWriteAccessPassword": return "PLC access level (write access)";
                case "ModuleReadAccessPassword": return "PLC access level (read access)";
                case "BlockBindingPassword": return "Block binding";
                case "OnlineReadAccessPassword": return "PLC access level for going online (read access)";
                case "OnlineAuthenticationConfiguration": return "User credentials (user management and access control of the PLC)";
                default: return "Password requested by TIA Portal";
            }
        }

        /// <summary>The focus request file of this process, or null when tia-mcp did not say where its status folder is.</summary>
        internal static string FocusRequestFile()
        {
            try
            {
                var dir = Environment.GetEnvironmentVariable(StatusDirEnv);
                if (string.IsNullOrWhiteSpace(dir))
                    return null;
                return System.IO.Path.Combine(dir, System.Diagnostics.Process.GetCurrentProcess().Id.ToString(System.Globalization.CultureInfo.InvariantCulture) + FocusSuffix);
            }
            catch (Exception)
            {
                return null;
            }
        }

        /// <summary>Shows the dialog and waits for the person (at most the dialog timeout). Never throws.</summary>
        public static PasswordPromptAnswer Ask(PasswordPromptRequest req)
        {
            if (!Environment.UserInteractive || !SystemInformation.UserInteractive)
            {
                Log("password dialog for " + req.Kind + " not shown: no interactive desktop; password entered by user: no");
                return new PasswordPromptAnswer { Outcome = PasswordOutcomes.NoDesktop };
            }
            PasswordPromptAnswer answer = null;
            Exception failure = null;
            PasswordForm form = null;
            var asked = System.Diagnostics.Stopwatch.StartNew();
            // tia-mcp shows "TIA asks for a password: type it in the tia-mcp password window" (and the control app a
            // notification) while this is open. Sent only once the window is VISIBLE, so the notification never comes
            // before the window it points at.
            var ctx = RequestContext.Current;
            var t = new Thread(() =>
            {
                try
                {
                    if (Interlocked.Exchange(ref _visualStyles, 1) == 0)
                        Application.EnableVisualStyles();
                    using (var f = new PasswordForm(req, TimeSpan.FromSeconds(PasswordOutcomes.DialogTimeoutSeconds)))
                    {
                        f.WindowVisible += foreground =>
                        {
                            Notify(ctx, PasswordOutcomes.ProgressOpen);
                            Log("password dialog visible after " + asked.ElapsedMilliseconds + " ms (" +
                                (foreground ? "in the foreground" : "Windows kept another window in front: taskbar button flashes") + ")");
                        };
                        f.FocusRequested += foreground => Log("password dialog brought to the front on request of the tia-mcp control app (" +
                                                              (foreground ? "in the foreground" : "Windows refused the foreground: taskbar button flashes") + ")");
                        Volatile.Write(ref form, f);
                        Application.Run(f);
                        answer = f.TakeAnswer();
                    }
                }
                catch (Exception e)
                {
                    failure = e;
                }
            })
            {
                IsBackground = true,
                Name = "tia-mcp password dialog",
            };
            t.SetApartmentState(ApartmentState.STA);
            Log("password requested by TIA Portal (" + req.Kind + ") for " + req.Device + ": dialog shown (attempt " + req.Attempt + ")");
            try
            {
                t.Start();
                // The form closes itself at the timeout; the extra margin only guards against a hung message loop.
                if (!t.Join(TimeSpan.FromSeconds(PasswordOutcomes.DialogTimeoutSeconds + 30)))
                {
                    var f = Volatile.Read(ref form);
                    try { f?.BeginInvoke(new Action(() => f.Close())); }
                    catch (Exception) { /* the window is gone */ }
                    t.Join(TimeSpan.FromSeconds(5));
                    answer?.Dispose();
                    answer = new PasswordPromptAnswer { Outcome = PasswordOutcomes.TimedOut };
                }
            }
            finally
            {
                // Always (harmless if it never opened): tia-mcp must never keep showing a window that is gone.
                Notify(ctx, PasswordOutcomes.ProgressClosed);
            }
            if (failure != null || answer == null)
            {
                Log("password dialog failed (" + (failure?.GetType().Name ?? "no answer") + "); password entered by user: no");
                return new PasswordPromptAnswer { Outcome = failure != null ? PasswordOutcomes.NoDesktop : PasswordOutcomes.Cancelled };
            }
            if (req.OfferedUserTypes != null)
                // Only the user TYPE: never the user name (ADR-0023 amendment 2026-12-11).
                Log("user credentials entered by user: " + (answer.Outcome == PasswordOutcomes.Entered ? "yes (user type " + answer.UserType + ")" : "no (" + answer.Outcome + ")"));
            else
                Log("password entered by user: " + (answer.Outcome == PasswordOutcomes.Entered ? "yes" : "no (" + answer.Outcome + ")"));
            return answer;
        }

        private static void Notify(RequestContext ctx, string message)
        {
            try { ctx?.Progress(message); }
            catch (Exception) { /* a lost notification never fails the call */ }
        }

        private static void Log(string message)
        {
            try { _log?.Info(message); }
            catch (Exception) { /* logging never fails the call */ }
        }

        /// <summary>Equal content of two secure strings, compared in unmanaged memory that is zeroed afterwards.</summary>
        internal static bool SameContent(SecureString a, SecureString b)
        {
            if (a.Length != b.Length)
                return false;
            IntPtr pa = IntPtr.Zero, pb = IntPtr.Zero;
            try
            {
                pa = Marshal.SecureStringToGlobalAllocUnicode(a);
                pb = Marshal.SecureStringToGlobalAllocUnicode(b);
                var diff = 0;
                for (var i = 0; i < a.Length; i++)
                    diff |= Marshal.ReadInt16(pa, i * 2) ^ Marshal.ReadInt16(pb, i * 2);
                return diff == 0;
            }
            finally
            {
                if (pa != IntPtr.Zero) Marshal.ZeroFreeGlobalAllocUnicode(pa);
                if (pb != IntPtr.Zero) Marshal.ZeroFreeGlobalAllocUnicode(pb);
            }
        }
    }

    /// <summary>
    /// A masked text box whose characters go straight into a <see cref="SecureString"/>: WM_CHAR appends / removes at
    /// the end, WM_SETTEXT from outside (UI Automation ValuePattern.SetValue) is read character by character from the
    /// unmanaged buffer; clipboard messages are ignored. The control's own text is only mask characters.
    /// </summary>
    internal sealed class SecurePasswordBox : TextBox
    {
        private const int WmSetText = 0x000C;
        private const int WmChar = 0x0102;
        private const int WmCut = 0x0300;
        private const int WmCopy = 0x0301;
        private const int WmPaste = 0x0302;
        private const int WmClear = 0x0303;
        private const int WmUndo = 0x0304;
        private const int MaxChars = 256;

        private SecureString _value = new SecureString();
        private bool _internalSet;

        public SecurePasswordBox()
        {
            UseSystemPasswordChar = true;
            ShortcutsEnabled = false;
        }

        public event EventHandler ValueChanged;

        public int SecureLength => _value?.Length ?? 0;

        public SecureString Peek() => _value;

        /// <summary>A read-only copy for the caller; this box is cleared.</summary>
        public SecureString Take()
        {
            var copy = _value.Copy();
            copy.MakeReadOnly();
            Clear(true);
            return copy;
        }

        private void Clear(bool notify)
        {
            _value.Clear();
            ShowMask(notify);
        }

        private void ShowMask(bool notify)
        {
            _internalSet = true;
            try
            {
                Text = new string('*', _value.Length);
                SelectionStart = TextLength;
                SelectionLength = 0;
            }
            finally
            {
                _internalSet = false;
            }
            if (notify)
                ValueChanged?.Invoke(this, EventArgs.Empty);
        }

        // A recreated window handle gets the mask text back: never read it as typed characters.
        protected override void OnHandleDestroyed(EventArgs e)
        {
            if (RecreatingHandle)
                _internalSet = true;
            base.OnHandleDestroyed(e);
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            _internalSet = false;
        }

        protected override void OnKeyDown(KeyEventArgs e)
        {
            // Delete / cursor editing would only change the mask: the value is edited at the end only.
            if (e.KeyCode == Keys.Delete)
            {
                e.Handled = true;
                e.SuppressKeyPress = true;
                return;
            }
            base.OnKeyDown(e);
        }

        protected override void WndProc(ref Message m)
        {
            switch (m.Msg)
            {
                case WmChar:
                {
                    var c = (char)m.WParam.ToInt64();
                    var all = SelectionLength > 0 && SelectionLength >= TextLength;
                    if (c == '\b')
                    {
                        if (all)
                            _value.Clear();
                        else if (_value.Length > 0)
                            _value.RemoveAt(_value.Length - 1);
                        ShowMask(true);
                    }
                    else if (!char.IsControl(c))
                    {
                        if (all)
                            _value.Clear();
                        if (_value.Length < MaxChars)
                            _value.AppendChar(c);
                        ShowMask(true);
                    }
                    return;
                }
                case WmSetText when !_internalSet:
                {
                    _value.Clear();
                    if (m.LParam != IntPtr.Zero)
                    {
                        for (var i = 0; i < MaxChars; i++)
                        {
                            var c = (char)Marshal.ReadInt16(m.LParam, i * 2);
                            if (c == '\0')
                                break;
                            _value.AppendChar(c);
                        }
                    }
                    ShowMask(true);
                    m.Result = (IntPtr)1;
                    return;
                }
                case WmCut:
                case WmCopy:
                case WmPaste:
                case WmClear:
                case WmUndo:
                    return;
            }
            base.WndProc(ref m);
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing)
            {
                _value?.Dispose();
                _value = null;
            }
            base.Dispose(disposing);
        }
    }

    /// <summary>The dialog window (English, like the control app's default language).</summary>
    internal sealed class PasswordForm : Form
    {
        private readonly PasswordPromptRequest _req;
        private readonly DateTime _deadline;
        private readonly SecurePasswordBox _box;
        private readonly SecurePasswordBox _confirm;
        /// <summary>User credentials mode only (req.OfferedUserTypes != null).</summary>
        private readonly TextBox _userBox;
        private readonly System.Collections.Generic.List<RadioButton> _typeButtons = new System.Collections.Generic.List<RadioButton>();
        private readonly bool _credentials;
        private string _userType;
        private string _userName;
        private readonly Button _ok;
        private readonly Label _hint;
        private readonly Label _caps;
        private readonly Label _countdown;
        private readonly System.Windows.Forms.Timer _timer;
        private readonly System.Windows.Forms.Timer _focusPoll;
        private readonly string _focusFile;
        private string _outcome;
        private SecureString _result;
        private PasswordPromptAnswer _answer;

        /// <summary>The window is visible (argument: it got the foreground). Raised once, on the dialog thread.</summary>
        public event Action<bool> WindowVisible;

        /// <summary>A focus request of the control app was served (argument: it got the foreground).</summary>
        public event Action<bool> FocusRequested;

        private static readonly Color Weak = SystemColors.GrayText;
        private static readonly Color Warn = Color.FromArgb(0xB0, 0x2A, 0x1E);

        public PasswordForm(PasswordPromptRequest req, TimeSpan timeout)
        {
            _req = req;
            _deadline = DateTime.UtcNow + timeout;
            Name = PasswordPrompt.FormName;
            Text = PasswordPrompt.Title;
            TopMost = true;
            ShowInTaskbar = true;
            StartPosition = FormStartPosition.CenterScreen;
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            MinimizeBox = false;
            AutoScaleMode = AutoScaleMode.Font;
            Font = new Font("Segoe UI", 9F);
            Icon = SystemIcons.Shield;
            ClientSize = new Size(520, 10);

            var layout = new TableLayoutPanel
            {
                Dock = DockStyle.Fill,
                ColumnCount = 1,
                Padding = new Padding(16, 14, 16, 12),
                AutoSize = true,
                AutoSizeMode = AutoSizeMode.GrowAndShrink,
            };
            Label L(string s, Font font = null, Color? color = null, int bottom = 6) => new Label
            {
                Text = s,
                AutoSize = true,
                MaximumSize = new Size(488, 0),
                Margin = new Padding(0, 0, 0, bottom),
                Font = font ?? Font,
                ForeColor = color ?? SystemColors.ControlText,
            };
            _credentials = req.OfferedUserTypes != null;
            layout.Controls.Add(L(req.NewPassword ? "Set a new PLC password" : _credentials ? "TIA Portal needs PLC user credentials" : "TIA Portal needs a PLC password",
                new Font("Segoe UI Semibold", 12F), null, 4));
            layout.Controls.Add(L(req.NewPassword
                ? "An operation started through tia-mcp sets a new password in TIA Portal. Only a person at this PC can type it."
                : _credentials
                ? "The PLC has user management and access control. An operation started through tia-mcp is waiting for the credentials of a user with the rights it needs. Only a person at this PC can enter them."
                : "An operation started through tia-mcp is waiting for this password. Only a person at this PC can type it.",
                null, null, 10));

            // What, for which device, why: a two-column table (grey names, values).
            var facts = new TableLayoutPanel { ColumnCount = 2, AutoSize = true, AutoSizeMode = AutoSizeMode.GrowAndShrink, Margin = new Padding(0, 0, 0, 8) };
            facts.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            facts.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            void Fact(string name, string value)
            {
                var n = L(name, null, Weak, 4);
                n.Margin = new Padding(0, 0, 12, 4);
                var v = L(value, null, null, 4);
                v.MaximumSize = new Size(380, 0);
                facts.Controls.Add(n);
                facts.Controls.Add(v);
            }
            Fact("Device", req.Device ?? "?");
            Fact(_credentials ? "Asks for" : "Password", PasswordPrompt.KindLabel(req.Kind) + " (" + req.Kind + ")");
            Fact("For", req.Reason ?? "?");
            if (!string.IsNullOrWhiteSpace(req.TiaMessage))
                Fact("TIA Portal says", Shorten(req.TiaMessage, 400));
            layout.Controls.Add(facts);

            if (req.Attempt > 1)
                layout.Controls.Add(L("Attempt " + req.Attempt + " of " + req.MaxAttempts + ": TIA Portal asked again, the previous " +
                                      (_credentials ? "credentials were" : "password was") + " not accepted.",
                    new Font(Font, FontStyle.Bold), Warn, 8));

            RadioButton preselect = null;
            if (_credentials)
            {
                // The user types the PLC offers, as radio buttons (a person must pick anonymous / none explicitly: never
                // preselected; single sign-on is shown but cannot be chosen).
                layout.Controls.Add(L("Log in as", null, null, 2));
                var group = new FlowLayoutPanel { FlowDirection = FlowDirection.TopDown, AutoSize = true, WrapContents = false, Margin = new Padding(0, 0, 0, 8) };
                foreach (var t in PasswordPrompt.UserTypeOrder)
                {
                    if (Array.IndexOf(req.OfferedUserTypes, t) < 0)
                        continue;
                    var rb = new RadioButton
                    {
                        Text = PasswordPrompt.UserTypeLabel(t),
                        Tag = t,
                        AutoSize = true,
                        MaximumSize = new Size(488, 0),
                        Enabled = UserTypes.Supported(t),
                        Margin = new Padding(0, 0, 0, 2),
                    };
                    rb.CheckedChanged += (s, e) => { if (((RadioButton)s).Checked) SelectType((string)((RadioButton)s).Tag); };
                    _typeButtons.Add(rb);
                    group.Controls.Add(rb);
                    if (preselect == null && UserTypes.NeedsPassword(t))
                        preselect = rb;
                }
                if (_typeButtons.Count == 0)
                    group.Controls.Add(L("TIA Portal offered no user type tia-mcp knows.", null, Warn, 2));
                layout.Controls.Add(group);
                layout.Controls.Add(L("User name", null, null, 2));
                _userBox = new TextBox { Name = PasswordPrompt.UserNameBoxName, Width = 320, AccessibleName = "User name", MaxLength = 128, Margin = new Padding(0, 0, 0, 8) };
                _userBox.TextChanged += (s, e) => UpdateOk();
                layout.Controls.Add(_userBox);
            }

            layout.Controls.Add(L(req.NewPassword ? "New password" : "Password", null, null, 2));
            _box = new SecurePasswordBox { Name = PasswordPrompt.PasswordBoxName, Width = 320, AccessibleName = "Password", Margin = new Padding(0, 0, 0, 8) };
            _box.ValueChanged += (s, e) => UpdateOk();
            _box.KeyUp += (s, e) => UpdateCaps();
            layout.Controls.Add(_box);
            if (req.NewPassword)
            {
                layout.Controls.Add(L("Confirm new password", null, null, 2));
                _confirm = new SecurePasswordBox { Name = PasswordPrompt.ConfirmBoxName, Width = 320, AccessibleName = "Confirm new password", Margin = new Padding(0, 0, 0, 8) };
                _confirm.ValueChanged += (s, e) => UpdateOk();
                _confirm.KeyUp += (s, e) => UpdateCaps();
                layout.Controls.Add(_confirm);
            }
            _caps = L("", null, Warn, 2);
            layout.Controls.Add(_caps);
            _hint = L("", null, Warn, 2);
            layout.Controls.Add(_hint);
            _caps.Visible = false;
            _hint.Visible = false;
            layout.Controls.Add(L(_credentials
                    ? "User name and password go only to TIA Portal, for this operation. tia-mcp does not store them, does not log them and never shows them to the agent (it only learns the user type)."
                    : "The password goes only to TIA Portal, for this operation. tia-mcp does not store it, does not log it and never shows it to the agent.",
                null, Weak, 4));
            _countdown = L("", null, Weak, 8);
            layout.Controls.Add(_countdown);

            var buttons = new FlowLayoutPanel { FlowDirection = FlowDirection.RightToLeft, AutoSize = true, Dock = DockStyle.Fill, Margin = new Padding(0) };
            var cancel = new Button { Name = PasswordPrompt.CancelName, Text = "Cancel", DialogResult = DialogResult.Cancel, AutoSize = true, MinimumSize = new Size(88, 0) };
            _ok = new Button { Name = PasswordPrompt.OkName, Text = "OK", AutoSize = true, Enabled = false, MinimumSize = new Size(88, 0) };
            _ok.Click += (s, e) => Confirm();
            cancel.Click += (s, e) => Finish(PasswordOutcomes.Cancelled);
            buttons.Controls.Add(cancel);
            buttons.Controls.Add(_ok);
            layout.Controls.Add(buttons);
            Controls.Add(layout);
            AutoSize = true;
            AutoSizeMode = AutoSizeMode.GrowAndShrink;
            AcceptButton = _ok;
            CancelButton = cancel;
            if (_credentials)
            {
                if (preselect != null)
                    preselect.Checked = true; // -> SelectType
                else
                    SelectType(null);
            }

            _timer = new System.Windows.Forms.Timer { Interval = 1000 };
            _timer.Tick += (s, e) => Tick();
            UpdateCountdown();

            // Focus requests of the control app (the user clicked the notification): a file in the status folder.
            _focusFile = PasswordPrompt.FocusRequestFile();
            _focusPoll = new System.Windows.Forms.Timer { Interval = 150 };
            _focusPoll.Tick += (s, e) => PollFocusRequest();
        }

        private static string Shorten(string s, int max) => s.Length <= max ? s : s.Substring(0, max) + "...";

        [DllImport("user32.dll")] private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
        [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr hWnd);
        [DllImport("user32.dll")] private static extern bool IsIconic(IntPtr hWnd);
        [DllImport("user32.dll")] private static extern bool SetForegroundWindow(IntPtr hWnd);
        [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] private static extern bool BringWindowToTop(IntPtr hWnd);
        [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hWnd, IntPtr pid);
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

        private const int SwShowNormal = 1;
        private const int SwRestore = 9;
        private const uint FlashwAll = 3;
        private const uint FlashwTimerNoFg = 12;

        protected override void OnShown(EventArgs e)
        {
            base.OnShown(e);
            // Windows replaces the FIRST ShowWindow of a process with the wShowWindow of its STARTUPINFO: a worker started
            // from a hidden console chain (MCP client, script) gets SW_HIDE there, and the form stays invisible although
            // WinForms thinks it is shown (seen in the first T4 run: the dialog timed out, UI Automation never saw it).
            // The second call is honoured as given.
            if (!IsWindowVisible(Handle))
                ShowWindow(Handle, SwShowNormal);
            // Polite first: the person may be typing elsewhere. TopMost keeps it above the other windows anyway; when
            // Windows keeps another window in the foreground the taskbar button flashes until it is clicked.
            var fg = TryForeground(false);
            _timer.Start();
            if (_focusFile != null)
            {
                TryDelete(_focusFile); // a request older than this window is not for it
                _focusPoll.Start();
            }
            if (_userBox != null && _userBox.Enabled)
                _userBox.Focus();
            else
                _box.Focus();
            UpdateCaps();
            try { WindowVisible?.Invoke(fg); }
            catch (Exception) { /* a notification never breaks the dialog */ }
        }

        /// <summary>Brings the window to the front. <paramref name="force"/>: the user asked for it (focus request of the
        /// control app), so the input of the current foreground thread is attached for a moment, which Windows accepts
        /// for SetForegroundWindow. Without the foreground (or when refused) the taskbar button flashes.</summary>
        private bool TryForeground(bool force)
        {
            var h = Handle;
            if (IsIconic(h))
                ShowWindow(h, SwRestore);
            if (!force)
            {
                SetForegroundWindow(h);
            }
            else
            {
                var fgThread = GetWindowThreadProcessId(GetForegroundWindow(), IntPtr.Zero);
                var me = GetCurrentThreadId();
                var attached = fgThread != 0 && fgThread != me && AttachThreadInput(me, fgThread, true);
                try
                {
                    BringWindowToTop(h);
                    SetForegroundWindow(h);
                }
                finally
                {
                    if (attached)
                        AttachThreadInput(me, fgThread, false);
                }
            }
            var ok = GetForegroundWindow() == h;
            if (ok)
            {
                Activate();
                _box?.Focus();
            }
            else
            {
                var fi = new FlashInfo { Hwnd = h, Flags = FlashwAll | FlashwTimerNoFg, Count = 0, Timeout = 0 };
                fi.Size = (uint)Marshal.SizeOf(fi);
                FlashWindowEx(ref fi);
            }
            return ok;
        }

        private void PollFocusRequest()
        {
            try
            {
                if (_focusFile == null || !System.IO.File.Exists(_focusFile))
                    return;
                TryDelete(_focusFile);
                var ok = TryForeground(true);
                FocusRequested?.Invoke(ok);
            }
            catch (Exception)
            {
                // A focus request never breaks the dialog.
            }
        }

        private static void TryDelete(string path)
        {
            try { System.IO.File.Delete(path); }
            catch (Exception) { /* the next poll retries */ }
        }

        private void UpdateCaps()
        {
            _caps.Text = IsKeyLocked(Keys.CapsLock) ? "Caps Lock is on." : "";
            _caps.Visible = _caps.Text.Length > 0;
        }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            if (_outcome == null)
                _outcome = PasswordOutcomes.Cancelled;
            _timer.Stop();
            _focusPoll.Stop();
            base.OnFormClosing(e);
            // Close() of the Application.Run form disposes it right after this: hand the result over NOW, before
            // Dispose(bool) wipes it (the first T4 repro returned outcome "entered" without a password).
            if (!e.Cancel && _answer == null)
            {
                _answer = new PasswordPromptAnswer { Outcome = _outcome };
                if (_outcome == PasswordOutcomes.Entered)
                {
                    _answer.Password = _result;
                    _answer.UserType = _userType;
                    _answer.UserName = _userName;
                }
                else
                    _result?.Dispose();
                _result = null;
                _userName = null;
            }
        }

        /// <summary>User credentials mode: the person picked a user type; enables the fields it needs.</summary>
        private void SelectType(string t)
        {
            _userType = t;
            var name = t != null && UserTypes.NeedsName(t);
            var pw = t != null && UserTypes.NeedsPassword(t);
            if (_userBox != null)
                _userBox.Enabled = name;
            _box.Enabled = pw;
            UpdateOk();
        }

        private void UpdateOk()
        {
            if (_credentials)
            {
                var t = _userType;
                var okCred = t != null && UserTypes.Supported(t) &&
                             (!UserTypes.NeedsName(t) || (_userBox != null && _userBox.Text.Trim().Length > 0)) &&
                             (!UserTypes.NeedsPassword(t) || _box.SecureLength > 0);
                _ok.Enabled = okCred;
                _hint.Text = t == null ? "Choose how to log in." : "";
                _hint.Visible = _hint.Text.Length > 0;
                return;
            }
            var ok = _box.SecureLength > 0;
            var hint = "";
            if (ok && _confirm != null)
            {
                if (_confirm.SecureLength == 0)
                    ok = false;
                else if (!PasswordPrompt.SameContent(_box.Peek(), _confirm.Peek()))
                {
                    ok = false;
                    hint = "The two passwords do not match.";
                }
            }
            _ok.Enabled = ok;
            _hint.Text = hint;
            _hint.Visible = hint.Length > 0;
        }

        private void Confirm()
        {
            UpdateOk();
            if (!_ok.Enabled)
                return;
            if (_credentials)
            {
                _userName = UserTypes.NeedsName(_userType) ? _userBox.Text.Trim() : null;
                if (UserTypes.NeedsPassword(_userType))
                    _result = _box.Take();
                else
                    _box.Take().Dispose();
                // The name leaves the text box now: nothing of it stays in the window.
                if (_userBox != null)
                    _userBox.Text = "";
            }
            else
                _result = _box.Take();
            _confirm?.Take().Dispose();
            Finish(PasswordOutcomes.Entered);
        }

        private void Finish(string outcome)
        {
            if (_outcome == null)
                _outcome = outcome;
            Close();
        }

        private void Tick()
        {
            if (DateTime.UtcNow >= _deadline)
            {
                Finish(PasswordOutcomes.TimedOut);
                return;
            }
            UpdateCountdown();
            UpdateCaps();
        }

        private void UpdateCountdown()
        {
            var left = _deadline - DateTime.UtcNow;
            if (left < TimeSpan.Zero)
                left = TimeSpan.Zero;
            _countdown.Text = string.Format(System.Globalization.CultureInfo.InvariantCulture,
                "This window closes by itself in {0}:{1:00} (same as Cancel).", (int)left.TotalMinutes, left.Seconds);
        }

        /// <summary>The outcome; the password only for <c>entered</c>. Called once, on the dialog thread, after Run.</summary>
        public PasswordPromptAnswer TakeAnswer()
        {
            var a = _answer ?? new PasswordPromptAnswer { Outcome = PasswordOutcomes.Cancelled };
            _answer = null;
            if (a.Outcome == PasswordOutcomes.Entered)
            {
                // A type without password (anonymous, none) is a valid answer only in the user credentials mode.
                var needsPassword = !_credentials || (a.UserType != null && UserTypes.NeedsPassword(a.UserType));
                if ((needsPassword && a.Password == null) || (_credentials && a.UserType == null) ||
                    (_credentials && UserTypes.NeedsName(a.UserType) && string.IsNullOrEmpty(a.UserName)))
                {
                    a.Dispose();
                    a.Outcome = PasswordOutcomes.Cancelled;
                }
            }
            return a;
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing)
            {
                _timer?.Dispose();
                _focusPoll?.Dispose();
                _result?.Dispose();
                _result = null;
                // _answer is left alone: Close() disposes the form BEFORE Ask() calls TakeAnswer().
            }
            base.Dispose(disposing);
        }
    }
}
