<#
.SYNOPSIS
  Visible-mode T3 run (ADR-0008): tests\scenarios\t3-write.yaml with TIA Portal WITH its user interface.
.DESCRIPTION
  NOT part of the default T3 (scripts/t3.ps1): it opens TIA Portal windows on the user's desktop, so warn the
  user before running it and do not run it while another job uses TIA.
  Steps (logs in artifacts\runs\<run-id>\):
    1. Needs the fixture project (.tia-fixtures\<Version>\, built by make-fixtures.ps1 / t3.ps1) and the
       installed worker (%LOCALAPPDATA%\tia-mcp\workers\<Version>\, install-worker.ps1); exits 2 if missing.
    2. Snapshots running TIA Portal pids (tmp\<run-id>\pre-pids.txt: never killed), copies the fixture project
       to tmp\<run-id>\write\.
    3. tia-mcp e2e tests\scenarios\t3-write.yaml --ui --mode edit --worker <installed exe>
       --project <copy>\<project file> --allowed-root tmp\<run-id>\write
       (--ui forces ui:true on every tia_session launch step: the original and then the working copy are
       opened in the visible TIA; promote/discard reopen the original there).
    4. Waits up to 120 s for the TIA it launched to exit, then kill-orphans.ps1 -RunId (only what this run
       launched); removes tmp\<run-id>\ unless -KeepTmp.
  Last line: "t3-ui: write-ui-<Version> = pass|fail (...)". Exit 0 = scenario passed and nothing was left
  running. Windows PowerShell 5.1, ASCII.
  -Scenario show: the scenario sets ui itself (UI part, then a headless part), so no --ui; during the run
  scripts\ui-watch.ps1 watches the TIA instances the run launched, read-only with UI Automation (never the
  pre-existing ones), and logs their top-level windows (a dialog = an extra window) and every element whose
  name contains T3S_Show (the block editor opened automatically after the LAD write). Extra last line:
  "t3-ui: ui-watch = editor_seen|editor_not_seen; windows: ...".
  -Scenario direct (ADR-0020): tests\scenarios\t3-direct.yaml with --ui (edit strategy direct); ui-watch.ps1 reads every
  1 s, read-only, the elements whose name or help text contains "tia-mcp" in the main window and in dialogs (the
  exclusive access dialog of a write, undo entries). Extra last line: "t3-ui: ui-watch = tia_mcp_text_seen=...; texts: ...".
.EXAMPLE
  scripts/t3-ui.ps1 -Version V21
  scripts/t3-ui.ps1 -Version V21 -Scenario show
  scripts/t3-ui.ps1 -Version V21 -Scenario direct
#>
[CmdletBinding()]
param(
    [ValidateSet('V21', 'V20', 'V19')]
    [string]$Version = 'V21',
    [ValidateSet('write', 'show', 'direct')]
    [string]$Scenario = 'write',
    [string]$RunId = '',
    [switch]$KeepTmp
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
[Environment]::CurrentDirectory = $repo
. (Join-Path $PSScriptRoot 'env.ps1')

if (-not $RunId) { $RunId = (Get-Date).ToString('yyyyMMdd-HHmmss') + '-ui' + [guid]::NewGuid().ToString('N').Substring(0, 4) }
if ($RunId -notmatch '^[A-Za-z0-9._-]+$') { Write-Output "t3-ui: invalid run id '$RunId'"; exit 1 }
$checkId = "$Scenario-ui-$Version"
$relRunDir = "artifacts/runs/$RunId"
$runDir = Join-Path $repo ($relRunDir.Replace('/', '\'))
$tmpRoot = Join-Path $repo 'tmp'
$tmpDir = Join-Path $tmpRoot $RunId

# 1. prerequisites (built by t3.ps1; this script never launches the fixture tool or installs anything).
$fixDir = Join-Path $repo ".tia-fixtures\$Version"
$manifestPath = Join-Path $fixDir 'fixtures.manifest.json'
$workerExe = Join-Path $env:LOCALAPPDATA "tia-mcp\workers\$Version\Worker.$Version.exe"
if (-not (Test-Path -LiteralPath $manifestPath)) { Write-Output "t3-ui: no fixture project ($manifestPath); run scripts/t3.ps1 -Version $Version first"; exit 2 }
if (-not (Test-Path -LiteralPath $workerExe)) { Write-Output "t3-ui: no installed worker ($workerExe); run scripts/install-worker.ps1 -Version $Version first"; exit 2 }
$manifest = ([IO.File]::ReadAllText($manifestPath)).TrimStart([char]0xFEFF) | ConvertFrom-Json
$projFolder = Join-Path $fixDir ([string]$manifest.project.folder)
$projFileName = Split-Path -Leaf ([string]$manifest.project.file)

New-Item -ItemType Directory -Force -Path $runDir | Out-Null
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$pidFile = Join-Path $tmpDir 'pids.txt'
$prePidFile = Join-Path $tmpDir 'pre-pids.txt'

# 2. running TIA instances are protected; fresh copy (allowed root = the copy's parent, as in t3.ps1).
$prePids = @(Get-Process -Name 'Siemens.Automation.Portal' -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
[IO.File]::WriteAllText($prePidFile, (($prePids | ForEach-Object { [string]$_ }) -join "`r`n") + "`r`n", (New-Object Text.ASCIIEncoding))
$writeRoot = Join-Path $tmpDir 'write'
New-Item -ItemType Directory -Force -Path $writeRoot | Out-Null
Copy-Item -LiteralPath $projFolder -Destination $writeRoot -Recurse -Force
$project = Join-Path (Join-Path $writeRoot (Split-Path -Leaf $projFolder)) $projFileName

# 3. the scenario (write: with --ui; show: the scenario sets ui itself, watched read-only by ui-watch.ps1).
$log = Join-Path $runDir "$checkId.log"
$ErrorActionPreference = 'Continue'
& cargo build -q -p tia-mcp *> (Join-Path $runDir 'build-tia-mcp.log')
$buildExit = $LASTEXITCODE
$mcpExe = Join-Path $repo 'target\debug\tia-mcp.exe'
$status = 'fail'
$reason = ''
$scenarioName = "t3-$Scenario"
$watchLog = Join-Path $runDir "ui-watch-$Version.log"
$watchStop = Join-Path $tmpDir 'ui-watch.stop'
$watcher = $null
$taker = $null
if ($buildExit -ne 0 -or -not (Test-Path -LiteralPath $mcpExe)) {
    $reason = "building tia-mcp failed (exit $buildExit)"
} else {
    $env:TIA_MCP_PID_FILE = $pidFile
    $env:TIA_MCP_TIA_VERSION = $Version
    $scenarioFile = Join-Path $repo "tests\scenarios\$scenarioName.yaml"
    if ($Scenario -eq 'show') {
        $watcher = Start-Process -FilePath 'powershell.exe' -WindowStyle Hidden -PassThru -ArgumentList @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ('"{0}"' -f (Join-Path $PSScriptRoot 'ui-watch.ps1')),
            '-PrePidFile', ('"{0}"' -f $prePidFile), '-Needle', 'T3S_Show', '-OutFile', ('"{0}"' -f $watchLog),
            '-StopFile', ('"{0}"' -f $watchStop), '-Seconds', '1800')
        # ADR-0018 amendment 2026-12-15: once the project is open, a small window of the taker (never a TIA window)
        # takes the foreground, so the scenario measures from "TIA not in front" whether show_in_editor brings it up.
        $takerLog = Join-Path $runDir "foreground-taker-$Version.log"
        $taker = Start-Process -FilePath 'powershell.exe' -WindowStyle Hidden -PassThru -ArgumentList @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ('"{0}"' -f (Join-Path $PSScriptRoot 'foreground-taker.ps1')),
            '-PrePidFile', ('"{0}"' -f $prePidFile), '-TitleNeedle', ('"{0}"' -f (Split-Path -Parent $project)),
            '-OutFile', ('"{0}"' -f $takerLog), '-StopFile', ('"{0}"' -f $watchStop), '-Seconds', '1800')
        # --verbose: the responses (foreground.before / after_show / focused / method) are in the log.
        & $mcpExe e2e $scenarioFile --verbose --mode edit --worker $workerExe --project $project --allowed-root $writeRoot *> $log
    } elseif ($Scenario -eq 'direct') {
        # ADR-0020: visible TIA (--ui); the watcher reads every 1 s the elements named "tia-mcp..." (undo entries,
        # the exclusive access dialog of each write), read-only.
        $watcher = Start-Process -FilePath 'powershell.exe' -WindowStyle Hidden -PassThru -ArgumentList @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ('"{0}"' -f (Join-Path $PSScriptRoot 'ui-watch.ps1')),
            '-PrePidFile', ('"{0}"' -f $prePidFile), '-Needle', 'tia-mcp|Undo', '-OutFile', ('"{0}"' -f $watchLog),
            '-StopFile', ('"{0}"' -f $watchStop), '-Seconds', '1800', '-IntervalS', '1', '-ScanDialogs')
        & $mcpExe e2e $scenarioFile --ui --mode edit --worker $workerExe --project $project --allowed-root $writeRoot *> $log
    } else {
        & $mcpExe e2e $scenarioFile --ui --mode edit --worker $workerExe --project $project --allowed-root $writeRoot *> $log
    }
    $exit = $LASTEXITCODE
    Remove-Item Env:\TIA_MCP_PID_FILE, Env:\TIA_MCP_TIA_VERSION -ErrorAction SilentlyContinue
    $summary = Select-String -LiteralPath $log -Pattern ('^' + $scenarioName + ': \d+ steps passed.*') -ErrorAction SilentlyContinue | Select-Object -Last 1
    if ($exit -eq 0 -and $summary) {
        $status = 'pass'
        $reason = $summary.Line
    } else {
        $failing = @(Select-String -LiteralPath $log -Pattern ('^FAIL ' + $scenarioName + ': ([^:]+):') -ErrorAction SilentlyContinue |
                ForEach-Object { $_.Matches[0].Groups[1].Value })
        $reason = "exit $exit; failing: " + ($failing -join '; ')
    }
}
$uiWatch = ''
if ($watcher) {
    [IO.File]::WriteAllText($watchStop, 'stop')
    if (-not $watcher.WaitForExit(120000)) { try { $watcher.Kill() } catch { } }
    if ($taker -and -not $taker.WaitForExit(30000)) { try { $taker.Kill() } catch { } }
    $lines = @(Get-Content -LiteralPath $watchLog -ErrorAction SilentlyContinue)
    $hits = @($lines | Where-Object { $_ -like 'match *' })
    $windows = @($lines | Where-Object { $_ -like 'window *' } | ForEach-Object { ($_ -split ' ', 4)[3] } | Sort-Object -Unique)
    if ($Scenario -eq 'direct') {
        $dialogs = @($lines | Where-Object { $_ -like 'dialog *' -and $_ -like '*tia-mcp*' })
        $texts = @(($hits + $dialogs) | ForEach-Object { ($_ -split ' ', 4)[3] } | Sort-Object -Unique | Select-Object -First 12)
        $seen = 'tia_mcp_text_seen={0} (main window {1} incl. Undo, dialogs {2})' -f (($hits.Count + $dialogs.Count) -gt 0), $hits.Count, $dialogs.Count
        $uiWatch = "t3-ui: ui-watch = $seen; texts: " + ($texts -join ' || ') + "; windows: " + ($windows -join ' | ') + " (log $relRunDir/ui-watch-$Version.log)"
    } else {
        $seen = if ($hits.Count -gt 0) { 'editor_seen' } else { 'editor_not_seen' }
        $fgRun = @($lines | Where-Object { $_ -like 'foreground * run_tia=True' }).Count
        $fgAll = @($lines | Where-Object { $_ -like 'foreground *' }).Count
        $seen += "; foreground changes $fgAll, to the run's TIA $fgRun"
        $uiWatch = "t3-ui: ui-watch = $seen; windows: " + ($windows -join ' | ') + " (log $relRunDir/ui-watch-$Version.log)"
    }
}
$ErrorActionPreference = 'Stop'

# 4. the TIA this run launched must be gone; kill-orphans touches only what the run recorded.
$protected = @{}
foreach ($p in $prePids) { $protected[[int]$p] = $true }
$deadline = (Get-Date).AddSeconds(120)
do {
    $alive = @()
    foreach ($line in (Get-Content -LiteralPath $pidFile -ErrorAction SilentlyContinue)) {
        $f = $line.Split("`t")
        if ($f.Count -lt 3 -or $f[0] -ne 'tia') { continue }
        $id = 0
        if (-not [int]::TryParse($f[1], [ref]$id) -or $protected.ContainsKey($id)) { continue }
        if (Get-Process -Id $id -ErrorAction SilentlyContinue) { $alive += $id }
    }
    if ($alive.Count -eq 0) { break }
    Start-Sleep -Seconds 2
} while ((Get-Date) -lt $deadline)
$orphanLog = Join-Path $runDir "orphans-ui-$Version.log"
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'kill-orphans.ps1') -RunId $RunId *> $orphanLog
$last = Select-String -LiteralPath $orphanLog -Pattern '^ORPHANS found=(\d+)' | Select-Object -Last 1
if (-not $last -or [int]$last.Matches[0].Groups[1].Value -ne 0) {
    $status = 'fail'
    $reason += ' | TIA instances launched by the run were left running (see ' + "$relRunDir/orphans-ui-$Version.log)"
}

foreach ($f in @($pidFile, $prePidFile)) {
    if (Test-Path -LiteralPath $f) { Copy-Item -LiteralPath $f -Destination (Join-Path $runDir (Split-Path -Leaf $f)) -Force }
}
if (-not $KeepTmp) {
    $full = [IO.Path]::GetFullPath($tmpDir)
    if ($full.StartsWith([IO.Path]::GetFullPath($tmpRoot) + '\', [StringComparison]::OrdinalIgnoreCase)) {
        try { Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction Stop }
        catch { Write-Output "t3-ui: could not remove $tmpDir : $($_.Exception.Message)" }
    }
}

Write-Output ("t3-ui: {0} = {1} ({2}; log {3}/{0}.log)" -f $checkId, $status, $reason, $relRunDir)
if ($uiWatch) { Write-Output $uiWatch }
if ($status -eq 'pass') { exit 0 }
exit 1
