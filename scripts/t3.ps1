<#
.SYNOPSIS
  T3 integration tier for one TIA version: real worker <-> real TIA Portal on the fixture project (SPEC 7.1, 7.4).
.DESCRIPTION
  Steps (logs in artifacts\runs\<run-id>\):
    1. doctor.ps1: TIA <Version> installed and the "Siemens TIA Openness" group active in THIS logon session
       (openness_group.in_token). Otherwise every check is recorded as skipped with the reason - skipped is
       never a pass; with -Required the report's overall result is fail.
    2. make-fixtures.ps1 (builds .tia-fixtures\<Version>\ if missing or its inputs changed).
    3. install-worker.ps1 (host copied only if changed; handlers always).
    4. Verifies the fixture files against fixtures.manifest.json, copies the project to tmp\<run-id>\.
    5. Snapshots running TIA Portal pids (tmp\<run-id>\pre-pids.txt): those are never killed.
    6. contract-<Version>: cargo test -p tia-fake-worker --test contract with TIA_CONTRACT_WORKER = installed
       Worker.<Version>.exe and TIA_CONTRACT_PROJECT = the copy (fake_only cases are reported as SKIPPED).
    7. selftest-<Version>: tia-mcp e2e tests\scenarios\t3-read.yaml against the real worker on a second fresh
       copy (includes tia_server(action=selftest)): tia-mcp e2e <scenario> --worker <installed exe>
       --project <copy>\<project file> --allowed-root <copy>. Pass = exit 0 with the "steps passed" line.
       write-<Version>: tests\scenarios\t3-write.yaml (mode edit) on a third copy; allowed root = its parent.
       attach-<Version>: tests\scenarios\t3-attach.yaml on a fourth copy: session main launches TIA WITH UI
       (a TIA window appears on the desktop), session b attaches to that pid, reads and detaches (AC-020).
       hw-<Version>: tests\scenarios\t3-hw.yaml (mode edit) on a fifth copy; allowed root = its parent (M3 hardware).
       code-<Version>: tests\scenarios\t3-code.yaml (mode edit) on a sixth copy; allowed root = its parent (tia_code:
       explain/lint/call graph, LAD patch, diff vs snapshot, tag rename with compile 0 errors, AC-053 concurrency).
       direct-<Version>: tests\scenarios\t3-direct.yaml (mode edit, edit strategy direct, ADR-0020) on its own copy:
       writes in Openness transactions, rollback on failure, compile outside, backup + restore_backup, close guard.
       xref-<Version>: tests\scenarios\t3-xref.yaml (mode edit) on its own copy: find_references through TIA's
       cross-references against the export set on the same fixture (ADR-0028).
       tagsio-<Version>: tests\scenarios\t3-tags-io.yaml (mode edit) on its own copy: bulk tags, set_tag, tag table
       export / import, I/O addresses (section 6.9).
       hwchan-<Version>: tests\scenarios\t3-hw-channels.yaml (mode edit) on its own copy: channels of an ET 200SP analog
       output module and their parameters, read and written with read-back (section 6.10).
       fieldpatch-<Version>: tests\scenarios\t3-field-patch.yaml (mode edit) on its own copy: patch of SD-made LAD
       blocks, template refused by TIA dropped, verified rollback (field report 2026-12-14).
       sessclosed-<Version>: tests\scenarios\t3-session-closed.yaml on its own copy: project closed in TIA by
       another client, TIA exit, NOT_CONNECTED and launch at once.
       compileretrieve-<Version>: tests\scenarios\t3-compile-retrieve.yaml (mode edit) on its own copy: compile message
       listing and truncation, project_modified, detached retrieve_archive of an archive the scenario makes.
       scripts\t3-ui.ps1 (not part of T3) runs t3-write with a visible TIA (ADR-0008).
    8. orphans-<Version>: after every check that launches TIA, its instances must exit within 60 s
       (Watch-Leftovers); at the end waits up to 120 s for the TIA instances launched during the run to exit, then
       kill-orphans.ps1 -RunId. Pass = nothing left behind at any of these points; a TIA still running after its
       check (even if it exits or is killed later) or found by kill-orphans is a fail.
    9. integration-tia-<Version>: pass only if 6-8 passed; fail if any failed; else skipped.
   10. Removes tmp\<run-id>\ (unless -KeepTmp) and records the checks:
       artifacts\runs\<run-id>\t3-<Version>.checks.json (always) and, with -Report, `tia-verify add-check`
       into that report (created with `tia-verify new` if it does not exist).
  Launched TIA pids are recorded through TIA_MCP_PID_FILE / --pid-file in tmp\<run-id>\pids.txt.
  Every command runs through Invoke-Logged, which waits for the cmd.exe process (at most -CheckTimeoutMinutes),
  never for a redirected stream to close (a surviving TIA may hold an inherited handle).
  Exit code: 0 if every check passed, 1 otherwise (also when checks were skipped). Windows PowerShell 5.1, ASCII.
.EXAMPLE
  scripts/t3.ps1 -Version V21 -RunId 20261208-101500-abc123 -Report artifacts/verify-report.json
#>
[CmdletBinding()]
param(
    [ValidateSet('V21', 'V20', 'V19')]
    [string]$Version = 'V21',
    [string]$RunId = '',
    [string]$Report = '',
    # Whether the recorded checks are required (a skipped required check makes the report fail).
    [bool]$Required = $true,
    # Per-request timeout of the contract runner. The runner's 30 s default is sized for the fake; launching
    # TIA Portal and opening/compiling a project through Openness takes minutes.
    [int]$ContractTimeoutMs = 900000,
    # Upper bound per check (Invoke-Logged waits for the cmd.exe process, never for a stream to close).
    [int]$CheckTimeoutMinutes = 240,
    [switch]$KeepTmp
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
[Environment]::CurrentDirectory = $repo
. (Join-Path $PSScriptRoot 'env.ps1')

if (-not $RunId) { $RunId = (Get-Date).ToString('yyyyMMdd-HHmmss') + '-' + [guid]::NewGuid().ToString('N').Substring(0, 6) }
if ($RunId -notmatch '^[A-Za-z0-9._-]+$') { Write-Output "t3: invalid run id '$RunId'"; exit 1 }
$relRunDir = "artifacts/runs/$RunId"
$runDir = Join-Path $repo ($relRunDir.Replace('/', '\'))
$tmpRoot = Join-Path $repo 'tmp'
$tmpDir = Join-Path $tmpRoot $RunId
New-Item -ItemType Directory -Force -Path $runDir | Out-Null
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$pidFile = Join-Path $tmpDir 'pids.txt'
$prePidFile = Join-Path $tmpDir 'pre-pids.txt'
$tiaProcessName = 'Siemens.Automation.Portal'
$protectedPids = @{}
# Time window (UTC) of every Invoke-Logged command, to attribute a TIA launch record to the check that ran it.
$checkWindows = New-Object System.Collections.Generic.List[object]

$checks = New-Object System.Collections.Generic.List[object]
function Add-Check([string]$Id, [string]$Status, [string]$Reason = '', [long]$DurationMs = 0, [string]$Log = '', [string[]]$FailingTests = @()) {
    $checks.Add([pscustomobject]@{
            tier = 'T3'; id = $Id; status = $Status; required = $Required; reason = $Reason
            duration_ms = $DurationMs; log = $Log; version = $Version; failing_tests = @($FailingTests)
        })
    $line = "t3: {0} = {1}" -f $Id, $Status
    if ($Reason) { $line += " ($Reason)" }
    Write-Output $line
}

# Stops the process tree under $RootPid (children by ParentProcessId, started after their parent), deepest first.
# TIA Portal processes are NOT stopped here: a TIA left running is the orphan check's business (it must fail,
# then kill-orphans stops exactly the recorded instances).
function Stop-ProcessTree([int]$RootPid) {
    $procs = @(Get-CimInstance -ClassName Win32_Process -ErrorAction SilentlyContinue)
    $byParent = @{}
    foreach ($p in $procs) {
        $k = [int]$p.ParentProcessId
        if (-not $byParent.ContainsKey($k)) { $byParent[$k] = New-Object System.Collections.Generic.List[object] }
        $byParent[$k].Add($p)
    }
    $root = $procs | Where-Object { [int]$_.ProcessId -eq $RootPid } | Select-Object -First 1
    if (-not $root) { return }
    $order = New-Object System.Collections.Generic.List[object]
    $queue = New-Object System.Collections.Generic.Queue[object]
    $queue.Enqueue($root)
    while ($queue.Count -gt 0) {
        $cur = $queue.Dequeue()
        $order.Add($cur)
        if ($byParent.ContainsKey([int]$cur.ProcessId)) {
            foreach ($c in $byParent[[int]$cur.ProcessId]) {
                if ($c.CreationDate -ge $cur.CreationDate -and [int]$c.ProcessId -ne [int]$cur.ProcessId) { $queue.Enqueue($c) }
            }
        }
    }
    for ($i = $order.Count - 1; $i -ge 0; $i--) {
        $p = $order[$i]
        if ($p.Name -eq "$tiaProcessName.exe") { continue }
        Stop-Process -Id ([int]$p.ProcessId) -Force -ErrorAction SilentlyContinue
    }
}

# Runs a command line through a generated .cmd (stdout+stderr to artifacts\runs\<id>\<Id>.log) and waits for
# the cmd.exe PROCESS to exit, at most $CheckTimeoutMinutes. It does not wait for any stream to close: a TIA
# Portal launched by the worker may inherit a handle of the redirected output and outlive the check (T3 run
# 20261208-121419-t3c hung for 20 minutes on `& cmd.exe ... | Out-Null`). On timeout the tree under cmd.exe is
# stopped (except TIA Portal, see Stop-ProcessTree) and the exit code is 124.
function Invoke-Logged([string]$Id, [string]$CommandLine) {
    $log = Join-Path $runDir "$Id.log"
    $cmd = Join-Path $runDir "$Id.cmd"
    $content = @('@echo off', ('cd /d "{0}"' -f $repo), ('{0} > "{1}" 2>&1' -f $CommandLine, $log), 'exit /b %ERRORLEVEL%') -join "`r`n"
    [IO.File]::WriteAllText($cmd, $content, (New-Object Text.ASCIIEncoding))
    $windowStart = [DateTime]::UtcNow
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = Join-Path $env:SystemRoot 'System32\cmd.exe'
    $psi.Arguments = '/d /c "{0}"' -f $cmd
    $psi.WorkingDirectory = $repo
    $psi.UseShellExecute = $false
    $proc = [Diagnostics.Process]::Start($psi)
    if ($proc.WaitForExit($CheckTimeoutMinutes * 60000)) {
        $code = $proc.ExitCode
    } else {
        Stop-ProcessTree -RootPid $proc.Id
        [void]$proc.WaitForExit(30000)
        $code = 124
        $note = "t3: TIMEOUT: check $Id did not finish within $CheckTimeoutMinutes min; its process tree was stopped (TIA Portal left for the orphan check)"
        Write-Output $note | Out-Host
        try { [IO.File]::AppendAllText($log, "`r`n$note`r`n", (New-Object Text.ASCIIEncoding)) } catch { }
    }
    $proc.Dispose()
    $sw.Stop()
    $checkWindows.Add([pscustomobject]@{ id = $Id; start = $windowStart; end = [DateTime]::UtcNow })
    Remove-Item -LiteralPath $cmd -Force -ErrorAction SilentlyContinue
    return @{ exit = $code; ms = $sw.ElapsedMilliseconds; log = "$relRunDir/$Id.log"; full = $log }
}

# TIA Portal processes recorded in tmp\<run-id>\pids.txt (launched during this run) that are still running:
# pid AND start time must match the record (+-1 s, as kill-orphans.ps1), pre-existing pids are excluded.
function Get-LaunchedAlive {
    # Returns pids. A live process counts only if its NAME is TIA Portal and its start time (Process.StartTime,
    # else the CIM CreationDate) matches the record: T3 run 20261208-132958-t3e counted an svchost.exe that had
    # reused the pid of an exited TIA (its StartTime is not readable, and that error was taken as a match).
    $alive = @()
    foreach ($r in @(Get-LaunchedRecords)) {
        $p = Get-Process -Id $r.pid -ErrorAction SilentlyContinue
        if (-not $p -or $p.ProcessName -ne $tiaProcessName) { continue }
        if ($r.start -gt 0) {
            $t = [long]0
            try { $t = $p.StartTime.ToUniversalTime().Ticks } catch {
                $c = Get-CimInstance -ClassName Win32_Process -Filter ("ProcessId={0}" -f $r.pid) -ErrorAction SilentlyContinue
                if ($c -and $c.CreationDate) { $t = $c.CreationDate.ToUniversalTime().Ticks }
            }
            if ($t -le 0 -or [math]::Abs($t - $r.start) -gt 10000000) { continue }
        }
        if ($alive -notcontains $r.pid) { $alive += $r.pid }
    }
    return $alive
}

# Records of tmp\<run-id>\pids.txt: pid, start ticks, owner pid, recorded time (UTC); pre-existing pids excluded.
function Get-LaunchedRecords {
    $list = @()
    foreach ($line in (Get-Content -LiteralPath $pidFile -ErrorAction SilentlyContinue)) {
        $f = $line.Split("`t")
        if ($f.Count -lt 3 -or $f[0] -ne 'tia') { continue }
        $id = 0; $start = [long]0; $owner = 0; $rec = [DateTime]::MinValue
        if (-not [int]::TryParse($f[1], [ref]$id) -or $protectedPids.ContainsKey($id)) { continue }
        [void][long]::TryParse($f[2], [ref]$start)
        if ($f.Count -ge 4) { [void][int]::TryParse($f[3], [ref]$owner) }
        if ($f.Count -ge 7) {
            [void][DateTime]::TryParse($f[6], [Globalization.CultureInfo]::InvariantCulture,
                [Globalization.DateTimeStyles]::AdjustToUniversal -bor [Globalization.DateTimeStyles]::AssumeUniversal, [ref]$rec)
        }
        $list += [pscustomobject]@{ pid = $id; start = $start; owner = $owner; recorded = $rec }
    }
    return $list
}

# The check whose Invoke-Logged time window contains the launch record of $TiaPid (who launched it).
function Get-LaunchingCheck([int]$TiaPid) {
    $r = @(Get-LaunchedRecords | Where-Object { $_.pid -eq $TiaPid }) | Select-Object -Last 1
    if (-not $r) { return 'unknown check' }
    foreach ($w in $checkWindows) {
        if ($r.recorded -ge $w.start -and $r.recorded -le $w.end) {
            return ("{0} (worker pid {1}, launched {2:HH:mm:ss}Z)" -f $w.id, $r.owner, $r.recorded)
        }
    }
    return ("unknown check (worker pid {0}, launched {1:HH:mm:ss}Z)" -f $r.owner, $r.recorded)
}

# After a check that launches TIA: every TIA launched so far must be gone within $Grace seconds (the worker
# closes a TIA it launched on disconnect / shutdown). Whatever is still running is recorded against the check
# that LAUNCHED it (time window of its record), not the check that just ended; the orphan check then fails, even
# if the instance exits or is stopped later.
$leftovers = New-Object System.Collections.Generic.List[string]
$reportedLeft = @{}
function Watch-Leftovers([string]$CheckId, [int]$Grace = 60) {
    $deadline = (Get-Date).AddSeconds($Grace)
    do {
        $alive = @(Get-LaunchedAlive | Where-Object { -not $reportedLeft.ContainsKey($_) })
        if ($alive.Count -eq 0) { return }
        Start-Sleep -Seconds 2
    } while ((Get-Date) -lt $deadline)
    foreach ($a in $alive) {
        $reportedLeft[$a] = $true
        $msg = "TIA pid {0} launched by {1} still running {2} s after {3} ended" -f $a, (Get-LaunchingCheck $a), $Grace, $CheckId
        $leftovers.Add($msg)
        Write-Output "t3: $msg"
    }
}

function Invoke-Ps([string]$Id, [string]$Script, [string]$Arguments) {
    return Invoke-Logged -Id $Id -CommandLine ('powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{0}" {1}' -f (Join-Path $PSScriptRoot $Script), $Arguments)
}

function Get-TiaPids {
    return @(Get-Process -Name $tiaProcessName -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
}

function Read-Json([string]$Path) {
    return ([IO.File]::ReadAllText($Path)).TrimStart([char]0xFEFF) | ConvertFrom-Json
}

$checkIds = @("contract-$Version", "selftest-$Version", "write-$Version", "attach-$Version", "hw-$Version", "code-$Version", "data-$Version", "object-$Version", "golden-$Version", "direct-$Version", "xref-$Version", "tagsio-$Version", "hwchan-$Version", "fieldpatch-$Version", "sessclosed-$Version", "compileretrieve-$Version", "orphans-$Version")
$integrationId = "integration-tia-$Version"

function Skip-All([string]$Reason) {
    foreach ($id in $checkIds) { Add-Check -Id $id -Status 'skipped' -Reason $Reason }
    Add-Check -Id $integrationId -Status 'skipped' -Reason $Reason
}

function Fail-All([string]$Reason, [string]$Log) {
    foreach ($id in $checkIds) { Add-Check -Id $id -Status 'skipped' -Reason "not run: $Reason" }
    Add-Check -Id $integrationId -Status 'fail' -Reason $Reason -Log $Log
}

function Copy-Fixture([string]$Source, [string]$DestParent) {
    New-Item -ItemType Directory -Force -Path $DestParent | Out-Null
    Copy-Item -LiteralPath $Source -Destination $DestParent -Recurse -Force
    return (Join-Path $DestParent (Split-Path -Leaf $Source))
}

# Runs tests\scenarios\<Name>.yaml through `tia-mcp e2e` against the installed worker and records check $Id:
# pass = exit 0 with the "<Name>: N steps passed" line; failing steps go to failing_tests as <Name>/<step>.
function Invoke-Scenario([string]$Id, [string]$Name, [string]$ProjectFile, [string]$Root, [string]$ExtraArgs = '') {
    $scenario = Join-Path $repo "tests\scenarios\$Name.yaml"
    $env:TIA_MCP_TIA_VERSION = $Version
    $line = '"{0}" e2e "{1}" --worker "{2}" --project "{3}" --allowed-root "{4}"' -f $mcpExe, $scenario, $workerExe, $ProjectFile, $Root
    if ($ExtraArgs) { $line += ' ' + $ExtraArgs }
    $r = Invoke-Logged -Id $Id -CommandLine $line
    Watch-Leftovers -CheckId $Id
    Remove-Item Env:\TIA_MCP_TIA_VERSION -ErrorAction SilentlyContinue
    $summary = Select-String -LiteralPath $r.full -Pattern ('^{0}: \d+ steps passed.*' -f [regex]::Escape($Name)) -ErrorAction SilentlyContinue | Select-Object -Last 1
    if ($r.exit -eq 0 -and $summary) {
        Add-Check -Id $Id -Status 'pass' -Reason $summary.Line -DurationMs $r.ms -Log $r.log
    } else {
        $failing = @(Select-String -LiteralPath $r.full -Pattern ('^FAIL {0}: ([^:]+):' -f [regex]::Escape($Name)) -ErrorAction SilentlyContinue |
                ForEach-Object { "$Name/" + $_.Matches[0].Groups[1].Value } | Select-Object -First 50)
        Add-Check -Id $Id -Status 'fail' -Reason ("exit {0}; {1} failing step(s)" -f $r.exit, $failing.Count) -DurationMs $r.ms -Log $r.log -FailingTests $failing
    }
}

# ------------------------------------------------------------------------------------------------
$ran = $false
$snapshotTaken = $false
:main do {
    # 1. doctor: installed version and Openness group active in this logon session.
    $r = Invoke-Ps -Id 'doctor' -Script 'doctor.ps1' -Arguments '-Quiet'
    $doctorPath = Join-Path $repo 'artifacts\doctor.json'
    if (-not (Test-Path -LiteralPath $doctorPath)) { Fail-All -Reason 'doctor.ps1 wrote no artifacts/doctor.json' -Log $r.log; break main }
    $doctor = Read-Json $doctorPath
    $installed = @($doctor.installations | Where-Object { $_.version -eq $Version })
    if ($installed.Count -eq 0) { Skip-All -Reason "TIA Portal $Version not installed (doctor.json)"; break main }
    if (-not $doctor.openness_group.in_token) {
        Skip-All -Reason 'Openness group not active in this logon session'
        break main
    }

    # TIA instances running before anything is launched: never touched (kill-orphans reads this file).
    $prePids = Get-TiaPids
    [IO.File]::WriteAllText($prePidFile, (($prePids | ForEach-Object { [string]$_ }) -join "`r`n") + "`r`n", (New-Object Text.ASCIIEncoding))
    foreach ($p in $prePids) { $protectedPids[[int]$p] = $true }
    $snapshotTaken = $true

    # 2. fixtures.
    $r = Invoke-Ps -Id "make-fixtures-$Version" -Script 'make-fixtures.ps1' -Arguments ('-Version {0} -PidFile "{1}"' -f $Version, $pidFile)
    Watch-Leftovers -CheckId "make-fixtures-$Version"
    if ($r.exit -eq 2) { Fail-All -Reason 'make-fixtures: Openness access denied (group not active or approval prompt not answered)' -Log $r.log; break main }
    if ($r.exit -ne 0) { Fail-All -Reason "make-fixtures failed (exit $($r.exit))" -Log $r.log; break main }
    $fixDir = Join-Path $repo ".tia-fixtures\$Version"
    $manifestPath = Join-Path $fixDir 'fixtures.manifest.json'
    $manifest = Read-Json $manifestPath
    $projFolder = Join-Path $fixDir ([string]$manifest.project.folder)
    $projFileRel = [string]$manifest.project.file
    $projFileName = Split-Path -Leaf $projFileRel

    # 3. worker.
    $r = Invoke-Ps -Id "install-worker-$Version" -Script 'install-worker.ps1' -Arguments ('-Version {0}' -f $Version)
    if ($r.exit -ne 0) { Fail-All -Reason "install-worker failed (exit $($r.exit))" -Log $r.log; break main }
    $workerExe = Join-Path $env:LOCALAPPDATA "tia-mcp\workers\$Version\Worker.$Version.exe"
    if (-not (Test-Path -LiteralPath $workerExe)) { Fail-All -Reason "installed worker not found: $workerExe" -Log $r.log; break main }

    # 4. fixture integrity, then a fresh copy.
    $bad = @()
    foreach ($f in @($manifest.files)) {
        $p = Join-Path $fixDir ([string]$f.path).Replace('/', '\')
        if (-not $f.sha256) { continue }
        if (-not (Test-Path -LiteralPath $p)) { $bad += "$($f.path) missing"; continue }
        $h = (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($h -ne $f.sha256) { $bad += "$($f.path) changed" }
    }
    if ($bad.Count -gt 0) {
        $log = Join-Path $runDir 'fixture-integrity.log'
        [IO.File]::WriteAllText($log, (($bad -join "`r`n") + "`r`n"), (New-Object Text.UTF8Encoding $false))
        Fail-All -Reason ("fixture differs from its manifest ({0} file(s)); run make-fixtures.ps1 -Force" -f $bad.Count) -Log "$relRunDir/fixture-integrity.log"
        break main
    }
    $contractProjDir = Copy-Fixture -Source $projFolder -DestParent (Join-Path $tmpDir 'contract')
    $contractProject = Join-Path $contractProjDir $projFileName
    $selftestProjDir = Copy-Fixture -Source $projFolder -DestParent (Join-Path $tmpDir 'selftest')
    # Write workflow scenario: its own copy; the allowed root is the copy's PARENT so promote can keep the
    # backup of the original next to it (ADR-0010).
    $writeRoot = Join-Path $tmpDir 'write'
    $writeProjDir = Copy-Fixture -Source $projFolder -DestParent $writeRoot
    # Attach scenario: its own copy, opened by the TIA that session main launches.
    $attachProjDir = Copy-Fixture -Source $projFolder -DestParent (Join-Path $tmpDir 'attach')
    # Hardware scenario (M3): its own copy; allowed root = the copy's parent, like the write workflow.
    $hwRoot = Join-Path $tmpDir 'hw'
    $hwProjDir = Copy-Fixture -Source $projFolder -DestParent $hwRoot
    # Code scenario (tia_code): its own copy; allowed root = the copy's parent.
    $codeRoot = Join-Path $tmpDir 'code'
    $codeProjDir = Copy-Fixture -Source $projFolder -DestParent $codeRoot
    $directRoot = Join-Path $tmpDir 'direct'
    $directProjDir = Copy-Fixture -Source $projFolder -DestParent $directRoot
    # Cross-references (ADR-0028): its own copy; allowed root = the copy's parent.
    $xrefRoot = Join-Path $tmpDir 'xref'
    $xrefProjDir = Copy-Fixture -Source $projFolder -DestParent $xrefRoot
    # Tag table files, bulk tags, I/O addresses (section 6.9): its own copy; allowed root = the copy's parent.
    $tagsioRoot = Join-Path $tmpDir 'tagsio'
    $tagsioProjDir = Copy-Fixture -Source $projFolder -DestParent $tagsioRoot
    # Channels of a device item (section 6.10): its own copy; allowed root = the copy's parent.
    $hwchanRoot = Join-Path $tmpDir 'hwchan'
    $hwchanProjDir = Copy-Fixture -Source $projFolder -DestParent $hwchanRoot
    $fieldRoot = Join-Path $tmpDir 'field'
    $fieldProjDir = Copy-Fixture -Source $projFolder -DestParent $fieldRoot
    $closedRoot = Join-Path $tmpDir 'closed'
    $closedProjDir = Copy-Fixture -Source $projFolder -DestParent $closedRoot
    # Compile message listing and the detached retrieve_archive (field log 2026-12-15): own copy, allowed root = parent.
    $crRoot = Join-Path $tmpDir 'compileretrieve'
    $crProjDir = Copy-Fixture -Source $projFolder -DestParent $crRoot
    # M6 data scenario (AC-031) and generic object layer / libraries scenario (AC-082): own copies, allowed root = parent.
    $dataRoot = Join-Path $tmpDir 'data'
    $dataProjDir = Copy-Fixture -Source $projFolder -DestParent $dataRoot
    $objectRoot = Join-Path $tmpDir 'object'
    $objectProjDir = Copy-Fixture -Source $projFolder -DestParent $objectRoot
    # Golden project (AC-093): built from scratch below the runner's scratch folder; no fixture copy needed.
    $goldenRoot = Join-Path $tmpDir 'golden'
    New-Item -ItemType Directory -Force -Path $goldenRoot | Out-Null

    $ran = $true
    $env:TIA_MCP_PID_FILE = $pidFile

    # 6. contract suite against the real worker.
    $env:TIA_CONTRACT_WORKER = $workerExe
    $env:TIA_CONTRACT_PROJECT = $contractProject
    $env:TIA_CONTRACT_TIMEOUT_MS = [string]$ContractTimeoutMs
    $r = Invoke-Logged -Id "contract-$Version" -CommandLine 'cargo test -p tia-fake-worker --test contract -- --nocapture'
    Watch-Leftovers -CheckId "contract-$Version"
    Remove-Item Env:\TIA_CONTRACT_WORKER, Env:\TIA_CONTRACT_PROJECT, Env:\TIA_CONTRACT_TIMEOUT_MS -ErrorAction SilentlyContinue
    $summary = Select-String -LiteralPath $r.full -Pattern '^contract suite against .*' -ErrorAction SilentlyContinue | Select-Object -Last 1
    $summaryText = if ($summary) { $summary.Line -replace '^contract suite against \[[^\]]*\]: ', '' } else { 'no summary line' }
    if ($r.exit -eq 0) {
        Add-Check -Id "contract-$Version" -Status 'pass' -Reason $summaryText -DurationMs $r.ms -Log $r.log
    } else {
        $failing = @(Select-String -LiteralPath $r.full -Pattern '^(\d\d_[A-Za-z0-9_]+\.json) \(' -ErrorAction SilentlyContinue |
                ForEach-Object { $_.Matches[0].Groups[1].Value } | Sort-Object -Unique | Select-Object -First 50)
        Add-Check -Id "contract-$Version" -Status 'fail' -Reason ("exit {0}; {1}" -f $r.exit, $summaryText) -DurationMs $r.ms -Log $r.log -FailingTests $failing
    }

    # 7. MCP-level scenarios through the e2e scenario runner, each on its own fresh copy against the installed
    #    worker; the allowed root lets open_project pass the path guard.
    $b = Invoke-Logged -Id 'build-tia-mcp' -CommandLine 'cargo build -p tia-mcp'
    $mcpExe = Join-Path $repo 'target\debug\tia-mcp.exe'
    $scenarioChecks = @("selftest-$Version", "write-$Version", "attach-$Version", "hw-$Version", "code-$Version", "data-$Version", "object-$Version", "golden-$Version", "direct-$Version", "xref-$Version", "tagsio-$Version", "hwchan-$Version", "fieldpatch-$Version", "sessclosed-$Version", "compileretrieve-$Version")
    if ($b.exit -ne 0 -or -not (Test-Path -LiteralPath $mcpExe)) {
        foreach ($id in $scenarioChecks) {
            Add-Check -Id $id -Status 'fail' -Reason "building tia-mcp failed (exit $($b.exit))" -DurationMs $b.ms -Log $b.log
        }
    } else {
        # 7a. read path (selftest): tree, blocks, export determinism, tags + usages, UDTs, tia_object, selftest.
        Invoke-Scenario -Id "selftest-$Version" -Name 't3-read' -ProjectFile (Join-Path $selftestProjDir $projFileName) -Root $selftestProjDir
        # 7b. write workflow (working copy, snapshots, rollback, tag usages, referenced-tag guard, promote, discard).
        Invoke-Scenario -Id "write-$Version" -Name 't3-write' -ProjectFile (Join-Path $writeProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $writeRoot).Path
        # 7c. attach (AC-020): session main launches TIA WITH UI (a window appears on the desktop) and opens the
        #     project; a second MCP session attaches to that pid, reads, detaches; main closes TIA.
        Invoke-Scenario -Id "attach-$Version" -Name 't3-attach' -ProjectFile (Join-Path $attachProjDir $projFileName) -Root $attachProjDir
        # 7d. hardware (AC-060..062, 064, 065): catalog search, devices, subnet, IO system, node attributes with
        #     read-back, hardware compile, AML export, delete; all on the working copy (mode edit), then discard.
        Invoke-Scenario -Id "hw-$Version" -Name 't3-hw' -ProjectFile (Join-Path $hwProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $hwRoot).Path
        # 7e. code (tia_code, AC-044, AC-050..053): import the golden LAD block, analysis, patch, diff vs snapshot,
        #     rename of a fixture tag with compile 0 errors, explain while a compile runs; then discard.
        Invoke-Scenario -Id "code-$Version" -Name 't3-code' -ProjectFile (Join-Path $codeProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $codeRoot).Path
        # 7f. data (AC-031): constants, UDTs, DBs create / modify / delete and export -> import -> export round trips.
        Invoke-Scenario -Id "data-$Version" -Name 't3-data' -ProjectFile (Join-Path $dataProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $dataRoot).Path
        # 7g. generic object layer and libraries (AC-082): describe / get / set / invoke per domain with the class gate,
        #     project library and a system global library (read-only), master copy create + instantiate.
        Invoke-Scenario -Id "object-$Version" -Name 't3-object' -ProjectFile (Join-Path $objectProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $objectRoot).Path
        # 7h. golden project (AC-093): CPU + ET 200SP, tags, UDT, DB, FB (SCL), FC (LAD via SD), OB1 from scratch, compile
        #     0 errors, normalized exports equal to tests/golden/project/. The project lives in the runner's scratch folder.
        Invoke-Scenario -Id "golden-$Version" -Name 't3-golden' -ProjectFile (Join-Path $goldenRoot 'unused.ap21') `
            -Root (Resolve-Path -LiteralPath $goldenRoot).Path
        # 7i. edit strategy direct (ADR-0020): writes on the open project in Openness transactions (one undo step each,
        #     rollback on failure), compile outside, unsaved_changes, backup before a bulk delete + restore_backup,
        #     working-copy actions refused, close / disconnect with unsaved changes need save or discard.
        Invoke-Scenario -Id "direct-$Version" -Name 't3-direct' -ProjectFile (Join-Path $directProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $directRoot).Path
        # 7j. cross-references (ADR-0028): find_references through TIA's CrossReferenceService against the export set
        #     on the same fixture (SCL and LAD users, DB members, tags), fallback to the export set; then discard.
        Invoke-Scenario -Id "xref-$Version" -Name 't3-xref' -ProjectFile (Join-Path $xrefProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $xrefRoot).Path
        # 7k. tag table files, bulk tags with the conflict report, multilingual comments, I/O addresses (section 6.9).
        Invoke-Scenario -Id "tagsio-$Version" -Name 't3-tags-io' -ProjectFile (Join-Path $tagsioProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $tagsioRoot).Path
        # 7l. channels (section 6.10): an ET 200SP AQ module, its channels and their parameters, a channel parameter
        #     written with read-back, refused values (not a member / not accepted by the module); then discard.
        Invoke-Scenario -Id "hwchan-$Version" -Name 't3-hw-channels' -ProjectFile (Join-Path $hwchanProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $hwchanRoot).Path
        # 7m. patch of SD-made LAD blocks (field report 2026-12-14): TIA refuses the `Card` template it exports on
        #     Sub boxes; patch drops it (IMPORT_FIXED) and a failed patch rolls back verified by a fresh export.
        Invoke-Scenario -Id "fieldpatch-$Version" -Name 't3-field-patch' -ProjectFile (Join-Path $fieldProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $fieldRoot).Path
        # 7n. session robustness (ADR-0019 amendment): project closed in TIA by another client, then TIA exits;
        #     already_closed, NOT_CONNECTED naming the exit, launch at once.
        Invoke-Scenario -Id "sessclosed-$Version" -Name 't3-session-closed' -ProjectFile (Join-Path $closedProjDir $projFileName) -Root $closedProjDir
        # 7o. field log 2026-12-15: compile message listing (totals, max_messages, severity, truncation), project_modified,
        #     retrieve_archive detached (in progress within the wait budget, status, completion); archive made by the scenario.
        Invoke-Scenario -Id "compileretrieve-$Version" -Name 't3-compile-retrieve' -ProjectFile (Join-Path $crProjDir $projFileName) `
            -Root (Resolve-Path -LiteralPath $crRoot).Path
    }
} while ($false)

Remove-Item Env:\TIA_MCP_PID_FILE -ErrorAction SilentlyContinue

# 8. orphans: give launched TIA instances time to close, then stop whatever the run left behind
#    (also after a failed make-fixtures, which may have launched TIA; the check is recorded only if tests ran).
#    The check FAILS if any TIA launched by the run was still running when its check ended (Watch-Leftovers,
#    60 s grace) or when the run ended (after up to 120 s), even if it exited or was stopped by someone else
#    later: a run where TIA had to be killed is a failure of the disconnect behaviour, not a pass.
if ($snapshotTaken) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $deadline = (Get-Date).AddSeconds(120)
    do {
        $aliveAtEnd = @(Get-LaunchedAlive)
        if ($aliveAtEnd.Count -eq 0) { break }
        Start-Sleep -Seconds 2
    } while ((Get-Date) -lt $deadline)
    $r = Invoke-Ps -Id "orphans-$Version" -Script 'kill-orphans.ps1' -Arguments ('-RunId {0}' -f $RunId)
    $sw.Stop()
    $last = Select-String -LiteralPath $r.full -Pattern '^ORPHANS found=(\d+) killed=(\d+) failed=(\d+) skipped=(\d+)' | Select-Object -Last 1
    $problems = @($leftovers.ToArray())
    if ($aliveAtEnd.Count -gt 0) { $problems += ("TIA pid(s) {0} still running 120 s after the run ended (launched by: {1})" -f ($aliveAtEnd -join ','), (($aliveAtEnd | ForEach-Object { Get-LaunchingCheck $_ }) -join '; ')) }
    if (-not $ran) {
        $summaryLine = 'no summary'
        if ($last) { $summaryLine = $last.Line }
        Write-Output ("t3: orphan cleanup after an aborted run: {0} (log {1})" -f $summaryLine, $r.log)
    } elseif (-not $last) {
        $problems += "kill-orphans gave no summary (exit $($r.exit))"
        Add-Check -Id "orphans-$Version" -Status 'fail' -Reason ($problems -join '; ') -DurationMs $sw.ElapsedMilliseconds -Log $r.log
    } else {
        $g = $last.Matches[0].Groups
        $found = [int]$g[1].Value
        if ($found -gt 0 -or $r.exit -ne 0) {
            $problems += ("kill-orphans: {0} process(es) launched by the run were still running (killed {1}, failed {2}, skipped {3})" -f $found, $g[2].Value, $g[3].Value, $g[4].Value)
        }
        if ($problems.Count -eq 0) {
            Add-Check -Id "orphans-$Version" -Status 'pass' -Reason 'every TIA launched by the run exited when its check ended; nothing left behind' -DurationMs $sw.ElapsedMilliseconds -Log $r.log
        } else {
            Add-Check -Id "orphans-$Version" -Status 'fail' -Reason ($problems -join '; ') -DurationMs $sw.ElapsedMilliseconds -Log $r.log
        }
    }
}

# 9. summary check for the version (when the run got as far as the tests; otherwise Skip-All/Fail-All set it).
if ($ran) {
    $mine = @($checks | Where-Object { $checkIds -contains $_.id })
    $failedIds = @($mine | Where-Object { $_.status -eq 'fail' } | ForEach-Object { $_.id })
    $skippedIds = @($mine | Where-Object { $_.status -eq 'skipped' } | ForEach-Object { $_.id })
    if ($failedIds.Count -gt 0) {
        Add-Check -Id $integrationId -Status 'fail' -Reason ('failed: ' + ($failedIds -join ', '))
    } elseif ($skippedIds.Count -gt 0) {
        Add-Check -Id $integrationId -Status 'skipped' -Reason ('skipped: ' + ($skippedIds -join ', '))
    } else {
        Add-Check -Id $integrationId -Status 'pass' -Reason "contract, selftest, write workflow, attach, hardware, code, data, object, golden, direct edit and orphan checks passed on TIA Portal $Version"
    }
}

# 10. keep the pid records with the logs, clean tmp, record the checks.
foreach ($f in @($pidFile, $prePidFile)) {
    if (Test-Path -LiteralPath $f) { Copy-Item -LiteralPath $f -Destination (Join-Path $runDir (Split-Path -Leaf $f)) -Force }
}
if (-not $KeepTmp) {
    $full = [IO.Path]::GetFullPath($tmpDir)
    if ($full.StartsWith([IO.Path]::GetFullPath($tmpRoot) + '\', [StringComparison]::OrdinalIgnoreCase)) {
        try { Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction Stop }
        catch { Write-Output "t3: could not remove $tmpDir : $($_.Exception.Message)" }
    }
}

$checksPath = Join-Path $runDir "t3-$Version.checks.json"
[IO.File]::WriteAllText($checksPath, (ConvertTo-Json -InputObject @($checks.ToArray()) -Depth 5), (New-Object Text.UTF8Encoding $false))
Write-Output "t3: checks written to $relRunDir/t3-$Version.checks.json"

if ($Report) {
    $reportPath = [IO.Path]::GetFullPath($Report)
    $tiaVerify = Join-Path $repo 'target\debug\tia-verify.exe'
    if (-not (Test-Path -LiteralPath $tiaVerify)) {
        $b = Invoke-Logged -Id 'build-tia-verify' -CommandLine 'cargo build -q -p tia-verify'
        if ($b.exit -ne 0) { Write-Output "t3: building tia-verify failed; checks only in $checksPath"; exit 1 }
    }
    $ErrorActionPreference = 'Continue'
    if (-not (Test-Path -LiteralPath $reportPath)) {
        $null = & $tiaVerify new --run-id $RunId --out $reportPath --doctor (Join-Path $repo 'artifacts\doctor.json') 2>&1
        if ($LASTEXITCODE -ne 0) { Write-Output "t3: tia-verify new failed"; exit 1 }
    }
    foreach ($c in $checks) {
        $a = @('add-check', '--report', $reportPath, '--tier', $c.tier, '--id', $c.id, '--status', $c.status,
            '--duration-ms', [string]$c.duration_ms, '--tia-version', $c.version)
        if ($c.required) { $a += '--required' }
        if ($c.reason) { $a += @('--reason', $c.reason) }
        if ($c.log) { $a += @('--log', $c.log) }
        foreach ($ft in $c.failing_tests) { $a += @('--failing-test', $ft) }
        $out = & $tiaVerify @a 2>&1 | ForEach-Object { "$_" }
        if ($LASTEXITCODE -ne 0) { Write-Output ("t3: tia-verify add-check {0} failed: {1}" -f $c.id, ($out -join ' ')); exit 1 }
    }
    Write-Output "t3: $($checks.Count) check(s) added to $Report"
}

$notPassed = @($checks | Where-Object { $_.status -ne 'pass' })
if ($notPassed.Count -gt 0) { exit 1 }
exit 0
