<#
.SYNOPSIS
  Guard against committing Siemens binaries, documentation or TIA projects (T0 check `siemens-guard`).
.DESCRIPTION
  Looks at every git-tracked file (git ls-files) and every staged file (git diff --cached --name-only).
  Fails (exit 1) if any of them
    - has extension .dll .exe .pdb .chm .pdf,
    - is a TIA project or archive (*.ap1[0-9], *.ap2[0-9], *.zap*, *.als*),
    - is larger than 5 MB,
    - starts with a PE header ("MZ" at offset 0) and contains the Siemens public key token
      29bfe5fdf4ba5d3b (ASCII or UTF-16LE).
  Exits 0 with a short message otherwise, 2 if git is not usable.

  Package mode (-Path <folder>, used by scripts/package.ps1 on the portable release): every file below the
  folder is checked instead of git. Our own executables are expected there (tia-mcp.exe, the worker, which
  REFERENCES the Openness assemblies by their public key token), so .exe/.dll are allowed, but it fails if a file
  - is named Siemens.* or has extension .chm .pdf .pdb, or is a TIA project or archive,
  - is a .NET assembly whose OWN public key token is the Siemens token 29bfe5fdf4ba5d3b (a Siemens assembly),
  - carries Siemens in its PE version info (CompanyName, ProductName, LegalCopyright),
  - is not on -Allowed (relative paths, wildcards allowed) when -Allowed is given.
  Compatible with Windows PowerShell 5.1.
#>
[CmdletBinding()]
param(
    [string]$RepoRoot = '',
    [long]$MaxBytes = 5MB,
    # Package mode: check this folder instead of the git index.
    [string]$Path = '',
    # Package mode: the only relative paths (wildcards) that may exist below -Path.
    [string[]]$Allowed = @()
)

$ErrorActionPreference = 'Stop'
$token = '29bfe5fdf4ba5d3b'

if ($Path) {
    # -File passes an array as one comma separated string.
    $Allowed = @($Allowed | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
    $root = (Resolve-Path -LiteralPath $Path).Path.TrimEnd('\')
    $bad = New-Object System.Collections.Generic.List[string]
    $count = 0
    foreach ($f in Get-ChildItem -LiteralPath $root -Recurse -File -Force) {
        $count++
        $rel = $f.FullName.Substring($root.Length + 1)
        $name = $f.Name.ToLowerInvariant()
        if ($name -like 'siemens.*') { $bad.Add("$rel : Siemens file name"); continue }
        if ($name -match '\.(chm|pdf|pdb)$') { $bad.Add("$rel : forbidden document/debug extension"); continue }
        if ($name -match '\.(ap1[0-9]|ap2[0-9]|zap[^\\]*|als[^\\]*)$') { $bad.Add("$rel : TIA project or archive"); continue }
        if ($Allowed.Count -gt 0) {
            $ok = $false
            foreach ($a in $Allowed) { if ($rel -like $a) { $ok = $true; break } }
            if (-not $ok) { $bad.Add("$rel : not in the package file list"); continue }
        }
        if ($name -match '\.(exe|dll)$') {
            $vi = $f.VersionInfo
            foreach ($s in @($vi.CompanyName, $vi.ProductName, $vi.LegalCopyright)) {
                if ($s -and $s -match 'Siemens') { $bad.Add("$rel : Siemens in the version info ($s)"); break }
            }
            try {
                $an = [Reflection.AssemblyName]::GetAssemblyName($f.FullName)
                $tok = $an.GetPublicKeyToken()
                if ($tok -and $tok.Length -gt 0) {
                    $hex = -join ($tok | ForEach-Object { $_.ToString('x2') })
                    if ($hex -eq $token) { $bad.Add("$rel : assembly signed with the Siemens key ($($an.Name))") }
                }
            } catch [BadImageFormatException] {
                # Native executable (tia-mcp.exe): no assembly identity.
            }
        }
    }
    if ($bad.Count -gt 0) {
        Write-Output ("siemens-guard (package): FAIL - {0} forbidden file(s) in {1}:" -f $bad.Count, $root)
        foreach ($b in $bad) { Write-Output "  $b" }
        exit 1
    }
    Write-Output ("siemens-guard (package): OK - {0} files in {1}, no Siemens binaries, docs or TIA projects." -f $count, $root)
    exit 0
}

if (-not $RepoRoot) { $RepoRoot = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path) }
Set-Location -LiteralPath $RepoRoot

$tokenAscii = [Text.Encoding]::ASCII.GetBytes($token)
$tokenUtf16 = [Text.Encoding]::Unicode.GetBytes($token)

function Get-GitList([string[]]$gitArgs) {
    $ErrorActionPreference = 'Continue'
    $out = & git @gitArgs 2>$null
    if ($LASTEXITCODE -ne 0) { throw "git $($gitArgs -join ' ') failed with exit code $LASTEXITCODE" }
    return @($out | Where-Object { $_ })
}

function Test-ContainsBytes([byte[]]$hay, [byte[]]$needle) {
    $n = $needle.Length
    $last = $hay.Length - $n
    $first = $needle[0]
    for ($i = 0; $i -le $last; $i++) {
        if ($hay[$i] -ne $first) { continue }
        $ok = $true
        for ($j = 1; $j -lt $n; $j++) { if ($hay[$i + $j] -ne $needle[$j]) { $ok = $false; break } }
        if ($ok) { return $true }
    }
    return $false
}

try {
    # -c core.quotepath=off keeps non-ASCII paths unescaped.
    $tracked = Get-GitList @('-c', 'core.quotepath=off', 'ls-files')
    $staged = Get-GitList @('-c', 'core.quotepath=off', 'diff', '--cached', '--name-only', '--diff-filter=ACMR')
} catch {
    Write-Output "siemens-guard: ERROR: $($_.Exception.Message)"
    exit 2
}

$files = @($tracked + $staged | Sort-Object -Unique)
$violations = New-Object System.Collections.Generic.List[string]
$badExt = '\.(dll|exe|pdb|chm|pdf)$'
$tiaProject = '\.(ap1[0-9]|ap2[0-9]|zap[^/\\]*|als[^/\\]*)$'

foreach ($rel in $files) {
    $name = $rel.ToLowerInvariant()
    if ($name -match $badExt) { $violations.Add("$rel : forbidden binary/document extension"); continue }
    if ($name -match $tiaProject) { $violations.Add("$rel : TIA project or archive"); continue }
    $full = Join-Path $RepoRoot $rel
    if (-not (Test-Path -LiteralPath $full -PathType Leaf)) { continue }
    $item = Get-Item -LiteralPath $full
    # Exception (ADR-0007): coverage ledgers are generated text JSON (member ids only) and exceed 5 MB.
    # They are still scanned for PE headers below; cap them at 32 MB.
    $limit = $MaxBytes
    if ($name -match '^coverage/.*\.json$') { $limit = 32MB }
    if ($item.Length -gt $limit) { $violations.Add(("{0} : larger than {1} bytes ({2})" -f $rel, $limit, $item.Length)); continue }
    if ($item.Length -lt 2) { continue }
    $bytes = [IO.File]::ReadAllBytes($full)
    if ($bytes[0] -eq 0x4D -and $bytes[1] -eq 0x5A) {
        if ((Test-ContainsBytes $bytes $tokenAscii) -or (Test-ContainsBytes $bytes $tokenUtf16)) {
            $violations.Add("$rel : PE file referencing the Siemens public key token")
        }
    }
}

if ($violations.Count -gt 0) {
    Write-Output ("siemens-guard: FAIL - {0} forbidden file(s):" -f $violations.Count)
    foreach ($v in $violations) { Write-Output "  $v" }
    exit 1
}
Write-Output ("siemens-guard: OK - {0} tracked/staged files checked, no Siemens binaries, docs or TIA projects." -f $files.Count)
exit 0
