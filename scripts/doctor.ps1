<#
.SYNOPSIS
  tia-mcp environment doctor. Reports TIA installations, Openness group membership,
  PLCSIM, toolchains (Rust, .NET, C# compiler), git, disk and running TIA processes.
.DESCRIPTION
  Writes artifacts/doctor.json and prints a human-readable summary.
  Never makes network calls. Exit code is always 0 unless -Strict is given, in which case
  it exits 1 when a requirement for T0-T2 (Rust toolchain) is missing.
#>
[CmdletBinding()]
param(
    [switch]$Strict,
    [switch]$Quiet
)

$ErrorActionPreference = 'Continue'
$repo = Split-Path -Parent $PSScriptRoot
$artifacts = Join-Path $repo 'artifacts'
New-Item -ItemType Directory -Force -Path $artifacts | Out-Null

function Get-ToolVersion([string]$exe, [string[]]$arguments) {
    $cmd = Get-Command $exe -ErrorAction SilentlyContinue
    if (-not $cmd) { return $null }
    try {
        $out = & $cmd.Source @arguments 2>$null | Select-Object -First 1
        return [pscustomobject]@{ path = $cmd.Source; version = "$out".Trim() }
    } catch { return [pscustomobject]@{ path = $cmd.Source; version = $null } }
}

# Make a user-local Rust install visible even if PATH was not refreshed.
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if ((Test-Path $cargoBin) -and ($env:PATH -notlike "*$cargoBin*")) { $env:PATH = "$cargoBin;$env:PATH" }
$dotnetUser = Join-Path $env:LOCALAPPDATA 'Microsoft\dotnet'
if ((Test-Path (Join-Path $dotnetUser 'dotnet.exe')) -and ($env:PATH -notlike "*$dotnetUser*")) { $env:PATH = "$dotnetUser;$env:PATH" }

# --- TIA installations (registry first, then default paths) -------------------
$installations = @()
$opennessRoot = 'HKLM:\SOFTWARE\Siemens\Automation\Openness'
$seen = @{}
if (Test-Path $opennessRoot) {
    foreach ($verKey in Get-ChildItem $opennessRoot -ErrorAction SilentlyContinue) {
        $portalVersion = (Get-ItemProperty $verKey.PSPath -ErrorAction SilentlyContinue).PortalVersion
        foreach ($apiKey in Get-ChildItem (Join-Path $verKey.PSPath 'PublicAPI') -ErrorAction SilentlyContinue) {
            foreach ($fwKey in Get-ChildItem $apiKey.PSPath -ErrorAction SilentlyContinue) {
                $p = Get-ItemProperty $fwKey.PSPath -ErrorAction SilentlyContinue
                $base = $p.'Siemens.Engineering.Base'
                if (-not $base) { $base = $p.'Siemens.Engineering' }
                $apiDir = if ($base) { Split-Path -Parent $base } else { $null }
                $installRoot = $null
                if ($apiDir) {
                    # ...\Portal V21\PublicAPI\V21\net48 -> ...\Portal V21
                    $installRoot = $apiDir
                    while ($installRoot -and (Split-Path -Leaf $installRoot) -ne 'PublicAPI') { $installRoot = Split-Path -Parent $installRoot }
                    if ($installRoot) { $installRoot = Split-Path -Parent $installRoot }
                }
                $assemblies = @()
                if ($apiDir -and (Test-Path $apiDir)) {
                    $assemblies = Get-ChildItem $apiDir -Filter 'Siemens.Engineering*.dll' | Select-Object -ExpandProperty Name | Sort-Object
                }
                $installations += [pscustomobject]@{
                    version            = $portalVersion
                    registry_key       = $verKey.PSChildName
                    api_version        = $apiKey.PSChildName
                    framework          = $fwKey.PSChildName
                    assembly_version   = $p.AssemblyVersion
                    public_key_token   = $p.PublicKeyToken
                    install_path       = $installRoot
                    public_api_path    = $apiDir
                    public_api_exists  = [bool]($apiDir -and (Test-Path $apiDir))
                    assemblies         = $assemblies
                    portal_exe         = if ($installRoot) { $exe = Join-Path $installRoot 'Bin\Siemens.Automation.Portal.exe'; if (Test-Path $exe) { $exe } else { $null } } else { $null }
                }
                $seen[$portalVersion] = $true
            }
        }
    }
}
foreach ($v in 'V19', 'V20', 'V21') {
    if ($seen.ContainsKey($v)) { continue }
    $root = "C:\Program Files\Siemens\Automation\Portal $v"
    if (Test-Path $root) {
        $installations += [pscustomobject]@{
            version = $v; registry_key = $null; api_version = $null; framework = $null
            assembly_version = $null; public_key_token = $null; install_path = $root
            public_api_path = $null; public_api_exists = $false; assemblies = @(); portal_exe = $null
            note = 'found by default path only (no Openness registry key)'
        }
    }
}

# --- Openness group ----------------------------------------------------------
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$groupSids = $identity.Groups | ForEach-Object { try { $_.Translate([Security.Principal.NTAccount]).Value } catch { $_.Value } }
$inOpennessToken = [bool]($groupSids | Where-Object { $_ -like '*\Siemens TIA Openness' })
$inOpennessLocal = $false
try {
    $members = Get-LocalGroupMember -Group 'Siemens TIA Openness' -ErrorAction Stop | Select-Object -ExpandProperty Name
    $inOpennessLocal = [bool]($members | Where-Object { $_ -ieq $identity.Name })
} catch { }
$isAdmin = ([Security.Principal.WindowsPrincipal]$identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

# --- Options / simulators ----------------------------------------------------
$plcsim = @()
foreach ($d in Get-ChildItem 'C:\Program Files\Siemens\Automation' -Directory -ErrorAction SilentlyContinue) {
    if ($d.Name -like 'PLCSIM*') { $plcsim += [pscustomobject]@{ name = $d.Name; path = $d.FullName; advanced = ($d.Name -like '*Adv*') } }
}
$plcsimAdvApi = Get-ChildItem 'C:\Program Files (x86)\Common Files\Siemens\PLCSIMADV\API' -Recurse -Filter 'Siemens.Simatic.Simulation.Runtime.Api.x64.dll' -ErrorAction SilentlyContinue | Select-Object -First 1

# --- Toolchains --------------------------------------------------------------
$rustc = Get-ToolVersion 'rustc' @('--version')
$cargo = Get-ToolVersion 'cargo' @('--version')
$git = Get-ToolVersion 'git' @('--version')
$dotnet = Get-ToolVersion 'dotnet' @('--version')
$dotnetSdks = @()
if ($dotnet) { $dotnetSdks = @(& $dotnet.path --list-sdks 2>$null) }
$fxCsc = 'C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$net48Ref = 'C:\Program Files (x86)\Reference Assemblies\Microsoft\Framework\.NETFramework\v4.8'
$fxRelease = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\NET Framework Setup\NDP\v4\Full' -ErrorAction SilentlyContinue).Release

# --- Env vars ----------------------------------------------------------------
$envVars = [ordered]@{
    TIA_PUBLICAPI_V21 = $env:TIA_PUBLICAPI_V21
    TIA_PUBLICAPI_V20 = $env:TIA_PUBLICAPI_V20
    TIA_PUBLICAPI_V19 = $env:TIA_PUBLICAPI_V19
    TIA_MCP_MODE = $env:TIA_MCP_MODE
    TIA_MCP_ALLOWED_TARGETS = $env:TIA_MCP_ALLOWED_TARGETS
}

# --- Processes / disk --------------------------------------------------------
$tiaProcs = Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -in @('Siemens.Automation.Portal', 'S7PLCSIMV21', 'Siemens.Simatic.PlcSim.Advanced.UserInterface') -or $_.Name -like 'Tia.Worker*' -or $_.Name -like 'tia-*worker*' } |
    ForEach-Object { [pscustomobject]@{ name = $_.Name; pid = $_.Id } }
$drive = Get-PSDrive -Name ($repo.Substring(0, 1)) -ErrorAction SilentlyContinue
$freeGb = if ($drive) { [math]::Round($drive.Free / 1GB, 1) } else { $null }
$osInfo = Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue
$commitFreeGb = if ($osInfo) { [math]::Round($osInfo.FreeVirtualMemory / 1MB, 1) } else { $null }
$ramFreeGb = if ($osInfo) { [math]::Round($osInfo.FreePhysicalMemory / 1MB, 1) } else { $null }

# --- Tier availability -------------------------------------------------------
$hasRust = [bool]($rustc -and $cargo)
$hasCsBuild = [bool](($dotnetSdks.Count -gt 0) -or (Test-Path $fxCsc))
$v21 = $installations | Where-Object { $_.version -eq 'V21' -and $_.public_api_exists } | Select-Object -First 1
$opennessOk = $inOpennessToken
$tiers = [ordered]@{
    T0 = if ($hasRust) { 'available' } else { 'unavailable: Rust toolchain missing' }
    T1 = if ($hasRust) { 'available' } else { 'unavailable: Rust toolchain missing' }
    T2 = if ($hasRust) { 'available' } else { 'unavailable: Rust toolchain missing' }
    T3 = if (-not $v21) { 'unavailable: no TIA V21 PublicAPI' } elseif (-not $hasCsBuild) { 'unavailable: no C# compiler' } elseif (-not $opennessOk) { 'unavailable: user not in "Siemens TIA Openness" group (or not re-logged in)' } else { 'available (V21)' }
    T4 = if ($plcsim.Count -eq 0) { 'unavailable: no PLCSIM' } elseif (-not $opennessOk) { 'unavailable: Openness group' } else { 'possible: ' + (($plcsim | ForEach-Object name) -join ', ') + ' (PLCSIM Advanced: ' + [bool]$plcsimAdvApi + ')' }
    T5 = if ($hasRust) { 'available' } else { 'unavailable: Rust toolchain missing' }
}

$hints = @()
if ($null -ne $commitFreeGb -and $commitFreeGb -lt 6) { $hints += "low virtual memory ($commitFreeGb GB commit free, $ramFreeGb GB RAM free): TIA Portal with UI needs 2-3 GB per instance; enlarge the page file or close other heavy apps before T3" }
if ($null -ne $freeGb -and $freeGb -lt 10) { $hints += "low disk space ($freeGb GB free): a TIA export/compile can hang when the disk fills up; free the cargo cache (target\debug\incremental) or run cargo with CARGO_INCREMENTAL=0" }
if (-not $hasRust) { $hints += 'Install Rust (rustup). Without admin/MSVC Build Tools use the x86_64-pc-windows-gnu toolchain.' }
if ($dotnetSdks.Count -eq 0) { $hints += 'No .NET SDK: workers can be built with the .NET Framework csc.exe fallback, or install a .NET SDK (user-local dotnet-install.ps1).' }
if (-not $opennessOk) { $hints += 'Add the user to the local group "Siemens TIA Openness" (needs an administrator), then log off and on again.' }
if (-not $envVars.TIA_PUBLICAPI_V21 -and $v21) { $hints += "Set TIA_PUBLICAPI_V21=$($v21.public_api_path) (scripts set it automatically from the registry if absent)." }

$report = [ordered]@{
    generated_at   = (Get-Date).ToString('o')
    machine        = $env:COMPUTERNAME
    user           = $identity.Name
    is_admin       = $isAdmin
    openness_group = [ordered]@{ in_token = $inOpennessToken; in_local_group = $inOpennessLocal }
    installations  = $installations
    plcsim         = $plcsim
    plcsim_advanced_api = if ($plcsimAdvApi) { $plcsimAdvApi.FullName } else { $null }
    toolchains     = [ordered]@{
        rustc = $rustc; cargo = $cargo; git = $git; dotnet = $dotnet; dotnet_sdks = $dotnetSdks
        netfx_csc = if (Test-Path $fxCsc) { $fxCsc } else { $null }
        net48_reference_assemblies = (Test-Path $net48Ref)
        netfx_release = $fxRelease
    }
    env            = $envVars
    running        = @($tiaProcs)
    disk_free_gb   = $freeGb
    commit_free_gb = $commitFreeGb
    ram_free_gb    = $ramFreeGb
    tiers          = $tiers
    hints          = $hints
}

$json = $report | ConvertTo-Json -Depth 8
[IO.File]::WriteAllText((Join-Path $artifacts 'doctor.json'), $json, (New-Object Text.UTF8Encoding $false))

if (-not $Quiet) {
    Write-Output '== tia-mcp doctor =='
    Write-Output ("User: {0} (admin: {1})  Openness group: token={2} local={3}" -f $identity.Name, $isAdmin, $inOpennessToken, $inOpennessLocal)
    foreach ($i in $installations) { Write-Output ("TIA {0}: api={1} asm={2} token={3} path={4}" -f $i.version, $i.public_api_path, $i.assembly_version, $i.public_key_token, $i.install_path) }
    if ($installations.Count -eq 0) { Write-Output 'TIA: none found' }
    Write-Output ("PLCSIM: {0}  PLCSIM Advanced API: {1}" -f (($plcsim | ForEach-Object name) -join ', '), [bool]$plcsimAdvApi)
    Write-Output ("Rust: {0} | cargo: {1}" -f $(if ($rustc) { $rustc.version } else { 'MISSING' }), $(if ($cargo) { $cargo.version } else { 'MISSING' }))
    Write-Output ("dotnet: {0} SDKs: {1} | netfx csc: {2} | net48 ref asm: {3}" -f $(if ($dotnet) { $dotnet.version } else { 'MISSING' }), ($dotnetSdks -join '; '), (Test-Path $fxCsc), (Test-Path $net48Ref))
    Write-Output ("git: {0} | disk free: {1} GB" -f $(if ($git) { $git.version } else { 'MISSING' }), $freeGb)
    Write-Output ("Running: {0}" -f (($tiaProcs | ForEach-Object { "$($_.name)#$($_.pid)" }) -join ', '))
    foreach ($k in $tiers.Keys) { Write-Output ("  {0}: {1}" -f $k, $tiers[$k]) }
    foreach ($h in $hints) { Write-Output "HINT: $h" }
    Write-Output "Report: artifacts/doctor.json"
}

if ($Strict -and -not $hasRust) { exit 1 }
exit 0
