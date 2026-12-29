<#
.SYNOPSIS
  Read-only UI Automation watcher for the visible T3 runs (ADR-0018): records what the TIA Portal instances a
  run launched show on screen.
.DESCRIPTION
  Never clicks, types or changes focus: it only reads the UI Automation tree. Every -IntervalS seconds, for
  every Siemens.Automation.Portal process whose pid is NOT in -PrePidFile (instances running before the run are
  never looked at), it writes to -OutFile (ASCII, one line per observation):
    window <pid> <seconds> <name> every top-level window of the process (more than the main window = a dialog)
    match <pid> <seconds> <name> an element of the main window whose name (or help text) contains -Needle (e.g.
                                 the title of the block editor of T3S_Show, an undo entry "tia-mcp: ...")
    dialog <pid> <seconds> <window> | <name>  with -ScanDialogs: every named element of a further top-level window (a
                                 dialog, e.g. the Openness exclusive access dialog and its text)
    scan <pid> <elements> <ms>   size and duration of one scan
    foreground <pid> <ms> <process> run_tia=<bool>  the foreground window changed (sampled every 250 ms; run_tia =
                                 it belongs to a TIA Portal the run launched)
  Stops after -Seconds or when -StopFile exists. Windows PowerShell 5.1.
.EXAMPLE
  scripts/ui-watch.ps1 -PrePidFile tmp\run\pre-pids.txt -Needle T3S_Show -OutFile artifacts\runs\x\ui-watch.log
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$PrePidFile,
    [Parameter(Mandatory = $true)][string]$Needle,
    [Parameter(Mandatory = $true)][string]$OutFile,
    [int]$Seconds = 900,
    [int]$IntervalS = 4,
    # Also scan the elements of further top-level windows (dialogs) for -Needle (ADR-0020: exclusive access text).
    [switch]$ScanDialogs,
    [string]$StopFile = ''
)

$ErrorActionPreference = 'Continue'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$A = [System.Windows.Automation.AutomationElement]
$TS = [System.Windows.Automation.TreeScope]

$pre = @{}
foreach ($l in (Get-Content -LiteralPath $PrePidFile -ErrorAction SilentlyContinue)) {
    $n = 0; if ([int]::TryParse($l.Trim(), [ref]$n)) { $pre[$n] = $true }
}
$start = Get-Date
$seenWindows = @{}
$seenMatches = @{}
function Write-Line([string]$s) { Add-Content -LiteralPath $OutFile -Value $s -Encoding ASCII }
# -Needle may list alternatives separated by '|' (e.g. 'tia-mcp|Undo').
$needles = @($Needle.Split('|') | Where-Object { $_ })
function Test-Needle([string]$s) {
    if (-not $s) { return $false }
    foreach ($n in $needles) { if ($s.IndexOf($n, [StringComparison]::OrdinalIgnoreCase) -ge 0) { return $true } }
    return $false
}

# The foreground window (ADR-0018 amendment 2026-12-15: does TIA come to the front after show_in_editor?). Read-only:
# GetForegroundWindow / GetWindowThreadProcessId never change anything. Sampled every 250 ms between the scans.
Add-Type -Namespace TiaMcpWatch -Name Fg -MemberDefinition @'
[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint pid);
'@
$lastFg = ''
function Write-Foreground {
    $h = [TiaMcpWatch.Fg]::GetForegroundWindow()
    [uint32]$fgPid = 0
    if ($h -ne [IntPtr]::Zero) { [void][TiaMcpWatch.Fg]::GetWindowThreadProcessId($h, [ref]$fgPid) }
    $name = ''
    try { $name = (Get-Process -Id $fgPid -ErrorAction Stop).ProcessName } catch { }
    $key = "$fgPid|$h"
    if ($key -ne $script:lastFg) {
        $script:lastFg = $key
        $ms = [int]((Get-Date) - $start).TotalMilliseconds
        $run = ($name -eq 'Siemens.Automation.Portal' -and -not $pre.ContainsKey([int]$fgPid))
        Write-Line ("foreground {0} {1} {2} run_tia={3}" -f $fgPid, $ms, $name, $run)
    }
}

while (((Get-Date) - $start).TotalSeconds -lt $Seconds) {
    if ($StopFile -and (Test-Path -LiteralPath $StopFile)) { break }
    Write-Foreground
    foreach ($p in @(Get-Process -Name 'Siemens.Automation.Portal' -ErrorAction SilentlyContinue)) {
        if ($pre.ContainsKey($p.Id)) { continue }
        $t = [int]((Get-Date) - $start).TotalSeconds
        try {
            $cond = New-Object System.Windows.Automation.PropertyCondition($A::ProcessIdProperty, $p.Id)
            $tops = $A::RootElement.FindAll($TS::Children, $cond)
            foreach ($w in $tops) {
                $key = "$($p.Id)|$($w.Current.Name)"
                if (-not $seenWindows.ContainsKey($key)) {
                    $seenWindows[$key] = $true
                    Write-Line ("window {0} {1} {2}" -f $p.Id, $t, $w.Current.Name)
                }
                if ($ScanDialogs -and $w.Current.NativeWindowHandle -ne [int]$p.MainWindowHandle) {
                    # A dialog is small: every named element is logged once (e.g. the exclusive access text).
                    foreach ($e in $w.FindAll($TS::Descendants, [System.Windows.Automation.Condition]::TrueCondition)) {
                        $name = ''
                        try { $name = $e.Current.Name } catch { continue }
                        if ($name) {
                            $dkey = "d|$($p.Id)|$name"
                            if (-not $seenMatches.ContainsKey($dkey)) {
                                $seenMatches[$dkey] = $true
                                Write-Line ("dialog {0} {1} {2} | {3}" -f $p.Id, $t, $w.Current.Name, $name)
                            }
                        }
                    }
                }
            }
            if ($p.MainWindowHandle -ne [IntPtr]::Zero) {
                $sw = [Diagnostics.Stopwatch]::StartNew()
                $main = $A::FromHandle($p.MainWindowHandle)
                $all = $main.FindAll($TS::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
                foreach ($e in $all) {
                    $name = ''
                    try { $name = $e.Current.Name } catch { continue }
                    if (-not (Test-Needle $name)) {
                        $help = ''
                        try { $help = $e.Current.HelpText } catch { }
                        if (Test-Needle $help) { $name = "$name [help: $help]" }
                    }
                    if (Test-Needle $name) {
                        $key = "$($p.Id)|$name"
                        if (-not $seenMatches.ContainsKey($key)) {
                            $seenMatches[$key] = $true
                            Write-Line ("match {0} {1} {2}" -f $p.Id, $t, $name)
                        }
                    }
                }
                Write-Line ("scan {0} {1} {2}" -f $p.Id, $all.Count, $sw.ElapsedMilliseconds)
            }
        } catch {
            Write-Line ("error {0} {1} {2}" -f $p.Id, $t, $_.Exception.Message)
        }
    }
    $until = (Get-Date).AddSeconds($IntervalS)
    while ((Get-Date) -lt $until) {
        Write-Foreground
        Start-Sleep -Milliseconds 250
    }
}
Write-Line 'end'
