<#
.SYNOPSIS
  T0 check `compat` for AC-013: no version-sensitive Openness member outside Compat/ (SPEC 3.4).
.DESCRIPTION
  1. Builds the list of reworked identifiers by parsing the markdown tables of
     docs/research/v21-reworked-apis.md, sections 1-4:
       - sections 1/2: columns "Old (...)" and "V21 replacement"/"Replacement";
       - sections 3/4: column "Enum" (enum type names). Renamed members are not matched as bare words
         (they collide with ordinary identifiers such as JTokenType.Undefined); member use is caught by step 2.
     From every `code span` of those cells it takes the significant identifier: generic arguments
     (<...>) are separate spans, argument lists (...) are dropped, the last dotted identifier is used;
     if that is a generic accessor (GetService, Connect, IEngineeringObject, Dispose) the identifier before it
     is used unless it is a common receiver/namespace (TiaPortal, ProjectBase, ProjectLibrary, Address,
     deviceItem, Siemens, Engineering, HW, SW). Spans with "..." or "{" (pattern descriptions) are skipped.
  2. Reads the mapped enum types from workers/**/Compat/V21/EnumTablesV21.g.cs
     (EnumTable.Create("..", new Dictionary<string, HW.<Enum>> / Blocks.<Enum>)) and flags raw member access
     `<Enum>.<Member>` outside Compat/.
  3. Scans workers/**/*.cs except Compat/, bin/ and obj/ folders. Comments and string/char literals are
     blanked first (identifiers inside them are not code), so line numbers stay exact.
  Prints `file:line: identifier (reason)` per finding and exits 1 if there are findings, 0 if clean,
  2 on a setup error. Compatible with Windows PowerShell 5.1.
#>
[CmdletBinding()]
param(
    [string]$RepoRoot = ''
)

$ErrorActionPreference = 'Stop'
if (-not $RepoRoot) { $RepoRoot = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path) }

$mdPath = Join-Path $RepoRoot 'docs\research\v21-reworked-apis.md'
$workers = Join-Path $RepoRoot 'workers'
if (-not (Test-Path -LiteralPath $mdPath)) { Write-Output "compat: ERROR: $mdPath not found"; exit 2 }
if (-not (Test-Path -LiteralPath $workers)) { Write-Output "compat: ERROR: $workers not found"; exit 2 }

# --- C# comment/literal stripper (keeps newlines and column positions) ---------------------------------
if (-not ('TiaMcp.CsStrip' -as [type])) {
    Add-Type -Language CSharp -TypeDefinition @'
namespace TiaMcp {
    public static class CsStrip {
        public static string Strip(string s) {
            var o = new System.Text.StringBuilder(s.Length);
            int i = 0, n = s.Length;
            while (i < n) {
                char c = s[i];
                char d = i + 1 < n ? s[i + 1] : '\0';
                if (c == '/' && d == '/') {
                    while (i < n && s[i] != '\n') { o.Append(' '); i++; }
                } else if (c == '/' && d == '*') {
                    o.Append("  "); i += 2;
                    while (i < n && !(s[i] == '*' && i + 1 < n && s[i + 1] == '/')) { o.Append(s[i] == '\n' ? '\n' : ' '); i++; }
                    if (i < n) { o.Append("  "); i += 2; }
                } else if (c == '"' || ((c == '@' || c == '$') && (d == '"' || ((d == '@' || d == '$') && i + 2 < n && s[i + 2] == '"')))) {
                    bool verbatim = false;
                    while (s[i] != '"') { if (s[i] == '@') verbatim = true; o.Append(' '); i++; }
                    o.Append(' '); i++;
                    while (i < n) {
                        if (verbatim && s[i] == '"' && i + 1 < n && s[i + 1] == '"') { o.Append("  "); i += 2; continue; }
                        if (!verbatim && s[i] == '\\' && i + 1 < n) { o.Append("  "); i += 2; continue; }
                        if (s[i] == '"') { o.Append(' '); i++; break; }
                        if (!verbatim && s[i] == '\n') break;
                        o.Append(s[i] == '\n' ? '\n' : ' '); i++;
                    }
                } else if (c == '\'') {
                    o.Append(' '); i++;
                    while (i < n && s[i] != '\'' && s[i] != '\n') {
                        if (s[i] == '\\' && i + 1 < n) { o.Append("  "); i += 2; continue; }
                        o.Append(' '); i++;
                    }
                    if (i < n && s[i] == '\'') { o.Append(' '); i++; }
                } else {
                    o.Append(c); i++;
                }
            }
            return o.ToString();
        }
    }
}
'@
}

# --- 1. identifiers from the markdown tables ------------------------------------------------------------
$stopWords = @('GetService', 'Connect', 'IEngineeringObject', 'Dispose')
$receivers = @('TiaPortal', 'ProjectBase', 'ProjectLibrary', 'Address', 'deviceItem', 'Siemens', 'Engineering', 'HW', 'SW', '')
$identRx = '^[A-Za-z_][A-Za-z0-9_]*$'

function Get-SpanIdentifiers([string]$span) {
    $result = New-Object System.Collections.Generic.List[string]
    if ($span.Contains('...') -or $span.Contains('{')) { return $result }
    # Generic arguments become separate spans.
    $parts = New-Object System.Collections.Generic.List[string]
    $outer = $span
    while ($outer -match '<([^<>]*)>') {
        $parts.Add($Matches[1])
        $outer = $outer.Replace($Matches[0], '')
    }
    $parts.Add($outer)
    foreach ($p in $parts) {
        $q = [regex]::Replace($p, '\([^()]*\)', '')
        $ids = @($q.Split('.') | ForEach-Object { $_.Trim() })
        if ($ids.Count -eq 0) { continue }
        $k = $ids.Count - 1
        $last = $ids[$k]
        if ($stopWords -contains $last) {
            if ($k -lt 1) { continue }
            $last = $ids[$k - 1]
            if ($receivers -contains $last) { continue }
        }
        if ($receivers -contains $last) { continue }
        if ($last -match $identRx) { $result.Add($last) }
    }
    return $result
}

$wantedColumns = @('Old (V20 and earlier)', 'Old', 'V21 replacement', 'Replacement', 'Enum')
$identifiers = @{}
$section = 0
$header = $null
foreach ($line in [IO.File]::ReadAllLines($mdPath)) {
    if ($line -match '^##\s+(\d+)\.') { $section = [int]$Matches[1]; $header = $null; continue }
    if ($section -lt 1 -or $section -gt 4) { continue }
    if (-not $line.StartsWith('|')) { $header = $null; continue }
    $cells = @($line.Trim().Trim('|').Split('|') | ForEach-Object { $_.Trim() })
    if ($null -eq $header) { $header = $cells; continue }
    if ($cells[0] -match '^-+$') { continue }
    for ($c = 0; $c -lt $cells.Count -and $c -lt $header.Count; $c++) {
        if ($wantedColumns -notcontains $header[$c]) { continue }
        foreach ($m in [regex]::Matches($cells[$c], '`([^`]+)`')) {
            foreach ($id in (Get-SpanIdentifiers $m.Groups[1].Value)) {
                if (-not $identifiers.ContainsKey($id)) { $identifiers[$id] = "v21-reworked-apis.md section $section" }
            }
        }
    }
}
if ($identifiers.Count -eq 0) { Write-Output 'compat: ERROR: no identifiers parsed from the reworked-API tables'; exit 2 }

# --- 2. mapped enum types -------------------------------------------------------------------------------
$enumTypes = New-Object System.Collections.Generic.List[string]
$tables = @(Get-ChildItem -LiteralPath $workers -Recurse -Filter 'EnumTables*.g.cs' | Where-Object { $_.FullName -match '\\Compat\\' })
foreach ($t in $tables) {
    foreach ($m in [regex]::Matches([IO.File]::ReadAllText($t.FullName), 'EnumTable\.Create\("[^"]+",\s*new\s+Dictionary<string,\s*[A-Za-z_.]*?\.?([A-Za-z_][A-Za-z0-9_]*)>')) {
        $e = $m.Groups[1].Value
        if (-not $enumTypes.Contains($e)) { $enumTypes.Add($e) }
    }
}
if ($enumTypes.Count -eq 0) { Write-Output 'compat: ERROR: no enum tables found under workers/**/Compat/'; exit 2 }

# --- 3. scan ---------------------------------------------------------------------------------------------
$idPattern = '\b(' + (($identifiers.Keys | Sort-Object | ForEach-Object { [regex]::Escape($_) }) -join '|') + ')\b'
$enumPattern = '\b(' + (($enumTypes | Sort-Object | ForEach-Object { [regex]::Escape($_) }) -join '|') + ')\s*\.\s*([A-Za-z_][A-Za-z0-9_]*)'
$idRegex = New-Object regex($idPattern)
$enumRegex = New-Object regex($enumPattern)

$files = @(Get-ChildItem -LiteralPath $workers -Recurse -Filter '*.cs' | Where-Object {
        $_.FullName -notmatch '\\(Compat|bin|obj)\\'
    } | Sort-Object FullName)

$findings = New-Object System.Collections.Generic.List[string]
foreach ($f in $files) {
    $rel = $f.FullName.Substring($RepoRoot.TrimEnd('\').Length + 1)
    $code = [TiaMcp.CsStrip]::Strip([IO.File]::ReadAllText($f.FullName))
    $lines = $code.Split("`n")
    for ($i = 0; $i -lt $lines.Length; $i++) {
        foreach ($m in $enumRegex.Matches($lines[$i])) {
            $findings.Add("${rel}:$($i + 1): $($m.Groups[1].Value).$($m.Groups[2].Value) (raw member of a mapped enum; use CompatLayer.Current.Enums)")
        }
        foreach ($m in $idRegex.Matches($lines[$i])) {
            $id = $m.Groups[1].Value
            if ($enumTypes.Contains($id) -and $enumRegex.IsMatch($lines[$i])) { continue }
            $findings.Add("${rel}:$($i + 1): $id (reworked in V21, $($identifiers[$id]); only allowed in Compat/)")
        }
    }
}

if ($findings.Count -gt 0) {
    foreach ($x in $findings) { Write-Output $x }
    Write-Output "compat: FAIL ($($findings.Count) finding(s) in $($files.Count) files; $($identifiers.Count) reworked identifiers, $($enumTypes.Count) mapped enums)"
    exit 1
}
Write-Output "compat: OK ($($files.Count) files outside Compat/ clean; $($identifiers.Count) reworked identifiers, $($enumTypes.Count) mapped enums)"
exit 0
