<#
.SYNOPSIS
  Build the per-version T3 fixture project through Openness (SPEC 7.4).
.DESCRIPTION
  Builds workers/Tools.Fixtures.<Version> and runs it into .tia-fixtures\<Version>\ (git-ignored):
    .tia-fixtures\V21\Sample\Sample.ap21 ...   the project (created by TIA Portal through Openness)
    .tia-fixtures\V21\fixtures.manifest.json    tia version, chosen CPU type identifier/article number,
                                                created objects, block numbers, compile result, sha256 of
                                                every project file, tool version (written by the tool)
    .tia-fixtures\V21\fixtures.inputs.sha256    hash of the inputs (spec, SCL sources, tool sources)
  Skips the build when the manifest exists and the input hash is unchanged, unless -Force.
  The tool launches its OWN TIA Portal (headless unless -Ui) and closes only that one.
  Exit codes: 0 ok / up to date, 1 error, 2 Openness approval or security problem (user group not active
  in this logon session, or the firewall prompt for Tools.Fixtures.<Version>.exe was not approved).
  Windows PowerShell 5.1, ASCII only.
.EXAMPLE
  scripts/make-fixtures.ps1 -Version V21
  scripts/make-fixtures.ps1 -Version V21 -Force -Ui
#>
[CmdletBinding()]
param(
    [ValidateSet('V21', 'V20', 'V19')]
    [string]$Version = 'V21',
    [switch]$Force,
    [switch]$Ui,
    [ValidateSet('Debug', 'Release')]
    [string]$Configuration = 'Release',
    # Extra pid file for kill-orphans.ps1 (t3.ps1 passes tmp\<run-id>\pids.txt).
    [string]$PidFile = '',
    # Folder for logs; default artifacts\fixtures\<Version>.
    [string]$LogDir = ''
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'env.ps1')

$verLower = $Version.ToLowerInvariant()
$toolDir = Join-Path $repo "workers\Tools.Fixtures.$Version"
$toolProj = Join-Path $toolDir "Tools.Fixtures.$Version.csproj"
$specPath = Join-Path $repo "tests\fixtures\sample.$verLower.json"
$sclDir = Join-Path $repo 'tests\fixtures\scl'
$fixturesRoot = Join-Path $repo '.tia-fixtures'
$outDir = Join-Path $fixturesRoot $Version
$manifest = Join-Path $outDir 'fixtures.manifest.json'
$stamp = Join-Path $outDir 'fixtures.inputs.sha256'
if (-not $LogDir) { $LogDir = Join-Path $repo "artifacts\fixtures\$Version" }
New-Item -ItemType Directory -Force -Path $LogDir | Out-Null

if (-not (Test-Path -LiteralPath $toolProj)) { Write-Output "make-fixtures: no fixture tool for $Version ($toolProj)"; exit 1 }
if (-not (Test-Path -LiteralPath $specPath)) { Write-Output "make-fixtures: no fixture spec for $Version ($specPath)"; exit 1 }

function Invoke-Logged([string]$Id, [string]$CommandLine) {
    $log = Join-Path $LogDir "$Id.log"
    $cmd = Join-Path $LogDir "$Id.cmd"
    $content = @('@echo off', ('cd /d "{0}"' -f $repo), ('{0} > "{1}" 2>&1' -f $CommandLine, $log), 'exit /b %ERRORLEVEL%') -join "`r`n"
    [IO.File]::WriteAllText($cmd, $content, (New-Object Text.ASCIIEncoding))
    & cmd.exe /d /c $cmd | Out-Null
    $code = $LASTEXITCODE
    Remove-Item -LiteralPath $cmd -Force -ErrorAction SilentlyContinue
    return @{ exit = $code; log = $log }
}

# Input hash: relative path + sha256 of the spec, every SCL source and every tool source, sorted.
function Get-InputHash {
    $files = @(Get-Item -LiteralPath $specPath)
    $files += @(Get-ChildItem -LiteralPath $sclDir -File -Recurse -ErrorAction SilentlyContinue)
    $files += @(Get-ChildItem -LiteralPath $toolDir -File -Recurse -Include '*.cs', '*.csproj' |
            Where-Object { $_.FullName -notmatch '\\(bin|obj)\\' })
    $lines = @()
    foreach ($f in $files) {
        $rel = $f.FullName.Substring($repo.Length + 1).Replace('\', '/')
        $lines += ($rel + ' ' + (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant())
    }
    $text = (($lines | Sort-Object -CaseSensitive) -join "`n") + "`n"
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($text))
    } finally { $sha.Dispose() }
    return (($bytes | ForEach-Object { $_.ToString('x2') }) -join '')
}

$inputHash = Get-InputHash
if ((-not $Force) -and (Test-Path -LiteralPath $manifest) -and (Test-Path -LiteralPath $stamp)) {
    $old = ([IO.File]::ReadAllText($stamp)).Trim()
    if ($old -eq $inputHash) {
        Write-Output "make-fixtures: $Version fixtures up to date ($outDir, inputs $inputHash)"
        exit 0
    }
    Write-Output "make-fixtures: inputs changed ($old -> $inputHash); rebuilding"
}

# Build the tool.
$r = Invoke-Logged -Id 'build-tool' -CommandLine ('dotnet build "{0}" -c {1} -nologo' -f $toolProj, $Configuration)
if ($r.exit -ne 0) {
    Write-Output "make-fixtures: building the fixture tool failed (exit $($r.exit)); log: $($r.log)"
    Get-Content -LiteralPath $r.log -Tail 30 | ForEach-Object { Write-Output "  $_" }
    exit 1
}
if (Select-String -LiteralPath $r.log -Pattern 'SKIPPED ' -SimpleMatch -Quiet) {
    Write-Output "make-fixtures: fixture tool SKIPPED (TIA Portal $Version Openness PublicAPI not found); log: $($r.log)"
    exit 1
}
$exe = Join-Path $repo "workers\bin\Fixtures\$Version\$Configuration\Tools.Fixtures.$Version.exe"
if (-not (Test-Path -LiteralPath $exe)) { Write-Output "make-fixtures: $exe not found after build"; exit 1 }
# Make sure TIA will not show the Openness prompt mid-run for a rebuilt tool (ADR-0009): if the exe is not
# in the AllowList yet, this asks for ONE UAC elevation now, before TIA starts. No-op when already allowed.
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'openness-allowlist.ps1') -Exe $exe | ForEach-Object { Write-Output "make-fixtures: $_" }

# Fresh output folder (only inside .tia-fixtures, SPEC 8.5).
$full = [IO.Path]::GetFullPath($outDir)
if (-not $full.StartsWith([IO.Path]::GetFullPath($fixturesRoot) + '\', [StringComparison]::OrdinalIgnoreCase)) {
    Write-Output "make-fixtures: refusing to clean $full (outside .tia-fixtures)"; exit 1
}
if (Test-Path -LiteralPath $outDir) { Remove-Item -LiteralPath $outDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$cmdLine = '"{0}" --out "{1}" --spec "{2}"' -f $exe, $outDir, $specPath
if ($Ui) { $cmdLine += ' --ui' }
if ($PidFile) { $cmdLine += (' --pid-file "{0}"' -f [IO.Path]::GetFullPath($PidFile)) }
Write-Output "make-fixtures: running $exe (launches its own TIA Portal; this takes minutes) ..."
Write-Output '  First run of a new tool build: answer the TIA Portal Openness access prompt ("Yes" / "Yes to all").'
$sw = [Diagnostics.Stopwatch]::StartNew()
$r = Invoke-Logged -Id "make-fixtures-$Version" -CommandLine $cmdLine
$sw.Stop()
Get-Content -LiteralPath $r.log | ForEach-Object { Write-Output "  $_" }
Write-Output ("make-fixtures: tool exit code {0} after {1:N0} s; log: {2}" -f $r.exit, ($sw.ElapsedMilliseconds / 1000), $r.log)
if ($r.exit -eq 2) {
    Write-Output 'make-fixtures: Openness access denied. Check: user in local group "Siemens TIA Openness" AND logged off/on since'
    Write-Output '  (scripts/doctor.ps1 shows openness_group.in_token), and approve the Openness prompt for the fixture tool.'
    exit 2
}
if ($r.exit -ne 0 -or -not (Test-Path -LiteralPath $manifest)) {
    Write-Output 'make-fixtures: FAILED (no manifest written)'
    exit 1
}
[IO.File]::WriteAllText($stamp, $inputHash + "`n", (New-Object Text.ASCIIEncoding))
Write-Output "make-fixtures: OK -> $manifest"
exit 0
