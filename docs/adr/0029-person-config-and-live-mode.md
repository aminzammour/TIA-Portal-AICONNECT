# ADR-0029 - The person's configuration (config.toml) and changing mode / online targets of a running server

Date: 2026-12-10. Status: accepted (owner requests, field report). Amends ADR-0016 (allowlist), ADR-0017 section 4
(setup), ADR-0024 sections 2 and 5 (the app writes requests), SPEC 5.2 ("set at server start") and 9.5.

## Context
Field report of the owner:
1. Re-running `tia-mcp.exe setup --client claude-code --mode edit --dir C:\Users\me` rewrote `.mcp.json` and
   dropped what the person had chosen there (`--mode online --allowed-target plcsim:Line1_cpu1`): setup
   rebuilt `args` from the four flags it knew (`parse_server_args`) and every other argument was lost. The coding
   agent cannot rewrite that file (its own permission rules), and setup had no `--allowed-target`.
2. The owner wants servers "always online" by default and to change the mode of a server that is ALREADY running,
   without restarting the coding agent: restarting the MCP server (`/mcp`) also ended the TIA Portal it had started.
3. When the agent asks for a token in mode `edit`, the error said "a human must restart the server with --mode
   online", which is exactly what the owner wants to avoid.

Non-negotiable: the agent (through MCP) can never raise its own mode nor change the target allowlist; only the
person can (a local file written by the control app, by the CLI, or by hand). No network. Class-D tokens unchanged.

## Decision

### 1. `config.toml`: the person's settings
`<data dir>\config.toml` (default `%LOCALAPPDATA%\tia-mcp\config.toml`; a server with `--data-dir X` uses
`X\config.toml`, so test servers never read the user's file). Keys: `mode`, `edit_strategy`, `allowed_roots`,
`allowed_targets` (`plcsim:<instance>` / `device:<ip>/<pn_name>`). Unknown keys and invalid values are errors (a
typo must not be ignored silently). Code: `crates/tia-mcp/src/user_config.rs`.
- Written by `tia-mcp setup`, `tia-mcp config ...` and tia-mcp-control, atomically (temp file + rename), keeping
  comments and unknown lines of a hand-edited file; a file that does not parse is never rewritten.
- **Order of precedence** (first wins): a per-server change of the person (section 3) > the command line
  (`--mode`, `--allowed-target`, `--online-allowlist`, `--edit-strategy`, `--allowed-root`) > `TIA_MCP_*`
  environment variables > `config.toml` > defaults (readonly, no online target, direct, `Documents\Automation`).
  An argument and its environment variable are both reported as `command_line` (a choice: both are set by whoever
  starts the server, i.e. the client entry).
- A file that cannot be read **at start**: the server starts with the defaults (readonly, no target: fail closed)
  and reports `config_error` (status file, log). **While running**: the last good settings stay (`config_error`).

### 2. Live policy (mode and online targets)
`crates/tia-mcp/src/policy_live.rs`. `Core` holds a `LivePolicy` (mode, its source, the online allowlist, its
source). The status publisher (ADR-0024, every second) re-reads `config.toml` when its size or modification time
changed and takes a per-server request. A server whose mode (targets) came from its command line keeps it against
`config.toml`; one that came from `config.toml` / the default follows the file. `edit_strategy` and `allowed_roots`
are read at start only (the worker's transaction mode is fixed when it is spawned, the path guard is built once):
a change in the file is published as `restart_needed`.
- **One policy per call**: `Core::call` puts a snapshot into a task-local (`CALL_POLICY`); pre-gate, decision,
  `download_check` and every hint of that call read the same mode and allowlist.
- **Lowering revokes tokens**: a lower mode or a removed target clears every outstanding confirmation token
  (`TokenStore::revoke_all`). Raising does not issue anything: the agent still needs a fresh token per class-D call.
  A call already past its decision is not interrupted (an Openness call cannot be).
- **Told once**: every change is logged (warn), audited (`tool: "policy", action: "change"`, before/after/by,
  `tokens_revoked`), published (`mode`, `mode_source`, `allowed_targets`, `targets_source`, `config_file`,
  `config_error`, `policy_changed_ms`, `restart_needed` in the status file) and added as warning
  `POLICY_CHANGED` to the agent's next response. `tia_server(action=info|get_capabilities)` show mode and source.
- **No `tools/list_changed`**: `tools/list` does not depend on the mode (`all_tools()`), so nothing changes there;
  the warning and `get_capabilities.allowed_in_mode` tell the agent. The MCP `instructions` now say the mode can
  change while the server runs and that the agent must ask the user on `PERMISSION_MODE`.

### 3. Per-server request `<data dir>\status\<pid>.mode`
JSON `{mode?, allowed_targets?, follow_config?, by}` (`user_config::ModeRequest`), written by tia-mcp-control
(*Servers* > Mode / Allowed targets, with a confirmation) and by `tia-mcp config ... --pid N`. The server reads it
within a second, validates it (`Mode::from_str`, `AllowEntry::parse_spec`, at most 16 KiB), removes it and applies it
for the rest of its life, over its command line and `config.toml`; `follow_config` drops it again. A bad request is
removed and logged. Same channel as the stop request of ADR-0027 (a file: no listener, no `unsafe`, per-user ACL of
`%LOCALAPPDATA%`, nothing on the network); stale requests are swept with the orphans.

### 4. Only the person writes these files: protected paths
The data dir is always an allowed root (exports, working copies), so an MCP action could otherwise name a file there.
`Core::check_path` (used for every path an MCP call names: open/create project, archive retrieve, AML/HWD import,
global library, `$file` arguments of `tia_object`, `tia_code` folder) refuses `<data dir>\config.toml`, the
`status\` folder and the `control\` folder, after letting the file system resolve both sides
(`std::fs::canonicalize` of the deepest existing ancestor): 8.3 aliases (`CONFIG~1.TOM`), junctions, letter case do
not get around it; `create_project` also checks `<dir><name>` (the folder TIA creates: a project named
`config.toml` in the data dir was accepted before this check, found by the T2 test). Refusal: `VALIDATION_FAILED`
"only the person changes". Tests: `user_config` T1 (letter case, 8.3 alias), T2
`e2e_policy_live::mcp_cannot_write_the_persons_files`.
**Boundary**: an agent that also has a shell running as the same Windows user can edit any file of that user,
`config.toml` as much as `.mcp.json`; that is outside what an MCP server can enforce (as before). The person can
deny that path in the coding agent's own permission rules.

### 5. Messages
`PERMISSION_MODE` and allowlist refusals carry a hint built from the live policy (`policy_live::mode_hint`,
`allowlist_hint`): "ask the user: only a person can switch this server (pid N, mode `edit` from config.toml) to
`online`, while it runs (no restart of the server, the coding agent or TIA Portal): in tia-mcp-control, Servers >
this server > Mode > Online; or in a terminal `tia-mcp config set mode online --pid N`; `tia-mcp config set mode
online` changes the default of every server that follows config.toml; online targets must also be allowed ...
The agent cannot change the mode." A server whose `--mode` fixes it says so. The static hints of `tia-policy`
(decide, allowlist) no longer say "restart". A server with a non-default data dir writes `tia-mcp --data-dir "<dir>"
config ...`, so the command finds its status folder.

### 6. `tia-mcp setup` never drops arguments
`client_config::parse_server_args` now also reads `--allowed-target` and keeps every other argument verbatim
(`other`, flags with their values). Setup:
- writes `--mode`, `--edit-strategy` and the new `--allowed-target` (repeatable / comma separated; adds, never
  removes) into `config.toml`, not into the client entry;
- moves `--mode` / `--edit-strategy` / `--allowed-target` it finds in an existing client entry into `config.toml`
  (migration, explained in the report: they then become the default of EVERY server that follows config.toml,
  running ones of other projects included). A client `--mode` that contradicts `config.toml` stays (it is what that
  client used) with a warning; `--keep-args` leaves them all where they are; a `config.toml` that cannot be read
  keeps everything in the client entry (fail, nothing rewritten);
- keeps `--tia-version`, `--allowed-root` (per project) and every unknown argument in the client entry;
- prints a diff of `config.toml` and of the client file (`- old` / `+ new`), also in `--dry-run` and `--json`
  (`config.diff`, `client.diff`). The reported case is a T1 regression test
  (`setup::tests::rerun_never_drops_the_persons_arguments`).
The wizard of the control app (same code) loads mode and strategy from `config.toml` first, so it never writes a
lower mode by accident.

### 7. `tia-mcp config`
`show`, `path`, `set mode <m> [--pid N]`, `set edit_strategy <s>`, `add-target <spec> [--pid N]`,
`remove-target <spec> [--pid N]`, `follow --pid N`. Without `--pid` it edits `config.toml` (diff printed); with
`--pid` it writes the request of section 3 and waits (6 s) until that server's status shows the change. Code:
`crates/tia-mcp/src/config_cmd.rs`.

## Consequences
- A client entry can be just the path of `tia-mcp.exe`; "always online" is `mode = "online"` plus the allowed
  targets in `config.toml`.
- Servers of older versions ignore `config.toml` and `.mode` requests (the app disables the selector when the
  status has no `mode_source`; `tia-mcp config --pid` reports that the change was not confirmed).
- Tests: T1 `user_config`, `policy_live`, `config_cmd`, `setup` (migration, conflict, keep-args, broken file),
  `token::revoke_all`, hint texts; T2 `tests/e2e_policy_live.rs` (config.toml followed live, per-server request over
  the command line, revoked token, `POLICY_CHANGED` once, audit, protected paths). No T3 is needed for the policy
  itself (it never reaches TIA); the TIA session surviving a mode change is asserted on the fake.
- Assertions changed because the requirement changed (not weakened): the hints asserted in
  `tia-policy` `decide::hints_are_actionable`, `online.rs` tests, `core_tests::readonly_write_is_denied...`,
  `e2e_policy::ac002_default_mode...` and `e2e_online` said "restart with `--mode edit|online`"; they now assert the
  live switch (`config set mode ... --pid`, "no restart", tia-mcp-control). The setup tests (`dry_run_writes_nothing`,
  codex / edit strategy / folder dialog cases) and the wizard test expected `--mode` / `--edit-strategy` in the
  client entry; they now expect them in config.toml and a minimal client entry.
