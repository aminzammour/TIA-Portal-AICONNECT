<#
.SYNOPSIS
  T4 tier (PLCSIM Advanced) for one TIA version: tests\scenarios\t4-plcsim.yaml against the installed real worker,
  real TIA Portal and the real PLCSIM Advanced runtime (AC-070 on the real worker, AC-071).
.DESCRIPTION
  Steps (logs in artifacts\runs\<run-id>\):
    1. doctor.ps1: TIA <Version> installed and the Openness group active in this logon session; PLCSIM Advanced
       runtime API 8.0 present. Otherwise the check is `skipped` with the reason (never a pass).
    2. install-worker.ps1 -Version <Version>; cargo build -p tia-mcp.
    3. Copies the fixture project (.tia-fixtures\<Version>\, built by make-fixtures.ps1) to tmp\<run-id>\t4\.
    4. Snapshots running TIA Portal pids and PLCSIM instance processes: those are never touched.
    5. tia-mcp e2e tests\scenarios\t4-plcsim.yaml --worker <installed exe> --project <copy> --allowed-root <copy parent>
       (mode online and the allowlist plcsim:tia-mcp-sim come from the scenario).
    6. Cleanup: waits up to 120 s for the TIA launched by the run to exit, then kill-orphans.ps1 -RunId; PLCSIM
       instance processes started during the run and still alive are stopped (the worker unregisters what it
       created; this is the safety net).
    7. The global PLCSIM Advanced network mode is read (separate PowerShell process) before and after the scenario; a
       mode left changed is put back and the check fails (the worker's PLCSIM helper must have restored it).
  -Network tcpip runs tests\scenarios\t4-plcsim-tcpip.yaml instead (check plcsim-tcpip-<Version>, file
  t4-<Version>-tcpip.checks.json): first it checks, read only, that the "Siemens PLCSIM Virtual Ethernet Adapter" has an
  IPv4 address in 192.168.0.0/24 (the CPU address of that scenario is 192.168.0.1); otherwise `blocked` with the
  addresses found (tia-mcp never changes PC network settings).
  Result of check plcsim-<Version>:
    pass    = exit 0 and the "t4-plcsim: N steps passed" line;
    blocked = sim.start reported TIA_DIALOG_BLOCKED for the PLCSIM Advanced license dialog (a human must activate a
              license, docs/verified-facts.md M5) - blocked is never a pass;
    fail    = anything else.
  Writes artifacts\runs\<run-id>\t4-<Version>.checks.json. Exit code: 0 pass, 3 blocked, 2 skipped, 1 fail.
  -Scenario password (ADR-0023, Softbus only) runs tests\scenarios\t4-plcsim-password.yaml (check
  plcsim-password-<Version>, file t4-<Version>-password.checks.json): a random test password is generated here and kept
  in memory only; scripts\password-dialog-driver.ps1 gets it through its own environment (removed from this process
  right after the start) and answers the tia-mcp password dialog through window messages (plan fill,cancel,fill; never a
  Siemens dialog). After the run every file of the run (artifacts\runs\<run-id>, tmp\<run-id>, files changed during the
  run under %LOCALAPPDATA%\tia-mcp and %TEMP%) is searched for the password: a hit fails the check.
  Windows PowerShell 5.1, ASCII.
.EXAMPLE
  scripts/t4.ps1 -Version V21
.EXAMPLE
  scripts/t4.ps1 -Version V21 -Scenario password
#>
[CmdletBinding()]
param(
    [ValidateSet('V21', 'V20', 'V19')]
    [string]$Version = 'V21',
    # softbus: tests\scenarios\t4-plcsim.yaml (check plcsim-<Version>); tcpip: tests\scenarios\t4-plcsim-tcpip.yaml
    # (check plcsim-tcpip-<Version>, PG/PC "Siemens PLCSIM Virtual Ethernet Adapter").
    [ValidateSet('softbus', 'tcpip')]
    [string]$Network = 'softbus',
    # plcsim: the scenario above; password: tests\scenarios\t4-plcsim-password.yaml (ADR-0023, Softbus only).
    [ValidateSet('plcsim', 'password')]
    [string]$Scenario = 'plcsim',
    [string]$RunId = '',
    [int]$CheckTimeoutMinutes = 60,
    [switch]$KeepTmp
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
[Environment]::CurrentDirectory = $repo
. (Join-Path $PSScriptRoot 'env.ps1')

if (-not $RunId) { $RunId = (Get-Date).ToString('yyyyMMdd-HHmmss') + '-' + [guid]::NewGuid().ToString('N').Substring(0, 6) + '-t4' }
if ($RunId -notmatch '^[A-Za-z0-9._-]+$') { Write-Output "t4: invalid run id '$RunId'"; exit 1 }
$runDir = Join-Path $repo "artifacts\runs\$RunId"
$tmpDir = Join-Path $repo "tmp\$RunId"
New-Item -ItemType Directory -Force -Path $runDir | Out-Null
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$pidFile = Join-Path $tmpDir 'pids.txt'
$scenarioName = if ($Network -eq 'tcpip') { 't4-plcsim-tcpip' } else { 't4-plcsim' }
$checkId = if ($Network -eq 'tcpip') { "plcsim-tcpip-$Version" } else { "plcsim-$Version" }
$checksName = if ($Network -eq 'tcpip') { "t4-$Version-tcpip" } else { "t4-$Version" }
if ($Scenario -eq 'password') {
    if ($Network -ne 'softbus') { Write-Output 't4: -Scenario password runs with -Network softbus only'; exit 1 }
    $scenarioName = 't4-plcsim-password'
    $checkId = "plcsim-password-$Version"
    $checksName = "t4-$Version-password"
}
$runStart = Get-Date
$tiaName = 'Siemens.Automation.Portal'
$simName = 'Siemens.Simatic.Simulation.Runtime.Instance.x64'
$simApi = Join-Path ${env:ProgramFiles(x86)} 'Common Files\Siemens\PLCSIMADV\API\8.0\Siemens.Simatic.Simulation.Runtime.Api.x64.dll'

$result = [pscustomobject]@{ tier = 'T4'; id = $checkId; status = 'fail'; required = $true; reason = ''; duration_ms = 0; log = ''; version = $Version; failing_tests = @() }
function Finish([string]$Status, [string]$Reason) {
    $result.status = $Status
    $result.reason = $Reason
    $json = ConvertTo-Json -InputObject @($result) -Depth 5
    [IO.File]::WriteAllText((Join-Path $runDir "$checksName.checks.json"), $json, (New-Object Text.UTF8Encoding $false))
    Write-Output ("t4: {0} = {1} ({2})" -f $checkId, $Status, $Reason)
    if (-not $KeepTmp) { Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue }
    switch ($Status) { 'pass' { exit 0 } 'blocked' { exit 3 } 'skipped' { exit 2 } default { exit 1 } }
}

# Runs a command line through a .cmd with output to <runDir>\<Id>.log; waits for the cmd.exe process only.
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

# The GLOBAL PLCSIM Advanced network mode (SimulationRuntimeManager.NetworkMode), read in a separate PowerShell process
# that loads the runtime API and shuts it down again (never in the worker process). -Set: only used as the safety net
# that puts back the mode found before the run. Returns the member name (Softbus, TCPIPSingleAdapter, ...) or '' on error.
function Get-SimNetworkMode([string]$Set = '') {
    $code = @'
param($dll, $set)
try {
    Add-Type -Path $dll
    $m = [Siemens.Simatic.Simulation.Runtime.SimulationRuntimeManager]
    try {
        if ($set) { $m::NetworkMode = [Enum]::Parse([Siemens.Simatic.Simulation.Runtime.ENetworkMode], $set) }
        Write-Output ('MODE ' + $m::NetworkMode)
    } finally { $m::Shutdown() }
} catch { Write-Output ('ERROR ' + $_.Exception.Message) }
'@
    $file = Join-Path $tmpDir 'sim-mode.ps1'
    [IO.File]::WriteAllText($file, $code, (New-Object Text.ASCIIEncoding))
    $out = @(& powershell -NoProfile -ExecutionPolicy Bypass -File $file $simApi $Set 2>&1 | ForEach-Object { "$_" })
    Add-Content -LiteralPath (Join-Path $runDir 'sim-mode.log') -Value ((Get-Date).ToString('s') + " set='$Set': " + ($out -join ' | '))
    $hit = $out | Where-Object { $_ -like 'MODE *' } | Select-Object -First 1
    if ($hit) { return $hit.Substring(5) }
    return ''
}

# TCP/IP variant: the CPU address of tests\scenarios\t4-plcsim-tcpip.yaml and its subnet (/24).
$tcpipCpuIp = '192.168.0.1'
$tcpipPrefix = '192.168.0.'
$plcsimAdapter = 'Siemens PLCSIM Virtual Ethernet Adapter'

# 1. prerequisites.
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'doctor.ps1') -Quiet *> (Join-Path $runDir 'doctor.log')
$doctorPath = Join-Path $repo 'artifacts\doctor.json'
if (-not (Test-Path -LiteralPath $doctorPath)) { Finish 'skipped' 'doctor.ps1 wrote no artifacts/doctor.json' }
$doctor = Get-Content -LiteralPath $doctorPath -Raw | ConvertFrom-Json
if (@($doctor.installations | Where-Object { $_.version -eq $Version }).Count -eq 0) { Finish 'skipped' "TIA Portal $Version not installed" }
if (-not $doctor.openness_group.in_token) { Finish 'skipped' 'Openness group not active in this logon session' }
if (-not (Test-Path -LiteralPath $simApi)) { Finish 'skipped' 'PLCSIM Advanced runtime API 8.0 not installed' }
$fixDir = Join-Path $repo ".tia-fixtures\$Version"
$manifestPath = Join-Path $fixDir 'fixtures.manifest.json'
if (-not (Test-Path -LiteralPath $manifestPath)) { Finish 'skipped' "no fixture: run scripts/make-fixtures.ps1 -Version $Version" }
$manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
$projFolder = Join-Path $fixDir ([string]$manifest.project.folder)
$projFileName = Split-Path -Leaf ([string]$manifest.project.file)

# TCP/IP: the PLCSIM Virtual Ethernet Adapter of this PC must already have an IPv4 address in the CPU's subnet (and not
# the CPU address itself). tia-mcp never changes PC network settings, so otherwise the check is blocked (a human decides).
if ($Network -eq 'tcpip') {
    $adapters = @(Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.InterfaceDescription -eq $plcsimAdapter })
    if ($adapters.Count -eq 0) { Finish 'blocked' "no network adapter '$plcsimAdapter' found (PLCSIM Advanced TCP/IP needs it)" }
    $ips = @($adapters | ForEach-Object { Get-NetIPAddress -InterfaceIndex $_.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue } |
        ForEach-Object { '{0}/{1}' -f $_.IPAddress, $_.PrefixLength })
    $inSubnet = @($ips | Where-Object { $_.StartsWith($tcpipPrefix) -and -not $_.StartsWith($tcpipCpuIp + '/') })
    # PLCSIM Virtual Switch bindings as the runtime manager lists them (read only, separate process). In local TCP/IP
    # (TCPIPSingleAdapter) PowerOn failed with VirtualSwitchMisconfigured while the switch was also bound to other
    # adapters (verified 2026-12-08); only an administrator can change the bindings.
    $bindCode = @'
param($dll)
try {
    Add-Type -Path $dll
    $m = [Siemens.Simatic.Simulation.Runtime.SimulationRuntimeManager]
    try { foreach ($n in $m::NetInterfaces) { if ($n.vSwitchBindingEnabled) { Write-Output ('BOUND ' + $n.interfaceName + ' (' + $n.interfaceDescription + ')') } } } finally { $m::Shutdown() }
} catch { Write-Output ('ERROR ' + $_.Exception.Message) }
'@
    $bindFile = Join-Path $tmpDir 'sim-bindings.ps1'
    [IO.File]::WriteAllText($bindFile, $bindCode, (New-Object Text.ASCIIEncoding))
    $bound = @(& powershell -NoProfile -ExecutionPolicy Bypass -File $bindFile $simApi 2>&1 | ForEach-Object { "$_" } | Where-Object { $_ -like 'BOUND *' } | ForEach-Object { $_.Substring(6) })
    $otherBound = @($bound | Where-Object { $_ -notlike "*($plcsimAdapter)" })
    $problems = @()
    if ($inSubnet.Count -eq 0) {
        $problems += ("the adapter '{0}' (alias {1}) has no IPv4 address in the subnet of the CPU address {2}/24 (it has: {3}; a human must give it an address in {4}0/24, not {2})" -f
            $plcsimAdapter, (($adapters | ForEach-Object Name) -join ','), $tcpipCpuIp, ($(if ($ips.Count) { $ips -join ', ' } else { 'none' })), $tcpipPrefix)
    }
    if ($otherBound.Count -gt 0) {
        $problems += ("the PLCSIM Virtual Switch is also bound to: {0} (local TCP/IP needs it on the virtual adapter only; an administrator changes the bindings, e.g. PLCSIM Advanced Control Panel)" -f ($otherBound -join ', '))
    }
    if ($problems.Count -gt 0) {
        Finish 'blocked' ("PLCSIM TCP/IP is not possible without changing PC network settings, which tia-mcp never does: " + ($problems -join '; ') + ". See docs/verified-facts.md M5")
    }
}

# 2. worker and server.
$r = Invoke-Logged -Id "install-worker-$Version" -CommandLine ('powershell -NoProfile -ExecutionPolicy Bypass -File "{0}" -Version {1}' -f (Join-Path $PSScriptRoot 'install-worker.ps1'), $Version)
if ($r.exit -ne 0) { $result.log = $r.log; Finish 'fail' "install-worker failed (exit $($r.exit))" }
$workerExe = Join-Path $env:LOCALAPPDATA "tia-mcp\workers\$Version\Worker.$Version.exe"
if (-not (Test-Path -LiteralPath $workerExe)) { Finish 'fail' "installed worker not found: $workerExe" }
$r = Invoke-Logged -Id 'build-tia-mcp' -CommandLine 'cargo build -p tia-mcp'
if ($r.exit -ne 0) { $result.log = $r.log; Finish 'fail' "cargo build -p tia-mcp failed (exit $($r.exit))" }
$mcpExe = Join-Path $repo 'target\debug\tia-mcp.exe'

# 3. fresh copy of the fixture.
$root = Join-Path $tmpDir 't4'
New-Item -ItemType Directory -Force -Path $root | Out-Null
Copy-Item -LiteralPath $projFolder -Destination $root -Recurse -Force
$project = Join-Path (Join-Path $root (Split-Path -Leaf $projFolder)) $projFileName

# 4. what runs before: never touched.
$preTia = Get-Pids $tiaName
$preSim = Get-Pids $simName
$modeBefore = Get-SimNetworkMode
[IO.File]::WriteAllText((Join-Path $tmpDir 'pre-pids.txt'), (($preTia | ForEach-Object { [string]$_ }) -join "`r`n") + "`r`n", (New-Object Text.ASCIIEncoding))

# 5. the scenario.
$env:TIA_MCP_PID_FILE = $pidFile
$env:TIA_MCP_TIA_VERSION = $Version
$scenarioFile = Join-Path $repo "tests\scenarios\$scenarioName.yaml"
# Worker stderr (incident stack traces) is logged at debug level; keep it in <run>\<check>.server.log.
$serverLog = Join-Path $runDir "$checkId.server.log"
$prevLog = $env:TIA_MCP_LOG
$env:TIA_MCP_LOG = 'info,tia_supervisor::worker_stderr=debug'
$line = '"{0}" e2e "{1}" --worker "{2}" --project "{3}" --allowed-root "{4}" --server-log "{5}"' -f $mcpExe, $scenarioFile, $workerExe, $project, $root, $serverLog
# ADR-0023: the person at the PC is simulated by a UI Automation driver of OUR dialog; the test password lives only in
# this process's memory and in the driver's environment (never on disk, never on a command line).
$secret = $null
$driver = $null
$driverStop = Join-Path $tmpDir 'password-driver.stop'
$driverLog = Join-Path $runDir 'password-driver.log'
if ($Scenario -eq 'password') {
    $alphabet = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789'
    $bytes = New-Object byte[] 20
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    $secret = 'Tm' + (-join ($bytes | ForEach-Object { $alphabet[$_ % $alphabet.Length] })) + '7q'
    $env:TIA_MCP_T4_DIALOG_SECRET = $secret
    try {
        $driver = Start-Process -FilePath 'powershell.exe' -PassThru -WindowStyle Hidden -ArgumentList @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ('"{0}"' -f (Join-Path $PSScriptRoot 'password-dialog-driver.ps1')),
            '-Plan', 'fill,cancel,fill', '-LogFile', ('"{0}"' -f $driverLog), '-StopFile', ('"{0}"' -f $driverStop),
            '-TimeoutMinutes', [string]$CheckTimeoutMinutes)
    } finally {
        Remove-Item Env:\TIA_MCP_T4_DIALOG_SECRET -ErrorAction SilentlyContinue
    }
}
$r = Invoke-Logged -Id $checkId -CommandLine $line
if ($null -ne $driver) {
    [IO.File]::WriteAllText($driverStop, 'stop', (New-Object Text.ASCIIEncoding))
    if (-not $driver.WaitForExit(30000)) { Stop-Process -Id $driver.Id -Force -ErrorAction SilentlyContinue }
}
Remove-Item Env:\TIA_MCP_PID_FILE, Env:\TIA_MCP_TIA_VERSION -ErrorAction SilentlyContinue
if ($null -eq $prevLog) { Remove-Item Env:\TIA_MCP_LOG -ErrorAction SilentlyContinue } else { $env:TIA_MCP_LOG = $prevLog }
$result.duration_ms = $r.ms
$result.log = $r.log

# 6. cleanup: TIA launched by the run, PLCSIM instances started during the run.
$deadline = (Get-Date).AddSeconds(120)
while ((Get-Date) -lt $deadline) {
    $new = @(Get-Pids $tiaName | Where-Object { $preTia -notcontains $_ })
    if ($new.Count -eq 0) { break }
    Start-Sleep -Seconds 5
}
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'kill-orphans.ps1') -RunId $RunId *> (Join-Path $runDir 'kill-orphans.log')
$leftSim = @(Get-Pids $simName | Where-Object { $preSim -notcontains $_ })
foreach ($p in $leftSim) { Stop-Process -Id $p -Force -ErrorAction SilentlyContinue }

$text = if (Test-Path -LiteralPath $r.full) { Get-Content -LiteralPath $r.full -Raw } else { '' }
$failing = @([regex]::Matches($text, "(?m)^FAIL $scenarioName" + ': ([^:]+):') | ForEach-Object { "$scenarioName/" + $_.Groups[1].Value } | Select-Object -First 50)
$result.failing_tests = $failing
$extra = ''
if ($leftSim.Count -gt 0) { $extra = "; $($leftSim.Count) PLCSIM instance process(es) left by the run were stopped" }
# The global PLCSIM network mode must be what it was before the run (the worker's helper restores it; this is the net).
$modeAfter = Get-SimNetworkMode
if ($modeBefore -and $modeAfter -and $modeAfter -ne $modeBefore) {
    $restored = Get-SimNetworkMode -Set $modeBefore
    $extra += "; PLCSIM network mode was $modeAfter after the run (before: $modeBefore), restored by t4.ps1: $restored"
    Finish 'fail' ("network mode not restored by the worker" + $extra)
}
# ADR-0023: the test password must appear in no file the run wrote.
if ($null -ne $secret) {
    $places = @($runDir, $tmpDir)
    $since = $runStart.AddMinutes(-1)
    $extraFiles = @()
    foreach ($d in @((Join-Path $env:LOCALAPPDATA 'tia-mcp'), $env:TEMP)) {
        if (Test-Path -LiteralPath $d) {
            $extraFiles += @(Get-ChildItem -LiteralPath $d -Recurse -File -ErrorAction SilentlyContinue |
                Where-Object { $_.LastWriteTime -ge $since -and $_.Length -lt 64MB })
        }
    }
    $files = @($places | Where-Object { Test-Path -LiteralPath $_ } | ForEach-Object { Get-ChildItem -LiteralPath $_ -Recurse -File -ErrorAction SilentlyContinue | Where-Object { $_.Length -lt 64MB } }) + $extraFiles
    $hits = @()
    $utf16 = [Text.Encoding]::Unicode.GetBytes($secret)
    $utf8 = [Text.Encoding]::UTF8.GetBytes($secret)
    foreach ($file in $files) {
        try { $data = [IO.File]::ReadAllBytes($file.FullName) } catch { continue }
        $hex = [BitConverter]::ToString($data)
        foreach ($needle in @($utf8, $utf16)) {
            if ($hex.Contains([BitConverter]::ToString($needle))) { $hits += $file.FullName; break }
        }
    }
    $secret = $null
    $scan = "password scan: {0} file(s) searched (UTF-8 and UTF-16), {1} hit(s)" -f $files.Count, $hits.Count
    Add-Content -LiteralPath (Join-Path $runDir 'password-scan.log') -Value $scan -Encoding ASCII
    if ($hits.Count -gt 0) {
        Add-Content -LiteralPath (Join-Path $runDir 'password-scan.log') -Value ($hits -join "`r`n") -Encoding ASCII
        Finish 'fail' ("the test password was found in {0} file(s) of the run (see password-scan.log){1}" -f $hits.Count, $extra)
    }
    $extra += "; $scan"
}
$passLine = "(?m)^$scenarioName" + ': \d+ steps passed'
if ($r.exit -eq 0 -and $text -match $passLine) {
    if ($leftSim.Count -gt 0) { Finish 'fail' ("all steps passed but" + $extra) }
    Finish 'pass' ([regex]::Match($text, $passLine + '.*$').Value + "; network mode $modeBefore before and after")
}
if ($text -match 'TIA_DIALOG_BLOCKED' -and $text -match 'Automation License Management - PLCSIM Advanced') {
    Finish 'blocked' ("PLCSIM Advanced has no license: its license dialog blocked sim.start; a human must activate a license (docs/verified-facts.md M5); {0} step(s) not passed{1}" -f $failing.Count, $extra)
}
Finish 'fail' ("exit {0}; {1} failing step(s){2}" -f $r.exit, $failing.Count, $extra)
