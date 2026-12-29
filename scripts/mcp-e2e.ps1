<#
.SYNOPSIS
  Run an MCP scenario file against `tia-mcp --fake` over stdio (T2).
.DESCRIPTION
  Builds tia-mcp and tia-fake-worker (debug), then runs `tia-mcp e2e <scenario>`, which starts
  `tia-mcp --fake` as a child, speaks MCP JSON-RPC over its stdio and checks every step.
  Scenario format: JSON-compatible YAML (flow syntax) with full-line # comments; see
  crates/tia-mcp/src/scenario.rs. Exit code 0 = all steps passed.
.EXAMPLE
  scripts/mcp-e2e.ps1 tests/scenarios/smoke.yaml
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true, Position = 0)][string]$Scenario,
    [switch]$VerboseIo,
    [switch]$NoBuild
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'env.ps1')

$scenarioPath = Resolve-Path -LiteralPath $Scenario
Push-Location $repo
try {
    if (-not $NoBuild) {
        & cargo build -p tia-mcp -p tia-fake-worker
        if ($LASTEXITCODE -ne 0) { Write-Error "build failed"; exit 2 }
    }
    # The binaries cargo just built: CARGO_TARGET_DIR (absolute or relative to the repo) when set, else target\.
    $targetDir = Join-Path $repo 'target'
    if ($env:CARGO_TARGET_DIR) {
        $targetDir = if ([IO.Path]::IsPathRooted($env:CARGO_TARGET_DIR)) { $env:CARGO_TARGET_DIR } else { Join-Path $repo $env:CARGO_TARGET_DIR }
    }
    $exe = Join-Path $targetDir 'debug\tia-mcp.exe'
    $env:TIA_MCP_FAKE_WORKER = Join-Path $targetDir 'debug\tia-fake-worker.exe'
    $runArgs = @('e2e', $scenarioPath.Path)
    if ($VerboseIo) { $runArgs += '--verbose' }
    & $exe @runArgs
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}
