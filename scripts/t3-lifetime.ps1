<#
.SYNOPSIS
  T3 for ADR-0027 section 4: a TIA Portal launched by the server stays open when the server stops with unsaved
  changes (stdin EOF and stop request of the control app, headless and UI) and is closed without them.
.DESCRIPTION
  1. doctor.ps1: TIA <Version> installed and the Openness group active in this logon session (else skipped).
  2. install-worker.ps1 -Version <Version>; cargo build -p tia-mcp.
  3. Copies the fixture project (.tia-fixtures\<Version>\) to tmp\<run-id>\lifetime\.
  4. tia-mcp e2e tests\scenarios\t3-lifetime.yaml --worker <installed worker> --project <copy> --allowed-root <copy
     parent> (mode edit, edit strategy direct). The scenario ends every TIA Portal it launched itself (kill_process
     accepts only pids of its own launch steps); launched pids are also recorded through TIA_MCP_PID_FILE.
  5. Waits up to 120 s for TIA Portal instances started during the run, then kill-orphans.ps1 -RunId (only pids of
     this run's pid file). A TIA Portal left behind is a fail.
  Writes artifacts\runs\<run-id>\t3-<Version>-lifetime.checks.json. Exit code: 0 pass, 2 skipped, 1 fail.
  The scenario launches TIA Portal five times (one of them with its user interface: a TIA window appears).
.EXAMPLE
  scripts/t3-lifetime.ps1 -Version V21
#>
[CmdletBinding()]
param(
    [ValidateSet('V21', 'V20', 'V19')]
    [string]$Version = 'V21',
    [string]$RunId = '',
    [int]$CheckTimeoutMinutes = 60,
    [switch]$KeepTmp
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
[Environment]::CurrentDirectory = $repo
. (Join-Path $PSScriptRoot 'env.ps1')

if (-not $RunId) { $RunId = (Get-Date).ToString('yyyyMMdd-HHmmss') + '-' + [guid]::NewGuid().ToString('N').Substring(0, 6) + '-t3life' }
if ($RunId -notmatch '^[A-Za-z0-9._-]+$') { Write-Output "t3-lifetime: invalid run id '$RunId'"; exit 1 }
$runDir = Join-Path $repo "artifacts\runs\$RunId"
$tmpDir = Join-Path $repo "tmp\$RunId"
New-Item -ItemType Directory -Force -Path $runDir | Out-Null
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$pidFile = Join-Path $tmpDir 'pids.txt'
$checkId = "lifetime-$Version"
$tiaName = 'Siemens.Automation.Portal'

$result = [pscustomobject]@{ tier = 'T3'; id = $checkId; status = 'fail'; required = $true; reason = ''; duration_ms = 0; log = ''; version = $Version; failing_tests = @() }
function Finish([string]$Status, [string]$Reason) {
    $result.status = $Status
    $result.reason = $Reason
    $json = ConvertTo-Json -InputObject @($result) -Depth 5
    [IO.File]::WriteAllText((Join-Path $runDir "t3-$Version-lifetime.checks.json"), $json, (New-Object Text.UTF8Encoding $false))
    Write-Output ("t3-lifetime: {0} = {1} ({2})" -f $checkId, $Status, $Reason)
    if (-not $KeepTmp) { Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue }
    switch ($Status) { 'pass' { exit 0 } 'skipped' { exit 2 } default { exit 1 } }
}

function Invoke-Logged([string]$Id, [string]$CommandLine) {
    $log = Join-Path $runDir "$Id.log"
    $cmd = Join-Path $runDir "$Id.cmd"
    $content = @('@echo off', ('cd /d "{0}"' -f $repo), ('{0} > "{1}" 2>&1' -f $CommandLine, $log), 'exit /b %ERRORLEVEL%') -join "`r`n"
    [IO.File]::WriteAllText($cmd, $content, (New-Object Text.ASCIIEncoding))
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = Join-Path $env:SystemRoot 'System32\cmd.exe'
    $psi.Arguments = '/d /c "{0}"' -f $cmd
    $psi.WorkingDirectory = $repo
    $psi.UseShellExecute = $false
    $proc = [Diagnostics.Process]::Start($psi)
    if ($proc.WaitForExit($CheckTimeoutMinutes * 60000)) { $code = $proc.ExitCode } else {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        $code = 124
    }
    $proc.Dispose()
    $sw.Stop()
    return [pscustomobject]@{ exit = $code; full = $log; log = "artifacts/runs/$RunId/$Id.log"; ms = $sw.ElapsedMilliseconds }
}

function Get-Pids([string]$Name) { @(Get-Process -Name $Name -ErrorAction SilentlyContinue | ForEach-Object { $_.Id }) }

& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'doctor.ps1') -Quiet *> (Join-Path $runDir 'doctor.log')
$doctorPath = Join-Path $repo 'artifacts\doctor.json'
if (-not (Test-Path -LiteralPath $doctorPath)) { Finish 'skipped' 'doctor.ps1 wrote no artifacts/doctor.json' }
$doctor = Get-Content -LiteralPath $doctorPath -Raw | ConvertFrom-Json
if (@($doctor.installations | Where-Object { $_.version -eq $Version }).Count -eq 0) { Finish 'skipped' "TIA Portal $Version not installed" }
if (-not $doctor.openness_group.in_token) { Finish 'skipped' 'Openness group not active in this logon session' }
$fixDir = Join-Path $repo ".tia-fixtures\$Version"
$manifestPath = Join-Path $fixDir 'fixtures.manifest.json'
if (-not (Test-Path -LiteralPath $manifestPath)) { Finish 'skipped' "no fixture: run scripts/make-fixtures.ps1 -Version $Version" }
$manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
$projFolder = Join-Path $fixDir ([string]$manifest.project.folder)
$projFileName = Split-Path -Leaf ([string]$manifest.project.file)

$r = Invoke-Logged -Id "install-worker-$Version" -CommandLine ('powershell -NoProfile -ExecutionPolicy Bypass -File "{0}" -Version {1}' -f (Join-Path $PSScriptRoot 'install-worker.ps1'), $Version)
if ($r.exit -ne 0) { $result.log = $r.log; Finish 'fail' "install-worker failed (exit $($r.exit))" }
$workerExe = Join-Path $env:LOCALAPPDATA "tia-mcp\workers\$Version\Worker.$Version.exe"
if (-not (Test-Path -LiteralPath $workerExe)) { Finish 'fail' "installed worker not found: $workerExe" }
$r = Invoke-Logged -Id 'build-tia-mcp' -CommandLine 'cargo build -p tia-mcp'
if ($r.exit -ne 0) { $result.log = $r.log; Finish 'fail' "cargo build -p tia-mcp failed (exit $($r.exit))" }
$mcpExe = Join-Path $repo 'target\debug\tia-mcp.exe'

$root = Join-Path $tmpDir 'lifetime'
New-Item -ItemType Directory -Force -Path $root | Out-Null
Copy-Item -LiteralPath $projFolder -Destination $root -Recurse -Force
$project = Join-Path (Join-Path $root (Split-Path -Leaf $projFolder)) $projFileName

$preTia = Get-Pids $tiaName
[IO.File]::WriteAllText((Join-Path $tmpDir 'pre-pids.txt'), (($preTia | ForEach-Object { [string]$_ }) -join "`r`n") + "`r`n", (New-Object Text.ASCIIEncoding))

$env:TIA_MCP_PID_FILE = $pidFile
$env:TIA_MCP_TIA_VERSION = $Version
$scenarioFile = Join-Path $repo 'tests\scenarios\t3-lifetime.yaml'
$serverLog = Join-Path $runDir "$checkId.server.log"
$prevLog = $env:TIA_MCP_LOG
$env:TIA_MCP_LOG = 'info,tia_supervisor::worker_stderr=debug'
$line = '"{0}" e2e "{1}" --worker "{2}" --project "{3}" --allowed-root "{4}" --server-log "{5}"' -f $mcpExe, $scenarioFile, $workerExe, $project, $root, $serverLog
$r = Invoke-Logged -Id $checkId -CommandLine $line
Remove-Item Env:\TIA_MCP_PID_FILE, Env:\TIA_MCP_TIA_VERSION -ErrorAction SilentlyContinue
if ($null -eq $prevLog) { Remove-Item Env:\TIA_MCP_LOG -ErrorAction SilentlyContinue } else { $env:TIA_MCP_LOG = $prevLog }
$result.duration_ms = $r.ms
$result.log = $r.log

# Every TIA Portal of the run must be gone (the scenario ends the kept-open ones itself).
$deadline = (Get-Date).AddSeconds(120)
$left = @()
while ((Get-Date) -lt $deadline) {
    $left = @(Get-Pids $tiaName | Where-Object { $preTia -notcontains $_ })
    if ($left.Count -eq 0) { break }
    Start-Sleep -Seconds 5
}
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'kill-orphans.ps1') -RunId $RunId *> (Join-Path $runDir 'kill-orphans.log')

$text = if (Test-Path -LiteralPath $r.full) { Get-Content -LiteralPath $r.full -Raw } else { '' }
$failing = @([regex]::Matches($text, '(?m)^FAIL t3-lifetime: ([^:]+):') | ForEach-Object { 't3-lifetime/' + $_.Groups[1].Value } | Select-Object -First 50)
$result.failing_tests = $failing
$summary = ([regex]::Match($text, '(?m)^t3-lifetime: \d+ steps passed[^\r\n]*')).Value
if ($left.Count -gt 0) { Finish 'fail' ("{0} TIA Portal process(es) of the run still ran 120 s after it (kill-orphans.ps1 ran): {1}; {2}" -f $left.Count, ($left -join ','), $summary) }
if ($r.exit -eq 0 -and $summary) { Finish 'pass' $summary }
Finish 'fail' ("scenario exit {0}: {1}" -f $r.exit, $(if ($failing.Count) { $failing -join ', ' } else { 'see log' }))
