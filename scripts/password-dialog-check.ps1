<#
.SYNOPSIS
  Checks the worker's password dialog (ADR-0023) WITHOUT TIA Portal, on this desktop: shown, answered, cancelled,
  brought to the front on request of the control app, and how fast it appears.
.DESCRIPTION
  Uses workers\Tools.PasswordDialog (Tools.PasswordDialog.exe), a harness that links the very same
  Handlers\PasswordDialog.cs as the worker and prints one JSON line per run: outcome and timings, never a password.
  Cases:
    fill    scripts\password-dialog-driver.ps1 (restricted to the harness process) types a random test password and
            presses OK: outcome "entered"; afterwards every output of the run is searched for the password (must not
            be found). The password lives only in this process and in the driver's environment.
    cancel  the driver presses Cancel: outcome "cancelled".
    focus   a focus request file (what tia-mcp-control writes when the user clicks the notification) is taken by
            the dialog within 1 s and logged as served. Whether Windows granted the foreground is reported, not
            asserted (it depends on what the person is doing on the desktop).
    user    user credentials dialog (ADR-0023 amendment 2026-12-11, offered project_user, anonymous_user, single sign-on):
            the driver picks "Project user", types a random FAKE user name and a random password: outcome entered,
            user type project_user, password set, the harness got the same name; name and password found in no output.
    anonym  the driver picks "Anonymous user" explicitly: entered, user type anonymous_user, no password, no name.
    ucancel Cancel in the user credentials dialog: cancelled.
    anonpre only anonymous offered and the driver just fills the fields: anonymous is never preselected, so OK stays
            disabled and the dialog is cancelled.
  Every case also asserts that the window became visible within 1500 ms (visible_ms of the harness).
  Shows real windows for a few seconds; touches only its own dialogs. Exit 0 = all passed.
  Report: artifacts\password-dialog-check.json.
.EXAMPLE
  scripts\password-dialog-check.ps1
#>
[CmdletBinding()]
param([switch]$NoBuild)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'env.ps1')
$exe = Join-Path $repo 'workers\bin\Tools\Debug\Tools.PasswordDialog.exe'
if (-not $NoBuild) {
    & dotnet build (Join-Path $repo 'workers\Tools.PasswordDialog\Tools.PasswordDialog.csproj') -warnaserror -nologo -v q | Out-Null
    if ($LASTEXITCODE -ne 0) { Write-Error 'harness build failed'; exit 2 }
}
$runId = 'pwdcheck-' + (Get-Date -Format 'yyyyMMdd-HHmmss')
$tmp = Join-Path $repo ("tmp\" + $runId)
New-Item -ItemType Directory -Force $tmp | Out-Null
$results = @()
$failed = 0

function Start-Harness([string[]]$HarnessArgs, [string]$StatusDir) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo $exe
    $psi.Arguments = ($HarnessArgs | ForEach-Object { '"' + $_ + '"' }) -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    if ($StatusDir) { $psi.EnvironmentVariables['TIA_MCP_STATUS_DIR'] = $StatusDir }
    $p = [System.Diagnostics.Process]::Start($psi)
    # Read both pipes asynchronously (a full stderr pipe would block the harness).
    $o = $p.StandardOutput.ReadToEndAsync()
    $e = $p.StandardError.ReadToEndAsync()
    return @{ P = $p; Out = $o; Err = $e }
}

function Stop-Harness($H, [int]$TimeoutMs = 20000) {
    if (-not $H.P.WaitForExit($TimeoutMs)) { $H.P.Kill(); $H.P.WaitForExit() }
    $out = $H.Out.Result
    $err = $H.Err.Result
    $json = $null
    foreach ($l in ($out -split "`n")) { if ($l.Trim().StartsWith('{')) { $json = $l.Trim() | ConvertFrom-Json } }
    return @{ Json = $json; Out = $out; Err = $err }
}

function Start-Driver([string]$Plan, [int]$TargetPid, [string]$Secret, [string]$Log, [string]$Stop, [string]$User = $null) {
    $env:TIA_MCP_T4_DIALOG_SECRET = $Secret
    if ($User) { $env:TIA_MCP_T4_DIALOG_USER = $User }
    try {
        return Start-Process -FilePath 'powershell.exe' -PassThru -WindowStyle Hidden -ArgumentList @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ('"{0}"' -f (Join-Path $PSScriptRoot 'password-dialog-driver.ps1')),
            '-Plan', $Plan, '-LogFile', ('"{0}"' -f $Log), '-StopFile', ('"{0}"' -f $Stop), '-ProcessId', $TargetPid, '-TimeoutMinutes', '2')
    }
    finally {
        Remove-Item Env:\TIA_MCP_T4_DIALOG_SECRET -ErrorAction SilentlyContinue
        Remove-Item Env:TIA_MCP_T4_DIALOG_USER -ErrorAction SilentlyContinue
    }
}

function Add-Case([string]$Name, [bool]$Pass, [string]$Detail, $Json) {
    $script:results += [pscustomobject]@{ case = $Name; status = $(if ($Pass) { 'pass' } else { 'fail' }); detail = $Detail; harness = $Json }
    if (-not $Pass) { $script:failed++ }
    Write-Output ('{0,-7} {1}  {2}' -f $Name, $(if ($Pass) { 'pass' } else { 'FAIL' }), $Detail)
}

# --- fill / cancel ------------------------------------------------------------------------------------
$alphabet = 'abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789'
foreach ($case in 'fill', 'cancel') {
    $bytes = New-Object byte[] 14
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    $secret = 'Pd' + (-join ($bytes | ForEach-Object { $alphabet[$_ % $alphabet.Length] })) + '9x'
    $log = Join-Path $tmp "driver-$case.log"
    $stop = Join-Path $tmp "driver-$case.stop"
    $h = Start-Harness @('--device', 'PLC_1 (check)', '--reason', "password-dialog-check $case")
    $d = Start-Driver $case $h.P.Id $secret $log $stop
    $r = Stop-Harness $h 30000
    [IO.File]::WriteAllText($stop, 'stop')
    if (-not $d.WaitForExit(10000)) { Stop-Process -Id $d.Id -Force -ErrorAction SilentlyContinue }
    $expected = if ($case -eq 'fill') { 'entered' } else { 'cancelled' }
    $j = $r.Json
    $leak = $false
    foreach ($text in @($r.Out, $r.Err, $(if (Test-Path $log) { Get-Content $log -Raw } else { '' }))) { if ($text -and $text.Contains($secret)) { $leak = $true } }
    $secret = $null
    $ok = $null -ne $j -and $j.outcome -eq $expected -and $j.visible_ms -ge 0 -and $j.visible_ms -le 1500 -and -not $leak
    Add-Case $case $ok ("outcome {0} (expected {1}), visible after {2} ms, password found in outputs: {3}" -f $j.outcome, $expected, $j.visible_ms, $leak) $j
}
# --- user credentials (ADR-0023 amendment 2026-12-11) -------------------------------------------------------
# A FAKE user name (random, not an account anywhere) and a random password: the person picks the user type, types both.
# The harness prints only whether the name it got equals the expected one; both are searched in every output.
$userCases = @(
    @{ Name = 'user';      Plan = 'user';      Types = 'project_user,anonymous_user,single_sign_on_user'; Outcome = 'entered';   Type = 'project_user';   Pw = $true;  NameOk = 'True' },
    @{ Name = 'anonym';    Plan = 'anonymous'; Types = 'project_user,anonymous_user';                     Outcome = 'entered';   Type = 'anonymous_user'; Pw = $false; NameOk = 'False' },
    @{ Name = 'ucancel';   Plan = 'cancel';    Types = 'global_user,password_only';                       Outcome = 'cancelled'; Type = $null;            Pw = $false; NameOk = 'False' },
    # Anonymous is never preselected: a dialog offering only anonymous keeps OK disabled until the person picks it.
    @{ Name = 'anonpre';   Plan = 'fill';      Types = 'anonymous_user';                                  Outcome = 'cancelled'; Type = $null;            Pw = $false; NameOk = 'False' }
)
foreach ($uc in $userCases) {
    $bytes = New-Object byte[] 14
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    $secret = 'Pd' + (-join ($bytes | ForEach-Object { $alphabet[$_ % $alphabet.Length] })) + '9x'
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    $user = 'fakeuser' + (-join ($bytes[0..7] | ForEach-Object { $alphabet[$_ % $alphabet.Length] }))
    $log = Join-Path $tmp ("driver-{0}.log" -f $uc.Name)
    $stop = Join-Path $tmp ("driver-{0}.stop" -f $uc.Name)
    $env:TIA_MCP_CHECK_EXPECTED_USER = $user
    try {
        $h = Start-Harness @('--kind', 'OnlineAuthenticationConfiguration', '--user-types', $uc.Types, '--device', 'PLC_1 (check)', '--reason', ("password-dialog-check {0}" -f $uc.Name))
    }
    finally {
        Remove-Item Env:\TIA_MCP_CHECK_EXPECTED_USER -ErrorAction SilentlyContinue
    }
    $d = Start-Driver $uc.Plan $h.P.Id $secret $log $stop $user
    $r = Stop-Harness $h 30000
    [IO.File]::WriteAllText($stop, 'stop')
    if (-not $d.WaitForExit(10000)) { Stop-Process -Id $d.Id -Force -ErrorAction SilentlyContinue }
    $j = $r.Json
    $leak = $false
    foreach ($text in @($r.Out, $r.Err, $(if (Test-Path $log) { Get-Content $log -Raw } else { '' }))) {
        if ($text -and ($text.Contains($secret) -or $text.Contains($user))) { $leak = $true }
    }
    $secret = $null; $user = $null
    # user_name_matches: true only for a type with a user name; anonymous / cancel hand over no name (false).
    $nameOk = $null -ne $j -and ([string]$j.user_name_matches) -eq $uc.NameOk
    $ok = $null -ne $j -and $j.outcome -eq $uc.Outcome -and $j.user_type -eq $uc.Type -and [bool]$j.password_set -eq $uc.Pw -and $nameOk -and
        $j.visible_ms -ge 0 -and $j.visible_ms -le 1500 -and -not $leak
    Add-Case $uc.Name $ok ("outcome {0} (expected {1}), user type {2}, password set {3}, user name handed over {4}, visible after {5} ms, password or user name found in outputs: {6}" -f
        $j.outcome, $uc.Outcome, $j.user_type, $j.password_set, $j.user_name_matches, $j.visible_ms, $leak) $j
}


# --- focus request ------------------------------------------------------------------------------------
$statusDir = Join-Path $tmp 'status'
New-Item -ItemType Directory -Force $statusDir | Out-Null
$h = Start-Harness @('--close-after-ms', '4000', '--reason', 'password-dialog-check focus') $statusDir
$focusFile = Join-Path $statusDir ("{0}.password-focus" -f $h.P.Id)
Start-Sleep -Milliseconds 1200
[IO.File]::WriteAllText($focusFile, '1')
$t0 = Get-Date
while ((Test-Path $focusFile) -and ((Get-Date) - $t0).TotalMilliseconds -lt 3000) { Start-Sleep -Milliseconds 20 }
$takenMs = [int]((Get-Date) - $t0).TotalMilliseconds
$taken = -not (Test-Path $focusFile)
$r = Stop-Harness $h
$served = $r.Err -match 'brought to the front on request'
$fg = if ($r.Err -match 'brought to the front on request of the tia-mcp control app \(in the foreground\)') { 'granted' } else { 'refused (taskbar flashes)' }
Add-Case 'focus' ($taken -and $served -and $takenMs -le 1000 -and $r.Json.visible_ms -le 1500) ("request taken after {0} ms, served: {1}, foreground {2}, visible after {3} ms" -f $takenMs, $served, $fg, $r.Json.visible_ms) $r.Json

$report = [pscustomobject]@{ run_id = $runId; at = (Get-Date).ToString('s'); passed = ($failed -eq 0); cases = $results }
New-Item -ItemType Directory -Force (Join-Path $repo 'artifacts') | Out-Null
[IO.File]::WriteAllText((Join-Path $repo 'artifacts\password-dialog-check.json'), ($report | ConvertTo-Json -Depth 6), (New-Object Text.UTF8Encoding $false))
Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
Write-Output ("run {0}: {1}" -f $runId, $(if ($failed -eq 0) { 'all passed' } else { "$failed failed" }))
exit $(if ($failed -eq 0) { 0 } else { 1 })
