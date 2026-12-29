# ADR-0015 - Watchdog UI probe: approval prompt and modal dialogs (AC-021)

Date: 2026-12-08. Status: accepted (T2 done; T3 automatic part and opt-in part pending a run on V21).

## Context
SPEC section 4 asks the watchdog to detect the Openness first-connection approval prompt
(`AWAITING_USER_APPROVAL`) and blocking dialogs (`TIA_DIALOG_BLOCKED`) "instead of hanging". Openness
reports neither: a call blocked by a UI-only modal dialog, or a `new TiaPortal()` / `Attach()` waiting for the
access prompt, simply never returns; the M1 worker only mapped `EngineeringSecurityException` (prompt refused)
and dialogs raised through the `Confirmation` event. Everything else ended as a bare `TIMEOUT` after up to
30 min (long class).

## Decision
1. **`$/probe_ui`** (docs/worker-protocol.md sections 2 and 7): an out-of-band request answered by the worker
   on its stdin reader thread, never on the (possibly blocked) Openness thread, never touching an Openness
   object. It returns raw OS facts: visible top-level windows (pid, process, title, class, owned,
   owner_disabled, main_window, enabled) of the TIA Portal process in scope and of the worker itself. Scope
   (`UiProbeScope`): the connected or attaching pid; during a launch every `Siemens.Automation.Portal` that
   did not run before (so a user's own instance and its dialogs are not mistaken for ours). Advertised by
   `worker.hello.features = ["ui_probe"]`; never sent to a worker without it (old workers keep the plain
   timeout).
2. **Classification in Rust** (`tia-supervisor/src/uiwatch.rs`, the worker stays thin): title mentions
   Openness => approval; blocking window (`#32770`, or owned with a disabled owner, or any titled window of
   the worker process) => approval during `session.launch` / `session.attach`, modal dialog otherwise.
3. **When**: the supervisor probes every `ui_probe_interval` (5 s). A connection request fails early when the
   same blocker is seen on two consecutive probes (~10 s instead of 30 min). Any other request is classified
   only when its watchdog expires: TIA shows progress or confirmation windows during long operations that
   must not abort them.
4. **Outcome** (superseded 2026-12-09 by ADR-0019, soft timeout): ~~in every case the request is `$/cancel`led
   and the session degraded; later calls fail fast with `TIMEOUT` + restart hint; `tia_session(action=status)`
   replaces the worker~~. Now the request is **not** cancelled, the session is `busy` and becomes `ready` by
   itself when the user answers the prompt or closes the dialog; only the long watchdog degrades it (and sends
   `$/cancel`), and only `tia_session(action=status, restart=true)` (+`confirm` when a launched TIA Portal may
   hold unsaved work) replaces the worker. Reason: replacing the worker closed the TIA Portal it launched and
   lost unsaved work (user report, ADR-0019). An attached TIA is never closed.
   The message carries the window title; hints say the user answers or closes the window (or runs
   `scripts/openness-allowlist.ps1`). **tia-mcp never clicks, answers, activates or closes a window** (ADR-0009).
5. Fake worker: `--approval-pending`, `--modal-dialog=<method>`, and `--hang-on=<method>` (no window =>
   `TIMEOUT`); T2 tests through MCP in `crates/tia-mcp/tests/e2e_watchdog.rs` and the scenarios
   `t3-watchdog.yaml` / `t3-approval.yaml` (both also run on the fake).

## How to test on real TIA without bothering the user
| Check | Needs the user? | How |
|---|---|---|
| Probe sanity + no false positives | no (a TIA window appears, as in t3-ui) | `tests/scenarios/t3-watchdog.yaml` with the installed, allowlisted worker: launch with UI (probed during the splash / start), open the fixture, read the tree; the worker must stay `ready`. Can join `t3.ps1` / `t3-ui.ps1` as an ordinary check. |
| Probe mechanics without TIA | no | smoke test: `worker.hello` (lists `ui_probe`) + `$/probe_ui` on the built worker never contacts TIA Portal (`windows: []` with no TIA running). Done 2026-12-08 on a scratch build. |
| (a) approval prompt | **yes, opt-in** | `scripts/t3-approval.ps1 -IUnderstandThePromptAppears`: copies the installed worker to a new path (the AllowList entry is bound to path, date and hash, so the copy is not allowlisted), runs `t3-approval.yaml` with `--ui`; expects `AWAITING_USER_APPROVAL`; the user then answers "No" and closes the window. Records the prompt's real title from the error message. Never run by an agent or by `verify.ps1`: a non-allowlisted exe makes the prompt appear on the user's desktop, which must never happen unannounced. |
| (b) modal dialog | **yes, opt-in, not scripted yet** | Openness offers no way to raise a UI-only modal dialog, and tia-mcp must not click; so a person opens one (e.g. a dialog of the TIA UI) in a TIA instance the run launched with UI, while a read call is in flight. To script later as `t3-approval.ps1 -Check dialog`. First to verify: whether such a dialog blocks Openness calls at all. |

## [VERIFY]
- Title, class and owning process (TIA vs. worker) of the V21 access prompt; whether it is modal over the
  main window. Until verified, approval is inferred from "blocking window during a connection request".
- Whether the TIA splash / start windows are ever owned by a disabled owner or of class `#32770` (would be a
  false approval on launch): the automatic `t3-watchdog` check answers this.
- Whether a UI-only modal dialog blocks Openness calls of an external process.

## Consequences
- Protocol: additive (`$/probe_ui`, `UiProbe*` schemas, optional `HelloResult.features`). The worker host exe
  is unchanged (the probe lives in the handlers DLL), so no new approval prompt (ADR-0003).
- A user's own TIA instance with an open dialog can still be reported while attaching without a pid (its pid is
  the target during that attempt); the message names the window, so the user can tell.

## Amendment 2026-12-14 - a confirmation outside a request belongs to the person
Field log (server log of 2026-12-14, worker V21, TIA launched by tia-mcp WITH user interface, project with unsaved
changes, no tia-mcp call running): when the person closed TIA Portal, TIA raised `TiaPortal.Confirmation` "Project has
been modified. / Do you want to save the changes to the current project?" to the Openness client three times within
18 s (07:53:30, :35, :48, event threads t6 / t24 while requests run on t3); the worker answered every one `Cancel`
(`SessionState.OnConfirmation` answered every confirmation), so the person could neither close nor save; 10 s later
`TiaPortal.Disposed` arrived.

Decision:
1. A confirmation is answered by the worker **only while one of its own requests runs** (`Guard` enters / leaves a
   thread-safe counter, `RequestGate`, around every request; the event handlers read it from their own threads) or
   while disconnect closes the projects of a TIA Portal it launched (`_closingForDisconnect`, also on the
   `worker.shutdown` / end-of-input paths that do not pass through `Guard`: "save changes?" answered No, as before).
   Outside both, the event is left unhandled (`IsHandled` false, no `Result`), not recorded as the dialog of a request,
   and logged at info level once: TIA Portal shows its own dialog to the person. The same rule applies to
   `TiaPortal.Notification` (acknowledged only inside a request).
2. The decision is a pure function without Siemens types (`Tia.Worker.Common/ConfirmationPolicy.cs`), checked without
   TIA by `workers/Tools.SessionChecks` (T1 `csharp-checks` in `scripts/verify.ps1`).
3. Known limit: a confirmation the person causes while a tia-mcp request is running is still answered Cancel/No (the
   worker cannot tell who caused it); requests are short except compile / download / export of large projects.

Verification: T1 only. **[VERIFY] not verified on real TIA**: that an unhandled confirmation outside a request is then
shown by TIA Portal to the person (needs a person to answer it; an automatic T3 would leave a modal dialog nobody may
click, ADR-0009). See ADR-0027 (a TIA Portal with user interface is never closed by the server) and ADR-0019 amendment
2026-12-14 (the session after the person closed the project or TIA Portal).
