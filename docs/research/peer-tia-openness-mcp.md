# Peer project review: TIA_Portal_Openness_MCP (2026-12-08)

Public MIT project (`bulaofen0036-coder/TIA_Portal_Openness_MCP`, v2.7.12, read-only review; no code or text
copied). Single in-process C# .NET 4.8 MCP server (V20/V21), ~240 tools behind a "lite" profile, offline unit
tests in CI, real-TIA checks manual.

## Ideas to adopt (our own design and code)
| Idea | Where it fits | Backlog |
|---|---|---|
| Attach with a timeout over all TIA processes, prefer the one with an open project, stop at once on a security exception | worker `session.attach` + supervisor timeout | M1 AC-020 attach |
| Isolated headless session next to the user's TIA | `tia_session launch` mode | M2/M5 |
| Download: choose the PG/PC route by CPU IP, answer pre/post download questions by policy | `tia_online` (class D, token) | M5 |
| Hardware dry-run via `CanPlugNew` before `PlugNew`; editable I/O addresses | `tia_hw` plan/apply | M3 |
| Language guides delivered to the model at `initialize` | MCP instructions built from `docs/verified-facts.md` + `docs/lad-instructions.md` | M4 |
| LAD rung text rendering for explanation | `tia-ir` (already: SD parser/printer) | M4 |

## Openness facts from their code: UNVERIFIED (each needs our own T3 case before entering verified-facts.md)
1. `TiaPortalProcess.Attach()` to an orphaned instance blocks ~200 s, then throws `EngineeringSecurityException`.
2. V21 `CrossReferenceService` is available on blocks only (not on software/device/device item).
3. Export/import fail while the PLC is online: go offline first.
4. `GenerateBlocksFromSource` over an existing block may keep the old code while updating the modified date. Checked: does NOT occur through our `create_from_source` (case 29, real V21).
5. A non-ASCII `S7_BlockTitle`/`S7_NetworkTitle` in an SD document imports silently with 0 blocks. Guarded: `import_sd` now fails with IMPORT_FAILED when TIA imports 0 blocks (real-TIA case pending).
6. An SCL source containing OB1 is rolled back as a whole on error.
7. A BOM-less `.scl` with non-ASCII text is read with the local code page (we already reject non-ASCII sources).
8. Each LAD NETWORK in SD needs its `{ S7_Language := "LAD" }` pragma, otherwise the import fails.
9. `P_Contact` takes two operands, `P_Trig` one; template names include `SrcType`, `DestType`, `time_type`, `date_type`, `str_type`.
10. SimaticML FlgNet UIds are decimal integers; XML comments are not accepted inside.
11. `Project.Archive` does not append the extension.
12. HMI: integrated connection via `CommunicationManagement.Connections.Create<HmiConnection>`; `Partner` read-only; alarm trigger set via raised-state tag + bit number.

## Where we differ (direction check)
Supervised out-of-process worker (a hung Openness call cannot take the server down), Rust core without Siemens
types and a Compat layer for V19, policy modes with confirm/tokens, snapshots/rollback and plan/apply, lossless
IR, coverage ledger, automated T3 on real TIA, LAD write loop with goldens (47/47 on V21).
