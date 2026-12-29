<#
.SYNOPSIS
  tia-mcp T5 performance benchmarks (AC-096, SPEC 7.7).
.DESCRIPTION
  Runs the criterion benchmarks of the hot Rust paths, writes
  artifacts/bench/<run-id>/summary.json and compares every metric with the committed baseline
  bench/baseline.json.

    bench.ps1                    run all benches, compare, exit 1 on a regression
    bench.ps1 -UpdateBaseline    run all benches and rewrite bench/baseline.json from this run
                                 (per-bench budget overrides and their reasons are kept)
    bench.ps1 -Only tia-hw,tia-ir   run only these packages (baseline entries of the others are not checked)

  Compared metric: the criterion median (ns) per bench id, plus the p95 latency of the MCP round
  trips (tia-mcp bench, own sample of 500 calls). A metric fails when it is more than its budget
  slower than the baseline: default 20 % (SPEC 7.7), per-bench override in baseline.json
  (`budget_pct`, only together with a non-empty `reason`). Faster is never a failure.
  A metric without a baseline entry, or a baseline entry this run did not measure, is a warning
  (listed in summary.json and on the console), never a silent pass.
  SPEC 7.7 absolute targets (MCP overhead p95 < 5 ms) are reported as met / not met; they are
  information, not a T5 failure (only the regression budget fails T5).

  Exit code: 0 = all benches ran and no regression; 1 = regression, bench failure or invalid
  baseline. Compatible with Windows PowerShell 5.1.
#>
[CmdletBinding()]
param(
    [switch]$UpdateBaseline,
    [string[]]$Only,
    [string]$Baseline = 'bench/baseline.json'
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
[Environment]::CurrentDirectory = $repo
. (Join-Path $PSScriptRoot 'env.ps1')

$DefaultBudgetPct = 20.0   # SPEC 7.7
$P95TargetMs = 5.0         # SPEC 7.7: MCP overhead for calls that don't reach TIA

# package -> bench target
$suite = @(
    @{ pkg = 'tia-ir'; bench = 'ir' },
    @{ pkg = 'tia-analysis'; bench = 'analysis' },
    @{ pkg = 'tia-hw'; bench = 'hw' },
    @{ pkg = 'tia-protocol'; bench = 'envelope' },
    @{ pkg = 'tia-mcp'; bench = 'mcp_roundtrip' }
)
if ($Only) {
    $want = @($Only | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $suite = @($suite | Where-Object { $want -contains $_.pkg })
    if ($suite.Count -eq 0) { Write-Output "no bench matches -Only $($want -join ',')"; exit 1 }
}

$runId = (Get-Date).ToString('yyyyMMdd-HHmmss') + '-bench'
$outDir = Join-Path $repo (Join-Path 'artifacts\bench' $runId)
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$relOut = "artifacts/bench/$runId"
$criterionDir = Join-Path $repo 'target\criterion'
$latencyFile = Join-Path $outDir 'mcp-latency.json'
$startedAt = Get-Date
Write-Output "== tia-mcp bench  run $runId =="

function Invoke-Logged([string]$Id, [string]$CommandLine) {
    $logFile = Join-Path $outDir "$Id.log"
    $cmdFile = Join-Path $outDir "$Id.cmd"
    $content = @('@echo off', ('cd /d "{0}"' -f $repo), ('{0} > "{1}" 2>&1' -f $CommandLine, $logFile),
        'exit /b %ERRORLEVEL%') -join "`r`n"
    [IO.File]::WriteAllText($cmdFile, $content, (New-Object Text.ASCIIEncoding))
    $sw = [Diagnostics.Stopwatch]::StartNew()
    & cmd.exe /d /c $cmdFile | Out-Null
    $code = $LASTEXITCODE
    $sw.Stop()
    Remove-Item -LiteralPath $cmdFile -Force -ErrorAction SilentlyContinue
    return @{ exit = $code; ms = $sw.ElapsedMilliseconds; log = "$relOut/$Id.log" }
}

function Get-NativeLine([string]$Exe, [string[]]$ArgList) {
    $ErrorActionPreference = 'Continue'
    try { return ((& $Exe @ArgList 2>$null) | Select-Object -First 1) -as [string] } catch { return '' }
}

$errors = New-Object System.Collections.Generic.List[string]
$warnings = New-Object System.Collections.Generic.List[string]

# --- run ---------------------------------------------------------------------------
if (@($suite | Where-Object { $_.pkg -eq 'tia-mcp' }).Count -gt 0) {
    # The MCP round-trip bench needs the fake worker next to the bench-profile tia-mcp.
    $r = Invoke-Logged 'build-fake-worker' 'cargo build --release -p tia-fake-worker'
    Write-Output ('  build tia-fake-worker (release)   exit {0}  {1} ms' -f $r.exit, $r.ms)
    if ($r.exit -ne 0) { $errors.Add("build of tia-fake-worker failed: $($r.log)") }
    $env:TIA_MCP_FAKE_WORKER = Join-Path $repo 'target\release\tia-fake-worker.exe'
    $env:TIA_BENCH_LATENCY_OUT = $latencyFile
}
$runs = @()
foreach ($b in $suite) {
    $id = "bench-$($b.pkg)"
    $r = Invoke-Logged $id ('cargo bench -p {0} --bench {1} -- --noplot' -f $b.pkg, $b.bench)
    Write-Output ('  {0,-14} {1,-14} exit {2}  {3} ms  ({4})' -f $b.pkg, $b.bench, $r.exit, $r.ms, $r.log)
    if ($r.exit -ne 0) { $errors.Add("cargo bench -p $($b.pkg) failed (exit $($r.exit)): $($r.log)") }
    $runs += [pscustomobject]@{ package = $b.pkg; bench = $b.bench; exit = $r.exit; duration_ms = $r.ms; log = $r.log }
}

# --- collect -------------------------------------------------------------------------
# Only results written by this run (criterion keeps older bench dirs around).
$metrics = [ordered]@{}
if (Test-Path $criterionDir) {
    foreach ($bj in @(Get-ChildItem -Path $criterionDir -Recurse -Filter 'benchmark.json' -File)) {
        if ($bj.Directory.Name -ne 'new' -or $bj.LastWriteTime -lt $startedAt) { continue }
        $est = Join-Path $bj.Directory.FullName 'estimates.json'
        if (-not (Test-Path $est)) { continue }
        $meta = Get-Content -Raw -LiteralPath $bj.FullName | ConvertFrom-Json
        $e = Get-Content -Raw -LiteralPath $est | ConvertFrom-Json
        $metrics[$meta.full_id] = [ordered]@{
            mean_ns   = [double]$e.mean.point_estimate
            median_ns = [double]$e.median.point_estimate
            source    = 'criterion'
        }
    }
}
$latency = $null
if (Test-Path $latencyFile) {
    $latency = Get-Content -Raw -LiteralPath $latencyFile | ConvertFrom-Json
    foreach ($p in $latency.PSObject.Properties) {
        $metrics["$($p.Name)/p95"] = [ordered]@{
            p95_ns = [double]$p.Value.p95_us * 1000.0
            p50_ns = [double]$p.Value.p50_us * 1000.0
            p99_ns = [double]$p.Value.p99_us * 1000.0
            calls  = [int]$p.Value.calls
            source = 'latency-sample'
        }
    }
} elseif (@($suite | Where-Object { $_.pkg -eq 'tia-mcp' }).Count -gt 0) {
    $errors.Add("MCP latency sample missing ($latencyFile)")
}
function Get-Value($m) { if ($m.source -eq 'latency-sample') { return $m.p95_ns } return $m.median_ns }
function Get-MetricName($m) { if ($m.source -eq 'latency-sample') { return 'p95_ns' } return 'median_ns' }
if ($metrics.Count -eq 0) { $errors.Add('no benchmark results collected') }

# --- baseline --------------------------------------------------------------------------
$baselinePath = Join-Path $repo $Baseline
$base = $null
if (Test-Path $baselinePath) {
    try { $base = Get-Content -Raw -LiteralPath $baselinePath | ConvertFrom-Json }
    catch { $errors.Add("baseline $Baseline is not valid JSON: $($_.Exception.Message)") }
} else {
    $warnings.Add("no baseline at $Baseline (run scripts/bench.ps1 -UpdateBaseline)")
}
$baseEntries = @{}
if ($base -and $base.benches) {
    foreach ($p in $base.benches.PSObject.Properties) { $baseEntries[$p.Name] = $p.Value }
}
$defaultBudget = $DefaultBudgetPct
if ($base -and $base.default_budget_pct) { $defaultBudget = [double]$base.default_budget_pct }
if ($defaultBudget -gt $DefaultBudgetPct) {
    $errors.Add("baseline default_budget_pct $defaultBudget is above the SPEC 7.7 budget of $DefaultBudgetPct %")
}
# An override needs a reason.
foreach ($k in $baseEntries.Keys) {
    $b = $baseEntries[$k]
    if ($null -ne $b.budget_pct -and -not ([string]$b.reason).Trim()) {
        $errors.Add("baseline entry '$k' overrides budget_pct without a reason")
    }
}

$results = @()
$regressions = 0
foreach ($id in $metrics.Keys) {
    $m = $metrics[$id]
    $value = Get-Value $m
    $row = [ordered]@{ id = $id; metric = (Get-MetricName $m); value_ns = [math]::Round($value, 1) }
    foreach ($k in $m.Keys) { if ($k -ne 'source') { $row[$k] = $m[$k] } }
    if ($baseEntries.ContainsKey($id)) {
        $b = $baseEntries[$id]
        $bv = [double]$b.($row.metric)
        $budget = $defaultBudget
        if ($null -ne $b.budget_pct) { $budget = [double]$b.budget_pct; $row.budget_reason = [string]$b.reason }
        $row.baseline_ns = $bv
        $row.budget_pct = $budget
        if ($bv -gt 0) {
            $delta = ($value - $bv) / $bv * 100.0
            $row.delta_pct = [math]::Round($delta, 1)
            if ($delta -gt $budget) { $row.status = 'fail'; $regressions++ } else { $row.status = 'pass' }
        } else {
            $row.status = 'no-baseline'
            $warnings.Add("baseline entry '$id' has no $($row.metric)")
        }
    } else {
        $row.status = 'no-baseline'
        $warnings.Add("no baseline entry for '$id' (not compared)")
    }
    $results += [pscustomobject]$row
}
# Baseline entries of the packages that ran, but not measured now.
$ranPrefixes = @{ 'tia-ir' = 'ir/'; 'tia-analysis' = 'analysis/'; 'tia-hw' = 'hw/'; 'tia-protocol' = 'protocol/'; 'tia-mcp' = 'mcp/' }
foreach ($k in $baseEntries.Keys) {
    if ($metrics.Contains($k)) { continue }
    $covered = @($suite | Where-Object { $k.StartsWith($ranPrefixes[$_.pkg]) }).Count -gt 0
    if ($covered) { $warnings.Add("baseline entry '$k' was not measured in this run") }
}

# SPEC 7.7 absolute targets (information).
$targets = @()
if ($metrics.Contains('mcp/roundtrip_server_info/p95')) {
    $v = $metrics['mcp/roundtrip_server_info/p95'].p95_ns / 1e6
    $targets += [pscustomobject][ordered]@{
        id = 'mcp_overhead_p95'; description = 'MCP overhead for calls that do not reach TIA, p95 (tia_server info round trip over stdio)'
        limit_ms = $P95TargetMs; value_ms = [math]::Round($v, 3); met = ($v -lt $P95TargetMs)
    }
    if ($v -ge $P95TargetMs) { $warnings.Add(("SPEC 7.7 target not met: MCP overhead p95 {0:N3} ms >= {1} ms" -f $v, $P95TargetMs)) }
}

# --- summary -----------------------------------------------------------------------------
$ErrorActionPreference = 'Continue'
$sha = Get-NativeLine 'git' @('rev-parse', 'HEAD')
$dirty = [bool]((& git status --porcelain 2>$null) | Select-Object -First 1)
$rustc = Get-NativeLine 'rustc' @('-V')
$cpu = ''; $memGb = $null
try { $cpu = ((Get-CimInstance Win32_Processor | Select-Object -First 1).Name -as [string]).Trim() } catch { }
try { $memGb = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 1) } catch { }
$machine = [ordered]@{
    host = "dev-machine"; os = [Environment]::OSVersion.VersionString; cpu = $cpu
    logical_cpus = [Environment]::ProcessorCount; memory_gb = $memGb
}
$ErrorActionPreference = 'Stop'

$status = 'pass'
if ($errors.Count -gt 0 -or $regressions -gt 0) { $status = 'fail' }
$summary = [ordered]@{
    schema_version = 1; run_id = $runId
    started_at = $startedAt.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    finished_at = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    git_sha = $sha; git_dirty = $dirty; rustc = $rustc; machine = $machine
    baseline = $Baseline; default_budget_pct = $defaultBudget; regressions = $regressions
    status = $status; errors = @($errors); warnings = @($warnings)
    targets = @($targets); runs = @($runs); benches = @($results)
}
$summaryPath = Join-Path $outDir 'summary.json'
[IO.File]::WriteAllText($summaryPath, ([pscustomobject]$summary | ConvertTo-Json -Depth 8), (New-Object Text.UTF8Encoding $false))

Write-Output ''
foreach ($r in $results) {
    $line = '  {0,-44} {1,14:N0} ns' -f $r.id, $r.value_ns
    if ($null -ne $r.baseline_ns) { $line += ('  base {0,14:N0}  {1,7:N1} %  (budget {2} %)' -f $r.baseline_ns, $r.delta_pct, $r.budget_pct) }
    Write-Output ($line + "  $($r.status)")
}
foreach ($t in $targets) { Write-Output ('  target {0}: {1} ms (limit {2} ms) met={3}' -f $t.id, $t.value_ms, $t.limit_ms, $t.met) }
foreach ($w in $warnings) { Write-Output "  WARNING: $w" }
foreach ($e in $errors) { Write-Output "  ERROR: $e" }

# --- baseline update -----------------------------------------------------------------------
if ($UpdateBaseline) {
    if ($errors.Count -gt 0) {
        Write-Output 'baseline NOT updated: the run had errors'
        Write-Output "summary: $relOut/summary.json"
        exit 1
    }
    $entries = [ordered]@{}
    # Keep entries of benches not run now (e.g. with -Only), and every override + reason.
    foreach ($k in ($baseEntries.Keys | Sort-Object)) { if (-not $metrics.Contains($k)) { $entries[$k] = $baseEntries[$k] } }
    foreach ($id in ($metrics.Keys | Sort-Object)) {
        $m = $metrics[$id]
        $e = [ordered]@{}
        foreach ($k in $m.Keys) { if ($k -ne 'source' -and $k -ne 'calls') { $e[$k] = [math]::Round([double]$m[$k], 1) } }
        if ($baseEntries.ContainsKey($id) -and $null -ne $baseEntries[$id].budget_pct) {
            $e.budget_pct = $baseEntries[$id].budget_pct
            $e.reason = $baseEntries[$id].reason
        }
        $entries[$id] = [pscustomobject]$e
    }
    $sortedEntries = [ordered]@{}
    foreach ($k in ($entries.Keys | Sort-Object)) { $sortedEntries[$k] = $entries[$k] }
    $notes = @('Recorded by scripts/bench.ps1 -UpdateBaseline. Compared metric: median_ns (criterion) or p95_ns (MCP latency sample).')
    if ($base -and $base.notes) { $notes = @($base.notes) }
    $newBase = [ordered]@{
        schema_version = 1
        default_budget_pct = $defaultBudget
        recorded_run_id = $runId
        recorded_at = $summary.finished_at
        git_sha = $sha
        rustc = $rustc
        machine = $machine
        notes = $notes
        benches = [pscustomobject]$sortedEntries
    }
    $dir = Split-Path -Parent $baselinePath
    if ($dir) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    [IO.File]::WriteAllText($baselinePath, (([pscustomobject]$newBase | ConvertTo-Json -Depth 8) + "`n"), (New-Object Text.UTF8Encoding $false))
    Write-Output "baseline written: $Baseline ($($metrics.Count) metrics from run $runId)"
    Write-Output "summary: $relOut/summary.json"
    exit 0
}

Write-Output ''
Write-Output "summary: $relOut/summary.json"
Write-Output "result:  $status ($regressions regression(s), $($errors.Count) error(s), $($warnings.Count) warning(s))"
if ($status -eq 'pass') { exit 0 }
exit 1
