# ADR-0016 - Online actions behind gates: `tia_online`, `tia_plcsim`, one-time tokens, target allowlist

Date: 2026-12-08. Status: accepted. Implements SPEC §9.5 / M5 (AC-070, AC-071). (The task brief called this
ADR-0015; that number was already taken by the watchdog / UI probe ADR.) Code: `crates/tia-mcp/src/online.rs`,
`crates/tia-policy/src/online_allowlist.rs`, `crates/tia-protocol/src/online.rs`, worker
`Compat/V21/OnlineV21.cs`, `Compat/V21/SimRuntimeV21.cs`, `Handlers/OnlineHandlers.cs`; fake
`crates/tia-fake-worker/src/online.rs`. Protocol: `docs/worker-protocol.md` §6.3.

## Context
A download changes a running machine. SPEC says: default mode `readonly`, class D needs a token, never download to
a device outside the allowlist, never store or echo PLC passwords. PLCSIM Advanced 8.0 is installed here, but it
has no license.

## Decision
- **Two tools** (12 tools in total, limit 25): `tia_online` with `download_check` (R), `compare` (D) and `download` (D), and
  `tia_plcsim` with `status`, `read_tags` (R) and `start`, `stop`, `write_tags` (D). The worker method
  `online.compare` is read-only, but the tool action is class D: it goes online with a real target, and SPEC asks
  for tokens on every online action.
- **Gate order for a class-D online call** (`Core::call_inner`):
  1. schema;
  2. capability;
  3. **mode `online`** (otherwise `PERMISSION_MODE`; the agent cannot raise the mode);
  4. **target allowlist**, checked before the token so a refused target never burns a token (`PERMISSION_MODE`
     with a hint);
  5. **one-time token** (`CONFIRMATION_REQUIRED`);
  6. for a download only: working copy, work lock, `online.configuration` (the PG/PC interface must exist and a
     device IP must be configured), **software compile and hardware compile with 0 errors** (otherwise
     `COMPILE_FAILED` with diagnostics, and nothing is downloaded);
  7. `online.download`.
- **Tokens**:
  - Tokens come from the existing `TokenStore`: 5 minutes, one use, burned on any presentation.
  - There are two ways to get one:
    - `tia_server(action=issue_token, tool, arguments)` works for any class-D action, only in mode `online`, and
      only for allowlisted targets;
    - `tia_online(action=download_check)` issues the download token itself when every check passes.
  - What a token is bound to:
    - `tia_online`: `tool.action`, the target `<plc>@<target canonical>` and the project hash, so a project change
      after the check invalidates it;
    - `tia_plcsim`: the instance name only, with no project binding.
- **Allowlist**:
  - Sources: `policy/online-allowlist.toml` (`--online-allowlist`, env `TIA_MCP_ONLINE_ALLOWLIST`) merged with
    `--allowed-target plcsim:<instance>|device:<ip>/<pn_name>`.
  - It is **empty by default, so nothing is allowed**. Invalid entries stop the server at startup.
  - Matching rules:
    - instance names match exactly;
    - IPs are compared after parsing;
    - PROFINET names are compared case-insensitively;
    - a PLCSIM entry never matches a device, and the reverse.
- **Passwords** (superseded in part by ADR-0023, 2026-12-09: with `interactive_password:true`, bound to the token, a
  person at the PC types a password TIA asks for in the worker's own dialog; otherwise `PASSWORD_REQUIRED` /
  `PASSWORD_CANCELLED` instead of `PERMISSION_MODE`. What follows is the original record):
  - No parameter carries a password. A test checks that no schema has one, and that an unknown `password` field
    fails with `VALIDATION_FAILED` without being echoed.
  - The worker's download delegate answers a password request (`DownloadPasswordConfiguration`,
    `ModuleWriteAccessPassword`) with nothing and reports `refused`. The server maps that to `PERMISSION_MODE`
    with the hint "a human must download from TIA Portal or remove the protection".
- **TLS certificate of the target** (`ConnectionConfiguration.OnlineLegitimation` →
  `TlsVerificationConfiguration`, hooked by `online.download` and `online.compare`; decision 2026-12-08 by the user:
  "the certificate can always be accepted from the MCP server, but it must still ask for a confirmation"):
  - a PLCSIM Advanced instance that tia-mcp created itself (`owned`) is trusted automatically (`trusted_owned_plcsim`);
  - any other target (a device, a PLCSIM instance registered by someone else) is trusted **only** with the explicit
    parameter `trust_certificate:true` on `tia_online` compare / download (decision `trusted_on_confirmation`, recorded
    as "Trusted on explicit confirmation"). Without it the worker leaves the certificate untrusted and the call fails
    with `CONFIRMATION_REQUIRED`: the message says the target asks to trust its TLS certificate, the diagnostics carry
    what Openness exposes (`PlcName`, `VerificationInfo`, and per certificate subject, issuer, thumbprint, serial
    number, validity from `Certificates[].Certificate`), the hint says to repeat with `trust_certificate:true` and a new
    token;
  - `trust_certificate` is part of the token binding (target `<plc>@<target>#trust_certificate`): a token issued
    without it never covers a call with it, and the reverse. `download_check` accepts `trust_certificate` (the token it
    issues covers exactly that), echoes it, and reports an informational check `tls_certificate` (`ok: null`): trusted
    automatically for an owned instance, otherwise that the target may ask for a confirmation;
  - the confirmation covers only the certificate: passwords and credentials stay refused whatever
    `trust_certificate` says.
- **Download choices** (worker):
  - Stopping the CPU (`StopModules`) only happens with `stop_cpu:true`. Otherwise the download is refused, and the
    server returns `CONFIRMATION_REQUIRED` with the hint `stop_cpu:true` plus a new token.
  - Firmware updates and deleting web applications are never checked.
  - The software target (CPU or PLCSIM Advanced) is set from the target kind.
  - For any other choice, TIA's current value is kept unless it is NoAction; then the first other value is used.
- **PLCSIM Advanced runs inside the worker, with no new exe** (no new Openness or UAC approval):
  - The runtime API 8.0 is referenced only if it is installed, never copied, and loaded at run time.
  - `sim.start` registers the instance when it is missing; the worker owns only the instances it registered.
  - `sim.stop` refuses instances the worker does not own.
  - On shutdown or EOF the worker stops and unregisters what it owns and calls
    `SimulationRuntimeManager.Shutdown()`. Without that call the hosting process crashed at exit with an
    AccessViolation.
  - If power-on times out while the instance process shows its license dialog, the result is
    `TIA_DIALOG_BLOCKED` with the dialog title, and the instance is unregistered again.
- **Interface choice**: the PLCSIM target uses mode `PN/IE` and the PG/PC interface named `PLCSIM` or, as on V21,
  the first one whose name contains it ("Siemens PLCSIM Virtual Ethernet Adapter").
- **Tests**:
  - T1: allowlist parsing and matching (`tia-policy`), gate order and token binding (`tia-mcp` unit tests).
  - T2 (`crates/tia-mcp/tests/e2e_online.rs`, fake worker): every refusal path and the success path. The fake
    flags are `--plcsim-license-dialog`, `--plc-protected` and `--plcsim-foreign=<instance>` (a not-owned instance whose
    certificate needs `trust_certificate`; device targets ask for a certificate too).
  - T4: `tests/scenarios/t4-plcsim.yaml` through `scripts/t4.ps1`. If the license dialog blocks the run, the tier
    is `blocked`, which is never a pass.

## Consequences
- An agent can prepare a download, but it cannot perform one unless a human has started the server in mode
  `online` with an allowlist entry, and the token flow makes every download an explicit second call.
- AC-071 cannot pass on this machine until a human activates a PLCSIM Advanced license (docs/verified-facts.md, M5).
- Still unverified [VERIFY]:
  - the name of the PLC software of a device created with `create_device`;
  - whether the project property "simulation support during block compilation" is needed for a download to
    PLCSIM Advanced. `online.configuration` reports `simulation_support:false` on the fixture.

## Amendment (ADR-0029, 2026-12-10)
Online targets can also come from `allowed_targets` in the person's `config.toml` and can be changed for a running
server by the person (tia-mcp-control > Allowed targets, `tia-mcp config add-target|remove-target [--pid N]`).
Precedence: per-server request > `--allowed-target` / `--online-allowlist` > config.toml > none. Removing a target
revokes outstanding tokens. The agent still cannot change the allowlist (protected paths, ADR-0029 section 4).
