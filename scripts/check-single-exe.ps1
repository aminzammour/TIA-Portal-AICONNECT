<#
.SYNOPSIS
  T0 check "single-exe" (AC-006): tia-mcp is one native executable that needs neither Python
  nor .NET nor a MinGW runtime DLL.
.DESCRIPTION
  Builds `cargo build --release -p tia-mcp`, lists the PE imports of target/release/tia-mcp.exe
  with `objdump -p` (MinGW binutils, put on PATH by env.ps1) and requires every imported DLL to
  be a Windows system DLL from the allowlist below. The import list is printed (check log).

  Fails on anything else, in particular python*, mscoree (.NET), libgcc*, libstdc++*,
  libwinpthread*, and WS2_32 / other socket DLLs (that would mean networking, AC-094).

  Exit code 0 = ok, 1 = a forbidden or unknown import, 2 = the check could not run.
  Compatible with Windows PowerShell 5.1; pure ASCII.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
. (Join-Path $PSScriptRoot 'env.ps1')

function Invoke-Quiet([string]$Exe, [string[]]$ArgList) {
    $ErrorActionPreference = 'Continue'
    $out = & $Exe @ArgList 2>&1 | ForEach-Object { "$_" }
    return @{ exit = $LASTEXITCODE; out = @($out) }
}

Write-Output '== cargo build --release -p tia-mcp'
$b = Invoke-Quiet 'cargo' @('build', '--release', '-p', 'tia-mcp')
$b.out | Where-Object { $_ -notmatch 'unused workspace dependency|^\s*(\||=|-->|help:|\d+ \|)' } |
    Select-Object -Last 15 | ForEach-Object { Write-Output "  $_" }
if ($b.exit -ne 0) {
    Write-Output "FAIL release build exited $($b.exit)"
    exit 2
}

$exe = Join-Path $repo 'target\release\tia-mcp.exe'
if (-not (Test-Path -LiteralPath $exe)) {
    Write-Output "FAIL $exe not found after the build"
    exit 2
}
if (-not (Get-Command objdump -ErrorAction SilentlyContinue)) {
    Write-Output 'FAIL objdump not found (MinGW binutils; see scripts/env.ps1)'
    exit 2
}

$o = Invoke-Quiet 'objdump' @('-p', $exe)
if ($o.exit -ne 0) {
    Write-Output "FAIL objdump -p exited $($o.exit)"
    $o.out | Select-Object -First 10 | ForEach-Object { Write-Output "  $_" }
    exit 2
}
$dlls = @($o.out | Where-Object { $_ -match 'DLL Name:\s*(\S+)' } | ForEach-Object {
        ([regex]::Match($_, 'DLL Name:\s*(\S+)')).Groups[1].Value
    } | Sort-Object -Unique)
if ($dlls.Count -eq 0) {
    Write-Output 'FAIL no DLL imports found: objdump output not understood'
    exit 2
}

$size = (Get-Item -LiteralPath $exe).Length
Write-Output ("{0}: {1} bytes, {2} imported DLL(s):" -f 'target/release/tia-mcp.exe', $size, $dlls.Count)

# Windows system DLLs a Rust std / tokio binary may import (lower case, exact) + api-ms-win-*.
$allowed = @('kernel32.dll', 'ntdll.dll', 'bcryptprimitives.dll', 'advapi32.dll', 'userenv.dll',
    'shell32.dll', 'ole32.dll', 'oleaut32.dll', 'msvcrt.dll', 'ucrtbase.dll', 'synchronization.dll',
    # combase.dll: COM runtime (CoCreateInstance / CoInitializeEx) of the IFileOpenDialog folder picker in
    # `tia-mcp setup` (rfd, ADR-0017); a Windows system DLL, no networking.
    'combase.dll')
$forbidden = [ordered]@{
    '^python'          = 'Python runtime'
    '^mscoree\.dll$'   = '.NET runtime'
    '^clr'             = '.NET runtime'
    '^libgcc'          = 'MinGW runtime DLL (link it statically)'
    '^libstdc\+\+'     = 'MinGW C++ runtime DLL'
    '^libwinpthread'   = 'MinGW pthread DLL'
    '^ws2_32\.dll$'    = 'Winsock: networking (AC-094)'
    '^mswsock\.dll$'   = 'Winsock: networking (AC-094)'
    '^wininet\.dll$'   = 'WinINet: networking (AC-094)'
    '^winhttp\.dll$'   = 'WinHTTP: networking (AC-094)'
    '^iphlpapi\.dll$'  = 'IP helper: networking (AC-094)'
    '^dnsapi\.dll$'    = 'DNS: networking (AC-094)'
}

$bad = 0
foreach ($d in $dlls) {
    $l = $d.ToLowerInvariant()
    $why = $null
    foreach ($p in $forbidden.Keys) {
        if ($l -match $p) { $why = $forbidden[$p]; break }
    }
    if ($why) {
        $bad++
        Write-Output ("  FAIL {0}  forbidden: {1}" -f $d, $why)
    } elseif (($allowed -contains $l) -or ($l -match '^api-ms-win-[a-z0-9-]+\.dll$')) {
        Write-Output ("  ok   {0}" -f $d)
    } else {
        $bad++
        Write-Output ("  FAIL {0}  not in the system DLL allowlist" -f $d)
    }
}

if ($bad -gt 0) {
    Write-Output "single-exe: FAIL ($bad forbidden or unknown import(s))"
    exit 1
}
Write-Output 'single-exe: ok (no Python, .NET, MinGW runtime or socket DLL imports)'
exit 0
