# ADR-0019 - Soft timeout: a timeout never closes TIA Portal; content lists are `normal`

Date: 2026-12-09. Status: accepted (T0-T2 done on the fake; T3 regression on V21 see "Verification").

## Context
Reported by the user on a real project (~930 blocks and UDTs, TIA Portal V21, zero-config package):

- `blocks.list` was class `fast` (10 s). The first list after opening the project ("cold") took 7-10+ s even
  for a single group, later lists 1-4 s.
- `tia_blocks(action=compile)` (and `tia_object invoke ICompilable.Compile`) in edit mode first creates the
  working copy, whose inventory lists the blocks (`workcopy.rs`, `inventory`): the list hit the 10 s timeout,
  the supervisor cancelled it and marked the worker `degraded` ("worker is degraded (timeout in blocks.list)").
- `tia_session(action=status)` then replaced the degraded worker. The worker owns the TIA Portal it launched
  through a kill-on-close job object (`LaunchedProcess.cs`), so the restart **closed TIA Portal**: session
  lost, unsaved changes lost.

Two faults: the timeout class was wrong for a call whose cost grows with the project, and a timeout of one call
led to the death of TIA Portal.

## Decision
### 1. Timeout classes (`crates/tia-protocol/src/methods.rs`)
Every method that enumerates project content moves from `fast` (10 s) to `normal` (120 s):
`project.tree`, `project.list_devices`, `project.list_plc_software`, `blocks.list`, `tags.list_tables`,
`tags.list_tags`, `tags.list_constants`, `udt.list`, `object.list_children` (`project.hash`, `hw.list_devices`
and the other `hw.*` reads were already `normal`). `fast` stays only for calls whose cost does not grow with
the project: `worker.hello`, `worker.shutdown`, `session.configure`, `session.status`, `session.list_running`,
`snapshot.list` (reads the snapshot folder, not the project). A unit test pins this list.

**Recorded reason for relaxing these timeouts** (project rule "never relax timeouts without a recorded reason", SPEC 8.3):
on the real ~930-block project the first `blocks.list` after opening took 7-10+ s on V21, i.e. at or above the
old 10 s limit; the call is not stuck, Openness loads the project content on first access. 120 s keeps a
generous margin for larger projects while still being far below the long watchdog.

### 2. Soft timeout (`crates/tia-supervisor/src/process.rs`)
An Openness call cannot be cancelled and runs on the worker's single Openness thread. So when a request
passes its class timeout:

- the caller gets `TIMEOUT`, **retryable**, message "... is still running in TIA Portal (an Openness call
  cannot be cancelled) and its result will be discarded", hint `SOFT_TIMEOUT_HINT` (no restart needed),
  `details.still_running = true`; no `$/cancel` is sent;
- the request stays registered; a background task keeps waiting for its answer. The session state is the new
  `SessionHealth::Busy { method, reason }`. When the late answer (or error) arrives it is discarded and the
  session is `Ready` again, **same worker process, same TIA Portal**;
- a call made while `Busy` is not sent: it waits for the running call, up to `max(own timeout, normal)`
  ("patience", so a `fast` call such as the `session.status` inside a write does not give up while a slow list
  finishes); then it fails with a retryable `TIMEOUT`, `details.busy = true`, hint `BUSY_HINT`, unless the UI
  probe shows a blocker (then `TIA_DIALOG_BLOCKED` / `AWAITING_USER_APPROVAL`, "`<method>` was not sent: ...");
- **long watchdog**: when the running call is still not answered `max(long, own timeout)` after it started
  (1800 s by default; for a `long` call that is its own timeout), the session becomes `Degraded` and
  `$/cancel` is sent (best effort, as before). Calls then fail fast with `TIMEOUT` + `DEGRADED_HINT`. Even
  then a late answer brings the same worker back to `Ready`.
- The UI watchdog of ADR-0015 is unchanged in how it detects (probe every 5 s, early approval on two equal
  sightings, classification at the deadline), but its outcome is now `Busy` instead of `Degraded` and nothing
  is cancelled: when the user answers the prompt or closes the dialog, the call goes on and the worker becomes
  ready by itself. The hints say so.
- The working-copy inventory stops at the first `TIMEOUT` (instead of making every further list wait for
  its own timeout) and the write / promote fails with that retryable error before any change: a baseline cut
  short would make the promote diff wrong.

### 3. Restart only when needed or asked (`crates/tia-mcp/src/worker.rs`, `core.rs`)
`tia_session(action=status)` replaces the worker only if:
- its process is dead (no TIA Portal left to protect: the job object already closed a launched one), or
- it is `Degraded` (past the long watchdog) **and** the restart would not close a TIA Portal the server
  launched with an open project that may be unsaved, or
- the user asks: new arguments `restart: bool`, `confirm: bool` on `tia_session(action=status)`.

A `Busy` worker is never restarted by `status`: the answer is built from what the server knows
(`KnownSession`, learned from the answers that went through the worker: mode, TIA pid, project, modified),
with `data.worker.state = "busy"`, `data.from_cache = true`, warning `WORKER_BUSY`.

**Unsaved-work guard.** A restart that would close a TIA Portal the server launched, with an open project
whose state is modified (last `session.status` said `project.modified`, or a write succeeded since) or unknown
(the worker is busy and cannot be asked; the user may have edited in the UI), needs `confirm=true`:
`restart=true` alone fails with `CONFIRMATION_REQUIRED` (details: `tia_pid`, `project`,
`unsaved_changes: true|"unknown"`); the automatic restart of a degraded worker is skipped and reported with
warning `WORKER_RESTART_NEEDS_CONFIRM`. An idle worker is first asked (`session.status`) so a saved project
restarts without confirmation. Every restart that closes a launched TIA Portal adds warning `TIA_CLOSED`. An
attached TIA Portal is never closed (unchanged). Shutting down a busy worker waits at most 5 s for its exit
(it cannot process `worker.shutdown` before the running call ends), then kills it.

### 4. Tests
- T1 `tia-supervisor/tests/supervisor.rs`: `soft_timeout_keeps_the_worker_and_returns_to_ready`,
  `busy_call_waits_for_the_running_one`, `late_answer_after_watchdog_returns_to_ready`,
  `watchdog_degrades_then_recover`; `methods.rs` pins the `fast` list.
- T2 fake worker flag `--delay-first=<method>=<ms>` (only the first call of the method is slow, like a cold
  list); `tia-mcp/tests/e2e_soft_timeout.rs` (cold list keeps worker and TIA; compile in edit mode with a cold
  inventory: retryable TIMEOUT, then the retry succeeds on the same worker; explicit restart of an idle worker
  with a saved project); `e2e_watchdog.rs` and `e2e_faults.rs` updated from "degraded, status restarts" to
  "busy, status keeps, explicit restart (+confirm)".

## Consequences
- Behaviour change: `tia_session(action=status)` no longer restarts a worker that timed out; clients that
  relied on it use `restart=true` (`confirm=true` when a launched TIA Portal may hold unsaved work).
- Protocol: no wire change (`TimeoutClass` values only); `SessionHealth` gains `busy` (shown in status as
  `worker.state`). `docs/worker-protocol.md` section 7 and section 8 updated.
- A stuck call (e.g. a modal dialog nobody closes) keeps the worker busy up to the long watchdog (30 min)
  unless the user restarts explicitly; each further call waits up to `max(own, normal)` (120 s) before its
  retryable error.

## Verification
T3 V21 regression: run `20261209-013126-softto` (full `t3.ps1`, pass) and `20261209-020932-wdsoft` (`t3-watchdog.yaml`
with UI, pass). The soft-timeout path itself is covered on the fake only (T1/T2): no real call can be made slow on
purpose. Open: reproduce on a large real project (the user's ~930-block project) that the first cold list stays
under 120 s and that a compile in edit mode no longer loses the session. Details in `docs/verified-facts.md`.

## Amendment 2026-12-14 - project or TIA Portal closed outside tia-mcp, TIA Portal crash
Field log (server log of 2026-12-14, worker V21):
- 09:02: the person had closed the project in the TIA Portal user interface. The session kept the disposed `Project`:
  `session.status` warned on every call ("reading project name/modified failed: Access to a disposed object of type
  'Siemens.Engineering.Project'"), `tia_project describe` and `close_project` failed `OPENNESS_EXCEPTION`, `open_project`
  failed "a project is already open", `attach` to the same pid failed "already connected": the agent was stuck until
  `disconnect` (which closed the TIA Portal it had launched).
- 14:44:12: `blocks.import_sd` inside `lad_check_tia` failed with `NonRecoverableException` "Unexpected exception - no
  exception message available."; `TiaPortal.Disposed` had arrived just before (TIA Portal ended). The cleanup
  `blocks.delete` failed with an Openness exception on the disposed `TiaPortal` (the edit transaction touched it before
  the connection check). `launch` worked 20 s later only because `Disposed` had come before the exception.

Openness V21 has no event for a project closed in the user interface: the inventory (`coverage/raw/V21.inventory.json`,
PublicAPI XML) lists only four `TiaPortal` events (`Authentication`, `Confirmation`, `Notification`, `Disposed`) and the
`EngineeringObjectDisposedException : EngineeringException` type.

Decisions (worker `SessionState` / `Guard`, fake worker, protocol additive):
1. **Refresh at the start of every request** (Openness thread): a session whose TIA Portal process has verifiably
   exited (launched: recorded pid + start time; attached: the pid; checked on every request, also before any `Disposed`
   event arrived, and for up to 3 s more when a call finds the connection lost) is
   **forgotten** - nothing disposed, terminated or closed - and reported by `session.status` (`connected:false`, the old
   `mode` / `tia_pid`, `degraded:true`, reason "TIA Portal pid N exited (closed or crashed) ...", `tia_exited:true`)
   until the next `launch` / `attach` / `disconnect` (`closed:"exited"`). Every other call fails `NOT_CONNECTED` with that
   reason and the hint "launch or attach again, no disconnect needed". A tracked project is probed (`Project.Name`);
   `EngineeringObjectDisposedException` while the `TiaPortal` still answers = the project was closed in TIA Portal: the
   session forgets it (logged once, no warning per call), status shows no project and `project_closed_in_tia`, calls that
   need a project fail `NO_PROJECT_OPEN` (`details.reason:"closed_in_tia"`, hint open_project) instead of
   `OPENNESS_EXCEPTION`. No new error code (the protocol keeps its 20).
2. **Failure during a call**: after a `NonRecoverableException` the worker waits up to 3 s for the process to exit (the
   `Disposed` event / the exit may come after the exception); if it exited, the call fails `NOT_CONNECTED` ("... exited
   (closed or crashed) during `<method>`: <message>", `details.tia_exited`) and the session is forgotten. A disposed
   object failure re-probes the project (closed in TIA -> `NO_PROJECT_OPEN` as above). Otherwise the old mapping stays
   (`OPENNESS_EXCEPTION`, degraded, disconnect hint).
3. `session.close_project` on a project closed in TIA Portal: ok, `{already_closed:true, note}` (`CloseProjectResult`,
   additive; `{}` otherwise). `session.open_project` proceeds; a project the person opened again at the same path is
   tracked instead of opened twice. `session.attach` with the pid of the live session keeps the session and adopts the
   project open there.
4. `session.launch` / `session.attach` with a gone session: an exited TIA Portal is forgotten (up to 10 s wait for a
   process that is just exiting); a lost or degraded **attached** session is detached; a TIA Portal this worker
   **launched** that still runs is never closed implicitly (before, `RequirePortal` / `RequireDisconnected` ran
   `Disconnect`, whose `WaitOrTerminate` could end a launched instance that was still alive). Instead
   `session.attach` with **the same pid** connects to it again: the new `TiaPortal` replaces the lost one (nothing
   closed, disposed or terminated; the old one only loses the event handlers) and the ownership stays (a launched
   instance is still closed by `session.disconnect`, ADR-0027). Calls and status name that attach in the hint
   (`details.tia_exited:false`).
5. Edit transactions are not opened on a disposed `TiaPortal` (the handler reports `NOT_CONNECTED`).
6. `lad_check_tia`: its temporary block is imported inside the call; when TIA Portal crashes the block is gone with the
   unsaved project, and the reopened project does not contain it (T2 e2e, both edit strategies). No change to
   `sd_write.rs` was needed.
7. MCP layer: `tia_session(action=status)` adds a hint for `tia_exited` / `project_closed_in_tia`; a `NOT_CONNECTED`
   after an exit gets the hint "launch or attach, no disconnect is needed"; `tia_project describe` names the closed
   project.

Verification: T1 (fake worker unit tests, `Tools.SessionChecks`), T2 `crates/tia-mcp/tests/e2e_session_lost.rs` (fake
flags `--project-closed-in-tia-on`, `--tia-exits-on`, `--connection-lost-on`). T3 V21 runs 20261214-175044-sesst3 and
20261214-183401-sesst3b (final build): `tests/scenarios/t3-session-closed.yaml` 20/20 (project closed by a second Openness client; the
launched TIA Portal ended by the scenario), regression contract-V21 5/5, t3-attach, t3-direct pass. The crash of the field
log (NonRecoverableException) is only simulated on the fake (not reproduced on purpose); the reconnect of decision 4 is
covered on the fake only (a lost connection with a live process could not be provoked on real TIA).
