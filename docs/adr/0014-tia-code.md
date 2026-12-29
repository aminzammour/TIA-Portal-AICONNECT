# ADR-0014 - `tia_code`: analysis on cached export sets, patch and rename apply

Date: 2026-12-08. Status: accepted. Implements the MCP side of SPEC §6.3 / §6.4 on top of ADR-0013 (analysis)
and ADR-0012 (SimaticML IR); AC-044, AC-050..053. Code: `crates/tia-mcp/src/code.rs` (reads, cache),
`crates/tia-mcp/src/code_write.rs` (patch, rename plan, apply).

## Decision
- **Export set** (files from the persistent incremental cache of ADR-0021, built in the background) per `(plc, project hash)`: blocks (SCL as `scl_source`, others as SimaticML `xml`), UDTs
  (`scl_source`, fallback `xml`) and tag tables (`tags/<table>.tags.json`, list_tags shape) exported once through
  the worker into `<data>/code/<set id>/`, then loaded with `tia_analysis::Loader` (parse cache shared by all
  sets). At most 8 sets per session (oldest evicted with its folder), at most 2000 blocks per set.
- **Cache modes**: `auto` (default) asks the worker for the project hash and rebuilds when it changed; when the
  worker is busy (a call in flight, counted by the worker slot) it reuses the newest set of that PLC without a
  worker call and warns `CACHE_NOT_REVALIDATED`. `refresh` always rebuilds, `reuse` never calls the worker.
- **Inconsistent blocks** (not compiled; TIA refuses to export them, e.g. right after an import) are never
  dropped silently: in mode edit / online the PLC software is compiled once on the working copy before the
  export (`set.compiled`, warning `BLOCKS_COMPILED_FOR_EXPORT`); in readonly, or when they stay inconsistent,
  they are listed in `set.skipped` (warning `EXPORT_SET_PARTIAL` on every result using the set). patch and
  apply compile a block first when its export is refused as inconsistent.
- **Analysis never holds the worker** (AC-053): it runs in `spawn_blocking` on an `Arc<Project>`; only building
  a set uses the worker. A compile in flight therefore does not block explain / lint / find_references.
- **Diff sides**: `current`, a set id, a snapshot id (the set bound to the snapshot when a `tia_code` write took
  it) or an export folder inside the allowed roots.
- **patch**: export the block as SimaticML, apply typed `EditOp`s (all or nothing), validate; `dry_run` returns
  the diff. Otherwise: work lock, working copy, snapshot (bound to the set of the state before), import with
  overwrite from a scratch file in the export folder, compile the block; import failure or compile errors restore
  the snapshot (`COMPILE_FAILED` with the compile messages as diagnostics).
- **Rename**: `refactor_rename_symbol` (class R) stores a plan (id = hash of set, symbol, new name; last 16 kept)
  with the worker ops for the declaration (`tags.rename_tag`, `blocks.rename`, `tags.set_tag`) and the text edits.
  `apply` (class W) checks freshness against the set's hash (`PLAN_STALE`), snapshots, runs the declaration ops,
  then for each affected block re-exports it: equal to the expected text = TIA updated it already; else SimaticML
  is re-imported and SCL / UDT sources are regenerated (`blocks.create_from_source`, overwrite). Then the PLC is
  compiled; any failure restores the snapshot. UDT renames are refused (no protocol method renames a UDT).
- New `tia_blocks(action=import_xml)` takes a SimaticML document inline (bounded) and imports it through the
  export folder; the fake worker stores SimaticML blocks verbatim so the T2 path matches the real one.

## Consequences
- Analysis results may be one compile behind while the worker is busy; the warning says so.
- T3 (`scripts/t3.ps1` check `code-<Version>`, `tests/scenarios/t3-code.yaml`) must confirm on the real worker
  whether TIA updates references on a tag rename by itself (`already_updated`) or needs the re-import.

## Amendment 2026-12-15 - fixed cost per call, lint pages, files on disk, agent hints

Field report: an agent audited a PLC of ~1500 blocks with the export set already cached. Every `render` took
~5.6 s in one session (2-26 ms in another), every page of a `lint` with ~7500 findings ~11 s (8 pages of 1000);
pages over 64 KiB came back as exports readable only in 64 KiB pieces, the last (short) page inline; the set's
SimaticML files were only found by searching `AppData\Local\tia-mcp\sessions\...`.

Cause (derived from the code and docs/performance.md, not measured again on TIA): with `cache=auto` every call
asked the worker for `project.hash` before using the cached set; the real worker builds the project model and
walks every block for it (4.3 s for 979 blocks in docs/performance.md, so about 5.6 s for ~1500). The fast
session used a cached set without that call (`cache=reuse`, a busy worker, or a small project). A lint page also
ran the whole lint again (analysis index + all rules) before slicing the page.

Decision:
- **Revalidation window**: `cache=auto` uses the newest set of the PLC without `project.hash` when that set's hash
  was checked less than `TIA_MCP_REVALIDATE_S` seconds ago (default 30, 0..3600, 0 = check on every call as
  before) and no call that may change the project ran since the check. Such calls are counted before and after
  they run (`Core::write_epoch`): every action that is not class R, and every `tia_session`, `tia_object` and
  `tia_online` call (connect, open, close, archive, generic invoke). A build of that PLC that runs or was not
  delivered yet goes first. `set.hash_checked_s_ago` says how old the check is. Accepted risk: an edit the person
  makes in the TIA Portal UI inside the window is seen at the next check (at most one window later);
  `cache=refresh` or `TIA_MCP_REVALIDATE_S=0` avoid it.
- **Later pages** (a call with `cursor`) continue on the newest set without `project.hash` as long as no such call
  ran since its check, whatever the age: all pages of one result come from one state.
- **Lint result cache**: the findings of a whole set are kept per `(set id, sha256 of the inline rules or
  "default")`, at most 4 results of at most 200 000 findings, dropped with their set (a changed project is a new
  set). The `block` filter and the page apply afterwards; `findings_cached` says whether the run was reused.
- **Files on disk**: `set.dir` (absolute) names the folder of the set's files (blocks as SimaticML `.xml` or SCL /
  DB source, UDTs, `.tags.json`); `set.dir_note` says they are read-only for agents (hard links into the
  persistent cache, ADR-0021) and removed when the set is evicted. Every result carrying `set` has it (lint,
  render, find_references from the set, compare_blocks, diff, ...); native `find_references` (ADR-0028) adds
  `export_set {set_id, dir}` when a set of the PLC is cached (it never exports one for that).
- **Large results** (data over 64 KiB, `exports::bound_data`) were already files in
  `<data>/sessions/<id>/exports`; every export entry now carries `file_path` (absolute, inside the data dir, an
  allowed root) and `format` (`json`, `xml`, `scl`, `text`, ...) besides `bytes`, `sha256` and `media_type`. The
  spilled response says `delivery: "export"`, keeps `next_cursor`, `total`, `lines_total`, `set_id` and `set_dir`
  outside the file, and explains the rule: any data over 64 KiB is a file, anything smaller inline, so a short
  last page of a paginated result is inline; a smaller `limit` keeps every page inline. No second copy is
  written; the files hold only what the response would have held (passwords are never in responses).
- **Error details**: the failure envelope has an optional, bounded (8 KiB) `error.details` object. A refused path
  carries `allowed_roots` (also listed in the hint); a `NOT_FOUND` for an object `path` or a `symbol` / `block`
  carries `suggestions` (at most 5: equal apart from whitespace and case first, then the same last path segment,
  then a small edit distance; from the cached sets and the object paths of recent listings, never an extra TIA
  call); a `NOT_CONNECTED` of a server without connection (e.g. the first call after a restart) carries
  `running` (pid and project of the TIA Portals with user interface, from `session.list_running`, at most 5 s)
  and a hint with the exact next call (`attach, pid=N` when one runs, else `launch` + `open_project`). Nothing
  attaches automatically.

Tests: T1 `call_hints.rs` (matcher, hints, write-epoch rule), `core_tests.rs`
(`a_refused_path_names_the_allowed_roots`, `oversized_data_is_a_file_with_its_path_format_and_size`),
`exports.rs` (`a_spilled_page_keeps_cursor_total_and_set`), `respond.rs` (details bound); T2
`tests/e2e_agent_hints.rs` with the fake's new `--delay-each=project.hash=1500`. Not measured on real TIA (no T3
run for this change).

## Amendment 2026-12-15 b - lint profiles and logic rules, machine lines, twin comparison, bulk render

Field report: an agent audited a PLC of ~1500 blocks built from several identical machine lines. `lint` gave
~7500 findings, almost all style (FB_ / DB_ prefixes, magic numbers, long networks); the only logic rule was
multiple-writers. The real bugs were found with the agent's own scripts: SimaticML turned into compact text,
"twin" blocks of two lines compared after normalizing the line prefix and address offsets, and blocks of line
A reading or writing tags of line B. `render` works one block at a time, impractical for 330 FCs.

Decision (all class R, analysis on the cached export set, never on the Openness thread):
- **Lint profiles**: `tia_code(action=lint, profile)` = `all` (default) | `bugs` | `style`. Every rule has a
  category (`tia_analysis::rule_category`: `logic` for the rules below and multiple-writers, `style` for
  naming, comment-coverage, network-size, magic-number, unused-local, complexity); every finding carries
  `category`, the result `by_rule` and `by_category`. **The default stays `all`**: a call without `profile`
  returns every finding it returned before (backward compatible; existing T2 tests rely on naming findings
  from a default call), plus the new logic findings. When style findings outnumber logic ones, the result
  hints `profile=bugs`; agents auditing for bugs should pass it. The profile filters the cached findings of
  the set (one lint run serves every profile and page).
- **Logic rules** (`crates/tia-analysis/src/lint_logic.rs`), chosen because the model of an export set shows
  them without execution order inside a network; each is conservative: `constant-condition` (a comparison box
  with the same operand on both inputs, or two constants), `instance-reuse` (one timer / counter / FB
  instance called at more than one call site; SCL / STL networks count once, since branches may exclude each
  other; variable array indexes skipped), `set-without-reset` (an operand only written by S coils anywhere in
  the set; any other write, also to a structure holding it, counts as a reset; Input / Output / InOut
  parameters skipped; an HMI reset is not visible and the message says so), `write-to-input` (write to an
  `%I` address or a tag on one), `temp-read-before-write` (a Temp read in a network before any network of the
  block writes it; a write in the same network counts), `duplicate-network` (same instructions and operands
  as an earlier network of the same block, at least 3 instructions; wiring not compared), `foreign-line`
  (below). Networks of an unverified format are skipped. Not done, because the model cannot show them
  reliably: always-true contact pairs (needs the rung topology), read-before-write order inside one network.
  The rule sections are optional in a rules file (`#[serde(default)]`): rule files written before keep parsing.
  A false-positive sweep runs the logic rules over every real LAD export of `tests/golden/lad` and the fixture
  program: no finding (`crates/tia-analysis/tests/logic_rules.rs`).
- **Machine lines** (`crates/tia-analysis/src/lines.rs`): declared per call (`lines`, replaces
  `foreign_line.lines` of the rules and is part of the lint cache key) or in the rules file:
  `[{name, token?, block_pattern?, tag_pattern?, address_ranges?}]`. A name belongs to a line when its token
  occurs at a word boundary (case-insensitive; `L1` matches `L1_Motor`, `FC_L1`, `L1Motor`, not `L10_Motor`) or
  its glob (`*`, `?`) matches; absolute operands and tags whose address lies in a line's `address_ranges`
  (`%I40.0..%I47.7`, areas I / Q / M) belong to it. A name of no line or of several lines is never reported.
  `foreign-line` reports, for every block of exactly one line, global operands (outermost component naming a
  line, else the tag's address), absolute addresses, called blocks and instance DBs of another line, with
  block, network, SimaticML part and operand. Nothing about a naming scheme is built in.
- **`tia_code(action=compare_twins)`** (`crates/tia-mcp/src/code_bulk.rs`): `line_map` {"LineA": "LineB"}
  pairs each block whose name holds the first token with the block named with the second (unpaired blocks of
  both sides are listed). Each side's token becomes one placeholder in every name and the pair is compared
  **strictly** (`tia_ir::render::compare_blocks_with`): a 1:1 name mapping (compare_blocks' default) would
  accept a twin that consistently names the other line's tag, which is exactly the bug. `address_offsets`
  (bytes per area) and `literal_offset` declare the numbering of the twin line (`%I40.1` ↔ `%I42.1`,
  `40012` ↔ `42012`). Absolute addresses are now literal tokens in the comparison (they were structure).
  Networks are paired by structure (longest common subsequence after the equal head and tail) when the counts
  differ, so one inserted network is one `network_only_in_b` instead of every later network differing. SCL
  blocks and DBs (source in the set) are compared line by line with the same tokens (`compare_texts`, header
  metadata and comment lines skipped, at most 4000 lines per side). Result: counts, differing pairs paged
  (`include_equal` for all), at most `max_differences` (default 20, max 200) per pair with network or line,
  kind (`name`, `literal`, `structure`, `language`, `network_only_in_a` / `_b`) and both texts (names lower
  case, as normalized); `report_file` writes the whole result to a JSON export file.
- **`tia_code(action=render_many)`**: `blocks`, `pattern`, `folder` (block group and subgroups), `code_only`
  select blocks of the set (none = all); each is rendered as in `render` (SCL blocks / DBs: their source) on
  the blocking pool (rayon) and written to `<data>/sessions/<id>/exports/render-<set id>-<hash of the
  request>/`: one file per block (`layout=files`, default), one `all-blocks.txt` (`combined`) or both, always
  `index.json` (block, path, kind, language, file, networks / lines, unsupported constructs, error). The
  folder is replaced by the same request (no pile-up) and never inside the set folder (hard links into the
  export cache, ADR-0021). `index.json` and the combined file are registered exports (`file_path`); the
  response has counts and the file list paged (default 100).

Tests: T1 `crates/tia-analysis/tests/logic_rules.rs` (every rule positive and negative on goldens changed by
text replacement, profiles, old rule files, corpus sweep), `lines.rs` / `lint_logic.rs` unit tests, proptest
`line_matchers_are_total_and_consistent` (`tests/robustness.rs`), `crates/tia-ir/tests/render_compare.rs`
(twins, offsets, alignment, sources, addresses), `code_bulk.rs` unit tests (pairing, offsets); T2
`crates/tia-mcp/tests/e2e_lines.rs` with the fake worker (lint profiles and foreign-line by token and by
address range, compare_twins with offsets / report file / paging, render_many files / combined / index /
folder). No T3 run for this change: the logic is pure Rust over the export set; the inputs (SimaticML, SCL
sources) are the same files the T3-verified export cache produces.
