<#
.SYNOPSIS
  OPT-IN, HUMAN-IN-THE-LOOP T3 for AC-021 (a): the Openness approval prompt is reported as
  AWAITING_USER_APPROVAL instead of hanging (ADR-0015). Never run by verify.ps1, t3.ps1 or an agent.
.DESCRIPTION
  This script deliberately makes TIA Portal show the Openness access prompt on YOUR desktop. Run it only
  yourself, consciously, when no other job uses TIA Portal, and pass -IUnderstandThePromptAppears.
  Without that switch it only prints what it would do and exits 2.

  Steps (logs in artifacts\runs\<run-id>\):
    1. Needs the installed worker (%LOCALAPPDATA%\tia-mcp\workers\<Version>\, install-worker.ps1).
    2. Copies that worker folder to tmp\<run-id>\worker-copy\. The AllowList entry is bound to the exe
       path, date and hash (docs/verified-facts.md), so the copy is NOT allowlisted: its first connection
       shows the prompt.
    3. tia-mcp e2e tests\scenarios\t3-approval.yaml --worker <copy> --ui: launch must fail with
       AWAITING_USER_APPROVAL (~10 s after the prompt appears), then status must replace the worker.
       The message of that error contains the prompt's window title: it is copied to the run log so
       docs/verified-facts.md can record the real title / class ([VERIFY] in ADR-0015).
    4. Asks you to answer the prompt with "No" (never "Yes to all": that would allowlist a temporary
       exe) and to close the TIA Portal window it opened. This script never clicks, answers or kills
       anything; it lists the TIA Portal processes started during the run so you can close them.
    5. Removes tmp\<run-id>\ unless -KeepTmp.
  Last line: "t3-approval: approval-<Version> = pass|fail (...)". Exit 0 = scenario passed.
  Windows PowerShell 5.1, ASCII.
.EXAMPLE
  scripts/t3-approval.ps1 -Version V21 -IUnderstandThePromptAppears
#>
[CmdletBinding()]
param(
    [ValidateSet('V21', 'V20', 'V19')]
    [string]$Version = 'V21',
    [string]$RunId = '',
    [switch]$IUnderstandThePromptAppears,
    [switch]$KeepTmp
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
[Environment]::CurrentDirectory = $repo
. (Join-Path $PSScriptRoot 'env.ps1')

$checkId = "approval-$Version"
$installed = Join-Path $env:LOCALAPPDATA "tia-mcp\workers\$Version"
$workerName = "Worker.$Version.exe"
if (-not $IUnderstandThePromptAppears) {
    Write-Output "t3-approval: this check makes TIA Portal show the Openness access prompt on your desktop."
    Write-Output "  It copies $installed to tmp\<run-id>\worker-copy (not allowlisted), launches TIA Portal with it"
    Write-Output "  and expects AWAITING_USER_APPROVAL. You then answer the prompt with 'No' and close that TIA window."
    Write-Output "  Run it yourself, when no other job uses TIA Portal:"
    Write-Output "    scripts/t3-approval.ps1 -Version $Version -IUnderstandThePromptAppears"
    exit 2
}
if (-not $RunId) { $RunId = (Get-Date).ToString('yyyyMMdd-HHmmss') + '-appr' + [guid]::NewGuid().ToString('N').Substring(0, 4) }
if ($RunId -notmatch '^[A-Za-z0-9._-]+$') { Write-Output "t3-approval: invalid run id '$RunId'"; exit 1 }
if (-not (Test-Path -LiteralPath (Join-Path $installed $workerName))) {
    Write-Output "t3-approval: no installed worker in $installed; run scripts/install-worker.ps1 -Version $Version first"
    exit 2
}
$relRunDir = "artifacts/runs/$RunId"
$runDir = Join-Path $repo ($relRunDir.Replace('/', '\'))
$tmpRoot = Join-Path $repo 'tmp'
$tmpDir = Join-Path $tmpRoot $RunId
New-Item -ItemType Directory -Force -Path $runDir | Out-Null
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null

# 1-2. a copy of the installed worker under a new path (not allowlisted).
$copyDir = Join-Path $tmpDir 'worker-copy'
Copy-Item -LiteralPath $installed -Destination $copyDir -Recurse -Force
$copyExe = Join-Path $copyDir $workerName
$prePids = @(Get-Process -Name 'Siemens.Automation.Portal' -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
$started = Get-Date

Write-Output "t3-approval: TIA Portal will now start and show the Openness access prompt for:"
Write-Output "  $copyExe"
Write-Output "  Do NOT answer it until this script says so."

# 3. the scenario (full timeouts: the real launch may take minutes; the watchdog reports the prompt early).
$log = Join-Path $runDir "$checkId.log"
$ErrorActionPreference = 'Continue'
& cargo build -q -p tia-mcp *> (Join-Path $runDir 'build-tia-mcp.log')
$buildExit = $LASTEXITCODE
$mcpExe = Join-Path $repo 'target\debug\tia-mcp.exe'
$status = 'fail'
$reason = ''
if ($buildExit -ne 0 -or -not (Test-Path -LiteralPath $mcpExe)) {
    $reason = "building tia-mcp failed (exit $buildExit)"
} else {
    $env:TIA_MCP_TIA_VERSION = $Version
    $scenario = Join-Path $repo 'tests\scenarios\t3-approval.yaml'
    & $mcpExe e2e $scenario --ui --verbose --worker $copyExe *> $log
    $exit = $LASTEXITCODE
    Remove-Item Env:\TIA_MCP_TIA_VERSION -ErrorAction SilentlyContinue
    $summary = Select-String -LiteralPath $log -Pattern '^t3-approval: \d+ steps passed.*' -ErrorAction SilentlyContinue | Select-Object -Last 1
    if ($exit -eq 0 -and $summary) {
        $status = 'pass'
        $reason = $summary.Line
    } else {
        $failing = @(Select-String -LiteralPath $log -Pattern '^FAIL t3-approval: ([^:]+):' -ErrorAction SilentlyContinue |
                ForEach-Object { $_.Matches[0].Groups[1].Value })
        $reason = "exit $exit; failing: " + ($failing -join '; ')
    }
    $title = Select-String -LiteralPath $log -Pattern 'waits for the user in \\?"([^"\\]*)' -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($title) { $reason += '; prompt title: "' + $title.Matches[0].Groups[1].Value + '"' }
}
$ErrorActionPreference = 'Stop'

# 4. the human closes what the run opened; nothing is killed here.
Write-Output "t3-approval: now answer the Openness prompt with 'No' (never 'Yes to all') and close the TIA Portal window."
$new = @(Get-Process -Name 'Siemens.Automation.Portal' -ErrorAction SilentlyContinue |
        Where-Object { $prePids -notcontains $_.Id -and $_.StartTime -ge $started.AddSeconds(-5) } |
        ForEach-Object { $_.Id })
if ($new.Count -gt 0) { Write-Output ("  TIA Portal processes started during this run: pid " + ($new -join ', ')) }

# 5. cleanup of the temporary worker copy (the worker process has exited with the scenario's servers).
if (-not $KeepTmp) {
    $full = [IO.Path]::GetFullPath($tmpDir)
    if ($full.StartsWith([IO.Path]::GetFullPath($tmpRoot) + '\', [StringComparison]::OrdinalIgnoreCase)) {
        try { Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction Stop }
        catch { Write-Output "t3-approval: could not remove $tmpDir : $($_.Exception.Message)" }
    }
}

Write-Output ("t3-approval: {0} = {1} ({2}; log {3}/{0}.log)" -f $checkId, $status, $reason, $relRunDir)
if ($status -eq 'pass') { exit 0 }
exit 1
