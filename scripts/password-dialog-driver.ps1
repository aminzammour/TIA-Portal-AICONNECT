<#
.SYNOPSIS
  T4 helper (ADR-0023): answers the tia-mcp password dialog of the worker like a person, through window messages.
.DESCRIPTION
  Only OUR dialog is touched: a visible top-level window whose title starts with "tia-mcp" and ends with
  "Password requested by TIA Portal" (Handlers\PasswordDialog.cs, PasswordPrompt.Title; the Italian title of older
  builds, "password richiesta da TIA Portal", is accepted too), with -ProcessId only of that process. Siemens dialogs
  are never automated. Started by scripts\t4.ps1 -Scenario password before the scenario runs.
  Why window messages and not UI Automation: the managed UIA client sees the WinForms controls of the worker only as
  anonymous panes (AutomationId = window handle, no Edit/Button types), so the first T4 run never found the dialog.
  Here the child windows are found by class (WindowsForms10.EDIT / .BUTTON / .STATIC), the password goes in with
  WM_SETTEXT (the SecurePasswordBox reads it character by character into its SecureString, like typed text), buttons
  are pressed with BM_CLICK.
  The test password comes ONLY from the environment variable TIA_MCP_T4_DIALOG_SECRET of this process (t4.ps1 generates
  it at run time and sets it for this child process only); it is never written anywhere, and the log never contains it.
  -Plan: one action per dialog that appears, in order: "fill" (put the password into every password field, press OK),
  "user" / "global" / "pwonly" / "anonymous" / "none" (user credentials dialog, ADR-0023 amendment 2026-12-11: pick that
  user type, put the FAKE user name of TIA_MCP_T4_DIALOG_USER into the user name field and the password into the
  password field, press OK)
  or "cancel" (press Cancel / Annulla). Dialogs beyond the plan are cancelled. The script ends when -StopFile exists or after
  -TimeoutMinutes. Log lines: dialog number, the dialog's visible labels (device, kind, reason; no secret), the action
  and whether the OK button was enabled. Windows PowerShell 5.1, ASCII.
.EXAMPLE
  (from t4.ps1) powershell -File scripts\password-dialog-driver.ps1 -Plan fill,cancel,fill -LogFile x.log -StopFile x.stop
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string[]]$Plan,
    [Parameter(Mandatory = $true)][string]$LogFile,
    [Parameter(Mandatory = $true)][string]$StopFile,
    [int]$TimeoutMinutes = 60,
    # Only dialogs of this process (0 = any process). t4.ps1 / password-dialog-check.ps1 pass the worker / harness pid
    # so that two runs on the same desktop never answer each other's dialog.
    [int]$ProcessId = 0
)

$ErrorActionPreference = 'Stop'

$secret = $env:TIA_MCP_T4_DIALOG_SECRET
Remove-Item Env:\TIA_MCP_T4_DIALOG_SECRET -ErrorAction SilentlyContinue
# ADR-0023 amendment 2026-12-11: a FAKE test user name for the user credentials dialog (not a real account; never logged
# either: the check scripts search every output for it).
$userName = $env:TIA_MCP_T4_DIALOG_USER
Remove-Item Env:\TIA_MCP_T4_DIALOG_USER -ErrorAction SilentlyContinue
# Plan actions of the user credentials dialog -> start of the radio button text of the user type (PasswordDialog.cs UserTypeLabel).
$userTypeLabels = @{ user = 'Project user'; global = 'Global user'; pwonly = 'Access level password'; anonymous = 'Anonymous user'; none = 'No legitimation' }
$plan = @($Plan | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim().ToLowerInvariant() } | Where-Object { $_ })

function Write-Log([string]$Line) {
    Add-Content -LiteralPath $LogFile -Value ((Get-Date).ToString('s') + ' ' + $Line) -Encoding ASCII
}

if (-not $secret) { Write-Log 'ERROR no test password in the environment'; exit 1 }
foreach ($a in $plan) { if ($a -ne 'fill' -and $a -ne 'cancel' -and -not $userTypeLabels.ContainsKey($a)) { Write-Log "ERROR unknown plan action '$a'"; exit 1 } }

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class TiaMcpDialogWin32
{
    public sealed class Child
    {
        public IntPtr Handle;
        public string Class;
        public string Text;
        public int Top;
        public int Left;
        public bool Enabled;
        public bool IsPassword;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RECT { public int Left, Top, Right, Bottom; }

    private delegate bool EnumProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumProc cb, IntPtr lParam);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
    [DllImport("user32.dll")] private static extern bool EnumChildWindows(IntPtr parent, EnumProc cb, IntPtr lParam);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] private static extern bool IsWindowEnabled(IntPtr hWnd);
    [DllImport("user32.dll")] private static extern int GetWindowLong(IntPtr hWnd, int index);
    private const int GwlStyle = -16, EsPassword = 0x0020;
    [DllImport("user32.dll")] private static extern bool IsWindow(IntPtr hWnd);
    [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr hWnd, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr SendMessage(IntPtr hWnd, int msg, IntPtr w, StringBuilder l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr SendMessage(IntPtr hWnd, int msg, IntPtr w, string l);
    [DllImport("user32.dll")] private static extern IntPtr SendMessage(IntPtr hWnd, int msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] private static extern bool PostMessage(IntPtr hWnd, int msg, IntPtr w, IntPtr l);

    private const int WmSetText = 0x000C, WmGetText = 0x000D, WmGetTextLength = 0x000E, BmClick = 0x00F5;

    private static string ClassOf(IntPtr h)
    {
        var sb = new StringBuilder(256);
        GetClassName(h, sb, sb.Capacity);
        return sb.ToString();
    }

    // WM_GETTEXT is marshalled across processes (GetWindowText is not, for controls of another process).
    public static string TextOf(IntPtr h)
    {
        var n = SendMessage(h, WmGetTextLength, IntPtr.Zero, IntPtr.Zero).ToInt32();
        if (n <= 0) return "";
        var sb = new StringBuilder(n + 1);
        SendMessage(h, WmGetText, (IntPtr)(n + 1), sb);
        return sb.ToString();
    }

    /// <summary>Visible top-level windows of the tia-mcp password dialog (title prefix + one of the suffixes, WinForms
    /// class), of process <c>onlyPid</c> unless it is 0.</summary>
    public static List<IntPtr> FindDialogs(string prefix, string[] suffixes, uint onlyPid)
    {
        var found = new List<IntPtr>();
        EnumWindows((h, l) =>
        {
            if (!IsWindowVisible(h)) return true;
            if (!ClassOf(h).StartsWith("WindowsForms10.Window", StringComparison.Ordinal)) return true;
            var t = TextOf(h);
            uint pid;
            GetWindowThreadProcessId(h, out pid);
            if (onlyPid != 0 && pid != onlyPid) return true;
            if (!t.StartsWith(prefix, StringComparison.Ordinal)) return true;
            foreach (var suffix in suffixes)
                if (t.EndsWith(suffix, StringComparison.Ordinal)) { found.Add(h); break; }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    /// <summary>Child windows of a class kind (EDIT, BUTTON, STATIC), top to bottom, left to right. Edit texts are
    /// never read (they only hold mask characters anyway).</summary>
    public static List<Child> Children(IntPtr dialog, string kind)
    {
        var list = new List<Child>();
        var marker = "." + kind + ".";
        EnumChildWindows(dialog, (h, l) =>
        {
            var c = ClassOf(h);
            if (c.IndexOf(marker, StringComparison.Ordinal) < 0 || !IsWindowVisible(h)) return true;
            RECT r;
            GetWindowRect(h, out r);
            list.Add(new Child { Handle = h, Class = c, Text = kind == "EDIT" ? "" : TextOf(h), Top = r.Top, Left = r.Left, Enabled = IsWindowEnabled(h),
                IsPassword = kind == "EDIT" && (GetWindowLong(h, GwlStyle) & EsPassword) != 0 });
            return true;
        }, IntPtr.Zero);
        list.Sort((a, b) => a.Top != b.Top ? a.Top.CompareTo(b.Top) : a.Left.CompareTo(b.Left));
        return list;
    }

    public static void SetText(IntPtr h, string text) { SendMessage(h, WmSetText, IntPtr.Zero, text); }
    public static bool Enabled(IntPtr h) { return IsWindowEnabled(h); }
    public static bool Exists(IntPtr h) { return IsWindow(h); }
    // Posted: the click handler closes the dialog, a SendMessage would wait for that.
    public static void Click(IntPtr h) { PostMessage(h, BmClick, IntPtr.Zero, IntPtr.Zero); }
}
'@

$titlePrefix = 'tia-mcp'
# English title since 2026-12-10; the Italian one of the first version is still accepted (older worker builds).
$titleSuffixes = [string[]]@('Password requested by TIA Portal', 'password richiesta da TIA Portal')
$cancelTexts = @('Cancel', 'Annulla')
Write-Log ('driver started, plan: ' + ($plan -join ',') + $(if ($ProcessId) { ", process $ProcessId only" } else { '' }))

function Find-Button([IntPtr]$Dialog, [string]$Text) {
    foreach ($b in [TiaMcpDialogWin32]::Children($Dialog, 'BUTTON')) { if ($b.Text -eq $Text) { return $b } }
    return $null
}

function Find-Cancel([IntPtr]$Dialog) {
    foreach ($t in $cancelTexts) { $b = Find-Button $Dialog $t; if ($null -ne $b) { return $t } }
    return 'Cancel'
    return $null
}

function Press([IntPtr]$Dialog, [string]$Text) {
    $b = Find-Button $Dialog $Text
    if ($null -eq $b) { return "button '$Text' not found" }
    [TiaMcpDialogWin32]::Click($b.Handle)
    for ($i = 0; $i -lt 20 -and [TiaMcpDialogWin32]::Exists($Dialog); $i++) { Start-Sleep -Milliseconds 250 }
    if ([TiaMcpDialogWin32]::Exists($Dialog)) { return "'$Text' pressed, the dialog is still open" }
    return "'$Text' pressed, dialog closed"
}

$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
$seen = @{}
$n = 0
while ((Get-Date) -lt $deadline -and -not (Test-Path -LiteralPath $StopFile)) {
    $dlg = $null
    try {
        foreach ($h in [TiaMcpDialogWin32]::FindDialogs($titlePrefix, $titleSuffixes, [uint32]$ProcessId)) {
            if (-not $seen.ContainsKey([int64]$h)) { $dlg = $h; break }
        }
    } catch { $dlg = $null }
    if ($null -eq $dlg) { Start-Sleep -Milliseconds 500; continue }
    $seen[[int64]$dlg] = $true
    $n++
    $action = if ($n -le $plan.Count) { $plan[$n - 1] } else { 'cancel' }
    Start-Sleep -Milliseconds 700
    try {
        $labels = @()
        foreach ($t in [TiaMcpDialogWin32]::Children($dlg, 'STATIC')) {
            $s = $t.Text
            # Device, kind, reason, attempt: Italian labels hold name and value ("Dispositivo: ..."), the English
            # dialog has name and value in two labels (a table), so the value labels are logged too. The dialog never
            # shows a password, so no label can contain one.
            $wanted = $s -and ($s.StartsWith('Dispositivo') -or $s.StartsWith('Tipo di password') -or $s.StartsWith('Motivo') -or
                $s.StartsWith('Tentativo') -or $s.StartsWith('Attempt') -or $s.StartsWith('PLC') -or $s.Contains('(') -or $s.StartsWith('download'))
            if ($wanted) {
                if ($s.Length -gt 100) { $s = $s.Substring(0, 100) + '...' }
                $labels += (($s.ToCharArray() | ForEach-Object { if ([int]$_ -lt 128) { $_ } else { '?' } }) -join '')
            }
        }
        Write-Log ("dialog #{0}: {1}; action {2}" -f $n, ($labels -join ' | '), $action)
        $radio = $null
        if ($action -ne 'fill' -and $action -ne 'cancel') {
            # User credentials dialog (ADR-0023 amendment 2026-12-11): pick the user type by its radio button text.
            $want = $userTypeLabels[$action]
            foreach ($b in [TiaMcpDialogWin32]::Children($dlg, 'BUTTON')) { if ($b.Text.StartsWith($want)) { $radio = $b; break } }
            if ($null -eq $radio) {
                Write-Log ("dialog #{0}: no user type '{1}' offered: {2}" -f $n, $want, (Press $dlg (Find-Cancel $dlg)))
                continue
            }
            [TiaMcpDialogWin32]::Click($radio.Handle)
            Start-Sleep -Milliseconds 300
            Write-Log ("dialog #{0}: user type '{1}' chosen" -f $n, $want)
        }
        if ($action -eq 'cancel') {
            Write-Log ("dialog #{0}: {1}" -f $n, (Press $dlg (Find-Cancel $dlg)))
        } else {
            $edits = [TiaMcpDialogWin32]::Children($dlg, 'EDIT')
            $pw = 0; $names = 0
            foreach ($e in $edits) {
                if (-not $e.Enabled) { continue }
                # Password boxes have ES_PASSWORD; the user name box is a plain edit: it gets the test user name, never the password.
                if ($e.IsPassword) { [TiaMcpDialogWin32]::SetText($e.Handle, $secret); $pw++ }
                elseif ($userName) { [TiaMcpDialogWin32]::SetText($e.Handle, $userName); $names++ }
            }
            Start-Sleep -Milliseconds 300
            $ok = Find-Button $dlg 'OK'
            $enabled = ($null -ne $ok) -and [TiaMcpDialogWin32]::Enabled($ok.Handle)
            Write-Log ("dialog #{0}: password put into {1} field(s), user name into {2}; OK enabled: {3}" -f $n, $pw, $names, $enabled)
            if ($enabled) {
                Write-Log ("dialog #{0}: {1}" -f $n, (Press $dlg 'OK'))
            } else {
                Write-Log ("dialog #{0}: OK stayed disabled: {1}" -f $n, (Press $dlg (Find-Cancel $dlg)))
            }
        }
    } catch {
        Write-Log ("dialog #{0}: ERROR {1}" -f $n, $_.Exception.GetType().Name)
    }
}
$secret = $null
$userName = $null
Write-Log ("driver stopped after {0} dialog(s)" -f $n)
exit 0
