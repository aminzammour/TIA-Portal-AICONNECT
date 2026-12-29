# ADR-0024 - Control app `tia-mcp-control`: tray icon, live status, guided setup, log

Date: 2026-12-09. Status: accepted (owner request: "vorrei fosse più user friendly avviare il nostro server MCP").

## Context
tia-mcp is started by the coding agent over stdio; the user never sees it. To know whether it runs, which
project it has open, whether TIA Portal waits for the Openness approval or a dialog blocks it, the user had to
ask the agent. Setup was a command line (`tia-mcp setup`, ADR-0017) with one folder dialog. The owner asked for a
Windows control app with a tray icon: guided setup, real-time status of the running servers (there can be more
than one: one per agent window), notifications when a human is needed, the server log, optional start with
Windows, one instance. (A later round of the same task: modern look, English interface by default.)

ADR-0017 §5 said "the folder dialog is the only UI of tia-mcp, never in the running MCP server". This ADR keeps
that for the server: the GUI is a **separate executable**; the server only writes two local files.

## Decisions

### 1. Technology: Rust, one native exe, same workspace
New crate `crates/tia-mcp-control` (binary `tia-mcp-control.exe`). No runtime (no .NET, no WebView2, no
Python), GNU toolchain (ADR-0001), `unsafe_code = forbid` kept (only dependencies use unsafe internally):

| Need | Crate | License | Why |
|---|---|---|---|
| Window | `eframe`/`egui` 0.38, `glow` backend only, no `default_fonts` | MIT OR Apache-2.0 | mature immediate-mode GUI, pure Rust, OpenGL via the system `opengl32` (no wgpu/DX12 stack); text uses the fonts installed with Windows (Segoe UI, Consolas), so no font (OFL/Ubuntu font licences) is embedded |
| Tray icon + menu | `tray-icon` 0.28 (`muda`) | MIT OR Apache-2.0 | the maintained tray crate of the Tauri project |
| Tray event loop | `winit` 0.30 | Apache-2.0 | the same winit eframe uses (no second version) |
| Toasts | `tauri-winrt-notification` 0.8 | MIT OR Apache-2.0 | WinRT toast API, no PowerShell process per toast (app identity: section 5) |
| Folder dialog | `rfd` 0.18 (already used by `tia-mcp setup`) | MIT | IFileOpenDialog |

All of them are Windows-only dependencies (`[target.'cfg(windows)'.dependencies]`). Alternatives considered:
Tauri/WebView2 (needs the WebView2 runtime and a web frontend), `native-windows-gui` (unmaintained since 2021,
winapi 0.3), a C# WinForms app (a .NET runtime dependency and a second language for UI logic, against SPEC "Rust
core, thin C# workers"), `iced`/`slint` (heavier; slint's royalty-free license is not in our `deny.toml` list).

**Two processes, one exe.** `tia-mcp-control` without arguments starts the tray (if not already running) and the
window; `--tray` is the tray only (used by the start-with-Windows entry), `--window` the window only. The tray
process is tiny (a winit loop without a window, ~2 s polling); the window is an ordinary eframe app that ends when
closed. This avoids hiding/re-showing an OpenGL window from a tray callback (fragile in winit) and keeps the
always-running part small.

**One instance** of each: an exclusive lock on `control\tray.lock` / `control\window.lock` (`File::try_lock`,
released by the OS even on a crash). A second window start writes `control\show-window.request`; the running
window comes to the front and deletes it.

### 2. Status channel: one atomic JSON file per server (not a named pipe)
Each `tia-mcp` writes `<data dir>\status\<pid>.json` (default `%LOCALAPPDATA%\tia-mcp\status\`), code in
`crates/tia-mcp/src/status.rs`:

- written by a background task every second **only when the content changed**, and at least every 3 s
  (heartbeat); write = temp file + rename (atomic replace; std opens files with `FILE_SHARE_DELETE`, so a reader
  never blocks the rename);
- removed when the server stops (stdin closed or Ctrl+C); a file not refreshed for 15 s is shown as "not
  answering", after 120 s (or when `tasklist` says the PID is gone) it is an orphan and the next server or the
  app deletes it;
- the snapshot never waits for the worker: it uses what the server already knows (`WorkerSlot::health_now`
  with `try_lock`, `KnownSession` learned from the answers, the export jobs of ADR-0021, the UI flag of ADR-0018)
  plus a per-call bookkeeping in `Core` (`Activity`: calls in flight, totals, last error, attention items,
  PLCSIM instances the server started).

Content (schema 1; readers ignore unknown fields, unknown attention kinds parse as `other`): pid, session,
version, start / heartbeat time, MCP client (`initialize` clientInfo), mode, edit strategy, TIA version, allowed
roots, data dir, log file, worker state (`none|starting|ready|working|busy|degraded|dead|unavailable` + detail),
TIA connection (`launched|attached`, pid, UI yes/no), open project + unsaved changes, export builds (exported / to
export / phase / ETA), PLCSIM instances, calls (total, failed, in flight with tool+action), last error (code, cut
message), attention items.

**Attention** (what makes the tray orange and shows a toast): `AWAITING_USER_APPROVAL` -> `openness_approval`,
`TIA_DIALOG_BLOCKED` -> `tia_dialog`, `CONFIRMATION_REQUIRED` -> `confirmation` or `token` (class D), the
password of ADR-0023 -> `password_prompt` (while a call with `interactive_password:true` is running, after
`PASSWORD_REQUIRED`, or while `status::set_password_prompt(true)` is set). An item disappears when the worker
answers again, a confirmation with the next call, every item after 10 minutes.

Why a file and not a named pipe per session (the other option in the request):
- **Simplest and robust**: no listener task, no protocol, no connection handling; a crashed server leaves a file
  that ages out instead of a dead pipe name; the app reads a folder, so several servers are trivial.
- **No unsafe and no new dependency in the server**: a pipe restricted to the current user needs a security
  descriptor (Win32 calls = `unsafe`, forbidden in the workspace, or another crate); `%LOCALAPPDATA%` already
  has a per-user ACL (the user, SYSTEM, Administrators) and the files inherit it.
- **Testable everywhere**: plain files work on Linux too (T1/T2 tests); a pipe is Windows-only.
- **Nothing on the network**: AC-094 stays trivially true (the T0 dependency scan now also covers
  `tia-mcp-control`).
- Cost: one small write per change (at most 1/s) and one per 3 s idle. Latency of the app: <= 1 s + its own
  1 s (window) / 2 s (tray) poll. Read-only by design: the app cannot send anything to a server.

The data dir is the one of the server (`--data-dir` / `TIA_MCP_DATA_DIR`), so test servers with a temporary
data dir never appear in the user's app; the app takes `--data-dir` to watch another one.

**Never published**: tool arguments (only tool + action names and the `interactive_password` flag), passwords,
tokens. Messages are cut at 300 characters.

### 3. Log file
Until now the server logged to stderr only (captured, or not, by the client). New: `<data dir>\logs\
tia-mcp-<unix seconds>-<pid>.log`, level **info** regardless of `TIA_MCP_LOG` (which keeps driving stderr),
rotated at 8 MiB into one `.1.log`, at most 30 files and none older than 14 days (pruned at start). On by
default; `--no-log-file` / `TIA_MCP_NO_LOG_FILE=1` turns it off; a log folder that cannot be created only
gives a warning. The status file names the log file; the app tails it (last 192 KB, refresh every 2 s).

### 4. Guided setup reuses `tia-mcp setup`
No second implementation: the window turns the choices (agent, scope, agent project folder, TIA project folders,
mode, strategy) into `SetupArgs` and calls `tia_mcp::setup::run`, with the environment of the `tia-mcp.exe`
next to the app. New flag `tia-mcp setup --dry-run` (checks run, nothing installed, no client file written;
client action `would create|would update|unchanged`) gives the preview; `client_config::preview_target` shares
the merge code with `write_target`. System queries are cached for the app session (`CachedProbe`), the AllowList
excepted. Existing client entries are loaded back into the choices (mode, strategy, version, folders are kept).
The window shows it as a stepper, one step per screen with Back / Next: checks (with "Run the checks again",
"Update worker" and an opt-in "replace the host exe" that warns about the approval), agent, folders, mode,
strategy, review ("Write configuration"), finish. Folder dialogs as in ADR-0017 (`rfd`).

### 5. Safe actions only
The app is read-only towards the servers. Actions: show log, open the projects / data / log folder (Explorer),
open the log in Notepad, start with Windows on/off (`reg add|delete HKCU\...\Run /v tia-mcp-control`, only on
the user's click), notifications on/off, language. It does not open projects in TIA (the agent does), does not
stop servers (superseded by ADR-0027: Stop / Stop all / Force stop with confirmation), never asks for or shows a password ("TIA asks for a password: look at the tia-mcp password window").

**Notification identity.** A toast needs an AppUserModelID known to Windows. At its first start the tray
registers one for the current user (no administrator rights):
`HKCU\Software\Classes\AppUserModelId\tia-mcp.ControlPanel` (`DisplayName` "tia-mcp", `IconUri` a PNG of the app
icon in `%LOCALAPPDATA%\tia-mcp\control`) and a Start menu shortcut `tia-mcp.lnk` (target the app with `--window`,
property `System.AppUserModel.ID` set). `unsafe` is forbidden in the workspace, so the shortcut property is written
by a short Windows PowerShell script (COM `IShellLinkW` / `IPropertyStore` through .NET `Add-Type`, inputs passed
as environment variables, run once). Settings shows the state and a "Register now" button. If registration fails,
toasts fall back to the AppUserModelID of Windows PowerShell (shown as "Windows PowerShell"). The exe itself has
no embedded icon resource (Explorer shows the generic icon for the file; the shortcut, window, tray and toasts
use the drawn icon).

### 6. Strings, look
One table (`i18n.rs`, macro over `S::*`), **English default** (the Windows display language is not followed),
Italian selectable in Settings; a test checks that every key has both texts with the same placeholders. Product
and protocol names stay English.

Look: one accent colour (the blue of the icon), neutral surfaces, light and dark palettes (`--theme` or Settings;
default follows Windows), Segoe UI / Segoe UI Semibold / Consolas from the Windows font folder (nothing
embedded), states always shown with an icon or a word as well as a colour. Icons (app, tray with a state dot,
status glyphs) are drawn in code (`icon.rs`, painted shapes): no third-party artwork or icon font to license.
The card model (badges, "now" line, project, details, summary sentence) lives in the library (`servers.rs`) and
is unit-tested; the window only lays it out.

## Consequences
- The portable package ships `tia-mcp-control.exe` next to `tia-mcp.exe` (scripts/package.ps1).
- Tests: T1 (status model, attention rules, orphan sweep, log rotation, notifier, strings, autostart commands,
  wizard on a fake portable folder, PNG writer), T2 (`tia-mcp/tests/e2e_status.rs`: a real server publishes and
  removes its file, flags the approval, writes / omits its log; `tia-mcp-control/tests/e2e_status.rs`: two real
  servers read through the app's model, tray summary and the single toast). The window itself is checked by its
  `--screenshot` mode (renders once, saves a PNG, exits).
- The GUI binary is Windows-only (`cfg(windows)`); on Linux the crate builds a stub binary and its library tests
  run.

## Amendment 2026-12-10 (ADR-0023 amendment)
The tray reads the status folder every 500 ms (was 2 s; loop tick 100 ms) so a password window is announced within
0.6 s; a password toast brings the worker's password window to the front when clicked; the card has "Show password
window"; a call that only may ask for a password is shown as information (no toast, not "needs you"). New flag
`--no-register` (tests: a tray from a build folder must not point the user's Start menu entry at itself).

## Amendment 2026-12-10 (ADR-0029): mode and online targets changed from the app
Owner request: start the servers "always online" and change the mode of a server that is already running without
restarting the coding agent (a restart of the MCP server closed the TIA Portal it had started).

- **Per server** (Servers tab, every card): a **Mode** selector (Read only / Edit / Online) with where the current
  mode comes from ("from config.toml", "from the command line", "changed here", "default"), and the **allowed
  targets** of the server (list with remove, add form: PLCSIM instance -> `plcsim:<name>`, device -> IP + PROFINET
  name -> `device:<ip>/<pn_name>`, validated with `tia_mcp::user_config::normalize_target`). Every change opens a
  confirmation that says what happens (raising to Online: the agent may ask for one-time tokens for the allowed
  targets; lowering, or removing a target: every token already issued is invalidated; no restart, TIA Portal stays
  open; a mode from the command line is overridden until the server ends) and then writes
  `<data dir>\status\<pid>.mode` (`ModeRequest`, `by: "control app"`). The card shows "request sent", then
  "applied" when the server's status reflects it, or "not applied after 10 s" (a server older than ADR-0029 does not
  read the file; its status has no `mode_source`, so the selector is disabled for it). "Follow the configuration"
  (`follow_config`) drops the per-server change. `config_error` and `restart_needed` of the status are shown.
- **Defaults** (Settings tab, "Defaults for the servers"): mode and allowed targets written to
  `<data dir>\config.toml` through `tia_mcp::user_config::update` (comments and other keys kept), after a
  confirmation that shows the diff. New servers start with them; running servers that follow the configuration take
  them within a second; a server with `--mode` / `--allowed-target` on its command line keeps those (use its card).
  An unreadable `config.toml` is shown and never rewritten.
- Model in `crates/tia-mcp-control/src/policy.rs` (texts, request building, pending/applied state, target input
  validation, defaults preview / save), T1-tested on every OS; `gui/window.rs` only lays it out. Screenshot
  arguments `--confirm-mode <pid>:<mode>` and `--confirm-target <pid>:<spec>`.

So section 2 ("Read-only by design: the app cannot send anything to a server") and section 5 change once more: besides
the stop request (ADR-0027) the app writes the mode request file and `config.toml`. Both stay local files under the
per-user data dir, nothing goes over the network, and they are written only on a click of the person followed by a
confirmation. The agent cannot write them through MCP: `config.toml`, `status\` and `control\` of the data dir are
protected paths for every MCP action (ADR-0029); an agent with its own shell running as the same user is outside this
boundary, as it already was for the client configuration.
