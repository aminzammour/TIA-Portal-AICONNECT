<#
.SYNOPSIS
  Adds tia-mcp executables to the TIA Portal Openness AllowList (HKLM), so TIA does not show the
  Openness access prompt for them. Uses the documented Siemens registry mechanism (ADR-0009).
.DESCRIPTION
  Format verified on this machine (2026-12-08, V21) from entries TIA itself wrote after "Yes to all":
    HKLM\SOFTWARE\Siemens\Automation\Openness\AllowList\<exe file name>\Entry[ (n)]
      Path         = full path of the exe
      DateModified = LastWriteTimeUtc as 'yyyy/MM/dd HH:mm:ss.fff'
      FileHash     = Base64(SHA-256 of the file)
  Writing HKLM needs administrator rights: the script re-launches itself elevated (one UAC prompt that
  the user must approve). Entries that already match (same path and hash) are skipped, so the UAC prompt
  only appears when an exe really changed. Default exes: the installed worker host(s) and the fixture tool.
#>
[CmdletBinding()]
param(
    [string[]]$Exe = @(),
    [switch]$Elevated,
    [switch]$WhatIfOnly
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$root = 'HKLM:\SOFTWARE\Siemens\Automation\Openness\AllowList'

if ($Exe.Count -eq 0) {
    $cand = @(
        (Join-Path $env:LOCALAPPDATA 'tia-mcp\workers\V21\Worker.V21.exe'),
        (Join-Path $repo 'workers\bin\Fixtures\V21\Release\Tools.Fixtures.V21.exe')
    )
    $Exe = @($cand | Where-Object { Test-Path -LiteralPath $_ })
}

function Get-EntryValues([string]$file) {
    $full = (Resolve-Path -LiteralPath $file).Path
    $sha = [Security.Cryptography.SHA256]::Create()
    $s = [IO.File]::OpenRead($full)
    try { $hash = [Convert]::ToBase64String($sha.ComputeHash($s)) } finally { $s.Dispose() }
    return [pscustomobject]@{
        Name = Split-Path -Leaf $full
        Path = $full
        DateModified = (Get-Item -LiteralPath $full).LastWriteTimeUtc.ToString('yyyy/MM/dd HH:mm:ss.fff', [Globalization.CultureInfo]::InvariantCulture)
        FileHash = $hash
    }
}

function Test-Present($v) {
    $k = Join-Path $root $v.Name
    if (-not (Test-Path $k)) { return $false }
    foreach ($e in Get-ChildItem $k) {
        $p = Get-ItemProperty $e.PSPath
        if ($p.Path -ieq $v.Path -and $p.FileHash -eq $v.FileHash -and $p.DateModified -eq $v.DateModified) { return $true }
    }
    return $false
}

$todo = @()
foreach ($f in $Exe) {
    $v = Get-EntryValues $f
    if (Test-Present $v) { Write-Output "allowlist: $($v.Name) already allowed ($($v.FileHash))" }
    else { $todo += $v; Write-Output "allowlist: $($v.Name) needs an entry (hash $($v.FileHash), modified $($v.DateModified) UTC)" }
}
if ($todo.Count -eq 0) { Write-Output 'allowlist: nothing to do'; exit 0 }
if ($WhatIfOnly) { exit 0 }

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) {
    if ($Elevated) { Write-Output 'allowlist: still not elevated; giving up'; exit 1 }
    Write-Output 'allowlist: requesting administrator rights (UAC prompt) to write HKLM ...'
    $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ('"{0}"' -f $PSCommandPath), '-Elevated')
    foreach ($v in $todo) { $argList += @('-Exe', ('"{0}"' -f $v.Path)) }
    try {
        $p = Start-Process -FilePath 'powershell.exe' -ArgumentList $argList -Verb RunAs -Wait -PassThru
    } catch {
        Write-Output "allowlist: elevation refused or failed: $($_.Exception.Message)"
        exit 2
    }
    foreach ($v in $todo) {
        if (Test-Present $v) { Write-Output "allowlist: $($v.Name) allowed" } else { Write-Output "allowlist: $($v.Name) NOT written"; exit 1 }
    }
    exit 0
}

foreach ($v in $todo) {
    $k = Join-Path $root $v.Name
    if (-not (Test-Path $k)) { New-Item -Path $k -Force | Out-Null }
    $n = 0
    $name = 'Entry'
    while (Test-Path (Join-Path $k $name)) { $n++; $name = "Entry ($n)" }
    $ek = New-Item -Path (Join-Path $k $name) -Force
    New-ItemProperty -Path $ek.PSPath -Name 'Path' -Value $v.Path -PropertyType String -Force | Out-Null
    New-ItemProperty -Path $ek.PSPath -Name 'DateModified' -Value $v.DateModified -PropertyType String -Force | Out-Null
    New-ItemProperty -Path $ek.PSPath -Name 'FileHash' -Value $v.FileHash -PropertyType String -Force | Out-Null
}
exit 0
