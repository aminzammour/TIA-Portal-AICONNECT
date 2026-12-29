# ADR-0010 - MCP-level write workflow: working copy, snapshots, rollback, promote, discard

Date: 2026-12-08. Status: accepted. **Since ADR-0020 (2026-12-09) this workflow is edit strategy `copy`** (`--edit-strategy copy`); the default
strategy `direct` writes the open project without working copy or snapshots. Implements SPEC §5.2 / §9.1 / §9.2, ADR-0008 (visible working copy, normative) and the
"referenced-tag delete" part of AC-030. Code: `crates/tia-mcp/src/workcopy.rs` (+ the write path in `core.rs`).

## Context
Before this ADR the MCP layer wrote straight into the open project (only class X took a snapshot), so in mode `edit` the
original project was changed — against SPEC 9.1. The worker protocol already has everything needed (`session.status /
open_project / close_project / save`, `snapshot.create / restore / list`, `xref.tag_usages`, exports with sha256); the
workflow is orchestration and file operations, so it lives in the Rust core (no Siemens types, no protocol change).

## Decision

### 1. Working copy (first write)
- Applies to every **non-dry-run** action of class W/X except `create_project` / `retrieve_archive` (they make new
  projects) and the workflow actions below. Dry runs validate on whatever is open and never make a copy (AC-032 keeps
  the hash unchanged).
- Per write the server reads `session.status`. The open project is written in place when it is a working copy, lies inside
  the work dir, or was created in this session (`create_project` / `retrieve_archive`: there is no original to protect).
  Otherwise it is an **original**:
  - unsaved changes in it (`project.modified`, e.g. user edits in the UI) ⇒ `VALIDATION_FAILED` (tia-mcp neither saves
    nor discards them);
  - a working copy of it exists ⇒ close it, open the copy (**reuse**);
  - else take the baseline inventory (§4), `session.close_project`, copy the project folder to
    `<work_dir>/<file stem>-wc-<UTC yyyymmdd-hhmmss>[-n]/` (top-level `TMP` and `Logs` skipped, like the worker's
    snapshots), `session.open_project` on the copy. Failures reopen the original and remove the partial copy.
- The copy is opened **in the same TIA instance**, so with a session launched/attached with UI the user sees it live
  (ADR-0008). The project file keeps its name (TIA shows the project name, not the folder; renaming `.apNN` files is
  unverified — the folder name carries the `-wc-` mark).
- `work_dir`: `--work-dir` / `TIA_MCP_WORK_DIR`, default `<data_dir>/work`; always an allowed root. A work dir inside the
  project folder is refused.
- The write result carries `working_copy {original, working_copy, reused}` and a next hint when a copy was made or
  reopened. `tia_session(status)` adds `original_path`, `working_copy {original, path, dir, created_at, open, unsaved,
  dirty, writes}` (`dirty` = writes since the copy was made or unsaved changes) and `snapshots` (retained ids + labels).
- Open copies are remembered per original for the server session; a restarted server forgets them (the folders stay in
  the work dir).

### 2. Automatic snapshots and rollback
- Before every content write (the working-copy set minus `tia_session.*` and `tia_blocks.compile`) the server calls
  `snapshot.create` with label `<tool>.<action> <target>`. The id goes into `data.snapshot_id`, the audit line
  (`AuditEntry.snapshot_id`, also for failed writes) and, for a failed write without a hint, a rollback hint.
- No project open ⇒ no snapshot; the worker answers `NO_PROJECT_OPEN`. Capability `snapshot` unsupported ⇒ class X is
  refused (`UNSUPPORTED_ON_VERSION`), class W runs with warning `NO_SNAPSHOT`.
- The newest `keep_snapshots` (`--keep-snapshots` / `TIA_MCP_KEEP_SNAPSHOTS`, default 20) are kept per open project; the
  list resets when the open project changes. Pruning deletes `<export_dir>/../snapshots/<id>/` (worker protocol §6.1);
  the protocol has no `snapshot.delete` (a later protocol change could add one).
- `tia_session(action=rollback, snapshot_id?, confirm)` — class X, method `snapshot.restore`: only the retained snapshots
  of the open project (default the newest); others ⇒ `NOT_FOUND`. Rollback takes no snapshot itself.

### 3. Referenced-tag delete (AC-030)
`tia_tags(delete_tag)` and the new `tia_tags(delete_tags_bulk {table, names[1..1000]})` (class X, `tags.delete_tags_bulk`,
all-or-nothing) call `xref.tag_usages` per name first — also for dry runs and before any working copy is made. Usages,
`source:"unavailable"` or capability `xref.tag_usages` unsupported ⇒ `CONFIRMATION_REQUIRED` with a bounded message
naming the tags and using objects, unless `force:true` **and** `confirm:true`; a forced delete returns `forced_usages`
and warning `FORCED_DELETE`. `NOT_FOUND` from the xref is left to the delete itself.

### 4. Promote (`tia_session(action=promote, confirm)`, class X, composite)
- Without `confirm` (allowed in edit mode like a W action): the **diff summary** only. Inventory = for every PLC: blocks
  (path → kind/number/language + sha256 of the XML export), UDTs (path → sha256 of the XML export), tag tables, tags
  (`table/name` → canonical JSON). Bounded: at most 64 exports per side (beyond: compared by metadata only and counted as
  `unverified`), 20 000 objects, 50 entries per list. Export files made for hashing are deleted. The baseline is taken
  from the original right before the copy is made; the other side from the copy at promote time, so UI edits of the user
  in the copy are included (ADR-0008). Result: `{promoted:false, original, working_copy, diff:{changes, blocks, udts,
  tag_tables, tags, complete, notes}}`.
- With `confirm:true`: both the original folder and `<folder>-backup-<ts>` next to it must pass the path guard (so a
  project folder that is itself an allowed root cannot be promoted); then save + close the copy, rename the original folder
  to the backup, move the copy into its place (rename; copy + delete when rename fails, e.g. across volumes; on failure
  the original is put back and the copy reopened), reopen the original path. The backup is **never deleted
  automatically**. Result adds `promoted:true, backup`.

### 5. Discard (`tia_session(action=discard, confirm)`, class X, composite)
Close the copy without saving (if open), delete its folder (only inside the work dir), reopen the original if nothing is
open. Folder deletion failures are warnings (`WORKING_COPY_NOT_DELETED`).

### 6. Policy
All three workflow actions and `delete_tags_bulk` are refused in `readonly` (`PERMISSION_MODE`); X needs `confirm`
except the promote preview. Writes are serialized by the work-state lock (working copy + snapshot + call are atomic with
respect to other writes). The catalog marks composite actions with method `composite`; `tia_session` is now
`destructiveHint: true`.

## Consequences
- The fake worker now loads/saves projects that exist as real files (canonical JSON of its model; empty file = sample),
  so copies, backups and promote are observable at T2 (`crates/tia-mcp/tests/e2e_write.rs`). Scenario
  `tests/scenarios/t3-write.yaml` runs the same flow (fake now; T3 by the orchestrator). Scenario fixtures may now use
  sub-folders (`Sample/Sample.ap21`).
- [VERIFY at T3] Copying a closed V21 project folder and opening the copy works with the UI open; TIA releases all file
  handles on close (promote renames the folder); XML exports of unchanged blocks are byte-identical between a project and
  its copy (else the diff over-reports `changed`); `snapshot.create` (save + copy) on the copy; time for 64 exports.
- Not covered: two server sessions on the same original; recovery of copies after a server restart; a project open in a
  TIA the user attached to is closed in that TIA when the first write makes the copy (needs edit mode, which the owner
  sets).
