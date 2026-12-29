<#
.SYNOPSIS
  tia-mcp verification pipeline (SPEC 7.1, 7.6, 7.8).
.DESCRIPTION
  Runs the verification tiers and writes artifacts/verify-report.json (schema:
  schemas/verify-report.schema.json) plus a copy in artifacts/runs/<run-id>/.
  Every check logs to artifacts/runs/<run-id>/<check-id>.log.

    verify.ps1 -Quick            T0 + T1 + T2 (no TIA needed)
    verify.ps1 -Tier T3          one tier; an explicitly requested tier is always required
    verify.ps1                   all tiers T0..T5
    -Version V21|V19|V20         TIA version for T3/T4 (default: versions installed per doctor.json)

  Exit code = exit code of `tia-verify finalize`: 0 only if every required check passed.
  Skipped is never pass. Exit 2 = infrastructure failure (tia-verify could not be built/run);
  a fallback report with overall "fail" is still written in that case.

  Compatible with Windows PowerShell 5.1 (no &&, ||, ternary). Native commands run through
  cmd.exe with stdout+stderr redirected to the log file, so PowerShell never turns stderr
  lines into errors; the result is judged by the exit code only.
#>
[CmdletBinding()]
param(
    [ValidateSet('T0', 'T1', 'T2', 'T3', 'T4', 'T5')]
    [string]$Tier,
    [ValidateSet('V21', 'V19', 'V20')]
    [string]$Version,
    [switch]$Quick,
    # dotnet-build is required since the C# workers exist (M1). Without TIA assemblies the worker
    # projects skip their own compile (SkipWithoutTia.targets) and the build still succeeds.
    [bool]$RequireDotnetBuild = $true
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
[Environment]::CurrentDirectory = $repo

# Session environment: cargo, user-local .NET SDK, MinGW binutils (dlltool/as), telemetry opt-out.
. (Join-Path $PSScriptRoot 'env.ps1')

# --- run id, folders --------------------------------------------------------
$runId = (Get-Date).ToString('yyyyMMdd-HHmmss') + '-' + [guid]::NewGuid().ToString('N').Substring(0, 6)
$artifacts = Join-Path $repo 'artifacts'
$runDir = Join-Path $artifacts (Join-Path 'runs' $runId)
New-Item -ItemType Directory -Force -Path $runDir | Out-Null
$reportPath = Join-Path $artifacts 'verify-report.json'
$relRunDir = "artifacts/runs/$runId"

# --- tier selection -----------------------------------------------------------
if ($Tier) { $tiers = @($Tier) }
elseif ($Quick) { $tiers = @('T0', 'T1', 'T2') }
else { $tiers = @('T0', 'T1', 'T2', 'T3', 'T4', 'T5') }
$explicitTier = [bool]$Tier

# Installed TIA versions (from doctor.json) for T3/T4.
$installed = @()
$doctorPath = Join-Path $artifacts 'doctor.json'
if (Test-Path $doctorPath) {
    try {
        $doc = Get-Content -Raw -LiteralPath $doctorPath | ConvertFrom-Json
        $installed = @($doc.installations | Where-Object { $_.version } | ForEach-Object { $_.version } | Sort-Object -Unique)
    } catch { $installed = @() }
}
if ($Version) { $tiaVersions = @($Version) } else { $tiaVersions = $installed }

Write-Output "== tia-mcp verify  run $runId  tiers: $($tiers -join ',') =="

# --- check bookkeeping ----------------------------------------------------------
$checks = New-Object System.Collections.Generic.List[object]

function Add-Result {
    param([string]$T, [string]$Id, [string]$Status, [bool]$Required, [string]$Reason, [long]$DurationMs,
          [string]$Log, [string]$TiaVersion, [string[]]$FailingTests)
    $checks.Add([pscustomobject]@{
            tier = $T; id = $Id; status = $Status; required = $Required; reason = $Reason
            duration_ms = $DurationMs; log = $Log; version = $TiaVersion; failing_tests = @($FailingTests | Where-Object { $_ })
        })
    $req = 'optional'
    if ($Required) { $req = 'required' }
    $line = '  [{0}] {1,-18} {2,-8} {3,-8} {4,7} ms' -f $T, $Id, $req, $Status, $DurationMs
    if ($Reason) { $line += "  ($Reason)" }
    Write-Output $line
}

# Runs a native command line through cmd.exe; stdout+stderr go to <id>.log.
# Returns @{ exit = <int>; ms = <long>; log = <relative path> }.
function Invoke-Native {
    param([string]$Id, [string]$CommandLine)
    $logFile = Join-Path $runDir "$Id.log"
    $cmdFile = Join-Path $runDir "$Id.cmd"
    $content = @(
        '@echo off',
        ('cd /d "{0}"' -f $repo),
        ('{0} > "{1}" 2>&1' -f $CommandLine, $logFile),
        'exit /b %ERRORLEVEL%'
    ) -join "`r`n"
    [IO.File]::WriteAllText($cmdFile, $content, (New-Object Text.ASCIIEncoding))
    $sw = [Diagnostics.Stopwatch]::StartNew()
    & cmd.exe /d /c $cmdFile | Out-Null
    $code = $LASTEXITCODE
    $sw.Stop()
    Remove-Item -LiteralPath $cmdFile -Force -ErrorAction SilentlyContinue
    return @{ exit = $code; ms = $sw.ElapsedMilliseconds; log = "$relRunDir/$Id.log" }
}

# Failing cargo test ids from a log ("test foo::bar ... FAILED"), bounded.
function Get-FailingTests([string]$RelLog) {
    $full = Join-Path $repo $RelLog
    if (-not (Test-Path $full)) { return @() }
    $found = Select-String -LiteralPath $full -Pattern '^test (\S+) \.\.\. FAILED' -ErrorAction SilentlyContinue |
        ForEach-Object { $_.Matches[0].Groups[1].Value } | Sort-Object -Unique | Select-Object -First 50
    return @($found)
}

function Invoke-NativeCheck {
    param([string]$T, [string]$Id, [bool]$Required, [string]$CommandLine, [switch]$CargoTest)
    $r = Invoke-Native -Id $Id -CommandLine $CommandLine
    if ($r.exit -eq 0) {
        Add-Result -T $T -Id $Id -Status 'pass' -Required $Required -DurationMs $r.ms -Log $r.log
    } else {
        $failing = @()
        if ($CargoTest) { $failing = Get-FailingTests $r.log }
        Add-Result -T $T -Id $Id -Status 'fail' -Required $Required -Reason "exit code $($r.exit); see log" `
            -DurationMs $r.ms -Log $r.log -FailingTests $failing
    }
}

function Write-TextLog([string]$Id, [string[]]$Lines) {
    $logFile = Join-Path $runDir "$Id.log"
    [IO.File]::WriteAllText($logFile, (($Lines -join "`r`n") + "`r`n"), (New-Object Text.UTF8Encoding $false))
    return "$relRunDir/$Id.log"
}

# --- T0 static ---------------------------------------------------------------
function Invoke-T0 {
    Invoke-NativeCheck -T 'T0' -Id 'fmt' -Required $true -CommandLine 'cargo fmt --all -- --check'
    Invoke-NativeCheck -T 'T0' -Id 'clippy' -Required $true -CommandLine 'cargo clippy --workspace --all-targets -- -D warnings'

    # Offline-friendly subset; advisories need the network DB and are checked separately (see deny.toml).
    if (Get-Command cargo-deny -ErrorAction SilentlyContinue) {
        Invoke-NativeCheck -T 'T0' -Id 'deny' -Required $true -CommandLine 'cargo deny check licenses bans sources'
    } else {
        Add-Result -T 'T0' -Id 'deny' -Status 'skipped' -Required $true -DurationMs 0 `
            -Reason 'cargo-deny not installed (cargo install cargo-deny --locked)'
    }

    Invoke-NativeCheck -T 'T0' -Id 'siemens-guard' -Required $true `
        -CommandLine ('powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{0}"' -f (Join-Path $PSScriptRoot 'guard-siemens-binaries.ps1'))

    # AC-094: no network APIs in the sources, no HTTP/TLS client crates in the dependency tree.
    Invoke-NativeCheck -T 'T0' -Id 'no-network-src' -Required $true `
        -CommandLine ('powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{0}"' -f (Join-Path $PSScriptRoot 'check-no-network.ps1'))

    # AC-013: no version-sensitive (reworked V21) Openness API outside workers/**/Compat/.
    Invoke-NativeCheck -T 'T0' -Id 'compat' -Required $true `
        -CommandLine ('powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{0}"' -f (Join-Path $PSScriptRoot 'check-compat.ps1'))

    # AC-006: release tia-mcp.exe imports only Windows system DLLs (import list in the log).
    Invoke-NativeCheck -T 'T0' -Id 'single-exe' -Required $true `
        -CommandLine ('powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{0}"' -f (Join-Path $PSScriptRoot 'check-single-exe.ps1'))

    # schemas/*.json must parse (drift against the Rust model is tested by cargo test).
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $lines = @(); $bad = @()
    $schemaFiles = @(Get-ChildItem -Path (Join-Path $repo 'schemas') -Filter '*.json' -File -ErrorAction SilentlyContinue)
    foreach ($f in $schemaFiles) {
        try { Get-Content -Raw -LiteralPath $f.FullName | ConvertFrom-Json | Out-Null; $lines += "ok   $($f.Name)" }
        catch { $bad += $f.Name; $lines += "FAIL $($f.Name): $($_.Exception.Message)" }
    }
    $sw.Stop()
    $log = Write-TextLog 'schemas' $lines
    if ($schemaFiles.Count -eq 0) {
        Add-Result -T 'T0' -Id 'schemas' -Status 'fail' -Required $true -Reason 'no schemas/*.json found' -DurationMs $sw.ElapsedMilliseconds -Log $log
    } elseif ($bad.Count -gt 0) {
        Add-Result -T 'T0' -Id 'schemas' -Status 'fail' -Required $true -Reason ("invalid JSON: " + ($bad -join ', ')) -DurationMs $sw.ElapsedMilliseconds -Log $log
    } else {
        Add-Result -T 'T0' -Id 'schemas' -Status 'pass' -Required $true -DurationMs $sw.ElapsedMilliseconds -Log $log
    }

    # Coverage ledger: only run `check` if the tia-coverage binary advertises it.
    $help = Invoke-Native -Id 'coverage-ledger-help' -CommandLine 'cargo run -q -p tia-coverage -- --help'
    $helpText = ''
    $helpFull = Join-Path $repo $help.log
    if (Test-Path $helpFull) { $helpText = Get-Content -Raw -LiteralPath $helpFull }
    if ($help.exit -eq 0 -and $helpText -match '(?m)^\s+check\b') {
        Invoke-NativeCheck -T 'T0' -Id 'coverage-ledger' -Required $true -CommandLine 'cargo run -q -p tia-coverage -- check'
    } else {
        Add-Result -T 'T0' -Id 'coverage-ledger' -Status 'skipped' -Required $true -DurationMs $help.ms -Log $help.log `
            -Reason 'tia-coverage not implemented'
    }

    # .NET workers (required from M1 on, see -RequireDotnetBuild).
    $workers = Join-Path $repo 'workers'
    $projects = @()
    if (Test-Path $workers) {
        $projects = @(Get-ChildItem -Path $workers -Recurse -Include '*.sln', '*.slnx' -File -ErrorAction SilentlyContinue)
        if ($projects.Count -eq 0) { $projects = @(Get-ChildItem -Path $workers -Recurse -Filter '*.csproj' -File -ErrorAction SilentlyContinue) }
    }
    if ($projects.Count -eq 0) {
        Add-Result -T 'T0' -Id 'dotnet-build' -Status 'skipped' -Required $RequireDotnetBuild -DurationMs 0 -Reason 'no workers yet'
    } elseif (-not (Get-Command dotnet -ErrorAction SilentlyContinue)) {
        Add-Result -T 'T0' -Id 'dotnet-build' -Status 'skipped' -Required $RequireDotnetBuild -DurationMs 0 -Reason 'dotnet SDK not found'
    } else {
        $cmdLine = ($projects | ForEach-Object { 'dotnet build "{0}" -warnaserror -nologo' -f $_.FullName }) -join ' && '
        # (&& here is cmd.exe syntax inside the generated .cmd file, not PowerShell.)
        Invoke-NativeCheck -T 'T0' -Id 'dotnet-build' -Required $RequireDotnetBuild -CommandLine $cmdLine
    }
}

# --- T1 unit/property --------------------------------------------------------
function Invoke-T1 {
    Invoke-NativeCheck -T 'T1' -Id 'unit' -Required $true -CargoTest -CommandLine 'cargo test --workspace --lib --bins'
    # C# session logic without TIA (workers/Tools.SessionChecks, built by T0 dotnet-build; ADR-0015 amendment 2026-12-14).
    $sessionChecks = Join-Path $repo 'workers\bin\Tools\Debug\Tools.SessionChecks.exe'
    if (Test-Path $sessionChecks) {
        Invoke-NativeCheck -T 'T1' -Id 'csharp-checks' -Required $true -CommandLine ('"{0}"' -f $sessionChecks)
    } else {
        Add-Result -T 'T1' -Id 'csharp-checks' -Status 'skipped' -Required $RequireDotnetBuild -DurationMs 0 `
            -Reason 'workers\bin\Tools\Debug\Tools.SessionChecks.exe not built (T0 dotnet-build)'
    }
}

# --- T2 protocol/E2E with fake --------------------------------------------------
function Invoke-T2 {
    Invoke-NativeCheck -T 'T2' -Id 'integration' -Required $true -CargoTest -CommandLine 'cargo test --workspace --test "*"'
    $e2e = Join-Path $PSScriptRoot 'mcp-e2e.ps1'
    $scenarios = @(Get-ChildItem -Path (Join-Path $repo 'tests\scenarios') -Filter '*.yaml' -File -ErrorAction SilentlyContinue)
    if ((Test-Path $e2e) -and $scenarios.Count -gt 0) {
        foreach ($s in $scenarios) {
            $id = 'scenario-' + [IO.Path]::GetFileNameWithoutExtension($s.Name)
            Invoke-NativeCheck -T 'T2' -Id $id -Required $true `
                -CommandLine ('powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{0}" "{1}"' -f $e2e, $s.FullName)
        }
    } else {
        $why = 'scripts/mcp-e2e.ps1 missing'
        if (Test-Path $e2e) { $why = 'no tests/scenarios/*.yaml' }
        Add-Result -T 'T2' -Id 'scenarios' -Status 'skipped' -Required $false -DurationMs 0 -Reason $why
    }
}

# --- T3/T4/T5 stubs ------------------------------------------------------------
# An explicitly requested tier is required: if nothing ran, the run fails (skipped != pass).
# In a full run (no -Tier/-Quick), T3 is required when a TIA version is installed; T4 is optional
# until implemented (needs PLCSIM). T5 (scripts/bench.ps1, AC-096) is required whenever it runs.
function Invoke-T3 {
    $required = $explicitTier -or ($tiaVersions.Count -gt 0)
    if ($tiaVersions.Count -eq 0) {
        Add-Result -T 'T3' -Id 'integration-tia' -Status 'skipped' -Required $required -DurationMs 0 -Reason 'no TIA version installed (doctor.json)'
        return
    }
    foreach ($v in $tiaVersions) {
        Add-Result -T 'T3' -Id 'integration-tia' -Status 'skipped' -Required $required -DurationMs 0 -TiaVersion $v `
            -Reason 'T3 not implemented yet (real worker arrives in M1)'
    }
}

function Invoke-T4 {
    $v = ''
    if ($tiaVersions.Count -gt 0) { $v = $tiaVersions[0] }
    Add-Result -T 'T4' -Id 'online-plcsim' -Status 'skipped' -Required $explicitTier -DurationMs 0 -TiaVersion $v `
        -Reason 'T4 not implemented yet (PLCSIM download tests)'
}

function Invoke-T5 {
    # AC-096: criterion benches vs bench/baseline.json (regression budget SPEC 7.7). Not part of -Quick.
    $r = Invoke-Native -Id 'benchmarks' -CommandLine ('powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{0}"' -f (Join-Path $PSScriptRoot 'bench.ps1'))
    $log = $r.log
    $full = Join-Path $repo $r.log
    if (Test-Path $full) {
        $m = Select-String -LiteralPath $full -Pattern '^summary: (\S+)' -ErrorAction SilentlyContinue | Select-Object -Last 1
        if ($m) { $log = $m.Matches[0].Groups[1].Value }
    }
    if ($r.exit -eq 0) {
        Add-Result -T 'T5' -Id 'benchmarks' -Status 'pass' -Required $true -DurationMs $r.ms -Log $log
    } else {
        Add-Result -T 'T5' -Id 'benchmarks' -Status 'fail' -Required $true -DurationMs $r.ms -Log $log `
            -Reason "bench.ps1 exit $($r.exit) (regression, bench failure or invalid baseline); console log $($r.log)"
    }
}

# --- run ------------------------------------------------------------------------
# Build tia-verify first; it writes and judges the report.
$verifyBuild = Invoke-Native -Id 'tia-verify-build' -CommandLine 'cargo build -q -p tia-verify'
$tiaVerify = Join-Path $repo 'target\debug\tia-verify.exe'

foreach ($t in $tiers) {
    Write-Output "-- $t"
    switch ($t) {
        'T0' { Invoke-T0 }
        'T1' { Invoke-T1 }
        'T2' { Invoke-T2 }
        'T3' { Invoke-T3 }
        'T4' { Invoke-T4 }
        'T5' { Invoke-T5 }
    }
}

# --- report ---------------------------------------------------------------------
function Invoke-TiaVerify([string[]]$ArgList) {
    # stderr of a native exe becomes ErrorRecords under 2>&1 in PS 5.1; never let that throw.
    $ErrorActionPreference = 'Continue'
    $out = & $tiaVerify @ArgList 2>&1 | ForEach-Object { "$_" }
    return @{ exit = $LASTEXITCODE; out = $out }
}

$exitCode = 2
$useTool = ($verifyBuild.exit -eq 0) -and (Test-Path $tiaVerify)
if ($useTool) {
    $r = Invoke-TiaVerify @('new', '--run-id', $runId, '--out', $reportPath, '--doctor', $doctorPath)
    if ($r.exit -ne 0) { $useTool = $false; Write-Output ($r.out -join "`n") }
}
if ($useTool) {
    foreach ($c in $checks) {
        $a = @('add-check', '--report', $reportPath, '--tier', $c.tier, '--id', $c.id, '--status', $c.status,
            '--duration-ms', [string]$c.duration_ms)
        if ($c.required) { $a += '--required' }
        if ($c.reason) { $a += @('--reason', $c.reason) }
        if ($c.log) { $a += @('--log', $c.log) }
        if ($c.version) { $a += @('--tia-version', $c.version) }
        foreach ($ft in $c.failing_tests) { $a += @('--failing-test', $ft) }
        $r = Invoke-TiaVerify $a
        if ($r.exit -ne 0) { $useTool = $false; Write-Output ($r.out -join "`n"); break }
    }
}
if ($useTool) {
    $r = Invoke-TiaVerify @('finalize', '--report', $reportPath, '--status-json', (Join-Path $repo 'STATUS.json'))
    Write-Output ''
    Write-Output ($r.out -join "`n")
    $exitCode = $r.exit
    if ($exitCode -ne 0 -and $exitCode -ne 1) { $useTool = $false }
}

if (-not $useTool) {
    # Infrastructure fallback: tia-verify could not be built or run. Write a minimal report in the
    # same schema with overall = fail, so a broken toolchain can never look like a pass.
    Write-Output ''
    Write-Output "tia-verify unavailable (build log: $($verifyBuild.log)); writing fallback report, overall = fail"
    $now = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ss.fffZ")
    $tierObj = [ordered]@{}
    foreach ($t in @('T0', 'T1', 'T2', 'T3', 'T4', 'T5')) {
        $list = @()
        foreach ($c in ($checks | Where-Object { $_.tier -eq $t })) {
            $o = [ordered]@{ id = $c.id; required = $c.required; status = $c.status; duration_ms = $c.duration_ms }
            if ($c.reason) { $o.reason = $c.reason }
            if ($c.version) { $o.version = $c.version }
            if ($c.log) { $o.log_path = $c.log }
            if ($c.failing_tests.Count -gt 0) { $o.failing_tests = @($c.failing_tests) }
            $list += [pscustomobject]$o
        }
        $st = 'pass'
        if (@($list | Where-Object { $_.status -eq 'fail' }).Count -gt 0) { $st = 'fail' }
        elseif (@($list | Where-Object { $_.status -ne 'skipped' }).Count -eq 0) { $st = 'skipped' }
        $to = [ordered]@{ status = $st; checks = @($list) }
        if ($st -ne 'pass') { $to.reason = 'fallback report: tia-verify unavailable' }
        $tierObj[$t] = [pscustomobject]$to
    }
    $ErrorActionPreference = 'Continue'
    $sha = (& git rev-parse HEAD 2>$null | Select-Object -First 1)
    $dirty = [bool](& git status --porcelain 2>$null | Select-Object -First 1)
    $fallback = [ordered]@{
        schema_version = 1; run_id = $runId; started_at = $now; finished_at = $now
        host = $env:COMPUTERNAME; git_sha = "$sha"; git_dirty = $dirty
        versions_installed = @($installed); tiers = [pscustomobject]$tierObj
        acceptance = [pscustomobject]@{}; coverage = $null; benchmarks = $null; overall = 'fail'
    }
    $json = [pscustomobject]$fallback | ConvertTo-Json -Depth 8
    [IO.File]::WriteAllText($reportPath, $json, (New-Object Text.UTF8Encoding $false))
    $exitCode = 2
}

if (Test-Path $reportPath) { Copy-Item -LiteralPath $reportPath -Destination (Join-Path $runDir 'verify-report.json') -Force }
Write-Output ''
Write-Output "run id: $runId"
Write-Output "report: artifacts/verify-report.json (copy in $relRunDir/)"
Write-Output "exit:   $exitCode"
exit $exitCode
