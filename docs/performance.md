# Performance (T5, AC-096)

SPEC 7.7: measure with `criterion`, report real numbers, never tune a test to hit a target.
T5 = the criterion suite below + a committed baseline + a regression budget.

## How to run

```powershell
. scripts/env.ps1
scripts/bench.ps1                      # all benches, compare with bench/baseline.json, exit 1 on regression
scripts/bench.ps1 -Only tia-hw,tia-ir  # some packages only
scripts/bench.ps1 -UpdateBaseline      # rewrite bench/baseline.json from this run (overrides + reasons kept)
scripts/verify.ps1 -Tier T5            # T5 through the verify pipeline (check id `benchmarks`)
```

- `bench.ps1` builds `tia-fake-worker` in release, then runs `cargo bench -p <pkg> --bench <name> -- --noplot`
  per package. Each package log, `mcp-latency.json` and `summary.json` (machine, git sha, rustc, every metric,
  baseline, delta, budget, status, warnings) go to `artifacts/bench/<yyyyMMdd-HHmmss>-bench/`.
- `verify.ps1` runs T5 only in a full run or with `-Tier T5`, never with `-Quick`. The check is required whenever
  it runs; its log path is the `summary.json` of the bench run.
- A whole run takes about 6-7 minutes on the dev laptop, most of it release builds (the `tia-mcp` bench links the
  LTO release binary); the measurements themselves take well under a minute per package.

## Budget rule

- Compared metric: the criterion **median** (ns) per bench id; for the two MCP round trips also the **p95**
  of an own sample of 500 sequential calls (`<id>/p95`). Mean is recorded but not compared.
- Fail when `(current - baseline) / baseline > budget`. Default budget **20 %** (SPEC 7.7). The AC-096
  request mentioned +25 %; SPEC is authoritative and stricter, so 20 % is the default.
- Per-bench override in `bench/baseline.json`: `"budget_pct": <n>` **with** a non-empty `"reason"`; an
  override without a reason, or a `default_budget_pct` above 20, fails the run.
- A metric without a baseline entry, or a baseline entry that the run did not measure, is a **warning**
  (console + `summary.json`), never a silent pass. A failed `cargo bench` or a missing result is an error.
- SPEC 7.7 absolute targets are reported in `summary.json.targets` (met / not met + warning); they do not fail
  T5. Only the regression budget does.

## Benches

| id | what | input |
|---|---|---|
| `ir/sd_parse_goldens`, `ir/sd_print_goldens` | SIMATIC SD parse / print | the 68 real V21 LAD goldens `tests/golden/lad/*.s7dcl` (36 KB) |
| `ir/sd_parse_large_500net`, `ir/sd_print_large_500net` | SD parse / print of one large block | golden `67_multi_network.s7dcl` with its 5 networks repeated 100x (500 networks; no new syntax) |
| `ir/xml_parse_goldens`, `ir/xml_write_goldens` | SimaticML IR parse / write | 68 LAD + 12 FBD real V21 XML goldens (440 KB) |
| `analysis/load_570_blocks` | `Loader::load_dir` (fresh cache) | temp dir built in setup: fixture SCL sources x100 with suffixed names (500 SCL blocks + 100 UDTs), fixture tag table, 68 LAD XML goldens |
| `analysis/analyse_570_blocks` | index + call graph + rw map + unused + metrics + lint (default rules) | the loaded project |
| `analysis/load_and_analyse_570_blocks` | both | |
| `hw/validate_and_plan_50_from_empty` | `validate` + `plan` from an empty project | `spec_basic.json`: its CPU + its ET 200SP station cloned to 49 stations (fixture type identifiers only) |
| `hw/replan_50_converged` | `plan` against the applied state (empty plan) | same |
| `protocol/envelope_{serialize,deserialize}_{small,500_items}` | `Envelope` JSON (serde_json) | small info-like payload; 500 list rows + 20 diagnostics |
| `mcp/roundtrip_server_info` | `tools/call tia_server(info)` over stdio, answered locally | release `tia-mcp --fake`, project open |
| `mcp/roundtrip_session_status` | `tools/call tia_session(status)`, goes through the supervisor to the fake worker process | same |

## Baseline (run `20261208-190554-bench`)

Dev laptop: i7-13700H (the process saw 4 logical CPUs), 16 GB, Windows 11, rustc 1.100.1, git `e185c8e`
plus uncommitted work in progress. **Noise:** another agent was building and testing on the same machine
during the run, so the numbers are pessimistic and noisy; re-record on a quiet machine with
`-UpdateBaseline`.

| id | median |
|---|---|
| `ir/sd_parse_goldens` (68 files) | 0.73 ms |
| `ir/sd_print_goldens` | 0.096 ms |
| `ir/sd_parse_large_500net` | 2.19 ms |
| `ir/sd_print_large_500net` | 0.36 ms |
| `ir/xml_parse_goldens` (80 files, 440 KB) | 4.22 ms |
| `ir/xml_write_goldens` | 0.32 ms |
| `analysis/load_570_blocks` | 36.4 ms |
| `analysis/analyse_570_blocks` | 27.5 ms |
| `analysis/load_and_analyse_570_blocks` | 61.9 ms |
| `hw/validate_and_plan_50_from_empty` | 1.92 ms |
| `hw/replan_50_converged` | 0.53 ms |
| `protocol/envelope_serialize_small` | 0.37 µs |
| `protocol/envelope_serialize_500_items` | 48.8 µs |
| `protocol/envelope_deserialize_small` | 1.36 µs |
| `protocol/envelope_deserialize_500_items` | 290 µs |
| `mcp/roundtrip_server_info` | 0.40 ms (p95 0.51 ms) |
| `mcp/roundtrip_session_status` | 0.58 ms (p95 0.77 ms) |

**Noise check (run `20261208-191226-bench`, same code, 7 minutes later, machine still loaded):** the gate
works (exit 1) but reported 10 "regressions" with no code change: tia-ir +34..77 %, tia-analysis +21..35 %,
`hw/validate_and_plan_50_from_empty` +30 %, while protocol and MCP metrics stayed within budget (MCP even
-28 %). On this loaded machine run-to-run noise is larger than the 20 % budget, so T5 is **not reliable here
until the baseline is re-recorded on a quiet machine** and re-checked there. No budget was relaxed for this.

SPEC 7.7 targets:
- MCP overhead for calls that do not reach TIA, p95 < 5 ms: **0.51 ms, met** (`tia_server(info)` round trip
  over stdio, client-side measurement incl. the client's reader thread).
- Parse + index 50 MB of SimaticML in a few seconds: **not measured directly** (no 50 MB real export set in the
  repo). Indications only: XML IR parse runs at about 100 MB/s on the goldens (440 KB in 4.2 ms), and the
  570-block set loads + analyses in 62 ms. A real 50 MB measurement is open.
- Memory bounded by streaming exports: not measured by T5.

## Real TIA timings (V21, recorded runs only)

Nothing here is a criterion benchmark; all numbers are wall-clock durations that the T3 tooling already
recorded. `artifacts/` is git-ignored, so the sources are local to the dev machine. TIA V21 build
2100.0.121.1, real worker `Worker.V21`, fixture project `Sample.ap21`, same laptop.

| operation (as recorded) | number | source / run id |
|---|---|---|
| LAD loop, one case = create/import SD + `plc.compile` + export SD + export XML + compare + delete (68 cases) | median 570 ms, min 409 ms, max 12 357 ms (first case, includes first-compile warm-up; next highest 2 906 ms) | `artifacts/lad/20261208-121059-lad5/summary.json` |
| LAD loop, whole run incl. launch + open + disconnect | 79.8 s for 68 cases (case sum 56.7 s) | same |
| IR loop, one case = export XML + edit + `blocks.import_xml` + `plc.compile` + export + compare + delete (16 cases) | median 375 ms, max 10 797 ms (first case) | `artifacts/ir/20261208-162455-ir2/summary.json` |
| FBD loop, same steps (13 cases) | median 863 ms, max 13 135 ms (first case) | `artifacts/ir/20261208-163000-fbd2/summary.json` |
| `plc.compile` of a PLC with nothing to compile | < ~300 ms | `docs/verified-facts.md` (tmp/code-iter2) |
| T3 read scenario (27 steps: launch headless, open, exports XML/SCL/SD, tags, ..., disconnect) | 28.3 s | `artifacts/runs/20261208-182510-t3m4b/t3-V21.checks.json` (`selftest-V21`) |
| T3 write scenario (31 steps incl. working copy, snapshots, promote) | 45.5 s | same run (`write-V21`) |
| T3 code scenario (20 steps incl. import, compiles, rename) | 42.7 s | same run (`code-V21`) |
| T3 hardware scenario (48 steps incl. plan/apply + hardware compiles) | 91.4 s | same run (`hw-V21`) |
| Contract suite against the real worker (each case launches TIA and opens the project; 47 passed, 5 skipped) | 1 447 s, about 28 s per executed case | same run (`contract-V21`) |

**No isolated number is recorded** for: launching TIA Portal, opening a project, a single block export, a
single import, or a compile with real work. The existing logs only time whole cases / scenarios (step logs
have no per-step durations, MCP envelopes with `meta.elapsed_ms` were not kept). Recording per-step
`elapsed_ms` in the T3 scenario logs would close this gap.

## Export sets of `tia_code` (ADR-0021)

Field report (not measured here): a user project of ~980 blocks, 34 tag tables and 15 UDTs needed 29 min 52 s for
the first `tia_code metrics` before ADR-0021, about 1.8 s per block exported one by one (`blocks.export`, a new
project model and a walk of all PLCs per call). The call was cancelled by the client's 30-minute tool timeout and
the work was lost. Changes:

| | before | after (ADR-0021) |
|---|---|---|
| second build, project unchanged except a tag | every block exported again | 0 blocks exported (T2 `e2e_export_cache`, T3 step in `t3-code`) |
| build after an MCP write of one block | every block | that block + blocks referencing a changed interface (T2: `exported == 1 + cascaded`) |
| server restart | every block | 0 blocks (persistent cache, T2 `cache_survives_a_server_restart`) |
| worker calls per build | one per block (+1 per format retry) | one `blocks.export_many` per 50 blocks |
| cold full build, real project 979 blocks | ~22 min of exports (measured), ~30 min reported | 228 s for the whole call (measured) |
| build after a restart, nothing changed, same project | ~22 min | 39 s, 0 blocks exported (measured) |
| build longer than the client timeout | lost, folder orphaned | runs on as a session task; calls answer `export_in_progress` after 240 s and keep every exported block |
| blocks per set | 2000 | 10 000 |

Real-TIA timings (2026-12-09, V21 build 2100.0.121.1, real worker driven over JSON-RPC by a local script, headless,
on a local copy of a real project: 2 PLCs, the measured one with 979 blocks = 213 LAD, 18 STL, 2 SCL, 746 DB):

| operation | number |
|---|---|
| `session.launch` (headless) / `session.open_project` | 9.7 s / 11.4 s |
| `blocks.list` of 979 blocks (2 pages of 500) | 16.2 s |
| `project.hash` | 4.3 s |
| first `blocks.export` (cold) | 3.4 s |
| `blocks.export` per block, pass 1 (SimaticML; SCL as source), 979 blocks | 21 min 35 s total; median 1.31 s, p90 1.45 s, max 3.4 s; 976 ok, 3 failed |
| same, pass 2 (immediately after) | 23 min 10 s total; median 1.39 s, p90 1.59 s, max 2.2 s: no warm-up gain |
| `blocks.export` as SIMATIC SD, 10 LAD blocks | median 1.56 s, max 14.8 s; 9 ok, 1 failed |
| `session.disconnect` | 32.6 s |

Second session, same copy, new handlers (`blocks.export_many` and a temporary measurement probe that was not kept):

| method (979 blocks unless stated) | cold | warm |
|---|---|---|
| `blocks.export` per call (above) | 21 min 35 s, 1.31 s/block median | 23 min 10 s |
| `blocks.export_many`, batches of 50 (SimaticML; SCL as source) | first batch 11.8 s; all 96.3 s = **98 ms/block**, 979 ok | - |
| in-process `PlcBlock.Export` loop, 100 blocks, no RPC | 5.8 s = 58 ms/block (median ~27 ms, outliers up to 0.6 s) | - |
| one request's overhead (project model + walk of all blocks) | ~0.8 s + ~1.1-2 s | - |
| `GenerateSource` of the 746 DBs in ONE call (one 2.4 MB file) | 2.8 s | 1.2 s |
| `GenerateSource` of SCL + STL + DB in one call | fails: STL needs a `.awl` target, mixed sets refused | - |
| `GenerateSource` one block per call (30 blocks) | ~10 ms per DB / SCL block; STL fails with `.scl` | - |
| VCI `Workspace.ExportObject` | `GetSupportedFileFormats`: single block {SimaticML, SimaticSD}, UDT {UDT, SimaticML, SimaticSD}, tag table {SimaticML}; PLC software and groups "not supported". `ExportObject` of a block failed with "relativeWorkspaceDirectoryPath cannot be a relative path" (relative path) and "Relative Directory Path is Invalid" (absolute path inside the workspace): no successful export, no time | - |
| whole server build through `tia_code metrics` (cold: list, hash, export_many with DBs as source, parse) | 228 s for the call (cache stats: export 84.9 s, build 143.6 s, 979 exported, 0 failed) | after a server restart: 39 s, **0 blocks exported** (listing + tag tables + parse) |

So the cost of the old path was the per-request overhead (a new project model and a walk of all ~1000 blocks per
`blocks.export`), not the Openness export itself. Chosen: `blocks.export_many` (13x faster per block), DBs and SCL
blocks as source (`GenerateSource` per DB, SimaticML as fallback; the server's export phase took 84.9 s against 96.3 s with
all DBs as SimaticML, about 12 % less, measured in two different runs), everything else as SimaticML; plus the persistent
cache that exports nothing that did not change. Not chosen: SD (slower, failures, hangs; see above), VCI
(`ExportObject` failed on this project), one GenerateSource for everything (refuses mixed sets; would also need
splitting the combined file).

## Native cross-references (ADR-0028)

Run `20261210-055713-xref` (local `artifacts/runs/`), V21, real worker, fixture `Sample.ap21`: **7 blocks**, so the
export side here is not representative of a large project (979 blocks: 228 s cold, 39 s warm, table above).

| operation | number | source |
|---|---|---|
| one `xref.references` worker call (FC, instance DB member, global DB, FB, UDT, tag) | 40-430 ms, typically 50-140 ms; first call of a session 433 ms | contract case 53 with `TIA_CONTRACT_DUMP=1` |
| `tia_code(action=find_references)` via TIA (`data.worker_ms`) | 73-285 ms per call (11 calls) | `t3-xref.log` |
| same question via the export set, cold (7 blocks exported) | 648 ms | `t3-xref.log`, first `source=export` call |
| same, warm (set cached) | 84-172 ms | `t3-xref.log` |

Expected, not measured: the native call works on one object, so its time should not grow with the number of blocks
the way a cold export does; the 979-block project is not measured. A simple name without prefix can cost up to three calls
(tag, then block, then PLC data type); `block:X` / `tag:X` cost one.
