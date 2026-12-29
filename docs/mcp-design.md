# tia-mcp — MCP layer design (M0)

Normative for M0; complements SPEC §5 and `docs/worker-protocol.md`.

## Crates and responsibilities
| Crate | Kind | Responsibility | Depends on |
|---|---|---|---|
| `tia-protocol` | lib (+bin `gen-schemas`) | Worker JSON-RPC types, `ErrorCode`, capability keys, `ObjectPath` (escape/parse), export refs, envelope types, action catalog data types. **No I/O.** | serde, schemars |
| `tia-policy` | lib | Permission modes, safety classes, decision `allow / PERMISSION_MODE / CONFIRMATION_REQUIRED`, one-time D tokens bound to (action,target,project_hash) TTL 5 min, path-safety (allowed roots, traversal rejection), audit log writer (JSONL, redaction), `policy/method-classes.toml` loader. | tia-protocol |
| `tia-supervisor` | lib | Spawn/own a worker child process, line-delimited JSON-RPC client, timeouts by class, `degraded` state, cancel, kill only own children, handshake. Trait `WorkerConnection` so the MCP layer is testable with in-process doubles. | tia-protocol, tokio |
| `tia-fake-worker` | bin + lib | Faithful in-memory implementation of every protocol method in `docs/worker-protocol.md` §6 + fault flags §8. | tia-protocol |
| `tia-mcp` | bin | MCP server over stdio on `rmcp`; domain tools with `action` discriminator; envelope; action catalog; routes to supervisor; exports store + `tia://exports/<id>` resources; `tia_server` local actions (info, doctor, list_installations, get_capabilities, list_actions, selftest). | all above, rmcp |
| `tia-coverage` | bin + lib | Ledger format `coverage/<version>.json`, `check` (fails on `todo`/unclassified or `typed` without test id), `report` per domain. | serde |
| `tia-verify` | bin + lib | Verify-report model + JSON Schema `schemas/verify-report.schema.json`; merges tier results; exit code rule "skipped ≠ pass". | serde, schemars |
| `tia-ir`, `tia-hw` | lib | M4 / M3 — empty stubs in M0. | |

## CLI of `tia-mcp`
```
tia-mcp [--mode readonly|edit|online] [--worker <exe> | --fake [--fake-arg <flag>]...]
        [--tia-version V21] [--data-dir <dir>] [--allowed-root <dir>]...
        [--work-dir <dir>] [--keep-snapshots <n>]
```
Zero configuration (ADR-0017): every flag is optional. Without `--worker`/`--fake` the worker is discovered
(`%LOCALAPPDATA%/tia-mcp/workers/<Ver>/Worker.<Ver>.exe` first, then `workers/<Ver>/` next to `tia-mcp.exe`; the
highest installed TIA version that has a worker, `--tia-version` forces one); nothing found = the server still starts
and worker actions return the reason with a hint. Without `--allowed-root` the TIA projects folder
`%USERPROFILE%/Documents/Automation` is allowed (plus the data and working-copy folders, always).
`tia-mcp setup [--client claude-code|cursor|vscode|codex|gemini|opencode|print] [--scope project|user] [--mode m]
[--allowed-root d]... [--tia-version V21] [--dir d] [--no-install] [--update-host] [--no-gui] [--change-folder] [--json]`
checks the machine, installs the shipped worker into the stable folder and writes/prints the client configuration
(see `docs/clients/README.md`).

Env fallbacks: `TIA_MCP_MODE`, `TIA_MCP_WORKER`, `TIA_MCP_DATA_DIR` (default `%LOCALAPPDATA%/tia-mcp`), `TIA_MCP_ALLOWED_TARGETS`, `TIA_MCP_WORK_DIR` (default `<data dir>/work`, always an allowed root), `TIA_MCP_KEEP_SNAPSHOTS` (default 20). The agent cannot change the mode at runtime. Logs go to stderr only (stdout is the MCP channel).

## Tools (M0/M1 set; target ≤ 25 in total)
Each tool takes `{"action": "<name>", ...action params}`. The input schema is a JSON Schema `oneOf` with one branch per action (`action` as `const`), produced by `schemars` from a Rust enum `#[serde(tag = "action", rename_all = "snake_case")]`; the root also has a property `action` whose `enum` lists every action (clients that flatten or ignore `oneOf` still see them all; a test keeps it equal to the catalog). Annotations: `readOnlyHint` true only if every action is class R; `destructiveHint` true if any action is X/D; `idempotentHint` per tool.

| Tool | Actions in M0/M1 |
|---|---|
| `tia_server` | `info, doctor, list_installations, get_capabilities, list_actions, selftest` |
| `tia_session` | `launch, attach, list_running, create_project, retrieve_archive, open_project, save, close_project, disconnect, status, rollback, promote, discard` |
| `tia_project` | `tree, describe, list_devices, list_plc_software` |
| `tia_blocks` | `list, get_interface, export_xml, export_source, export_simatic_sd, compile` |
| `tia_tags` | `list_tables, list_tags, create_tag, delete_tag, delete_tags_bulk` |
| `tia_udt` | `list` |
| `tia_object` | `describe, get_attributes, list_children` |
| `tia_exports` | `list, read, purge` |

`list_actions` returns the **action catalog**: a static table in `tia-mcp` (`catalog.rs`) with, per action: tool, action, class (R/W/X/D), capability key, one-line help, worker method (or `local`). A unit test asserts every enum variant of every tool has exactly one catalog row and vice versa (AC-001 "list_actions complete").

## Envelope
Every tool call returns `CallToolResult` with `structured_content` = envelope and one text content = the same envelope serialized compactly; `is_error = !ok`.
```json
{"ok":true,"data":{},"warnings":[],"diagnostics":[],"next_hints":[],
 "meta":{"tia_version":"V21","session_id":"s-…","elapsed_ms":3,"truncated":false}}
{"ok":false,"error":{"code":"PERMISSION_MODE","message":"…","hint":"…","retryable":false,"incident_id":"…"},"meta":{…}}
```
- Optional `error.details` (bounded, 8 KiB; ADR-0014 amendment 2026-12-15): `allowed_roots` of a refused path,
  `suggestions` (at most 5) of a `NOT_FOUND` for an object path or symbol, `running` of a `NOT_CONNECTED`.
- Any Rust error or panic in a handler is caught and mapped to `INTERNAL` with an `incident_id`; details go to stderr log only. Never stack traces in the envelope.
- Output bound: serialized `data` larger than 64 KiB ⇒ lists are paginated (`limit` default 200, max 1000, opaque `cursor`), large text becomes an export reference + `tia://exports/<id>` resource, `meta.truncated=true`. The reference carries `file_path` (absolute, inside the data dir), `format` and `bytes`, so an agent can process the file with a script; a spilled page keeps `next_cursor` / `total` outside the file (`delivery: "export"`).

## Policy flow per call
1. Parse args (schema) → `VALIDATION_FAILED` on error.
2. Look up catalog row → class + capability key.
3. Capability check against the connected worker's matrix → `UNSUPPORTED_ON_VERSION` (`hint` = minimum version if known).
4. `tia-policy::decide(mode, class, confirm, token)` → `PERMISSION_MODE` / `CONFIRMATION_REQUIRED`.
5. Path safety for any filesystem argument.
6. Writes (W/X), under the work-state lock (ADR-0010): tag deletes check `xref.tag_usages` first, also on dry runs (refused unless `force`+`confirm`); edit strategy `direct` (default, ADR-0020): no working copy and no snapshot, the worker runs the write in an Openness transaction (one TIA undo step), the result carries `unsaved_changes:true`, a temporary backup (`snapshot.create {skip_hash}`) only before large operations (`backup` option), `overwrite:true` is class X; edit strategy `copy`: without dry run, the first write on an opened original makes the **working copy** (close, copy folder to the work dir, open the copy in the same TIA); content writes take `snapshot.create` (id in `data.snapshot_id` and the audit line; newest N kept). `rollback` / `promote` / `discard` are composite `tia_session` actions of `copy` (ADR-0010); `list_backups` / `restore_backup` those of `direct`.
7. Call worker; map errors; audit-log one JSONL line (`ts, session, tool, action, class, target, ok, error_code, elapsed_ms, snapshot_id?`; arguments redacted: no source text, no passwords).

## Testing tiers in M0
- T1: unit tests per crate (`cargo test`), proptest for `ObjectPath` escape/parse round trip and policy decisions.
- T2: `crates/tia-mcp/tests/e2e_*.rs` start the real `tia-mcp` binary with `--fake`, talk MCP over stdio with a minimal JSON-RPC client (initialize → tools/list → tools/call), including fault flags. Plus `scripts/mcp-e2e.ps1 tests/scenarios/<x>.yaml` for the same via a scenario file.
- Contract suite: `tests/contract/` cases (JSON request → expected result shape) run against the fake now and the real worker in M1.
