# ADR-0021 - Persistent incremental export cache and detached set builds

Date: 2026-12-09. Status: accepted. Extends ADR-0014 (export sets of `tia_code`). Code:
`crates/tia-mcp/src/export_cache.rs` (cache), `crates/tia-mcp/src/export_job.rs` (background builds),
worker method `blocks.export_many` (docs/worker-protocol.md §6.7).

## Context
Every export set of ADR-0014 exported every block again. Measured on a copy of a real project (979 blocks, 213 of
them LAD): ~1.3 s per block with `blocks.export`, ~22 minutes in total, no gain in a second pass
(docs/performance.md); a user reported ~30 minutes for ~980 blocks, longer than the client's tool timeout (30 min): the build ran inside the request future, so the cancelled call lost all the work and left the set folder
behind.

## Decision
- **Persistent cache** per project and PLC: `<data>/export-cache/<sha16(project path key)>/<plc>-<hash8>/`
  with `index.json` (per object: file, format, change key, sha256) and `files/`. A working copy maps to the
  cache of its original. The cache survives server restarts.
- **Change key**: blocks `modified|kind|number|language` (`modified` = `PlcBlock.ModifiedDate`, now returned by
  `blocks.list`), UDTs `modified` (`ModifiedDate`); tag tables (`ModifiedTimeStamp`) are re-listed on every build
  (cheap) and compared. Objects written through MCP since the last build (`export_dirty`, from the edit
  bookkeeping) are always re-exported, independent of the timestamps.
- **Cascade**: when a block's interface changes (compared on the exported text), a tag changes or disappears, a UDT
  changes, or a block is removed / new, the cached blocks whose text references the changed symbol are re-exported
  too (their SimaticML embeds derived information of the callee / tag). Rounds repeat until nothing changes.
- **Batch export**: `blocks.export_many` (at most 200 items, the server sends 50) exports many blocks with one
  project model and one block lookup per PLC, with per-item errors; a worker without it (`unknown method`) falls
  back to `blocks.export` per block. Measured on the real project: 98 ms per block against 1.31 s with one
  `blocks.export` per block (the per-request project model and walk was the cost). Formats: SCL blocks and data
  blocks as source (`scl_source`, i.e. `GenerateSource`; SimaticML as fallback), every other block as SimaticML.
  Not used: SD (slower, failures and hangs), VCI `Workspace.ExportObject` (failed on the real project), one
  `GenerateSource` for all (refuses sets mixing STL with SCL / DB; one combined file).
- **Atomic and crash safe**: files are written to a temp name and renamed; set folders get hard links (copy
  as fallback), so older sets stay immutable. Entries of a round are invalidated before it starts and the index is
  saved after every batch: an interrupted build keeps everything already exported and re-exports only the rest.
  A `.lock` file per PLC cache (stale after 2 h) keeps two servers apart; the second builds into a temporary,
  non persistent cache (`set.cache.persistent=false`, `not_persistent_reason`).
- **Bounded**: at most 10 000 blocks per set (was 2000); the cache is pruned to 2 GiB and 32 PLC caches,
  least recently used first. `cache=refresh` re-exports everything.
- **Detached builds**: a set build runs as a tokio task owned by the session, one per PLC. A call waits at most
  `TIA_MCP_EXPORT_WAIT_S` (default 240 s, 1..3600); then it answers `ok` with
  `data.status = "export_in_progress"`, `progress` {phase, exported, to_export, elapsed_s, eta_s}, warning
  `EXPORT_IN_PROGRESS` and the hint to repeat the same call. Later calls attach to the running build or get the
  finished set. No new protocol error code was added (the status is a successful, bounded answer the client can
  act on).
- **Orphans**: after every build, `set-*` folders of the session that no cached set references are removed; at
  start, `code` folders of other sessions untouched for 24 h are removed.
- `set.cache` reports `persistent`, `blocks`, `reused`, `exported`, `cascaded`, `failed`, `removed`, `reasons`,
  `udts_exported`, `udts_reused`, `method`, `worker_calls`, `export_ms`, `elapsed_ms`.

## Consequences
- A second build of an unchanged project exports 0 blocks (only listings and tag tables): real project with 979
  blocks, 228 s cold, 39 s after a server restart (docs/performance.md).
- Correctness depends on `ModifiedDate` changing on every edit of a block; MCP writes are covered by
  `export_dirty` regardless. **[VERIFY]** on T3: ModifiedDate after an edit in TIA and after a compile;
  `PlcTagTable.ModifiedTimeStamp` after a tag change (docs/verified-facts.md).
- A build keeps the worker busy; other tools wait for it as before (one Openness thread).

## Amendment 2026-12-15
`cache=auto` no longer asks for `project.hash` on every call: a set checked less than `TIA_MCP_REVALIDATE_S`
(default 30 s) ago, and the later pages of a paginated result, are served without it while no call that may
change the project ran (ADR-0014 amendment 2026-12-15). Set folders are named in `set.dir`; their files are hard
links into this cache and must be treated as read-only.
