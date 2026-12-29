# tia-mcp — Specification (v0.2)

Working name: `tia-mcp`. An MCP server that lets any coding agent (Claude Code, Cursor, Codex CLI, Gemini CLI, VS Code Copilot, ...) **read, analyze, create, modify, delete, compile and verify** everything in a Siemens TIA Portal project that the Openness API allows: PLC code, tags, hardware configuration, networks, libraries, and later HMI, drives, safety and online operations.

**Version order: V21 first, then V19** (V20 optional in between). The architecture must make adding a version a bounded task (section 3).

Statements marked **[VERIFY]** come from research or memory and MUST be checked against the Siemens documentation installed on the dev machine (Openness readme, `Siemens.Engineering.xml`, system manual) and/or the real API before code depends on them. Record every result in `docs/verified-facts.md` (fact, source, date, TIA version).

---

## 0. Goals and non-goals

### Goals
1. Standard **MCP server over stdio** (Streamable HTTP optional later) usable by any MCP-capable agent.
2. **Maximum API coverage**: if Openness can do it, the server can do it, either through a typed high-level tool or through the generic object tools (section 5.3). Coverage is measured, not assumed (section 5.4).
3. First-class workflows: (a) **analyze** code and projects, (b) **create** new blocks, tags, hardware, (c) **modify** existing code, tags and hardware, (d) **delete** objects safely, (e) compile and verify.
4. Multi-version: V21 (and V21.x) first, then V19, optionally V20; several versions installed side by side.
5. Safe by default: read-only mode, work on a copy, snapshots with rollback, plan/apply for bulk changes, gated online actions.
6. A **self-verifying development loop** so the coding agent building this project can test everything without a human (sections 7 and 8).
7. Fast: heavy analysis and XML work happens in a native Rust core; the only latency left is TIA Portal itself.

### Non-goals (for now)
- No GUI, no installer beyond a portable folder, no cloud-hosted TIA.
- No telemetry and no outbound network calls of any kind.
- No redistribution of Siemens binaries or documentation.
- No guarantee for features Openness does not expose. For those the server returns `UNSUPPORTED_BY_API` with the closest workable alternative (e.g. export/import, AML, template).

---

## 1. Sources of truth and hygiene
- Design and behavior come from: this spec, the Siemens documentation and Openness readme installed with TIA Portal, `Siemens.Engineering.xml`, and experiments against the real API. When they disagree with the spec, the real API wins; write an ADR in `docs/adr/`.
- Never commit Siemens DLLs, Siemens documentation text (short facts only), or licensed project files. Reference Siemens assemblies from the local TIA installation through environment variables (3.3).
- Repository license: Apache-2.0 (`LICENSE`, `NOTICE`), decided by the owner on 2026-12-29. Keep `THIRD-PARTY.md` up to date with every dependency and its license (`cargo deny` for Rust).
- Legal questions about Openness usage or redistribution go to `docs/legal-open-questions.md`; do not guess.

---

## 2. Architecture

```
 Agent (any MCP client)
        │  MCP / JSON-RPC 2.0 over stdio
        ▼
 ┌────────────────────────────────────────────┐
 │ tia-mcp  (Rust, single native exe)          │
 │  • MCP server (rmcp), tool schemas          │
 │  • policy engine, audit log, exports store  │
 │  • session & worker supervisor              │
 │  • tia-ir : SimaticML/SCL/AML/YAML parsers, │
 │    intermediate representation, diff/patch, │
 │    lint, cross-ref, call graph, refactoring │
 │  • tia-hw : hardware model, plan/apply      │
 │  • coverage ledger tooling                  │
 └──────────┬─────────────────────────────────┘
            │  line-delimited JSON-RPC 2.0 over child-process stdio
            ▼
 ┌────────────────────────────────────────────┐   one worker per (TIA version, session)
 │ Worker.V21 (later V20 / V19)  — C# net48    │   thin: calls Openness, returns data/files,
 │  • typed handlers                           │   no business logic
 │  • generic object-model layer               │
 │  • Compat/ adapters (version differences)   │
 └──────────┬─────────────────────────────────┘
            ▼
       TIA Portal Openness  →  TIA Portal

 Test-only: tia-fake-worker (Rust) — same protocol, in-memory simulated project.
```

### Why this split
- **Openness is a managed .NET API** delivered as DLLs in the TIA installation; V21 supports only .NET Framework 4.8 [VERIFY]. A Rust process cannot reference those assemblies directly, so a **thin C# worker per TIA version is unavoidable**. Everything that does not need Openness lives in Rust.
- Assemblies are strong-named and version-specific; V21 split the old monolithic `Siemens.Engineering.dll` into modular assemblies with a new public key token and no longer supports Copy Local [VERIFY]. One worker binary per major version, each compiled against that version.
- **Rust gives**: a single native executable (no Python/.NET runtime for the gateway), fast streaming XML parsing and parallel project-wide analysis, strong typing for the IR (many block kinds, networks, wires), memory safety for a long-running server, and a fast test double that runs on Linux CI.
- **Where time really goes**: compile, import, export and project open inside TIA take seconds to minutes. Rust removes gateway and analysis overhead; it cannot speed up TIA. Report honest numbers (section 7.7).

### Tech stack
- Rust (stable, pin `rust-toolchain.toml`), crates: `tokio`, `serde`/`serde_json`, `schemars`, official MCP SDK **`rmcp`** (server, stdio, `#[tool]` macros), `quick-xml` (streaming) and/or `roxmltree`, `rayon`, `thiserror`, `tracing`, `proptest`, `criterion`, optional `rusqlite` for the on-disk export index. Lints: `cargo fmt`, `clippy -D warnings`, `cargo deny`.
- Workers: C#, **.NET Framework 4.8**, SDK-style csproj, Newtonsoft.Json or System.Text.Json for the protocol. No logic beyond Openness calls, marshalling and error mapping.
- Protocol types are defined in Rust (`tia-protocol`), exported as JSON Schema (`schemas/worker/`), and the C# DTOs are generated from those schemas or hand-written with a contract test that validates them against the schemas.
- Windows x64 for anything that touches TIA; every Rust crate except process supervision of a real worker must build and test on Linux.

---

## 3. TIA Portal version handling (V21 first)

### 3.1 Version plan
| Phase | Versions | What is verified |
|---|---|---|
| A | **V21** (and V21.x if installed) | everything, T0-T3 (+T4 if PLCSIM available) |
| B | V19 | port via `Compat/` + fresh T3 run on V19; features absent in V19 gated by the capability matrix |
| C (optional) | V20 | same as B |

Until a version is installed on the dev machine its worker is **not written or compiled** and its capabilities are `unknown`. Never write code against Siemens APIs you cannot compile, and never claim a version works without a T3 run on it.

### 3.2 Known facts (all [VERIFY])
| Topic | V19 | V20 | V21 / V21.x |
|---|---|---|---|
| Openness assemblies | monolithic `Siemens.Engineering.dll` (+ `Siemens.Engineering.Hmi.dll`) | same family | **modular**: `Base`, `Step7`, `Safety`, `WinCC`, `WinCCUnified`, `Startdrive`, ... |
| Target framework | .NET Framework 4.8 | .NET Framework 4.8 | **.NET Framework 4.8 only** |
| Install path pattern | `...\Portal V19\PublicAPI\V19\` | `...\Portal V20\PublicAPI\V20\` | `...\Portal V21\PublicAPI\V21\net48\` |
| Firewall access | Whitelist | Whitelist | **AllowList**, version-independent |
| Strong-name token | Siemens-specific | Siemens-specific | `29bfe5fdf4ba5d3b` |
| Text code format | SimaticML XML, external sources | + LAD text (SIMATIC SD early) | SIMATIC SD extended (LAD, FBD, SCL, DB, PLC types) |
| API additions | baseline | baseline | DB snapshots, richer block properties, multilingual comments, group/object rename, write-protection management, per-device tag access, NVT library workflows, SCALANCE/S7-1200 G2 hardware connections, Safety additions, Project Upgrader on Openness |
| V21.1 | n/a | n/a | HWD (hardware) YAML export/import; structural DB change with value retention (S7-1500 FW ≥ 4.1 / S7-1200 G2 FW ≥ 4.2); more Startdrive/WinCC Unified Openness |

V21 reworked several navigation paths into services (e.g. `GetService<...Provider>`), renamed many enum members (German/misspelled names corrected), and removed a few members without replacement [VERIFY against the V21 readme chapter "Major changes for long-term stability"]. These are exactly the places that differ from V19, so **they all go behind `Compat/` interfaces from day one** (3.4).

### 3.3 Discovery and references
- `tia_server(list_installations)`: enumerate installed versions from the registry (V21 keys under `Openness\21.0\PublicAPI\21.0.0.0\net48\` [VERIFY]) and default paths; per version return exact version string, install path, Openness assembly path, whether the current user is in the `Siemens TIA Openness` group, whether TIA is running, detected options (STEP 7 Professional, Safety, WinCC Unified, PLCSIM, PLCSIM Advanced) and fix hints.
- Build references via env vars `TIA_PUBLICAPI_V21` (and later `_V19`, `_V20`) → `Directory.Build.props` HintPaths. Missing version ⇒ that worker is skipped with a clear message, never a failure. Siemens references use `Private=False`; resolve at runtime with `AssemblyResolve`/`app.config`.
- The supervisor picks the worker by the requested version, defaulting to the highest installed one that has a worker.

### 3.4 Compat layer rule (prevents a rewrite when V19 comes)
- Handlers are written against **small internal interfaces** for every version-sensitive operation (e.g. `IProcessImageAccess`, `IGraphicsAccess`, `ILibraryVersioning`, `ISimulationSettings`, enum-mapping tables). `Compat/V21/*.cs` implements them first. A later `Compat/V19/*.cs` implements the same interfaces.
- No raw Siemens call that the V21 readme lists as reworked may appear outside `Compat/`.
- Enum values cross the protocol as **stable strings owned by tia-mcp**, mapped per version in `Compat/`, so renamed enums never leak.
- Shared handler code is compiled per version through linked files and `TIA_V21`/`TIA_V20`/`TIA_V19` symbols; prefer compile-time `#if` to reflection.

### 3.5 Capability matrix
`tia_server(get_capabilities)` returns per feature key `supported | unsupported | unknown` with reason, per connected version. Every tool checks it first and returns `UNSUPPORTED_ON_VERSION` (with the minimum version) instead of throwing. Feature keys cover every typed tool action and every generic domain (examples: `block.import.xml`, `block.import.scl_source`, `block.export.simatic_sd`, `hw.create_device`, `hw.aml_import`, `hw.hwd_yaml`, `tags.delete`, `db.snapshot`, `online.download`, `plcsim_adv`).

---

## 4. Worker protocol (Rust supervisor ⇄ C# worker)
- Line-delimited JSON-RPC 2.0 over the worker's stdin/stdout; stderr is logs only. Large payloads (XML, exports) are written to the session export folder and referenced by `{export_id, path, bytes, sha256}`.
- Handshake `worker.hello`: worker version, detected TIA version, capability matrix, pid.
- **Single Openness thread**: all Openness calls run on one dedicated thread through a work queue; operations are serialized per session and cancellable at queue level [VERIFY threading/STA requirements for UI vs headless mode].
- **Watchdog**: per-operation timeout classes; on expiry the session becomes `degraded`; detect blocking dialogs (`TIA_DIALOG_BLOCKED`) and the first-connection approval prompt (`AWAITING_USER_APPROVAL`) instead of hanging. `session.recover` restarts only a TIA instance the worker itself launched; never kill one the user started.

---

## 5. MCP interface

### 5.1 Principles
- **Domain-grouped tools with an `action` discriminator** (target ≤ 25 tools) so the agent's context stays small; precise JSON Schema per action; MCP annotations (`readOnlyHint`, `destructiveHint`, `idempotentHint`). `tia_server(list_actions)` returns a compact catalog (domain → actions → one-line help → required capability) so an agent can discover everything without loading every schema.
- **Uniform envelope**:
```json
{ "ok": true, "data": {}, "warnings": [{"code":"","message":""}],
  "diagnostics": [{"severity":"error|warning|info","path":"Plc_1/Program blocks/FB_Motor","line":12,"code":"","message":""}],
  "next_hints": ["call tia_blocks(action=compile) to verify"],
  "meta": {"tia_version":"V21","session_id":"","elapsed_ms":0,"truncated":false} }
```
Failure: `ok:false`, `error:{code,message,hint,retryable,incident_id,details?}` (`details`: optional, bounded facts such as `allowed_roots`, `suggestions`, `running`). Stable codes: `NOT_CONNECTED, NO_PROJECT_OPEN, NOT_FOUND, ALREADY_EXISTS, UNSUPPORTED_ON_VERSION, UNSUPPORTED_BY_API, PERMISSION_MODE, CONFIRMATION_REQUIRED, PLAN_STALE, COMPILE_FAILED, IMPORT_FAILED, VALIDATION_FAILED, OPENNESS_EXCEPTION, AWAITING_USER_APPROVAL, TIA_DIALOG_BLOCKED, TIMEOUT, INTERNAL, PASSWORD_REQUIRED, PASSWORD_CANCELLED, PLC_ONLINE` (`PASSWORD_*`: ADR-0023; `PLC_ONLINE`: ADR-0026). Never return raw stack traces.
- **Bounded output** with pagination (`cursor`, `limit`), `truncated` flag, large content as export references; MCP resources `tia://exports/<id>` for reading them; `tia_exports` for list/read/purge.
- **Stable path addressing** (`Plc_1/Program blocks/Motors/FB_Motor`), never indexes. Deterministic, sorted outputs.
- **Dry run** on every write action. **Plan/apply** for bulk and hardware changes (5.5).
- Long operations emit progress notifications and honor cancellation.
- Transport stdio first; `docs/clients/` holds ready configs for Claude Code, Cursor, VS Code, Codex CLI, Gemini CLI, generic stdio.

### 5.2 Permission modes (policy engine)
Set by the person: `config.toml` in the data dir, flag/env at server start, and changeable for a running server by the person only (control app or `tia-mcp config`, ADR-0029; lowering revokes tokens); visible via `get_capabilities`; the agent cannot raise its own mode nor change the online allowlist.
- `readonly` (**default**): read and analyze only.
- `edit`: read + write. Where writes go is the **edit strategy** (ADR-0020, `--edit-strategy`): `direct` (**default**) writes the project open in TIA Portal, one Openness transaction (= one TIA undo step) per call, nothing saved automatically; `copy` writes a **working copy** of the project (ADR-0008 / ADR-0010).
- `online`: also compare/download/live, each with confirmation tokens.
Safety classes: **R** read; **W** write (no confirmation; in `copy` a snapshot first); **X** destructive: deletes, overwrites (in `direct` every `overwrite:true`), restore of a backup or snapshot (needs `confirm:true`; in `copy` a snapshot first); **D** online/destructive on a device (needs a one-time confirmation token).

### 5.3 Tool catalog

Domains and actions (typed tools). Every action lists its class; each must have capability keys and tests.

**Server and session** — `tia_server`: `info, doctor, list_installations, get_capabilities, list_actions, selftest` (R). `tia_session`: `launch, attach, list_running, create_project, open_project, save, save_as, archive, retrieve, close_project, upgrade_project, disconnect, status` (R/W).

**Project and tree** — `tia_project`: `tree, describe, list_devices, list_plc_software, find (by name/type/attribute), create_working_copy, diff_against_original, promote, list_snapshots, restore_snapshot` (R/W/X).

**Hardware and network** — `tia_hw` (R/W/X): `catalog_search` (by order number / type identifier), `list`, `describe`, `create_device` (via type identifier, as in the catalog), `create_empty_device` + `plug_module` (rack/slot), `unplug`, `delete_device`, `move`, `rename`, `get_attributes`, `set_attributes` (IP, PROFINET name, device number, addresses, I/O address ranges, process image, parameters), `list_subnets`, `create_subnet`, `connect_interface`, `create_io_system`, `assign_to_io_system`, `set_topology`, `compile_hardware`, `export_aml`, `import_aml`, `export_hwd_yaml` / `import_hwd_yaml` (V21.1), `plan`, `apply`. Known constraints [VERIFY]: devices are created from a type identifier like `OrderNumber:6ES7 510-1DJ01-0AB0/V2.0`; creating only the device yields an empty container that needs modules plugged in; third-party (GSD) devices may have API limits; AML/CAx export/import exists from V14 SP1. Where the API cannot do something, return `UNSUPPORTED_BY_API` with the workaround (e.g. build a template once, then import).

**PLC code** — `tia_blocks` (R/W/X): `list, get_interface, export_xml, export_source, export_simatic_sd, find, create, create_from_source (SCL external source), create_from_ir, import_xml, import_simatic_sd, copy, move, rename, delete, set_attributes (number, language, optimized access, know-how protection state as far as allowed), compile (block/group/PLC), compile_diagnostics`.
`tia_code` (analysis and structured editing on the IR, section 6): `parse, explain (structured summary for LLMs), lint, find_references, call_graph, read_write_map, unused, duplicates, metrics, diff (two exports / two projects / project vs snapshot), patch (apply typed edit ops), refactor_rename_symbol, change_interface, generate_from_template, generate_from_table`.
`tia_tags` (R/W/X): `list_tables, get_table, create_table, rename_table, delete_table, list_tags, create_tag, create_tags_bulk, set_tag (type, address, comment, retain, accessibility), rename_tag, delete_tag, delete_tags_bulk, list_constants, create_constant, delete_constant, export_table, import_table, find_usages`. Deleting a tag refuses by default when `find_usages` reports references (override with `force` + `confirm`).
`tia_udt` (R/W/X): `list, get, create, modify, delete, export, import, find_usages`. `tia_db` (R/W/X): `create_global, create_instance, read_interface, set_start_values, set_attributes, delete, snapshot_values (V21)`.
`tia_tech`: technology objects (axes, PID, counters, cams...) `list, get, create, set_params, connect, delete` (R/W/X) — as far as Openness exposes them.
`tia_tables`: watch tables, force tables, PLC alarm/text lists (XLSX), ProDiag — `list, get, create, modify, delete, export, import` (R/W/X).
`tia_lib`: project/global libraries, types, master copies, versions — `list, get, create_type, instantiate, update_instances, delete, export, import` (R/W/X).
`tia_xref`: cross-references where the API provides them; otherwise computed by `tia_code` from exports (`callers, callees, tag_usages, unused_blocks, orphaned_instance_dbs`) (R).
`tia_vc`: version control (VCI) and SIMATIC SD workflows for Git — `status, export, import, selective_integrate` (R/W) as capability allows.

**Online (gated)** — `tia_online`: `go_online_status, compare, download_check, download, upload` (R/D). `tia_plcsim`: `start, stop, download, read_tags, write_tags` (D), PLCSIM Advanced when present.

**Later domains (same pattern, driven by the coverage ledger)** — `tia_hmi` (WinCC Basic/Comfort/Advanced/Unified screens, tags, alarms, scripts, texts, SiVArc), `tia_drives` (Startdrive, DCC), `tia_safety` (F-blocks, F-I/O parameters, F-signatures, Safety Validation), `tia_motion`, `tia_sinumerik`.

**Generic object layer** — `tia_object`: `describe` (type, attributes with access modes, children, services, invocable methods with typed parameter metadata), `get_attributes`, `set_attributes`, `list_children`, `get_service`, `invoke` (typed, validated against reflection metadata), `export`, `import`. It makes **any** Openness object reachable even without a typed tool, under the same policy engine: each method is classified R/W/X/D in `policy/method-classes.toml` (default for unclassified methods = X, i.e. blocked unless `confirm`), and every call is audited.

### 5.4 API coverage ledger (how "everything the API allows" is enforced)
- `Worker.Inspect` enumerates, by reflection, every public type, property, method and event of every Siemens.Engineering assembly of the connected version and writes `coverage/<version>.json`.
- Each member is classified: `typed(<tool.action>)`, `generic` (reachable and policy-classified via `tia_object`), `excluded(<reason>)` (e.g. UI-only, add-in infrastructure, unsafe), or `todo`.
- `tia-coverage check` **fails the build** if any member is unclassified or if a `typed` entry has no test. It prints coverage percentages per domain (hardware, PLC software, tags, libraries, HMI, drives, safety, online, project).
- A new TIA version adds a new ledger file; the diff between ledgers is the porting to-do list (this is how V19 is ported later).

### 5.5 Plan / apply for bulk and hardware changes
`plan` computes a change set (create/modify/delete objects, with before/after) without touching the project and returns `{plan_id, changes, risks, project_hash}`. `apply(plan_id)` executes exactly that plan (rejects with `PLAN_STALE` if the project hash changed), takes a snapshot first (edit strategy `copy`; in `direct` a temporary backup when the plan has more changes than the backup threshold, ADR-0020), runs a compile, and returns diagnostics; on failure it rolls back (in `direct` without backup: each step is one TIA undo step and the error says so). Hardware can be described declaratively, e.g.:
```yaml
devices:
  - name: PLC_1
    type: "OrderNumber:6ES7 511-1AK02-0AB0/V2.9"   # discovered via catalog_search
    interfaces: [{ name: X1, ip: 192.168.0.1/24, subnet: PN_1, io_system: IO_1 }]
  - name: ET200SP_1
    type: "OrderNumber:…"
    modules: [{ slot: 1, type: "OrderNumber:…", name: DI_1 }]
    interfaces: [{ ip: 192.168.0.10/24, pn_name: et200sp-1, io_system: IO_1 }]
```
Type identifiers are always resolved through `catalog_search` on the connected installation, never invented.

---

## 6. Code analysis and editing (`tia-ir` in Rust)

### 6.1 Three ways to change code, chosen per request
1. **SCL as text**: write an external source, generate blocks from it (Openness side), compile. Best for SCL.
2. **Structured IR edit** (LAD/FBD/DB/UDT/tag tables): export SimaticML → parse to IR → apply typed edit ops → write SimaticML → import (with snapshot) → compile. Best for modifying existing networks without breaking unrelated parts.
3. **SIMATIC SD** text exchange where the capability matrix says supported (V21 first).

### 6.2 IR requirements
- Lossless round trip: `parse → write → parse` yields an equal IR; **unknown elements/attributes are preserved**, so later TIA versions or unfamiliar instructions never get silently dropped. Every IR document records the source TIA version and schema version.
- Covers: block header and attributes, interface sections and members (type, default, comment, retain, accessibility), networks (title, comment), parts and wires for LAD/FBD, SCL source as text with symbol extraction, DB structure and start values, UDTs, tag tables and tags, multilingual texts.
- Edit ops (typed, validated, idempotent, each returning a diff): `add_network, replace_network, delete_network, move_network, set_network_comment, add_instruction, replace_instruction, set_operand, add_member, modify_member, delete_member, rename_symbol (project-wide), change_type, set_comment, set_attribute`.
- Validation before any import: well-formed XML, structure rules (unique ids per network, wire endpoints resolvable, operand types compatible when known), name/number collisions.
- LAD/FBD builder from a compact network model grows instruction by instruction; an instruction is "supported" only with a golden-file test and a round-trip test against real TIA.

### 6.3 Analysis capabilities
Symbol tables and cross-references; call graph and call depth; read/write map per tag and per block; unused blocks, tags, instance DBs; interface/type mismatches; style/lint rules from a configurable file (naming, comment coverage, network size); duplicate network detection; complexity metrics; semantic diff (not text diff) between two exports, two projects, or project vs snapshot; "explain block" returning a structured digest (purpose hints, inputs/outputs, called blocks, tags touched, networks summary) intended for LLM consumption.
All analysis runs on exported files in Rust (parallel with `rayon`, cached by content hash), so it does not occupy the single Openness thread.

### 6.4 Rename and refactor
`refactor_rename_symbol` updates the declaration and every reference found in blocks, DBs, UDTs and tag tables (and reports references it cannot reach, e.g. HMI), as one plan/apply with snapshot and compile check.

---

## 7. Verification system (core requirement)

### 7.1 Tiers
| Tier | Needs TIA? | Contents |
|---|---|---|
| T0 Static | no | `cargo fmt --check`, `clippy -D warnings`, `cargo deny`, `dotnet build -warnaserror`, schema lint, guard against committed Siemens binaries, `tia-coverage check` (ledger consistency) |
| T1 Unit/property | no | policy engine, envelope, path safety, plan/apply logic, IR parse/write, **property tests** (`proptest`: random valid IR → write → parse equals), edit ops, diff, lint, hardware plan validation |
| T2 Protocol/E2E with fake | no | real MCP client ⇄ `tia-mcp` ⇄ `tia-fake-worker`; fault injection (timeouts, dialog block, version-unsupported, import failure, stale plan) |
| T3 Integration | **yes** | real worker ⇄ real TIA on fixture projects, per installed version |
| T4 Online | yes + PLCSIM | download to PLCSIM, read-back, behavior test of generated logic |
| T5 Performance | partly | `criterion` benchmarks, regression budget |

### 7.2 Faithful fake
`tia-fake-worker` implements the whole worker protocol over an in-memory model (devices, modules, subnets, PLC software, blocks with interface, tags, UDTs, DBs, snapshots, a minimal compile checker). A **contract test suite** runs against the fake **and** every real worker; any difference is a bug in one of them. Fault flags: `--fail-compile`, `--hang-on=<method>`, `--dialog-block`, `--version=V21|V19`, `--no-capability=<key>`.

### 7.3 Golden, round-trip and oracle tests
- **Golden files** per version in `tests/golden/<version>/`, captured from real TIA by `scripts/capture-golden.ps1` and normalized (ids, timestamps).
- **Round trip** on real TIA: `export → IR → write → import into scratch project → export` equals the original after normalization, for every block kind and every supported instruction.
- **Compile oracle**: every generated or modified block must compile with 0 errors; warnings recorded against `tests/allowed-warnings.json`.
- **Negative tests**: broken SCL/XML yields `COMPILE_FAILED`/`IMPORT_FAILED`/`VALIDATION_FAILED` with parseable diagnostics, and the project afterwards is **hash-identical** to before (snapshot rollback proven).
- **Hardware oracle**: after `apply` of a hardware plan, re-read the project and assert it equals the plan (devices, slots, IPs, subnets, IO system membership), then `compile_hardware` has 0 errors.
- **Delete safety**: deleting a referenced tag is refused; with `force`+`confirm` it succeeds, the snapshot restores it exactly.

### 7.4 Fixtures
TIA projects are not backward compatible: fixtures are **per version**. `scripts/make-fixtures.ps1 -Version V21` builds them through Openness (create project, discover a usable CPU through `catalog_search`, add blocks/tags/UDTs/DBs/modules), stores them under `.tia-fixtures/<version>/` (git-ignored) with `fixtures.manifest.json` (content hashes, chosen article numbers). T3 always works on a fresh copy under `tmp/<run-id>/` and cleans up, including orphan TIA processes.

### 7.5 Full-project scenario (the "golden project")
`tests/scenarios/golden-project.yaml` drives the real MCP stdio path to build from scratch: create project → add S7-1500 and an ET 200SP with modules, subnet and IO system → create tag tables and tags → create a UDT → create an SCL FB and a LAD FC → create an instance DB → compile (0 errors) → analyze (call graph, usages) → modify (rename a tag project-wide, add a network) → compile → delete a tag (refusal, then forced) → restore snapshot → export everything → re-import into a new project → compare. This scenario must pass on every supported version.

### 7.6 Machine-readable results
Every verification command writes `artifacts/verify-report.json` (schema in `schemas/verify-report.schema.json`) and exits 0 only if all **required** checks pass. It lists per tier and per version `pass | fail | skipped(reason)`, failing test ids with log paths, per-AC status, coverage percentages and benchmark results. **Skipped is never pass.**

### 7.7 Performance
Targets (measure with `criterion`, report real numbers, never tune the test to hit them): MCP overhead for calls that don't reach TIA p95 < 5 ms; parse + index 50 MB of exported SimaticML in a few seconds on the dev machine; memory bounded by streaming exports. Regression budget: a benchmark more than 20 % slower than the committed baseline fails T5.

### 7.8 Commands the agent relies on
`scripts/doctor.ps1` (TIA installs, Openness group, env vars, .NET SDK, Rust toolchain, git, disk, running TIA processes → JSON + text); `scripts/verify.ps1 [-Tier T0..T5] [-Version V21|V19|V20] [-Quick]` (`-Quick` = T0-T2, target < 3 min); `scripts/mcp-e2e.ps1 <scenario.yaml>`; `tia_server(selftest)` (short battery against the connected TIA); `scripts/kill-orphans.ps1`; `scripts/capture-golden.ps1`; `scripts/make-fixtures.ps1`; `tia-coverage check|report`.

---

## 8. Development process

### 8.1 Driving files
`ACCEPTANCE.md` (criteria with IDs; criteria may be added but never deleted or weakened), `STATUS.json` (per milestone and AC: `todo | in_progress | done | blocked`, with commit sha and the verify run id as evidence, per version).

### 8.2 Loop
1. `scripts/doctor.ps1`. 2. Pick the next unfinished AC. 3. Write the test first. 4. Implement. 5. `verify -Quick` green. 6. T3 on every installed version, read the report, fix. 7. Run the MCP stdio scenario. 8. Update `STATUS.json`, commit citing AC ids and run id. 9. After each milestone: adversarial review (negative and fault-injection tests), then continue.

### 8.3 Anti-cheating
Never edit/delete a failing test to pass it; never mark an AC `done` from a skipped tier; never mock TIA in T3; never relax timeouts or allowed warnings without a recorded reason; never claim a version works that has no T3 run; state honestly what was tested on which version.

### 8.4 Hygiene
Feature branch, small commits, no force-push or history rewrite; stop and ask for help after 5 repeated failures with different fixes; destructive filesystem operations only in the repo, `tmp/`, `.tia-fixtures/` and the tia-mcp workspace.

---

## 9. Safety model
1. **Where writes go** (ADR-0020): edit strategy `direct` (default) writes the open project; each write call is one Openness transaction (one TIA undo step named `tia-mcp: <method> <target>`, rolled back when the call fails); nothing is saved automatically (`unsaved_changes`), closing / disconnecting with unsaved changes needs `save` or `discard`; there is no Openness Undo API, undo is the user's Edit > Undo. Edit strategy `copy`: the original project is never touched; writes target a managed copy (`%LOCALAPPDATA%/tia-mcp/work/<id>/`); `promote` produces a diff report first and is an explicit step.
2. **Backups, snapshots + rollback**: `direct` takes a temporary backup (project saved and its folder copied, project stays open) only before large operations (bulk deletes, AML/HWD imports, refactors, hardware plans above `--backup-threshold`; `backup` option per call), restorable with `restore_backup`; `copy` takes a snapshot before every write, overwrite, delete, plan apply, with auto-restore if import/compile fails.
3. **Overwrite is explicit**: `overwrite:true` and visible in `dry_run`.
4. **Confirmation**: class X needs `confirm:true`; class D needs a one-time token bound to `(action, target, project hash)` valid 5 minutes.
5. **Download policy**: mode `online` + full compile with 0 errors + fresh `download_check` + token + target allowlist (`TIA_MCP_ALLOWED_TARGETS`, default PLCSIM only).
6. **Secrets** (ADR-0023): a PLC password never comes from the agent / LLM and never crosses MCP or JSON-RPC parameters, disk, logs or results. When TIA Portal asks for one, only a person at the PC types it, in the worker's own native dialog, and only when the call says `interactive_password:true` (part of the class-D token binding); it goes as a `SecureString` straight to TIA and is disposed; otherwise `PASSWORD_REQUIRED` (cancel / no answer: `PASSWORD_CANCELLED`). Results carry only the kind and the outcome.
7. **Audit log** (append-only JSONL, redacted args, no project source).
8. **Path safety**: allowed roots only; reject traversal.
9. **No telemetry**; a test fails on any outbound socket.

---

## 10. Acceptance criteria (initial set)
Scope tags: `[V21]` first; `[V19]` and `[V20]` become required when those phases start. "Req" = tiers that must pass.

**Platform and protocol**
- AC-001 stdio handshake; `tools/list` valid schemas and annotations; `list_actions` complete. (T2)
- AC-002 default `readonly`; writes return `PERMISSION_MODE`. (T1,T2)
- AC-003 uniform envelope, no raw exceptions. (T1,T2)
- AC-004 bounded output, pagination, export references and MCP resources. (T1,T2)
- AC-005 client configs for Claude Code, Cursor, VS Code, Codex CLI, Gemini CLI; generic stdio exercised by `mcp-e2e`. (T2)
- AC-006 single native Rust executable runs without Python or .NET for the gateway. (T0)

**Versions and discovery**
- AC-010 `list_installations` correct for installed versions with Openness-group status and hints. (T3 per version)
- AC-011 Worker for a version builds only when its assemblies exist; missing ⇒ SKIPPED, no committed Siemens binaries. (T0)
- AC-012 Capability matrix accurate; unsupported ⇒ `UNSUPPORTED_ON_VERSION`. (T2,T3)
- AC-013 No version-sensitive Openness call outside `Compat/`; enums cross the protocol as stable strings. (T0 check + review)
- AC-014 [V19 phase] Porting adds only `Compat/V19` + worker project; ledger diff lists every change; golden scenario passes on V19. (T3)

**Session and read**
- AC-020 launch/attach, open project, tree, devices, PLC software. (T3)
- AC-021 `AWAITING_USER_APPROVAL` and dialog blocking detected; watchdog works. (T2,T3)
- AC-022 deterministic export of block XML, SCL source, SIMATIC SD (V21). (T3)
- AC-023 tags, UDTs, DB interfaces, tag usages readable. (T3)

**Tags, UDTs, DBs**
- AC-030 create/rename/delete tag tables and tags (single and bulk) with snapshot; referenced-tag delete refused without `force`+`confirm`. (T3)
- AC-031 constants, UDTs, DBs create/modify/delete; round trip. (T3)
- AC-032 `dry_run` leaves the project hash unchanged on every write action. (T2,T3)

**Code**
- AC-040 SCL create/modify from source compiles with 0 errors; broken source gives parseable diagnostics. (T3)
- AC-041 Structured edit ops on LAD/FBD via IR; round trip lossless including unknown nodes. (T1 property, T3)
- AC-042 Import over existing block needs `overwrite:true`; failed import restores hash-identical state. (T3)
- AC-043 Each supported LAD/FBD instruction has golden + round-trip + compile tests. (T1,T3)
- AC-044 `refactor_rename_symbol` updates all reachable references and passes compile. (T3)
- AC-045 SIMATIC SD import/export where supported. (T3 V21)

**Analysis**
- AC-050 call graph, read/write map, unused detection, find_references validated against fixture ground truth. (T1,T3)
- AC-051 semantic diff correct for block, project and snapshot comparisons. (T1,T3)
- AC-052 lint rules configurable and tested; `explain` output schema-valid. (T1)
- AC-053 analysis does not use the Openness thread (concurrent analysis during a compile). (T3)

**Hardware**
- AC-060 create PLC and ET 200 devices from catalog type identifiers; plug modules; delete/move/rename. (T3)
- AC-061 attribute get/set (IP, PN name, addresses) with read-back verification. (T3)
- AC-062 subnets, IO systems, interface connections; `compile_hardware` 0 errors. (T3)
- AC-063 declarative `plan/apply`; `PLAN_STALE`; hardware oracle passes. (T1,T3)
- AC-064 AML export/import round trip; HWD YAML when the version supports it. (T3)
- AC-065 Unsupported hardware operations return `UNSUPPORTED_BY_API` with a workaround hint. (T2,T3)

**Online (gated)**
- AC-070 download refused unless mode `online`, token, clean compile, allowlisted target. (T1,T2)
- AC-071 download to PLCSIM and behavior check of generated logic. (T4)

**Coverage and generic layer**
- AC-080 `tia-coverage check` passes: 100 % of public members classified; report per domain. (T0)
- AC-081 `tia_object` can describe, read, set and invoke any non-excluded member under policy classes; unclassified methods blocked. (T2,T3)
- AC-082 Coverage targets for domains in scope (project, PLC software, tags, hardware, libraries): every non-excluded member is `typed` or `generic` and has a test. (T3)

**Verification infrastructure, safety, performance**
- AC-090 `verify-report.json` schema-valid; skipped ≠ pass. (T0)
- AC-091 contract suite identical on fake and real workers. (T2,T3)
- AC-092 `selftest` passes on every installed version. (T3)
- AC-093 golden-project scenario passes. (T3 per version)
- AC-094 audit log without source/secrets; path traversal rejected; no outbound network. (T1,T2)
- AC-095 no orphan TIA/worker processes after the suite. (T3)
- AC-096 benchmarks recorded, regression budget enforced. (T5)

---

## 11. Milestones and Definition of Done
- **M0 Foundation**: Rust workspace, `tia-protocol`, `tia-fake-worker`, MCP skeleton on `rmcp`, envelope, policy engine, verify pipeline and report schema, doctor, coverage-ledger skeleton, hook. ACs 001-006, 011, 013 (setup), 090, 091 (fake), 094.
- **M1 V21 read and introspection**: C# `Worker.V21`, Compat skeleton, discovery, session, tree, exports, `tia_object` describe/get, coverage ledger for V21. ACs 010, 012, 020-023, 080, 081 (read).
- **M2 Tags, SCL, compile, safety net**: tags/UDT/DB CRUD, SCL create/modify, compile diagnostics, snapshots, working copy, dry run. ACs 030-032, 040, 042.
- **M3 Hardware**: catalog search, device/module creation, attributes, networks, AML, plan/apply. ACs 060-065.
- **M4 IR, LAD/FBD, analysis, refactoring**: `tia-ir`, edit ops, builder, analysis tools, SIMATIC SD. ACs 041, 043-045, 050-053.
- **M5 Online (gated)**: compare, download check, PLCSIM. ACs 070, 071.
- **M6 Coverage push**: generic layer write/invoke, remaining domains in scope until AC-080..082 pass; performance. ACs 081, 082, 096, 093.
- **M7 V19 port (when V19 is installed)**: implement `Compat/V19`, `Worker.V19`, run the full suite on V19, fix, update the capability matrix. ACs 014 and all `[V19]` scopes. Then optionally V20.
- **M8 Extensions**: HMI, drives, safety, motion as the ledger dictates.

**Done for a milestone**: every AC of the milestone `done` with evidence (run id) on every installed version in scope; `verify -Quick` green; `docs/tools.md` regenerated; tested versions and known gaps are stated in the release notes.
**Done for v1.0**: M0-M7 complete on V21 and V19, coverage ACs passing, docs for connecting at least three different coding agents, portable release built by `scripts/package.ps1` with no Siemens binaries.

---

## 12. Repository layout
```
tia-mcp/
  SPEC.md ACCEPTANCE.md STATUS.json
  Cargo.toml  rust-toolchain.toml  deny.toml
  crates/
    tia-protocol/   tia-mcp/ (bin)   tia-ir/   tia-hw/   tia-policy/
    tia-supervisor/ tia-fake-worker/ (bin)   tia-coverage/ (bin)   tia-verify/
  workers/
    Tia.Worker.Common/ (shared sources)   Worker.V21/  [Worker.V19/ Worker.V20/ later]
    Worker.Inspect/ (reflection → coverage ledger)
  coverage/        (ledger json per version, committed)
  policy/          (method-classes.toml, lint rules)
  schemas/         (worker protocol, verify-report)
  tests/ unit/ contract/ scenarios/ golden/<version>/ integration/
  scripts/         (doctor, verify, mcp-e2e, make-fixtures, capture-golden, kill-orphans, package)
  docs/            (adr/, clients/, verified-facts.md, version-matrix.md, worker-protocol.md, tools.md, legal-open-questions.md)
```

---

## 13. First research tasks (before writing worker code)
1. Read the installed V21 Openness documentation and readme; fill `docs/verified-facts.md` and `docs/version-matrix.md`.
2. Confirm version discovery (registry/paths), the `Siemens TIA Openness` group, AllowList behavior and the first-connection approval flow.
3. Confirm threading requirements for `TiaPortal` (UI vs headless).
4. Export samples from real TIA for SCL, LAD, FBD, DB, UDT, tag tables; derive the SimaticML structure from them (do not invent schema).
5. Determine which languages import via XML vs external source vs SIMATIC SD in V21.
6. Check compile diagnostics shape (path, line, severity).
7. Map hardware creation: type identifiers, `CreateWithItem` vs `Create` + plug, attributes for IP/PN name/addresses, subnet and IO system APIs, AML/CAx provider, HWD YAML (V21.1), catalog search; list what the API cannot do.
8. Enumerate API surface with `Worker.Inspect` and seed the coverage ledger.
9. List every V21 "reworked" API (services, renamed enums, removed members) and put each behind `Compat/`.
10. Check what online/PLCSIM options exist on the machine.

## 14. Reference pointers (for the agent; verify, do not copy text)
- Siemens docs, Openness V21: "Major changes for long-term stability in TIA Portal Openness V21" (assemblies, public key token, AllowList, reworked features); "Creating a device" (`CreateWithItem`, `Create`) under TIA Portal Openness API → Functions on devices (docs.tia.siemens.cloud, V21).
- Siemens system manual "TIA Portal Openness: API for automation of engineering workflows" (object model, hardware hierarchy, export/import, firewall).
- CAx/AutomationML export/import in the TIA Portal manual ("Projects → Export and import CAx data").
- rmcp (official Rust MCP SDK) documentation on docs.rs.
