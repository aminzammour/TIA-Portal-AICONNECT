# ADR-0022 - SIMATIC SD export: resolved texts and SimaticML fallback

Date: 2026-12-09. Status: accepted (T1/T2 on the fake, T3 on V21). Code: `crates/tia-mcp/src/sd_export.rs`,
`crates/tia-ir/src/sd/texts.rs` (`.s7res` parser, text ids of a `.s7dcl`), `crates/tia-ir/src/zip.rs` (reader of
the worker's `.s7dcl.zip`, moved from tia-verify).

## Context
Two problems found while analysing a real project through `tia_blocks(action=export_simatic_sd)`:

1. `PlcBlock.ExportAsDocuments` refuses some blocks: STL / GRAPH (the worker refuses them up front with
   `UNSUPPORTED_BY_API`) and, on projects migrated from older versions, many LAD blocks with "Error when calling
   method 'ExportAsDocuments'" (`OPENNESS_EXCEPTION`); SimaticML `Export` works for all of them
   (docs/verified-facts.md, "SIMATIC SD import"). The tool failed, and a client had to know to retry with
   `export_xml`.
2. SIMATIC SD keeps titles and comments out of the `.s7dcl`: the pragmas hold text ids
   (`S7_BlockTitle := "MLC_3GR"`, `S7_NetworkTitle := "MLC_4a4"`, ...) and the texts are in a `.s7res` written
   next to it, which the worker packs with the document into `<stem>.s7dcl.zip`. A client reading the `.s7dcl`
   concluded that the blocks had no titles.

## Decision
1. **Fallback** (server side, the worker stays thin): when `blocks.export` with `simatic_sd` fails with
   `UNSUPPORTED_BY_API` or `OPENNESS_EXCEPTION`, the server exports the block as SimaticML and answers `ok` with
   `format: "xml"`, `requested_format: "simatic_sd"`, `fallback: {code: "SD_FALLBACK_XML", reason: "<CODE>:
   <message>"}` and the warning `SD_FALLBACK_XML`. When the SimaticML export fails too (e.g. an inconsistent
   block) the original SD error is returned, its hint names the second failure. Not a fallback:
   `UNSUPPORTED_ON_VERSION` (no SD on V19: the request itself is wrong there), `NOT_FOUND`, connection / project
   state, dialogs, approval prompts and `TIMEOUT`.
2. **Hangs stay with the soft timeout (ADR-0019).** Some blocks of migrated projects make `ExportAsDocuments`
   hang indefinitely (no CPU, no dialog). An Openness call cannot be cancelled and occupies the worker's single
   Openness thread, so a SimaticML export cannot be tried after it: the caller gets the retryable `TIMEOUT` of
   ADR-0019 (TIA is never closed) whose hint now adds that SD can hang on migrated projects and to use
   `export_xml` once the session is ready. No new timeout or skip list.
3. **Texts**: the SD result carries, read from the export file (at most 16 MiB):
   - `texts_in`: `s7res` (texts found), `none` (single `.s7dcl`, TIA wrote no `.s7res`) or `unknown` (the zip
     could not be read; `texts_error`);
   - `texts`: text id -> `{culture: text}` (at most 200 ids, `texts_omitted`; 500 characters per text);
   - `block_texts`: `{title, comment}` resolved, each `{culture: text}` (`{unresolved_id}` when the id has no
     text);
   - `network_texts`: `[{number, title?, comment?}]` for the networks that have texts (number = position of the
     `NETWORK` in the document, as TIA numbers them; at most 200);
   - `files`: the zip entries; a `next_hints` line saying that titles and comments are text ids whose texts are in
     the `.s7res`, resolved in these fields, "not missing" (or that the block has none).
   The `.s7res` format was taken from real V21 exports (`tests/golden/sd/T3P_Texts.*`): YAML,
   `MultiLingualTexts:` then `- id: MLC_xxx` and one `culture: text` per language; TIA single-quotes texts that
   need it (`'Block title: with colon'`) and writes multi-line texts as literal block scalars (`|-`). The parser
   reads that YAML subset (plain, single / double quoted, literal / folded block scalars) and skips what does not
   fit; it is not a general YAML parser.
4. Bulk: no tool exports SD in bulk (`blocks.export_many` is used with SCL source / SimaticML); its per-item
   format list already falls back from one format to the next inside the worker.

## Consequences
- An agent gets a usable export for every block and is told which format it got and why.
- Titles and comments of SD exports are visible without unpacking the zip.
- The fake worker models what the real one does: STL / GRAPH SD refusal, `.s7dcl.zip` with the `.s7res` given to
  `blocks.import_sd`, and `--fail-sd-export` (TIA refusing `ExportAsDocuments`).

## How it is exercised
T1: `crates/tia-ir/tests/sd_texts.rs` (the real export zip, its `.s7res` and `.s7dcl`), `tia_ir::sd::texts` and
`tia_ir::zip` unit tests, `tia-mcp` `sd_export` unit tests (real zip, no `.s7res`, fallback codes). T2:
`crates/tia-mcp/tests/e2e_faults.rs` (`--fail-sd-export`: fallback with reason; `NOT_FOUND` without fallback),
`tests/scenarios/t3-direct.yaml` on the fake. T3 (V21): the same scenario steps on the real worker: import_sd of a
LAD block with block and network title + `.s7res`, its SD export resolves both; an STL function imported from the
real export `tests/golden/ir/16_stl_network_survives.xml`, compiled, then its SD export falls back to SimaticML
with `SD_FALLBACK_XML`. The `OPENNESS_EXCEPTION` refusal of migrated blocks is not reproducible with the fixture
project (T2 only).
