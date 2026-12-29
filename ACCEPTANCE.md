# ACCEPTANCE.md — tia-mcp

Copied verbatim from SPEC.md section 10 (v0.2). Immutable except by the owner; the agent may add criteria but never delete or weaken them.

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
- AC-097 the person's config.toml (mode, edit strategy, roots, online targets) with documented precedence; `setup` never drops client arguments (migration + diff); mode and online targets change for a running server only by the person (control app, `tia-mcp config`), lowering revokes tokens, the agent is told (`POLICY_CHANGED`) and no MCP action can write those files (ADR-0029). (T1,T2)
- AC-098 a TIA Portal launched by the server with user interface stays open when the server stops (EOF, stop request, kill), with or without unsaved changes; headless unchanged; the stop report says so (ADR-0027 (b)). (T2,T3)
- AC-099 SIMATIC SD writing for agents (ADR-0030): writing guide generated only from lad-loop cases verified on real TIA (run ids), served as `sd_reference` and `tia://docs/sd-lad`; `lad_check` semantic rules with evidence and findings per network; import / compile errors name the network and its NETWORK line; `lad_check_tia` with a temporary block deleted again; `patch_network` (replace / insert / delete, rollback); inline titles / comments with generated ids and `.s7res`; input files inside the allowed roots. (T1,T2,T3)
- AC-120 Tag tables as files and bulk tag creation (worker-protocol 6.9): `tia_tags(action=create_tags_bulk)` creates up to 1000 tags in one call (one TIA undo step), all or nothing, with a conflict report before writing (duplicate names in the request or the PLC refuse the call with one diagnostic each; duplicate / overlapping addresses are warnings), `dry_run` reports without writing; `export_table` writes the SimaticML tag table, `import_table` reads it back from a document, an export or a file inside the allowed roots (existing table: `ALREADY_EXISTS`, `overwrite` + `confirm` replaces it). (T1,T2,T3)
- AC-121 Tags changed in place: `tia_tags(action=set_tag)` and `set_tags_bulk` (all or nothing) change data type, address, the comment in the editing language, comments in further project languages (`comments: {culture: text}`, another culture refused) and the HMI / OPC UA flags without delete / re-create, read back with every language's comment. (T2,T3)
- AC-122 I/O addresses: `tia_hw(action=list_addresses)` lists `DeviceItem.Addresses` (io_type, start address, length, controllers, further attributes) of a device / module and the items below it, `describe` shows an item's own addresses, `set_attributes scope=address` moves a start address with read-back. (T1,T2,T3)
- AC-123 Channels and their parameters: `tia_hw(action=list_channels)` lists `DeviceItem.Channels` (index, number, io_type, type, every readable attribute; `infos:true` adds access, type, value enum and its members) of a device / module and the items below it, `describe` shows an item's own channels; integral codes with a public HW enum of the same name cross as member names (output type / range of an analog channel, e.g. `OperatingRange` `Value4To20mA`); `set_attributes scope=channel` writes a parameter with read-back, refuses a non-member (`allowed`) and reports a member the module refuses as "TIA rejected" with nothing changed. (T2,T3)

---
