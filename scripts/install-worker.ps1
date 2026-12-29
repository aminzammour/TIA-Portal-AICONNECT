<#
.SYNOPSIS
  Install the C# worker of one TIA version into %LOCALAPPDATA%\tia-mcp\workers\<Version>\ (ADR-0003).
.DESCRIPTION
  The Openness firewall AllowList entry is bound to the host exe's path, modification date and SHA-256
  (docs/verified-facts.md section 2). So:
    - Worker.<Version>.exe (the stable host) is copied ONLY if its SHA-256 differs from the installed one;
      a changed host triggers a new Openness approval prompt at the next connection (warning printed).
    - The handlers DLL, Newtonsoft.Json.dll, the PLCSIM helper Worker.<Version>.SimHost.exe (and the .pdb / .config files
      when present) are always copied. The helper is not an Openness client (it never loads Siemens.Engineering), so it
      needs no AllowList entry; it is the only process that loads the PLCSIM Advanced runtime API (docs/worker-protocol.md
      6.3.1).
  Siemens assemblies are never copied (they are resolved from the TIA installation at run time); the
  script refuses to install any file named Siemens.*.
  Builds Host, Handlers and SimHost with dotnet first unless -NoBuild. Prints the installed exe path as the last
  line ("INSTALLED <path>"). Exit codes: 0 ok, 1 error. Windows PowerShell 5.1, ASCII only.
.EXAMPLE
  scripts/install-worker.ps1 -Version V21
#>
[CmdletBinding()]
param(
    [ValidateSet('V21', 'V20', 'V19')]
    [string]$Version = 'V21',
    [ValidateSet('Debug', 'Release')]
    [string]$Configuration = 'Release',
    [switch]$NoBuild,
    # Override the install folder (tests); default %LOCALAPPDATA%\tia-mcp\workers\<Version>.
    [string]$Destination = '',
    # Folder for build logs; default artifacts\install-worker.
    [string]$LogDir = '',
    # Replace an already installed host exe. Without it an installed host is NEVER overwritten (ADR-0003):
    # a new host exe re-triggers the Openness approval prompt.
    [switch]$UpdateHost
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'env.ps1')

if ($Version -ne 'V21') {
    Write-Output "install-worker: no worker project for $Version yet (V21 first, SPEC 3.1)"
    exit 1
}
if (-not $Destination) { $Destination = Join-Path $env:LOCALAPPDATA (Join-Path 'tia-mcp\workers' $Version) }
if (-not $LogDir) { $LogDir = Join-Path $repo 'artifacts\install-worker' }
New-Item -ItemType Directory -Force -Path $LogDir | Out-Null

function Invoke-Logged([string]$Id, [string]$CommandLine) {
    # Runs through a .cmd file with stdout+stderr in a log, so PS 5.1 never turns stderr into errors.
    $log = Join-Path $LogDir "$Id.log"
    $cmd = Join-Path $LogDir "$Id.cmd"
    $content = @('@echo off', ('cd /d "{0}"' -f $repo), ('{0} > "{1}" 2>&1' -f $CommandLine, $log), 'exit /b %ERRORLEVEL%') -join "`r`n"
    [IO.File]::WriteAllText($cmd, $content, (New-Object Text.ASCIIEncoding))
    & cmd.exe /d /c $cmd | Out-Null
    $code = $LASTEXITCODE
    Remove-Item -LiteralPath $cmd -Force -ErrorAction SilentlyContinue
    return @{ exit = $code; log = $log }
}

function Get-Sha256([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

$hostProj = Join-Path $repo "workers\Worker.$Version.Host\Worker.$Version.Host.csproj"
$handlersProj = Join-Path $repo "workers\Worker.$Version.Handlers\Worker.$Version.Handlers.csproj"
$simHostProj = Join-Path $repo "workers\Worker.$Version.SimHost\Worker.$Version.SimHost.csproj"
$buildDir = Join-Path $repo "workers\bin\$Version\$Configuration"

if (-not $NoBuild) {
    foreach ($p in @(@{ id = 'build-host'; proj = $hostProj }, @{ id = 'build-handlers'; proj = $handlersProj }, @{ id = 'build-simhost'; proj = $simHostProj })) {
        $r = Invoke-Logged -Id "$($p.id)-$Version" -CommandLine ('dotnet build "{0}" -c {1} -nologo' -f $p.proj, $Configuration)
        if ($r.exit -ne 0) {
            Write-Output "install-worker: $($p.id) failed (exit $($r.exit)); log: $($r.log)"
            Get-Content -LiteralPath $r.log -Tail 30 | ForEach-Object { Write-Output "  $_" }
            exit 1
        }
        if (Select-String -LiteralPath $r.log -Pattern 'SKIPPED ' -SimpleMatch -Quiet) {
            Write-Output "install-worker: $($p.id) was SKIPPED (TIA Portal $Version Openness PublicAPI not found); log: $($r.log)"
            exit 1
        }
    }
}

$exeName = "Worker.$Version.exe"
$srcExe = Join-Path $buildDir $exeName
$always = @("Tia.Worker.$Version.Handlers.dll", 'Newtonsoft.Json.dll', "Worker.$Version.SimHost.exe")
$optional = @("Tia.Worker.$Version.Handlers.pdb", "$exeName.config", "Worker.$Version.SimHost.exe.config", "Worker.$Version.SimHost.pdb")
foreach ($f in @($exeName) + $always) {
    if (-not (Test-Path -LiteralPath (Join-Path $buildDir $f))) {
        Write-Output "install-worker: missing build output $buildDir\$f (build with -Configuration $Configuration first)"
        exit 1
    }
}
foreach ($f in @($exeName) + $always + $optional) {
    if ($f -like 'Siemens.*') { Write-Output "install-worker: refusing to install Siemens file $f"; exit 1 }
}

New-Item -ItemType Directory -Force -Path $Destination | Out-Null
# Defence in depth: never leave a Siemens assembly in the worker folder.
$stray = @(Get-ChildItem -LiteralPath $Destination -Filter 'Siemens.*' -File -ErrorAction SilentlyContinue)
if ($stray.Count -gt 0) {
    Write-Output ("install-worker: Siemens files found in {0}: {1} - remove them; they must be resolved from the TIA installation" -f $Destination, (($stray | ForEach-Object Name) -join ', '))
    exit 1
}

$dstExe = Join-Path $Destination $exeName
$srcHash = Get-Sha256 $srcExe
$dstHash = Get-Sha256 $dstExe
if ($dstHash -and ($srcHash -ne $dstHash) -and (-not $UpdateHost)) {
    Write-Output "install-worker: host $exeName differs from the installed one (installed $dstHash, built $srcHash)."
    Write-Output '  Keeping the INSTALLED host (approval stays valid); only handler files are updated.'
    Write-Output '  Pass -UpdateHost to replace it (the next TIA connection will show the Openness approval prompt).'
} elseif ($srcHash -ne $dstHash) {
    Copy-Item -LiteralPath $srcExe -Destination $dstExe -Force
    $cfg = Join-Path $buildDir "$exeName.config"
    if (Test-Path -LiteralPath $cfg) { Copy-Item -LiteralPath $cfg -Destination (Join-Path $Destination "$exeName.config") -Force }
    if ($dstHash) {
        Write-Output "install-worker: WARNING host $exeName changed (sha256 $dstHash -> $srcHash)."
    } else {
        Write-Output "install-worker: host $exeName installed for the first time (sha256 $srcHash)."
    }
    Write-Output '  The Openness firewall entry is bound to path, date and SHA-256 of the exe: the next connection'
    Write-Output '  to TIA Portal shows the approval prompt again (answer "Yes" or "Yes to all").'
} else {
    Write-Output "install-worker: host $exeName unchanged (sha256 $srcHash); approval entry stays valid"
}
# Keep the installed host in the Openness AllowList (ADR-0009): no-op when already allowed, otherwise one UAC
# prompt now instead of the TIA approval dialog at the next connection.
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'openness-allowlist.ps1') -Exe $dstExe | ForEach-Object { Write-Output "install-worker: $_" }

foreach ($f in $always + $optional) {
    $src = Join-Path $buildDir $f
    if ($f -eq "$exeName.config") { continue }
    if (Test-Path -LiteralPath $src) {
        Copy-Item -LiteralPath $src -Destination (Join-Path $Destination $f) -Force
        Write-Output "install-worker: copied $f"
    }
}
Write-Output "INSTALLED $dstExe"
exit 0
