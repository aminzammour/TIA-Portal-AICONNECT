<#
.SYNOPSIS
  Builds the portable release folder dist\tia-mcp-<version>\ and dist\tia-mcp-<version>-win-x64.zip (SPEC 11, ADR-0017).
.DESCRIPTION
  Layout:
    tia-mcp.exe                      release build of the Rust server (single native exe, AC-006)
    tia-mcp-control.exe              control app: tray icon, live status of the servers, guided setup, log (ADR-0024)
    workers\V21\                     Worker.V21.exe (+ .config), Tia.Worker.V21.Handlers.dll, Worker.V21.SimHost.exe
                                     (+ .config), Newtonsoft.Json.dll - our own builds and one MIT dependency
    scripts\openness-allowlist.ps1   optional admin fix printed by `tia-mcp setup` (AllowList entry, ADR-0009)
    docs\tools.md, docs\clients\     reference
    README.md, LICENSE, THIRD-PARTY.md
  No Siemens binary or documentation is ever copied: the worker resolves the Openness assemblies from the local
  TIA installation at run time. The finished folder is checked with guard-siemens-binaries.ps1 -Path (package mode,
  with the exact file list); any finding deletes the output and fails.
  A worker whose Openness PublicAPI is not installed is SKIPPED by its build; then packaging fails unless
  -AllowNoWorker (the folder then has no workers\ and tia-mcp only runs with --fake).
  Exit codes: 0 ok, 1 error. Windows PowerShell 5.1, ASCII only. Last line: "PACKAGED <zip>".
.EXAMPLE
  scripts/package.ps1
#>
[CmdletBinding()]
param(
    [switch]$NoBuild,
    [switch]$AllowNoWorker,
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
[Environment]::CurrentDirectory = $repo
. (Join-Path $PSScriptRoot 'env.ps1')

if (-not $OutDir) { $OutDir = Join-Path $repo 'dist' }
$logDir = Join-Path $repo 'artifacts\package'
New-Item -ItemType Directory -Force -Path $logDir | Out-Null

function Invoke-Logged([string]$Id, [string]$CommandLine) {
    # Through a .cmd file with stdout+stderr in a log, so PS 5.1 never turns stderr into errors.
    $log = Join-Path $logDir "$Id.log"
    $cmd = Join-Path $logDir "$Id.cmd"
    $content = @('@echo off', ('cd /d "{0}"' -f $repo), ('{0} > "{1}" 2>&1' -f $CommandLine, $log), 'exit /b %ERRORLEVEL%') -join "`r`n"
    [IO.File]::WriteAllText($cmd, $content, (New-Object Text.ASCIIEncoding))
    & cmd.exe /d /c $cmd | Out-Null
    $code = $LASTEXITCODE
    Remove-Item -LiteralPath $cmd -Force -ErrorAction SilentlyContinue
    return @{ exit = $code; log = $log }
}

function Fail([string]$Message, [string]$Log = '') {
    Write-Output "package: $Message"
    if ($Log -and (Test-Path -LiteralPath $Log)) { Get-Content -LiteralPath $Log -Tail 25 | ForEach-Object { Write-Output "  $_" } }
    exit 1
}

# Version from [workspace.package] in Cargo.toml.
$cargoToml = Get-Content -LiteralPath (Join-Path $repo 'Cargo.toml')
$inWs = $false; $version = $null
foreach ($l in $cargoToml) {
    if ($l -match '^\[workspace\.package\]') { $inWs = $true; continue }
    if ($l -match '^\[') { $inWs = $false }
    if ($inWs -and $l -match '^version\s*=\s*"([^"]+)"') { $version = $Matches[1]; break }
}
if (-not $version) { Fail 'cannot read the workspace version from Cargo.toml' }
$name = "tia-mcp-$version"
$dest = Join-Path $OutDir $name
$zip = Join-Path $OutDir "$name-win-x64.zip"

# 1. Builds.
$workerVersions = @('V21')
$built = @()
if (-not $NoBuild) {
    $r = Invoke-Logged -Id 'cargo-release' -CommandLine 'cargo build --release -p tia-mcp -p tia-mcp-control'
    if ($r.exit -ne 0) { Fail "cargo build --release failed (exit $($r.exit))" $r.log }
}
foreach ($v in $workerVersions) {
    $skipped = $false
    if (-not $NoBuild) {
        foreach ($p in @("Worker.$v.Host", "Worker.$v.Handlers", "Worker.$v.SimHost")) {
            $proj = Join-Path $repo "workers\$p\$p.csproj"
            $r = Invoke-Logged -Id "build-$p" -CommandLine ('dotnet build "{0}" -c Release -nologo' -f $proj)
            if ($r.exit -ne 0) { Fail "dotnet build $p failed (exit $($r.exit))" $r.log }
            if (Select-String -LiteralPath $r.log -Pattern 'SKIPPED ' -SimpleMatch -Quiet) { $skipped = $true }
        }
    }
    $bin = Join-Path $repo "workers\bin\$v\Release"
    if ($skipped -or -not (Test-Path -LiteralPath (Join-Path $bin "Worker.$v.exe"))) {
        if ($AllowNoWorker) { Write-Output "package: worker $v SKIPPED (TIA Portal $v Openness not installed)"; continue }
        Fail "worker $v was not built (TIA Portal $v Openness PublicAPI missing?); use -AllowNoWorker to package without it"
    }
    $built += $v
}
$exe = Join-Path $repo 'target\release\tia-mcp.exe'
$controlExe = Join-Path $repo 'target\release\tia-mcp-control.exe'
if (-not (Test-Path -LiteralPath $exe)) { Fail "missing $exe" }
if (-not (Test-Path -LiteralPath $controlExe)) { Fail "missing $controlExe" }

# 2. Assemble.
if (Test-Path -LiteralPath $dest) { Remove-Item -LiteralPath $dest -Recurse -Force }
if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
New-Item -ItemType Directory -Force -Path $dest | Out-Null
$allowed = New-Object System.Collections.Generic.List[string]
function Add-File([string]$Source, [string]$Rel) {
    if (-not (Test-Path -LiteralPath $Source)) { Fail "missing $Source" }
    if ((Split-Path -Leaf $Rel) -like 'Siemens.*') { Fail "refusing to package Siemens file $Rel" }
    $target = Join-Path $dest $Rel
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $target) | Out-Null
    Copy-Item -LiteralPath $Source -Destination $target -Force
    $allowed.Add($Rel)
}
Add-File $exe 'tia-mcp.exe'
Add-File $controlExe 'tia-mcp-control.exe'
foreach ($v in $built) {
    $bin = Join-Path $repo "workers\bin\$v\Release"
    foreach ($f in @("Worker.$v.exe", "Worker.$v.exe.config", "Tia.Worker.$v.Handlers.dll", "Worker.$v.SimHost.exe",
            "Worker.$v.SimHost.exe.config", 'Newtonsoft.Json.dll')) {
        Add-File (Join-Path $bin $f) "workers\$v\$f"
    }
}
Add-File (Join-Path $repo 'README.md') 'README.md'
Add-File (Join-Path $repo 'LICENSE') 'LICENSE'
Add-File (Join-Path $repo 'THIRD-PARTY.md') 'THIRD-PARTY.md'
Add-File (Join-Path $repo 'scripts\openness-allowlist.ps1') 'scripts\openness-allowlist.ps1'
Add-File (Join-Path $repo 'docs\tools.md') 'docs\tools.md'
foreach ($f in Get-ChildItem -LiteralPath (Join-Path $repo 'docs\clients') -File) { Add-File $f.FullName "docs\clients\$($f.Name)" }

# 3. Guard: exact file list, no Siemens binaries or docs.
$g = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'guard-siemens-binaries.ps1') -Path $dest -Allowed ($allowed -join ',')
$gExit = $LASTEXITCODE
$g | ForEach-Object { Write-Output "package: $_" }
if ($gExit -ne 0) {
    Remove-Item -LiteralPath $dest -Recurse -Force
    Fail 'the Siemens guard rejected the package (output removed)'
}

# 4. Checksums and zip.
$sums = foreach ($rel in ($allowed | Sort-Object)) {
    '{0}  {1}' -f (Get-FileHash -LiteralPath (Join-Path $dest $rel) -Algorithm SHA256).Hash.ToLowerInvariant(), ($rel -replace '\\', '/')
}
[IO.File]::WriteAllText((Join-Path $dest 'SHA256SUMS.txt'), (($sums -join "`n") + "`n"), (New-Object Text.ASCIIEncoding))
Compress-Archive -Path $dest -DestinationPath $zip -CompressionLevel Optimal
Write-Output ("package: {0} files, workers: {1}" -f ($allowed.Count + 1), $(if ($built.Count) { $built -join ', ' } else { 'none' }))
Write-Output "PACKAGED $zip"
exit 0
