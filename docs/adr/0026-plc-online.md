# ADR-0026 - Project online with the PLC: PLC_ONLINE, going offline after the server's own download, systemic export failures

Date: 2026-12-10, revised the same day after the first T4 run (sections 2, 5, 6). Status: accepted (T1/T2 on the fake;
T4 on V21: see `docs/verified-facts.md`, M5 online).
Code: `workers/Tia.Worker.Common/Errors.cs` (`OnlineModeFailure`), `workers/Worker.V21.Handlers/Handlers/Guard.cs`,
`BlockHandlers.cs` (`ExportOne`, `ExportMany`), `OnlineHandlers.cs` (`IsPlcOnline`),
`Compat/V21/OnlineV21.cs` (`Download` -> `RestoreOffline`, `GoOnline`, `GoOffline`, `Connection`), `crates/tia-protocol/src/error_code.rs`
(`PLC_ONLINE`), `crates/tia-mcp/src/export_cache.rs` (`fatal`, `Streak`, `stopped_error`),
`crates/tia-fake-worker` (`--plc-online`, `online.go_online` / `online.go_offline`), `crates/tia-mcp/src/online.rs`
(`go_online`, `go_offline`, token binding), `crates/tia-mcp/src/m6.rs` (`d_member_refusal`), `crates/tia-coverage`
(class-D methods are never `generic`).

## Context
Field report (V21, customer project on PLCSIM Advanced, server `--mode online`): the project was **online** with the
PLC. The owner confirmed afterwards that **he had gone online by hand in TIA Portal** (not the server's download): the
observed cause of the field case is a person going online. The first version of this ADR assumed that TIA leaves the
project online after a download; the first T4 run on the fixture (`20261210-043141-4fb082-t4`, V21 + PLCSIM Advanced
8.0) found the project already **offline** after the server's download. From the moment the project was online every
block export failed: `PlcBlock.Export` (SimaticML) and
`PlcBlock.ExportAsDocuments` (SIMATIC SD) of FC, FB and instance DBs threw `EngineeringTargetInvocationException`
"Error when calling method 'Export' of type '...'" with the further line "This function is not supported in online
mode."; tag tables still exported. Consequences:
- the background export set build (ADR-0021) went through 979 blocks in ~39 minutes and stored none;
  `find_references`, `find_usages`, `read_interface` were unusable;
- the client got a generic `OPENNESS_EXCEPTION` (first line of the message only), with no explanation;
- the worker marked the session `degraded` (every `EngineeringTargetInvocationException` did), which it is not.

## Decision
1. **Error code `PLC_ONLINE`** (20th stable code; `retryable: true`: the same call works once the project is
   offline). The worker maps an Openness failure to it when
   - a block export of PLC X fails while `OnlineProvider.State` of X's CPU is `Online` (through Compat
     `IOnlineAccess.GetOnlineState`, language independent), or the exception chain contains the TIA text "not
     supported in online mode" (English verified; usual wordings of the other UI languages as best-effort markers);
   - any other method (not `online.*` / `sim.*`, which work online by design) fails with that text (Guard).
   Message: "PLC `X` is connected online in TIA Portal: block export is not available in online mode (TIA Portal:
   "...")"; hint: ask the user, then go offline in TIA Portal (Online > Go offline) or, in mode online, with `tia_online(action=go_offline)` (section 5), and repeat; `details: {plc, online_state,
   operation}`. Such a failure **does not degrade the session**.
2. **The server restores the offline state after its own download, and never goes offline on its own otherwise.** `online.download` reads
   `OnlineProvider.State` before the download; when the project was not online with that CPU before and is online
   after it, the worker calls `GoOffline()` and records the decision `post / OnlineProvider: went offline (the
   project was offline before the download)`. When it was already online before (a person went online in TIA
   Portal), it stays online (`kept online ...`): tia-mcp never takes offline, on its own, a PLC that someone else put
   online; the agent gets `PLC_ONLINE` with the hint instead. `online.compare` already went offline when it had gone
   online itself (unchanged). Whether TIA leaves the project online after a download at all is not verified: on V21
   with PLCSIM Advanced it did not (T4 `20261210-043141-4fb082-t4`: no `post / OnlineProvider` decision, state
   `offline` right after), so the `GoOffline` branch of `RestoreOffline` has run only on the fake. It stays as a
   safeguard (other CPUs, real devices, other versions); the worker logs the state before and after every download. The
   T4 scenario accepts both outcomes and asserts the state (`offline`) instead of the decision.
   The main case to handle is therefore a PLC put online by a person: `PLC_ONLINE` at once with a clear hint (ask the
   user; go offline in TIA Portal, or `tia_online(action=go_offline)` in mode online). The server never goes offline
   silently.
3. **Fail fast instead of trying every block.**
   - `blocks.export_many` checks the online state once per PLC and request: an online PLC gets `PLC_ONLINE` on each
     of its items without an export attempt (milliseconds instead of ~2 s per block).
   - The export set build treats `PLC_ONLINE` as fatal (like `NOT_CONNECTED`, `TIMEOUT`, ...): it stops at the first
     one, saves what it exported, and fails with `PLC_ONLINE` ("the export of PLC `X` stopped: ...", go-offline
     hint).
   - Any other error repeated on `SYSTEMIC_STREAK` (20) consecutive blocks (same code and same message once quoted
     names, paths and types are removed) ends the build as well, with that code and the message "... stopped: 20
     consecutive blocks failed with the same error: ...". Blocks known to be inconsistent and `UNSUPPORTED_BY_API`
     neither count nor break the run; a success resets it. The build progress shows `phase: "stopped"` and
     `stopped: <reason>` until the result is taken; blocks already exported stay in the export cache.
   - No separate pre-check call before a build: the first `blocks.export_many` batch already answers in
     milliseconds, and the UDT / tag listing before it is unaffected by the online state.
4. **Fake** (`--plc-online`): every PLC is online at start (a person went online; `online.go_offline` /
   `online.go_online` change it per PLC): `online.configuration` reports
   `online_state: "online"`, `blocks.export` / `blocks.export_many` items answer `PLC_ONLINE` (after `NOT_FOUND`),
   a download records `kept online`; without the flag a download records `went offline`.

5. **Typed `tia_online(action=go_online | go_offline)`** (revision after T4). Going online and offline through
   `tia_object invoke OnlineProvider.GoOnline/GoOffline` was a dead end: `tia_server(issue_token)` looks at the static
   catalog class of `tia_object.invoke` (X: "needs no token"), while `object_invoke` classifies the resolved member
   (class D in `policy/method-classes.toml`) and `decide()` then requires a token. Opening tokens for class-D members
   of the generic layer was rejected: such a call has no typed target, so the online allowlist (ADR-0016) and the
   password rule (ADR-0023) would not apply. Instead:
   - `go_online {plc, target, trust_certificate?, interactive_password?, token}`: **class D**, mode online, target in
     the allowlist (pre-gate before the token, like compare / download), token bound to `<plc>@<target>` plus the
     TLS / password choices and the project hash; the server checks the PG/PC interface (`online.configuration`),
     the worker (`online.go_online`, Compat `IOnlineAccess.GoOnline`) applies the target and goes online with the
     same legitimation handling as `online.compare` (shared `Connection` helper) and **stays online**. Already
     online: `changed:false`. A failed attempt that left a half-open connection goes offline again.
   - `go_offline {plc, token}`: **class D** as well, token bound to the PLC name only (no target: nothing is sent to
     the device, so no allowlist). Choice and reason: going offline does not touch the device, but it ends a
     connection a person may be using (monitoring, watch tables) and it is the opposite of "the server never goes
     offline silently": the one-time token makes it an explicit, separate step the agent proposes and the user
     agrees to. Class W was rejected because every W call marks the project as having unsaved changes and opens
     the editor (direct strategy), which going offline does not do, and because W runs in mode `edit` without any
     confirmation. Consequence: without `--mode online` only the person can go offline (in TIA Portal); the
     `PLC_ONLINE` hint names both ways.
   - Both report `{plc, previous_state, online_state, changed}`. Capability key: `online.compare` (the same
     connection as a compare). Worker methods `online.go_online` (D, long) and `online.go_offline` (D, normal).
6. **The generic layer never invokes class-D members.** `tia_object(action=invoke)` resolves the member first; when
   its class is D it fails with `PERMISSION_MODE` in every mode and with any token, naming the typed action when
   there is one (`OnlineProvider.GoOnline` -> `tia_online(action=go_online)`, `GoOffline` -> `go_offline`,
   `DownloadProvider.Download` -> `download_check` + `download`, `CompareToOnline` / `ApplyConfiguration` ->
   `compare`, `PlcMasterSecretConfigurator.Protect(SecureString)` / `ProtectAllPlcConfigurationWithPassword` ->
   `tia_hw(action=protect_plc_configuration)`; Unprotect / Reset / ChangePassword have no typed action yet and are
   refused with the generic hint only); a dry run still
   returns member and class, with `invocable:false` and the warning `CLASS_D_NOT_INVOCABLE`.
   `tia_server(issue_token)` for `tia_object.invoke` explains that it takes no token. Coverage ledger: class-D
   methods are never `generic` (`tia-coverage check` fails on one; `seed` classifies them `excluded` with the reason
   "no typed action yet"); the ones the typed actions call are `typed` (GoOnline, GoOffline, CompareToOnline,
   ApplyConfiguration, DownloadProvider.Download with IConfiguration, PlcMasterSecretConfigurator.Protect /
   ProtectAllPlcConfigurationWithPassword). Known gap: the other 55 class-D members (passwords, protection, users,
   RH providers, uploads, value snapshots, fingerprints, `GoOnline(ConfigurationAddress)`) have no typed action and
   are not reachable: they were not reachable before either (no token could be issued for them).

## Consequences
- After `tia_online(action=download)` the export cache and every analysis keep working (T4 on PLCSIM: the project is
  offline after the download).
- An agent that meets `PLC_ONLINE` can propose `tia_online(action=go_offline)` (mode online) after asking the user;
  T4 drives go_online -> `PLC_ONLINE` on export and on the export set build -> go_offline -> export works.
- A project put online by a person yields one clear `PLC_ONLINE` within seconds instead of a 40-minute build.
- The SD -> SimaticML fallback (ADR-0022) is not tried for `PLC_ONLINE` (SimaticML is refused online too).
- Clients that matched `OPENNESS_EXCEPTION` for these failures now see `PLC_ONLINE`.
