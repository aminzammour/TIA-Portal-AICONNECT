<#
.SYNOPSIS
  T0 check "no-network-src" (AC-094, SPEC 9.9): tia-mcp makes no outbound network calls.
.DESCRIPTION
  1. Source scan: every crates/**/*.rs file is searched for network APIs and HTTP client crates
     (TcpStream, TcpListener, UdpSocket, ToSocketAddrs, std::net, tokio::net, reqwest, hyper,
     ureq). Each hit is reported as file:line and fails the check, unless it is listed in
     scripts/no-network-allowlist.txt with a reason.
  2. Dependency scan: `cargo tree -e normal` for tia-mcp, tia-fake-worker and tia-mcp-control must not contain a
     known HTTP / TLS / network client crate (reqwest, hyper*, ureq, isahc, surf, curl*,
     native-tls, rustls*, openssl).

  Allowlist format (one entry per line, '#' starts a comment):
      <relative path with forward slashes>|<pattern name>|<reason>
  An entry without a reason is an error.

  Exit code 0 = clean, 1 = violation found, 2 = the check could not run.
  Compatible with Windows PowerShell 5.1; pure ASCII.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
. (Join-Path $PSScriptRoot 'env.ps1')

$failed = $false

# --- allowlist -------------------------------------------------------------------
$allow = @{}
$allowFile = Join-Path $PSScriptRoot 'no-network-allowlist.txt'
if (Test-Path -LiteralPath $allowFile) {
    $n = 0
    foreach ($raw in [IO.File]::ReadAllLines($allowFile)) {
        $n++
        $line = $raw
        $hash = $line.IndexOf('#')
        if ($hash -ge 0) { $line = $line.Substring(0, $hash) }
        $line = $line.Trim()
        if ($line.Length -eq 0) { continue }
        $parts = $line.Split('|')
        if ($parts.Count -lt 3 -or $parts[2].Trim().Length -eq 0) {
            Write-Output ("FAIL allowlist line {0}: expected <path>|<pattern>|<reason>, got '{1}'" -f $n, $raw)
            $failed = $true
            continue
        }
        $allow[($parts[0].Trim() + '|' + $parts[1].Trim())] = $parts[2].Trim()
    }
}

# --- 1. source scan --------------------------------------------------------------
$patterns = [ordered]@{
    'TcpStream'     = '\bTcpStream\b'
    'TcpListener'   = '\bTcpListener\b'
    'UdpSocket'     = '\bUdpSocket\b'
    'ToSocketAddrs' = '\bToSocketAddrs\b'
    'std::net'      = '\bstd\s*::\s*net\b'
    'tokio::net'    = '\btokio\s*::\s*net\b'
    'reqwest'       = '\breqwest\b'
    'hyper'         = '\bhyper\b'
    'ureq'          = '\bureq\b'
}
$crates = Join-Path $repo 'crates'
$files = @(Get-ChildItem -LiteralPath $crates -Recurse -Filter '*.rs' -File -ErrorAction SilentlyContinue)
if ($files.Count -eq 0) {
    Write-Output 'FAIL no crates/**/*.rs files found'
    exit 2
}
$hits = 0
$allowed = 0
foreach ($f in $files) {
    $rel = $f.FullName.Substring($repo.Length).TrimStart('\', '/').Replace('\', '/')
    $lines = [IO.File]::ReadAllLines($f.FullName)
    for ($i = 0; $i -lt $lines.Length; $i++) {
        foreach ($name in $patterns.Keys) {
            if ($lines[$i] -match $patterns[$name]) {
                $key = $rel + '|' + $name
                if ($allow.ContainsKey($key)) {
                    $allowed++
                    Write-Output ("allow {0}:{1}: {2} ({3})" -f $rel, ($i + 1), $name, $allow[$key])
                } else {
                    $hits++
                    Write-Output ("FAIL {0}:{1}: network API '{2}': {3}" -f $rel, ($i + 1), $name, $lines[$i].Trim())
                }
            }
        }
    }
}
Write-Output ("source scan: {0} files, {1} violation(s), {2} allowlisted" -f $files.Count, $hits, $allowed)
if ($hits -gt 0) { $failed = $true }

# --- 2. dependency scan ------------------------------------------------------------
$banned = '^(reqwest|hyper|hyper-.+|ureq|isahc|surf|curl|curl-sys|native-tls|tokio-native-tls|rustls|rustls-.+|tokio-rustls|openssl|openssl-sys)$'
foreach ($pkg in @('tia-mcp', 'tia-fake-worker', 'tia-mcp-control')) {
    $ErrorActionPreference = 'Continue'
    $tree = & cargo tree -p $pkg -e normal --prefix none 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    if ($code -ne 0) {
        Write-Output ("FAIL cargo tree -p {0} exited {1}:" -f $pkg, $code)
        $tree | Select-Object -First 20 | ForEach-Object { Write-Output "  $_" }
        exit 2
    }
    $names = @($tree | Where-Object { $_ -match '^[A-Za-z0-9_-]+ v' } | ForEach-Object { ($_ -split ' ')[0] } | Sort-Object -Unique)
    if ($names.Count -eq 0) {
        Write-Output ("FAIL cargo tree -p {0} listed no crates" -f $pkg)
        exit 2
    }
    $bad = @($names | Where-Object { $_ -match $banned })
    if ($bad.Count -gt 0) {
        $failed = $true
        Write-Output ("FAIL {0} depends on network client crate(s): {1}" -f $pkg, ($bad -join ', '))
    }
    Write-Output ("dependency scan {0}: {1} crates, {2} banned" -f $pkg, $names.Count, $bad.Count)
}

if ($failed) {
    Write-Output 'no-network: FAIL'
    exit 1
}
Write-Output 'no-network: ok'
exit 0
