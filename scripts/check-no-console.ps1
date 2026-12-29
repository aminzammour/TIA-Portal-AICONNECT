<#
.SYNOPSIS
  Fails if tia-mcp shows a console / terminal window, even for a few milliseconds (ADR-0027, field report
  2026-12-10 "non voglio che ci sia nemmeno un terminale che si veda per pochissimo").
.DESCRIPTION
  A WinEvent hook (EVENT_OBJECT_SHOW / EVENT_OBJECT_CREATE, out of context, so no window can be missed by
  polling) records every console window that appears while the scenarios run: classic consoles
  (ConsoleWindowClass), Windows Terminal windows (CASCADIA_HOSTING_WINDOW_CLASS, the default terminal of Windows 11)
  and the pseudo console windows a console gets when Windows hands it to Windows Terminal (PseudoConsoleWindow).
  Each one is attributed through its process ancestry (snapshot taken in the hook callback) to the processes this
  script started; only those count. Scenarios, every root started WITHOUT a console of its own (like a GUI client
  or the Start menu would), so a child started without CREATE_NO_WINDOW would get a new, visible console:
    tray    tia-mcp-control.exe --tray (temp data dir, --no-register): status polling, tasklist, reg query
    window  tia-mcp-control.exe --window on the Servers and Setup tabs (system checks of the guided setup)
    server  tia-mcp.exe --fake (no console, stdio pipes): MCP initialize, list_actions, launch (starts the fake
            worker), parent watch (CIM query, tasklist every 5 s), stdin closed -> stop and exit
    e2e     tia-mcp.exe e2e tests\scenarios\smoke.yaml (no console)
  -SelfTest first proves the detector: a console-less cmd.exe that starts PING.EXE without the flag must be caught, the same started with
  CREATE_NO_WINDOW must not (this shows a console window for about one second, on purpose).
  Report: artifacts\no-console-check.json. Exit 0 = no console window of ours appeared.
.EXAMPLE
  scripts\check-no-console.ps1 -SelfTest
#>
[CmdletBinding()]
param(
    [string]$Bin,
    [switch]$SelfTest,
    [switch]$NoBuild,
    # Internal: the instance that runs the checks, started by this script WITHOUT a console (needed to ask other
    # processes for their console window).
    [switch]$Child
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'env.ps1')
if (-not $Bin) {
    $Bin = Join-Path $repo 'target\debug'
    if (-not $NoBuild) {
        $eap = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
        & cargo build -q -p tia-mcp -p tia-mcp-control -p tia-fake-worker 2>&1 | Out-Host
        $ErrorActionPreference = $eap
        if ($LASTEXITCODE -ne 0) { Write-Error 'build failed'; exit 2 }
    }
}
$Bin = (Resolve-Path $Bin).Path

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Microsoft.Win32.SafeHandles;

public static class NoConsoleWatch
{
    public sealed class Seen
    {
        public DateTime At;
        public string Event;
        public string Class;
        public string Title;
        public uint Pid;
        public string Chain;
        public bool Ours;
    }

    private delegate void WinEventProc(IntPtr hook, uint ev, IntPtr hwnd, int idObject, int idChild, uint thread, uint time);
    [DllImport("user32.dll")] private static extern IntPtr SetWinEventHook(uint min, uint max, IntPtr mod, WinEventProc cb, uint pid, uint tid, uint flags);
    [DllImport("user32.dll")] private static extern bool UnhookWinEvent(IntPtr hook);
    [DllImport("user32.dll")] private static extern int GetMessage(out MSG msg, IntPtr hwnd, uint min, uint max);
    [DllImport("user32.dll")] private static extern bool PostThreadMessage(uint tid, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();
    [DllImport("kernel32.dll", SetLastError = true)] private static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint pid);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] private static extern bool Process32FirstW(IntPtr snap, ref PROCESSENTRY32 e);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] private static extern bool Process32NextW(IntPtr snap, ref PROCESSENTRY32 e);
    [DllImport("kernel32.dll")] private static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll")] private static extern bool AttachConsole(uint pid);
    [DllImport("kernel32.dll")] private static extern bool FreeConsole();
    [DllImport("kernel32.dll")] private static extern IntPtr GetConsoleWindow();

    [StructLayout(LayoutKind.Sequential)] private struct MSG { public IntPtr h; public uint m; public IntPtr w; public IntPtr l; public uint t; public int x; public int y; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct PROCESSENTRY32
    {
        public uint dwSize; public uint cntUsage; public uint th32ProcessID; public IntPtr th32DefaultHeapID; public uint th32ModuleID;
        public uint cntThreads; public uint th32ParentProcessID; public int pcPriClassBase; public uint dwFlags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string szExeFile;
    }

    private const uint EventObjectCreate = 0x8000, EventObjectShow = 0x8002, OutOfContext = 0, SkipOwnProcess = 2;
    private static readonly object Lock = new object();
    private static readonly List<Seen> Events = new List<Seen>();
    private static readonly Dictionary<uint, Tuple<uint, string>> Known = new Dictionary<uint, Tuple<uint, string>>();
    private static readonly HashSet<uint> Roots = new HashSet<uint>();
    private static WinEventProc _cb;
    private static Thread _thread;
    private static uint _tid;

    public static void AddRoot(uint pid) { lock (Lock) Roots.Add(pid); }

    /// <summary>Leave the console of this process (it must have none to ask others with AttachConsole).</summary>
    public static bool DropConsole() { return FreeConsole(); }

    private static void Snapshot()
    {
        var snap = CreateToolhelp32Snapshot(2, 0);
        if (snap == IntPtr.Zero || snap == (IntPtr)(-1)) return;
        try
        {
            var e = new PROCESSENTRY32 { dwSize = (uint)Marshal.SizeOf(typeof(PROCESSENTRY32)) };
            if (!Process32FirstW(snap, ref e)) return;
            do { Known[e.th32ProcessID] = Tuple.Create(e.th32ParentProcessID, e.szExeFile); } while (Process32NextW(snap, ref e));
        }
        finally { CloseHandle(snap); }
    }

    private static bool DescendsFromRoot(uint pid)
    {
        var p = pid;
        for (var i = 0; i < 16 && p != 0; i++)
        {
            if (Roots.Contains(p)) return true;
            Tuple<uint, string> k;
            if (!Known.TryGetValue(p, out k) || k.Item1 == p) return false;
            p = k.Item1;
        }
        return false;
    }

    private static void OnEvent(IntPtr hook, uint ev, IntPtr hwnd, int idObject, int idChild, uint thread, uint time)
    {
        if (idObject != 0 || idChild != 0 || hwnd == IntPtr.Zero) return;
        var c = new StringBuilder(256);
        GetClassName(hwnd, c, c.Capacity);
        var cls = c.ToString();
        var interesting = (ev == EventObjectShow && (cls == "ConsoleWindowClass" || cls == "CASCADIA_HOSTING_WINDOW_CLASS"))
                          || (ev == EventObjectCreate && cls == "PseudoConsoleWindow");
        if (!interesting) return;
        uint pid;
        GetWindowThreadProcessId(hwnd, out pid);
        var t = new StringBuilder(256);
        GetWindowText(hwnd, t, t.Capacity);
        lock (Lock)
        {
            Snapshot();
            var chain = new StringBuilder();
            var ours = false;
            var p = pid;
            for (var i = 0; i < 12 && p != 0; i++)
            {
                Tuple<uint, string> k;
                var name = Known.TryGetValue(p, out k) ? k.Item2 : "?";
                chain.Append(name).Append('(').Append(p).Append(") < ");
                if (Roots.Contains(p)) { ours = true; break; }
                if (k == null || k.Item1 == p) break;
                p = k.Item1;
            }
            // Windows Terminal as default terminal: the window belongs to WindowsTerminal / OpenConsole, not to
            // the program that got the console. Ask every running process of our tree whether it has a console
            // window now (this process has no console of its own, see -Child). With CREATE_NO_WINDOW it has none.
            if (!ours)
            {
                foreach (var cand in Known.Keys)
                {
                    if (Roots.Contains(cand) || !DescendsFromRoot(cand)) continue;
                    if (!AttachConsole(cand)) continue;
                    var w = GetConsoleWindow();
                    FreeConsole();
                    if (w == IntPtr.Zero) continue;
                    ours = true;
                    chain.Append(" | console window of ").Append(Known[cand].Item2).Append('(').Append(cand).Append(')');
                    break;
                }
            }
            Events.Add(new Seen { At = DateTime.Now, Event = ev == EventObjectShow ? "show" : "create", Class = cls, Title = t.ToString(), Pid = pid, Chain = chain.ToString(), Ours = ours });
        }
    }

    public static void Start()
    {
        var ready = new ManualResetEvent(false);
        _thread = new Thread(() =>
        {
            _tid = GetCurrentThreadId();
            _cb = OnEvent;
            var hook = SetWinEventHook(EventObjectCreate, EventObjectShow, IntPtr.Zero, _cb, 0, 0, OutOfContext | SkipOwnProcess);
            ready.Set();
            MSG m;
            while (GetMessage(out m, IntPtr.Zero, 0, 0) > 0) { }
            UnhookWinEvent(hook);
        }) { IsBackground = true };
        _thread.Start();
        ready.WaitOne();
    }

    public static Seen[] Stop()
    {
        PostThreadMessage(_tid, 0x0012, IntPtr.Zero, IntPtr.Zero); // WM_QUIT
        _thread.Join(2000);
        lock (Lock) return Events.ToArray();
    }

    // ------------------------------------------------------------------------------------------------
    // Starting a console program WITHOUT a console (like a GUI client does), with stdio pipes.

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct STARTUPINFO
    {
        public int cb; public string lpReserved; public string lpDesktop; public string lpTitle;
        public int dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars, dwFillAttribute, dwFlags;
        public short wShowWindow, cbReserved2; public IntPtr lpReserved2, hStdInput, hStdOutput, hStdError;
    }
    [StructLayout(LayoutKind.Sequential)] private struct PROCESS_INFORMATION { public IntPtr hProcess, hThread; public uint pid, tid; }
    [StructLayout(LayoutKind.Sequential)] private struct SECURITY_ATTRIBUTES { public int n; public IntPtr sd; public bool inherit; }
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern bool CreateProcess(string app, StringBuilder cmd, IntPtr pa, IntPtr ta, bool inherit, uint flags, IntPtr env, string cwd, ref STARTUPINFO si, out PROCESS_INFORMATION pi);
    [DllImport("kernel32.dll", SetLastError = true)] private static extern bool CreatePipe(out IntPtr r, out IntPtr w, ref SECURITY_ATTRIBUTES sa, int size);
    [DllImport("kernel32.dll", SetLastError = true)] private static extern bool SetHandleInformation(IntPtr h, uint mask, uint flags);

    public sealed class Child
    {
        public uint Pid;
        public StreamWriter In;
        public FileStream Out;
        public FileStream Err;
        public IntPtr Process;
    }

    /// <summary>flags: 0x8 DETACHED_PROCESS (no console at all), 0x10 CREATE_NEW_CONSOLE, 0x08000000 CREATE_NO_WINDOW.</summary>
    [DllImport("kernel32.dll")] private static extern uint WaitForSingleObject(IntPtr h, uint ms);
    [DllImport("kernel32.dll")] private static extern bool GetExitCodeProcess(IntPtr h, out uint code);

    public static int WaitExit(Child c)
    {
        WaitForSingleObject(c.Process, 0xFFFFFFFF);
        uint code;
        GetExitCodeProcess(c.Process, out code);
        return (int)code;
    }

    public static Child Spawn(string commandLine, uint flags, string cwd)
    {
        var sa = new SECURITY_ATTRIBUTES { n = Marshal.SizeOf(typeof(SECURITY_ATTRIBUTES)), inherit = true };
        IntPtr inR, inW, outR, outW, errR, errW;
        if (!CreatePipe(out inR, out inW, ref sa, 0) || !CreatePipe(out outR, out outW, ref sa, 0) || !CreatePipe(out errR, out errW, ref sa, 0))
            throw new IOException("CreatePipe " + Marshal.GetLastWin32Error());
        SetHandleInformation(inW, 1, 0); SetHandleInformation(outR, 1, 0); SetHandleInformation(errR, 1, 0);
        var si = new STARTUPINFO { cb = Marshal.SizeOf(typeof(STARTUPINFO)), dwFlags = 0x100, hStdInput = inR, hStdOutput = outW, hStdError = errW };
        PROCESS_INFORMATION pi;
        if (!CreateProcess(null, new StringBuilder(commandLine), IntPtr.Zero, IntPtr.Zero, true, flags | 0x400 /* UNICODE_ENVIRONMENT */, IntPtr.Zero, cwd, ref si, out pi))
            throw new IOException("CreateProcess " + Marshal.GetLastWin32Error() + ": " + commandLine);
        CloseHandle(inR); CloseHandle(outW); CloseHandle(errW); CloseHandle(pi.hThread);
        AddRoot(pi.pid);
        return new Child
        {
            Pid = pi.pid,
            Process = pi.hProcess,
            In = new StreamWriter(new FileStream(new SafeFileHandle(inW, true), FileAccess.Write), new UTF8Encoding(false)) { AutoFlush = true, NewLine = "\n" },
            Out = new FileStream(new SafeFileHandle(outR, true), FileAccess.Read),
            Err = new FileStream(new SafeFileHandle(errR, true), FileAccess.Read),
        };
    }
}
'@

if (-not $Child) {
    # Run the checks in an instance without a console, print its output, return its exit code.
    $cmd = 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{0}" -Child -Bin "{1}"' -f $PSCommandPath, $Bin
    if ($SelfTest) { $cmd += ' -SelfTest' }
    # CREATE_NO_WINDOW (powershell.exe does not run as a DETACHED_PROCESS); the child drops that console at once.
    $c = [NoConsoleWatch]::Spawn($cmd, 0x08000000, $repo)
    $c.In.Close()
    $errTask = (New-Object IO.StreamReader($c.Err)).ReadToEndAsync()
    $out = (New-Object IO.StreamReader($c.Out)).ReadToEnd()
    $code = [NoConsoleWatch]::WaitExit($c)
    Write-Output $out
    if ($errTask.Result) { Write-Output $errTask.Result }
    Write-Output ("checks ran without a console: {0} -> exit {1}" -f $cmd, $code)
    exit $code
}

$runId = 'noconsole-' + (Get-Date -Format 'yyyyMMdd-HHmmss')
$tmp = Join-Path $repo ("tmp\" + $runId)
$data = Join-Path $tmp 'data'
New-Item -ItemType Directory -Force (Join-Path $data 'status') | Out-Null
$env:TIA_MCP_FAKE_WORKER = Join-Path $Bin 'tia-fake-worker.exe'
$env:TIA_MCP_DATA_DIR = $data
$phases = @()
$started = @()

function Drain($child) {
    # Read the pipes on the thread pool: a full pipe would block the child.
    $null = $child.Out.CopyToAsync([IO.Stream]::Null)
    $null = $child.Err.CopyToAsync([IO.Stream]::Null)
}

function Wait-Exit([uint32]$ProcId, [int]$Ms) {
    $p = Get-Process -Id $ProcId -ErrorAction SilentlyContinue
    if ($null -eq $p) { return $true }
    return $p.WaitForExit($Ms)
}

function Mark([string]$Name) { $script:phases += [pscustomobject]@{ phase = $Name; at = (Get-Date) } ; Write-Output ("{0} {1}" -f (Get-Date).ToString('HH:mm:ss.fff'), $Name) }

if ($Child) { $null = [NoConsoleWatch]::DropConsole() }
[NoConsoleWatch]::Start()
try {
    if ($SelfTest) {
        # The failure this script exists for: a parent WITHOUT a console (GUI app, server of a GUI client) starts a
        # console child without CREATE_NO_WINDOW. Here: cmd.exe (no console) starts PING.EXE the plain way.
        Mark 'selftest: console-less parent starts a console child without the flag (must be caught)'
        $c = [NoConsoleWatch]::Spawn('cmd.exe /c ping -n 2 127.0.0.1', 0x8, $tmp); Drain $c; Wait-Exit $c.Pid 8000 | Out-Null
        Start-Sleep -Milliseconds 300
        $script:selftestMid = Get-Date
        Mark 'selftest: the same parent started with CREATE_NO_WINDOW (must NOT be caught)'
        $c = [NoConsoleWatch]::Spawn('cmd.exe /c ping -n 2 127.0.0.1', 0x08000000, $tmp); Drain $c; Wait-Exit $c.Pid 8000 | Out-Null
        Start-Sleep -Milliseconds 500
        $script:selftestEnd = Get-Date
    }

    Mark 'tray'
    $tray = [NoConsoleWatch]::Spawn(('"{0}" --tray --no-register --lang en --data-dir "{1}"' -f (Join-Path $Bin 'tia-mcp-control.exe'), $data), 0x8, $tmp)
    Drain $tray

    Mark 'server: start without a console, MCP over pipes'
    $srv = [NoConsoleWatch]::Spawn(('"{0}" --fake --data-dir "{1}"' -f (Join-Path $Bin 'tia-mcp.exe'), $data), 0x8, $tmp)
    $null = $srv.Err.CopyToAsync([IO.Stream]::Null)
    $reader = New-Object IO.StreamReader($srv.Out)
    $msgs = @(
        '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"no-console-check","version":"1"}}}',
        '{"jsonrpc":"2.0","method":"notifications/initialized"}',
        '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tia_server","arguments":{"action":"list_actions"}}}',
        '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tia_session","arguments":{"action":"launch","ui":false}}}',
        '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"tia_server","arguments":{"action":"status"}}}',
        '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"tia_server","arguments":{"action":"doctor"}}}'
    )
    $answers = 0
    foreach ($m in $msgs) {
        $srv.In.WriteLine($m)
        if ($m.Contains('"id"')) {
            $t = $reader.ReadLineAsync()
            # doctor runs scripts/doctor.ps1 (Windows PowerShell and its children): up to 3 minutes
            if ($t.Wait(180000) -and $t.Result) { $answers++ }
        }
    }
    $expected = @($msgs | Where-Object { $_.Contains('"id"') }).Count
    Mark "server: $answers of $expected answers (incl. tia_server doctor -> scripts/doctor.ps1)"

    Mark 'window: servers tab'
    $win = [NoConsoleWatch]::Spawn(('"{0}" --window --tab servers --lang en --data-dir "{1}"' -f (Join-Path $Bin 'tia-mcp-control.exe'), $data), 0x8, $tmp)
    Drain $win
    Start-Sleep -Seconds 7   # tray + window poll, tasklist (3 s), parent watch of the server (5 s)
    Stop-Process -Id $win.Pid -Force -ErrorAction SilentlyContinue

    Mark 'window: setup tab (system checks)'
    $win2 = [NoConsoleWatch]::Spawn(('"{0}" --window --tab setup --lang en --data-dir "{1}"' -f (Join-Path $Bin 'tia-mcp-control.exe'), $data), 0x8, $tmp)
    Drain $win2
    Start-Sleep -Seconds 8
    Stop-Process -Id $win2.Pid -Force -ErrorAction SilentlyContinue

    Mark 'server: stdin closed (stop path: worker shutdown, exit)'
    $srv.In.Close()
    $srvExited = Wait-Exit $srv.Pid 30000
    Mark "server exited: $srvExited"

    Mark 'e2e: smoke scenario from a process without console'
    $e2e = [NoConsoleWatch]::Spawn(('"{0}" e2e "{1}"' -f (Join-Path $Bin 'tia-mcp.exe'), (Join-Path $repo 'tests\scenarios\smoke.yaml')), 0x8, $repo)
    Drain $e2e
    $e2eCode = [NoConsoleWatch]::WaitExit($e2e)
    Mark "e2e finished, exit code $e2eCode"

    Stop-Process -Id $tray.Pid -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
}
finally {
    $seen = [NoConsoleWatch]::Stop()
    Remove-Item Env:\TIA_MCP_DATA_DIR -ErrorAction SilentlyContinue
}

$ours = @($seen | Where-Object { $_.Ours })
$foreign = @($seen | Where-Object { -not $_.Ours })
foreach ($s in $seen) {
    Write-Output ("{0} {1,-6} {2,-30} {3} [{4}] {5}" -f $s.At.ToString('HH:mm:ss.fff'), $s.Event, $s.Class, $(if ($s.Ours) { 'OURS' } else { 'other' }), $s.Title, $s.Chain)
}
$selftestOk = $true
if ($SelfTest) {
    $inTest = @($ours | Where-Object { $_.At -le $selftestEnd })
    $caught = @($inTest | Where-Object { $_.At -lt $selftestMid })
    $wrong = @($inTest | Where-Object { $_.At -ge $selftestMid })
    $selftestOk = ($caught.Count -ge 1) -and ($wrong.Count -eq 0)
    Write-Output ("selftest: console of the unflagged child caught: {0}; flagged child caught (must be 0): {1}" -f $caught.Count, $wrong.Count)
    $ours = @($ours | Where-Object { $_.At -gt $selftestEnd })
}
$pass = ($ours.Count -eq 0) -and $selftestOk
$report = [pscustomobject]@{
    run_id = $runId; at = (Get-Date).ToString('s'); bin = $Bin; passed = $pass; selftest = [bool]$SelfTest; selftest_ok = $selftestOk
    console_windows_of_ours = $ours.Count; other_console_windows = $foreign.Count
    events = @($seen | ForEach-Object { [pscustomobject]@{ at = $_.At.ToString('HH:mm:ss.fff'); event = $_.Event; class = $_.Class; title = $_.Title; ours = $_.Ours; chain = $_.Chain } })
    phases = @($phases | ForEach-Object { [pscustomobject]@{ phase = $_.phase; at = $_.at.ToString('HH:mm:ss.fff') } })
}
New-Item -ItemType Directory -Force (Join-Path $repo 'artifacts') | Out-Null
[IO.File]::WriteAllText((Join-Path $repo 'artifacts\no-console-check.json'), ($report | ConvertTo-Json -Depth 6), (New-Object Text.UTF8Encoding $false))
Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
Write-Output ("run {0}: {1} console window(s) of tia-mcp, {2} of other programs (ignored) -> {3}" -f $runId, $ours.Count, $foreign.Count, $(if ($pass) { 'PASS' } else { 'FAIL' }))
exit $(if ($pass) { 0 } else { 1 })
