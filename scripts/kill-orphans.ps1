<#
.SYNOPSIS
  Stop orphan processes launched by tia-mcp tooling - and nothing else (SPEC 7.4, 8.4).
.DESCRIPTION
  Only processes RECORDED as launched by us are candidates. Records are tab-separated lines
      kind  pid  start_utc_ticks  owner_pid  owner_start_utc_ticks  launcher  recorded_utc
  written by Worker.V21 (session.launch) and Tools.Fixtures.V21 into
      %LOCALAPPDATA%\tia-mcp\launched-pids.txt   (always)
      tmp\<run-id>\pids.txt                      (T3 runs: TIA_MCP_PID_FILE / --pid-file)
  A record matches a running process only if pid AND start time agree (+-1 s), so a reused pid is never
  touched; a record without a start time is never acted on. A process whose name is not the expected one
  (TIA: Siemens.Automation.Portal; owners: Worker.Vxx, Tools.Fixtures.Vxx) is reported and left alone.

  -RunId <id>   the run is over: every live recorded TIA of tmp\<id>\pids.txt is an orphan, and so is its
                owner (worker / fixture tool) if still alive. PIDs listed in tmp\<id>\pre-pids.txt (TIA
                instances that were running before the run started, written by t3.ps1) are never killed.
  (no RunId)    global file only: a live recorded TIA is an orphan only if its owner process is gone
                (a TIA still owned by a live worker belongs to a running session and is left alone).
  Dead entries are pruned from the global file. -DryRun reports without killing.
  Last output line: "ORPHANS found=<n> killed=<n> failed=<n> skipped=<n>". Exit 0 unless a kill failed (1).
  Windows PowerShell 5.1, ASCII only.
.EXAMPLE
  scripts/kill-orphans.ps1 -RunId 20261208-101500-abcdef
  scripts/kill-orphans.ps1 -DryRun
#>
[CmdletBinding()]
param(
    [string]$RunId = '',
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$globalFile = Join-Path $env:LOCALAPPDATA 'tia-mcp\launched-pids.txt'
$tiaNames = @('Siemens.Automation.Portal')
$ownerNames = @('Worker.V21', 'Worker.V20', 'Worker.V19', 'Tools.Fixtures.V21', 'Tools.Fixtures.V20', 'Tools.Fixtures.V19')
$tolerance = [long]10000000  # 1 s in ticks

function Read-Records([string]$Path) {
    $list = @()
    if (-not (Test-Path -LiteralPath $Path)) { return $list }
    foreach ($line in [IO.File]::ReadAllLines($Path)) {
        $f = $line.Split("`t")
        if ($f.Count -lt 6) { continue }
        $pidV = 0; $startV = [long]0; $ownerV = 0; $ownerStartV = [long]0
        if (-not [int]::TryParse($f[1], [ref]$pidV)) { continue }
        [void][long]::TryParse($f[2], [ref]$startV)
        [void][int]::TryParse($f[3], [ref]$ownerV)
        [void][long]::TryParse($f[4], [ref]$ownerStartV)
        $list += [pscustomobject]@{ kind = $f[0]; pid = $pidV; start = $startV; owner = $ownerV; owner_start = $ownerStartV; launcher = $f[5]; line = $line }
    }
    return $list
}

# The live process with this pid AND start time, or $null.
function Get-Matching([int]$ProcId, [long]$StartTicks) {
    if ($ProcId -le 0 -or $StartTicks -le 0) { return $null }
    $p = Get-Process -Id $ProcId -ErrorAction SilentlyContinue
    if (-not $p) { return $null }
    try { $t = $p.StartTime.ToUniversalTime().Ticks } catch { return $null }
    if ([math]::Abs($t - $StartTicks) -gt $tolerance) { return $null }
    return $p
}

$protected = @{}
$records = @()
if ($RunId) {
    if ($RunId -notmatch '^[A-Za-z0-9._-]+$') { Write-Output "kill-orphans: invalid run id '$RunId'"; exit 1 }
    $runDir = Join-Path $repo (Join-Path 'tmp' $RunId)
    $records = @(Read-Records (Join-Path $runDir 'pids.txt'))
    $pre = Join-Path $runDir 'pre-pids.txt'
    if (Test-Path -LiteralPath $pre) {
        foreach ($l in [IO.File]::ReadAllLines($pre)) { $n = 0; if ([int]::TryParse($l.Trim(), [ref]$n)) { $protected[$n] = $true } }
    }
    Write-Output ("kill-orphans: run {0}: {1} record(s), {2} protected pre-existing TIA pid(s)" -f $RunId, $records.Count, $protected.Count)
} else {
    $records = @(Read-Records $globalFile)
    Write-Output ("kill-orphans: global pid log: {0} record(s)" -f $records.Count)
}

$found = 0; $killed = 0; $failed = 0; $skipped = 0
$done = @{}
function Stop-Recorded($Proc, [string]$What, [string[]]$Names) {
    if ($script:done.ContainsKey($Proc.Id)) { return }
    $script:done[$Proc.Id] = $true
    $script:found++
    if ($Names -notcontains $Proc.ProcessName) {
        Write-Output ("  SKIP {0} pid {1}: unexpected process name '{2}' - not killed" -f $What, $Proc.Id, $Proc.ProcessName)
        $script:skipped++
        return
    }
    if ($DryRun) { Write-Output ("  WOULD KILL {0} pid {1} ({2})" -f $What, $Proc.Id, $Proc.ProcessName); return }
    try {
        Stop-Process -Id $Proc.Id -Force -ErrorAction Stop
        [void]$Proc.WaitForExit(30000)
        Write-Output ("  KILLED {0} pid {1} ({2})" -f $What, $Proc.Id, $Proc.ProcessName)
        $script:killed++
    } catch {
        Write-Output ("  FAILED to kill {0} pid {1}: {2}" -f $What, $Proc.Id, $_.Exception.Message)
        $script:failed++
    }
}

foreach ($r in $records) {
    if ($r.kind -ne 'tia') { continue }
    if ($protected.ContainsKey($r.pid)) {
        Write-Output ("  KEEP tia pid {0}: was running before the run started" -f $r.pid)
        continue
    }
    $tia = Get-Matching $r.pid $r.start
    $owner = Get-Matching $r.owner $r.owner_start
    if ($RunId) {
        if ($owner -and -not $protected.ContainsKey($owner.Id)) { Stop-Recorded $owner ("owner of tia " + $r.pid) $ownerNames }
        if ($tia) { Stop-Recorded $tia ("tia (" + $r.launcher + ")") $tiaNames }
    } elseif ($tia) {
        if ($owner) {
            Write-Output ("  KEEP tia pid {0}: owner pid {1} ({2}) is alive" -f $r.pid, $owner.Id, $r.launcher)
        } else {
            Stop-Recorded $tia ("orphan tia (" + $r.launcher + ")") $tiaNames
        }
    }
}

# Prune the global log: keep records whose TIA is still alive (and was not just killed).
if ((-not $DryRun) -and (Test-Path -LiteralPath $globalFile)) {
    try {
        $keep = @()
        foreach ($r in @(Read-Records $globalFile)) {
            $alive = Get-Matching $r.pid $r.start
            if ($alive) { $keep += $r.line }
        }
        [IO.File]::WriteAllText($globalFile, $(if ($keep.Count -gt 0) { ($keep -join "`r`n") + "`r`n" } else { '' }), (New-Object Text.UTF8Encoding $false))
    } catch {
        Write-Output ("kill-orphans: could not prune {0}: {1}" -f $globalFile, $_.Exception.Message)
    }
}

Write-Output ("ORPHANS found={0} killed={1} failed={2} skipped={3}" -f $found, $killed, $failed, $skipped)
if ($failed -gt 0) { exit 1 }
exit 0
