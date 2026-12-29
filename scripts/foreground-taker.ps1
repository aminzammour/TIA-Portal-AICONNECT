<#
.SYNOPSIS
  Puts a small window of its OWN in the foreground once the TIA Portal a visible T3 run launched has opened its project,
  so that the run can measure whether show_in_editor brings TIA Portal to the front (ADR-0018 amendment 2026-12-15).
.DESCRIPTION
  Used by scripts/t3-ui.ps1 -Scenario show. Never touches a TIA Portal window: it only reads the main window title of
  the Siemens.Automation.Portal processes NOT in -PrePidFile (instances running before the run are never looked at) and,
  when one shows -TitleNeedle (the project is open), waits -DelayMs and activates its own form (AttachThreadInput +
  SetForegroundWindow, the technique of the password window). Writes to -OutFile (ASCII):
    taken <ms> <foreground pid after the attempt> <own pid> ok=<bool>
  The form stays open (not topmost, small, bottom right) until -StopFile exists or -Seconds pass, so it never hands
  the foreground back by closing during the run. Windows PowerShell 5.1.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$PrePidFile,
    [Parameter(Mandatory = $true)][string]$TitleNeedle,
    [Parameter(Mandatory = $true)][string]$OutFile,
    [string]$StopFile = '',
    [int]$DelayMs = 1500,
    [int]$Seconds = 1800
)

$ErrorActionPreference = 'Continue'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -Namespace TiaMcpTaker -Name W -MemberDefinition @'
[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint pid);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, System.IntPtr pid);
[DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool attach);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(System.IntPtr h);
[DllImport("user32.dll")] public static extern bool BringWindowToTop(System.IntPtr h);
[DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
[DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr h, int cmd);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr h);
'@

$pre = @{}
foreach ($l in (Get-Content -LiteralPath $PrePidFile -ErrorAction SilentlyContinue)) {
    $n = 0; if ([int]::TryParse($l.Trim(), [ref]$n)) { $pre[$n] = $true }
}
$start = Get-Date
function Write-Line([string]$s) { Add-Content -LiteralPath $OutFile -Value $s -Encoding ASCII }

# 1. wait until a TIA Portal of the run shows the project in its main window title.
$found = $false
while (((Get-Date) - $start).TotalSeconds -lt $Seconds) {
    if ($StopFile -and (Test-Path -LiteralPath $StopFile)) { break }
    foreach ($p in @(Get-Process -Name 'Siemens.Automation.Portal' -ErrorAction SilentlyContinue)) {
        if ($pre.ContainsKey($p.Id)) { continue }
        if ($p.MainWindowTitle -and $p.MainWindowTitle.IndexOf($TitleNeedle, [StringComparison]::OrdinalIgnoreCase) -ge 0) { $found = $true }
    }
    if ($found) { break }
    Start-Sleep -Milliseconds 250
}
if (-not $found) { Write-Line 'not_found'; exit 0 }
Start-Sleep -Milliseconds $DelayMs

# 2. own small form, activated.
$form = New-Object System.Windows.Forms.Form
$form.Text = 'tia-mcp foreground probe (T3)'
$form.Width = 320; $form.Height = 90
$form.StartPosition = 'Manual'
$wa = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$form.Left = $wa.Right - 330; $form.Top = $wa.Bottom - 100
$form.ShowInTaskbar = $true
$form.Show()
[System.Windows.Forms.Application]::DoEvents()
$h = $form.Handle
# Started hidden: Windows replaces the first ShowWindow of the process with SW_HIDE (STARTUPINFO); the second counts.
if (-not [TiaMcpTaker.W]::IsWindowVisible($h)) { [void][TiaMcpTaker.W]::ShowWindow($h, 1) }
$fgThread = [TiaMcpTaker.W]::GetWindowThreadProcessId([TiaMcpTaker.W]::GetForegroundWindow(), [IntPtr]::Zero)
$me = [TiaMcpTaker.W]::GetCurrentThreadId()
$attached = $false
if ($fgThread -ne 0 -and $fgThread -ne $me) { $attached = [TiaMcpTaker.W]::AttachThreadInput($me, $fgThread, $true) }
[void][TiaMcpTaker.W]::BringWindowToTop($h)
[void][TiaMcpTaker.W]::SetForegroundWindow($h)
if ($attached) { [void][TiaMcpTaker.W]::AttachThreadInput($me, $fgThread, $false) }
$form.Activate()
[System.Windows.Forms.Application]::DoEvents()
Start-Sleep -Milliseconds 300
[uint32]$fgPid = 0
[void][TiaMcpTaker.W]::GetWindowThreadProcessId([TiaMcpTaker.W]::GetForegroundWindow(), [ref]$fgPid)
Write-Line ("taken {0} {1} {2} ok={3}" -f [int]((Get-Date) - $start).TotalMilliseconds, $fgPid, $PID, ($fgPid -eq $PID))

# 3. keep it open until the run ends (closing it would hand the foreground to another window mid-run).
while (((Get-Date) - $start).TotalSeconds -lt $Seconds) {
    if ($StopFile -and (Test-Path -LiteralPath $StopFile)) { break }
    [System.Windows.Forms.Application]::DoEvents()
    Start-Sleep -Milliseconds 200
}
$form.Close()
Write-Line 'end'
