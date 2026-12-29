# ADR-0027 - Stopping servers from the app, server lifetime, no console windows

Date: 2026-12-10. Status: accepted (owner requests: "quando uso il programma appaiono per millisecondi dei terminali",
"vorrei poter spegnere i processi server", a coding-agent session left three `tia-mcp.exe` alive with the same parent,
"mostra anche quelli orfani").

## Context
- `tia-mcp-control` is a GUI program (`windows_subsystem`). Every console child it starts (`reg`, `tasklist`,
  `powershell`, the setup probes) got a console window of its own that flashed on the screen. The same happens for a
  server started by a GUI client.
- ADR-0024 made the app read-only towards the servers ("does not stop servers"). The owner wants to stop them.
- Field report: three servers of one coding-agent process were alive at the same time (each with its worker, one
  with its TIA Portal). Their logs show that all three got stdin EOF at the same second, 70 minutes later, and then
  stopped: the server did exit on EOF; the client had kept the old connections open after reconnecting. A server
  cannot tell an abandoned connection from an idle one, so the remedy for that case is the Stop of the app; what the
  server can do is make sure it always ends when its stdin closes or its client process dies, and that the stop
  never loses unsaved work silently.
- `worker.shutdown` closed a TIA Portal the worker launched WITHOUT saving (ADR-0005/0020), and a killed worker
  takes it down with its job object: unsaved changes were lost on every server exit.

## Decisions

### 1. No console windows: one spawn helper, enforced by clippy
`tia_supervisor::spawn::{command, tokio_command}` create every child process with `CREATE_NO_WINDOW` (0x08000000,
`CommandExt::creation_flags`; no `unsafe`). Standard handles work as before; GUI children (explorer, notepad, TIA
Portal) ignore the flag; windows a child opens itself (the worker's password dialog, ADR-0023) still appear.
`clippy.toml` lists `std::process::Command::new` and `tokio::process::Command::new` as `disallowed-methods`, so
`cargo clippy -D warnings` (verify T0) fails on any new direct spawn. Test-only harnesses of crates that do not
depend on `tia-supervisor` (`tia-coverage`, `tia-fake-worker` tests) allow it at file level with the reason.
The worker was already started with the flag; the C# worker starts only the PLCSIM helper (`CreateNoWindow = true`,
`UseShellExecute = false`).

### 2. One stop for every way out
`crates/tia-mcp/src/lifetime.rs`. The server stops on: stdin EOF of the MCP transport, a stop request of the app,
its parent process gone, Ctrl+C. Each runs `Core::stop`:
1. from now on every tool call is refused (`NOT_CONNECTED`, "tia-mcp is stopping"): nothing may start the worker
   again;
2. if a worker call still runs in TIA Portal (an Openness call cannot be interrupted), wait up to 60 s for it
   (status phase `waiting_for_call`); killing the worker meanwhile would kill a TIA Portal it launched;
3. `worker.shutdown {keep_unsaved:true}` (phase `closing_worker`): an attached TIA Portal is only detached; a
   launched one is closed only if its project has no unsaved changes, otherwise a UI instance is left running
   (`kept_open`) and a headless one is closed with its changes lost (`closed_unsaved_lost`, see section 4);
4. write `<data dir>\status\<pid>.stopped.json` (reason, worker pid, what happened to TIA Portal, English summary;
   read and removed by the app, swept after 2 min otherwise), remove the status file, exit.

A watchdog thread ends the process after 150 s if the stop hangs. The status file shows `stopping` (since, reason,
phase), the worker pid and the parent process (pid, image name).

### 3. Stop request: a file, not a pipe or an event
The app writes `<data dir>\status\<pid>.stop`; the status publisher of that server sees it within 1 s, removes it
and requests the stop. Same reasons as ADR-0024 section 2: no listener, no `unsafe` (a named event needs Win32
calls), testable on every OS, per-user ACL of `%LOCALAPPDATA%`, nothing on the network. Requests for servers that
never took them are swept with the orphans.

### 4. Keeping an unsaved launched TIA Portal: `worker.shutdown {keep_unsaved}`
Protocol: `ShutdownParams { keep_unsaved }` (`{}` keeps the old meaning, so old servers and old workers still
match), new close value `kept_open`, worker feature `shutdown_keep_unsaved` in `worker.hello.features`; the
supervisor drops the flag for a worker without the feature. Worker (`SessionState.KeepIfUnsaved`): launched by this
worker, project open and `IsModified` (unreadable counts as modified): release the kill-on-close job
(`LaunchedTiaJob.Release`: LimitFlags 0), unsubscribe the events, `Dispose()` a UI instance (detaches; it stays
alive on V21), do not dispose a headless one (that closes it), forget the session. Otherwise the usual
`Disconnect`. The fake worker models the same.
**T3 result (V21, run 20261210-050124-50062f-t3life, `scripts/t3-lifetime.ps1`):** UI instance with unsaved changes:
kept open with the project and the changes (attach from a new session found them); no unsaved changes, headless, on
stdin EOF and on a stop request: closed. **Headless instance with unsaved changes: REFUTED** - on stdin EOF and on a
stop request the worker logs and reports `kept_open`, but the TIA Portal process has ended by the time the server has
exited (probably a headless instance ends with its Openness client; not proven), so the unsaved changes are lost.
**Decision 2026-12-10 (owner: "Sempre con interfaccia"):**
- The server starts TIA Portal **always with its user interface**: `tia_session(action=launch)` defaults to `ui:true`
  (there is no implicit launch: open_project / attach never start TIA Portal). Headless stays available only as the
  explicit `ui:false` (tests, less memory), documented in the tool schema and catalog: when the server stops with
  unsaved changes, they are LOST. Why: only a UI instance can outlive the server (T3 above), and keeping the changes
  for the user is the point of section 4; saving at stop or a recovery copy would break ADR-0020 ("never saved
  automatically"), which stays unchanged.
- Honest report for an explicit headless launch: `worker.shutdown {keep_unsaved}` does not try to keep a headless
  instance with unsaved changes; it closes it as usual (project closed without saving) and answers
  `unsaved_lost: true` (`DisconnectResult`, new field). The stop report says `left: "closed_unsaved_lost"` with a
  warning message ("... was closed and the unsaved changes of <project> are LOST ..."), never `kept_open`. The app's
  Stop confirmation says it before the stop (status `tia.ui == false` and `project.unsaved_changes`: "its TIA Portal
  runs WITHOUT user interface: ... the unsaved changes are LOST. Save first"), and the notice after the stop says the
  changes were lost. The fake worker models the same (headless + unsaved -> closed, `unsaved_lost`).

### 5. Parent watch
The server records its parent process at start (Unix: `parent_id()`; Windows: one CIM query through Windows
PowerShell without a window, since std has no safe parent-pid call and `unsafe` is forbidden) and checks every 5 s
that the same pid with the same image name still runs (`tasklist`, windowless). When it is gone the server stops
(reason `parent_exited`). Off with `TIA_MCP_NO_PARENT_WATCH=1` (a launcher that exits while the client keeps the
pipes), and when the parent is already gone at start. A job object for the worker was considered: it needs Win32
calls (`unsafe`) or a new dependency; the worker already ends on stdin EOF when the server dies, and the worker's own
job object ties a launched TIA Portal to it.

### 6. The app: Stop, Stop all, Force stop, orphans
- Every card has **Stop** (red outline) with a confirmation that says what happens to TIA Portal (unsaved project
  named, a running call named); the summary bar has **Stop all**. The card shows "Stop requested ... ago", then the
  server's own `stopping` phase.
- After 30 s without exit the card offers **Force stop** (confirmation: unsaved changes of a TIA Portal the server
  started are lost). It ends exactly the server pid and its worker pid (`taskkill /F /PID a /PID b`, no `/T`), each
  only if the running process with that pid has the expected image name (`tia-mcp.exe`, the worker program); a TIA
  Portal the server launched ends with its worker's job object; TIA Portals it attached to and other programs are
  never touched.
- When a requested stop finishes, a toast (and a notice in the window) tells the outcome from the stop report (a headless TIA Portal with unsaved changes: "closed: the unsaved changes ... are LOST"),
  e.g. "TIA Portal (PID n) is still OPEN: <project> has unsaved changes. Save it in TIA Portal."
- **Orphans**: a status file whose process no longer runs (one windowless `tasklist` every 3 s on a background
  thread, pid + image name) is shown as "Ended (orphan)" with **Remove**, and removed automatically when its heartbeat
  is 2 min old. A live server whose client process is gone gets a "Client gone" badge; the details show which
  process started it.

ADR-0024 section 5 ("the app ... does not stop servers") is superseded by this section; everything else of ADR-0024
stays.

## Consequences
- Tests: T1 `tia_supervisor::spawn` (output captured; `GetConsoleWindow() == 0` for a flagged child),
  `tia_mcp::lifetime` (reasons, report, calls refused while stopping), status sweep of stop files, fake worker
  `keep_unsaved`, protocol messages; app model (orphans, client gone, force targets, texts). T2
  `tia-mcp/tests/e2e_lifetime.rs` (stdin EOF with unsaved changes -> server and worker gone, TIA `kept_open`; launch
  without `ui` -> UI, `kept_open`; headless + unsaved, EOF and stop request -> `closed_unsaved_lost`; stop
  request -> `closed`; calls during a stop; parent killed with stdin still open -> server and worker gone in ~5 s) and
  `tia-mcp-control/tests/e2e_status.rs` (the app stops a real server, reads the report, shows and removes an orphan).
- T3 `tests/scenarios/t3-lifetime.yaml` + `scripts/t3-lifetime.ps1`: first run 20261210-050124-50062f-t3life found
  the headless defect (section 4); after the decision the scenario checks headless + unsaved -> closed, report
  `closed_unsaved_lost`, process gone; UI + unsaved on stdin EOF and on a stop request (launch without `ui`) -> kept
  open, attach finds the unsaved tag; clean -> closed. Not verified: `IsModified` after `Save()`, V19/V20.

## Amendment 2026-12-10 - a test that sees every console window
`scripts/check-no-console.ps1 [-SelfTest]` runs the app (tray, Servers and Setup windows), a `tia-mcp --fake` server
started WITHOUT a console (stdio pipes, MCP initialize, launch of the fake worker, parent watch, stop on stdin EOF) and
`tia-mcp e2e smoke.yaml`, under a WinEvent hook (EVENT_OBJECT_SHOW / CREATE, out of context: no window is too short to
be seen) for `ConsoleWindowClass`, `CASCADIA_HOSTING_WINDOW_CLASS` and `PseudoConsoleWindow`. With Windows Terminal
as default terminal the window belongs to Windows Terminal / OpenConsole, so attribution also asks every running process
of the test tree for its console window (`AttachConsole` + `GetConsoleWindow`, from a check process that dropped its own
console): with `CREATE_NO_WINDOW` there is none. `-SelfTest` proves both directions first (a console-less `cmd.exe`
starting `PING.EXE` the plain way is caught, the same parent with `CREATE_NO_WINDOW` is not). Report
`artifacts/no-console-check.json`. Audit of the other spawns: the C# worker starts only the PLCSIM helper
(`CreateNoWindow`, `UseShellExecute=false`); `Worker.V21.exe` stays a console exe (its hash is in the Openness AllowList,
ADR-0003) and is started with `CREATE_NO_WINDOW`; `tia-mcp-control.exe` is a GUI exe; the autostart entry and the Start
menu shortcut start it; the setup runs in process and reaches PowerShell / reg only through `tia_supervisor::spawn`.

## Amendment 2026-12-10 (b) - a TIA Portal with user interface is never closed by the server
Owner decision (field report: "Riavviando il server, TIA (avviato dal server CON interfaccia) si chiude se non ci sono
modifiche non salvate: è sorprendente, ci stavo lavorando"): a TIA Portal that the server launched **with its user
interface** stays open whenever the server ends - stdin EOF, stop request of the app, parent gone, Ctrl+C, and the
server process killed without any stop - with or without unsaved changes and with or without an open project. The
person may be working in it; a new server connects to it with `tia_session(action=attach)`. Headless instances
(explicit `ui:false`) are unchanged: closed, unsaved changes reported lost (`closed_unsaved_lost`). An explicit
`tia_session(action=disconnect)` still closes a launched instance (ADR-0020 guard: save or discard first).

This changes expected outcomes of existing tests **by decision of the owner, not to make a failing test pass**:
`e2e_lifetime.rs` `stop_request_of_the_app_closes_a_saved_tia_and_exits` used a UI instance and expected `closed`; it
now uses a headless instance (the clean close stays covered) and new tests check the UI cases (`kept_open` without
unsaved changes, without a project, with unsaved changes, and an older worker). `t3-lifetime.yaml` had no UI-clean
case; cases 7 (UI, clean, stdin EOF), 8 (UI, no project, stop request) and 9 (UI, unsaved, server killed) were added.

Decisions:
1. **Protocol** (compatible): `ShutdownParams.keep_ui` with worker feature `shutdown_keep_ui`; `keep_unsaved` keeps its
   meaning. The supervisor sends each flag only to a worker that lists its feature
   (`tia_supervisor::process::supported_shutdown_params`), so a worker installed in `%LOCALAPPDATA%` before this
   change behaves as before (clean UI instance closed, report `closed`) until `tia-mcp setup` updates its handlers
   (the host exe is unchanged, so the Openness approval stays). `DisconnectResult.unsaved_changes` says whether a
   kept instance had unsaved changes. The server sends both flags at every stop.
2. **Worker** (`SessionState.KeepUiOpen`): launched by this worker, user interface, not gone: release the kill-on-close
   job (`LaunchedTiaJob.Release`), unsubscribe the events, `Dispose()` (detach on V21), forget the session; reads
   `IsModified` only to report it. `worker.shutdown` tries `KeepUiOpen` (keep_ui), then `KeepIfUnsaved` (keep_unsaved,
   which still decides the headless `unsaved_lost`), then `Disconnect`.
3. **Server killed / stdin closed without `worker.shutdown`** (e.g. a client that ends its MCP servers hard): before
   this amendment the worker returned from its loop and exited, and its job object ended the launched TIA Portal
   (unsaved changes lost). Now `JsonRpcLoop.OnEndOfInput` runs `KeepUiOpen` on the Openness thread after the queued
   work, so a UI instance survives this path too; a headless one still ends with the worker. Not covered: the worker
   itself killed (supervisor timeout kill, Task Manager): its job still ends the launched instance.
4. **Stop report**: `TiaLeft.unsaved_changes`; the summary says "left OPEN with the unsaved changes of X: save them
   there" or "left OPEN: tia-mcp never closes a TIA Portal with user interface ... tia_session(action=attach)"; logged
   as a warning only with unsaved changes. The app's Stop confirmation and its notice say the same (EN/IT).
5. **Attach instead of a second instance** (`crates/tia-mcp/src/attach_hint.rs`): `tia_session(action=launch)` asks
   `session.list_running` first; if a TIA Portal with user interface runs, the launch still happens but returns the
   warning `TIA_ALREADY_RUNNING` and one hint `tia_session(action=attach, pid=N)` per instance. A `NOT_CONNECTED` of
   any action that needs a connection carries a hint naming `list_running` / `attach` as well as `launch`. The
   catalog texts of launch / attach / list_running / disconnect say so.
6. **Fake**: models `keep_ui` and `unsaved_changes`; `--no-feature=<feature>` hides a hello feature (an older worker).
   Scenario runner: shutdown `"how": "kill_server"` ends the server process at once (no stop, no report).

Verification: T1 (protocol messages, `supported_shutdown_params`, fake shutdown, lifetime summaries, attach hints, app
texts), T2 (`e2e_lifetime.rs`, `tia-mcp e2e tests/scenarios/t3-lifetime.yaml` on the fake), worker built with
`dotnet build -warnaserror`. **Not verified on real TIA (T3 V21 pending, `scripts/t3-lifetime.ps1`)**: that `Dispose()`
leaves a UI instance WITHOUT unsaved changes and one WITHOUT a project running (so far only verified for a UI instance
with unsaved changes, run 20261210-050124-50062f-t3life); the stdin-EOF path (case 9); V19/V20.
