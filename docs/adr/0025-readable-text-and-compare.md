# ADR-0025 - Readable text of blocks, compare apart from names, DB members, instance_of, text reads of SD exports

Date: 2026-12-09. Status: accepted (T1 on the goldens, T2 on the fake, T3 on V21 build 2100.0.121.1).
Code: `crates/tia-ir/src/render/` (renderer, rung order, compare), `crates/tia-mcp/src/code_render.rs`
(`tia_code render / compare_blocks`), `crates/tia-mcp/src/code_members.rs` (DB members),
`crates/tia-mcp/src/export_text.rs` (`tia_exports read` as text), `BlockInfo.instance_of` (protocol, fake, V21
worker `BlockHandlers.InstanceOfOf`).

## Context
Field reports from clients reading a real project through the server:

1. `tia_exports(action=read)` returned the worker's `.s7dcl.zip` (SIMATIC SD export with its `.s7res`) as
   base64: a client could not read the document.
2. Blocks that TIA does not export as SIMATIC SD (STL, many LAD blocks of migrated projects, ADR-0022) were only
   readable as SimaticML XML: large, wires by UId, titles in `MultiLanguageText`.
3. Instance DBs did not say which FB they belong to.
4. `tia_code find_references` accepted `member:block:DB/a` only; clients wrote `"DB".a` (and asked
   `tia_tags find_usages` for it, which knows PLC tags only).
5. Checking that two blocks are "the same code with other names" (copied valve / motor blocks) needed a manual
   diff.

## Decision
1. **`tia_exports read` as text.** A zip export is read as text: the `.s7dcl` by default, another file with
   `entry` (`T.s7res`, or `.s7res` / `.s7dcl` as shorthand), paginated by lines (`line_offset`, `line_limit`,
   default 400, max 2000, at most 64 KiB per page; `next_line_offset`, `eof`, `entries`). Any export can be read
   by lines; the byte read (`offset` / `length`) stays for other files; base64 only for non-text bytes. A text
   entry that is not UTF-8 is refused (`VALIDATION_FAILED`), never base64.
2. **`tia_code(action=render)`**: tia-mcp renders the block's SimaticML (from the export set, or `path` exports
   one block): LAD networks as SIMATIC SD rungs (`tia_ir::sd` printer), STL networks as STL text (mnemonics from
   the `STL_TE` tokens of the XSD), SCL networks as SCL, FBD as an explicit box list
   (`callee( pin := v, pin => v );`, SD has no FBD form). Every network carries number (1-based), language,
   format, resolved title / comment (all cultures), calls with instances (`instance_kind`: global / multi /
   parameter / local / temp). Unrecognised elements are written `/* unsupported: <kind> */` and counted (warning
   `RENDER_UNSUPPORTED`); instructions whose SD spelling is not verified are named (warning
   `RENDER_UNVERIFIED_INSTRUCTIONS`). Paginated by network (`limit`, `cursor`, `network`). Provenance is
   explicit: `rendered_by: "tia-mcp from SimaticML"`; SCL blocks and DBs (the set holds TIA's source) answer
   `rendered_by: "TIA source (GenerateSource)"`; a real SD export stays `"TIA SIMATIC SD export"` through
   `tia_blocks export_simatic_sd` + `tia_exports read`. Rendering runs on the blocking pool, never on the
   Openness thread.
3. **SD conventions learned from real exports** (docs/verified-facts.md): rung order (main rungs; after each rung
   the rungs of the points it mentions; parallels close inside out; OR inputs from the power rail after branches
   closing at the same point; branches closing in a sibling rung after that rung; open branches last), point
   numbering (inline points first, then junctions used only as argument / rung end), block-call parameters
   Input, Return, InOut, Output, `Ret_Val` first among outputs, global constants quoted (`"TRUE"`), instruction
   names and pins of `BLKMOV` (`S_BlockMove`, `srcBlock`, `dstBlock`), `Sd` (`Top`, `TV`, `R`, `RT`, `RTBCD`),
   argument order of `DeviceStates` and `CONT_C`.
4. **Equivalence is tested, not assumed.** T1: every golden pair (SimaticML and SD export of the same block by
   TIA) renders to the SD document (normalized: case, titles / comments ids) - 82/82. T3: the lad-loop run
   folders (`TIA_RENDER_RUN`, TIA's own `export.xml` and `reexport.s7dcl`) and, locally only, the export set of a
   real customer project against its SD exports (`corpus`, never committed).
5. **`tia_code(action=compare_blocks, a, b, ignore_names)`**: both blocks rendered, each network reduced to
   structure tokens (instructions, pins, rung shape, wires, STL mnemonics, SCL keywords), name tokens (operands,
   instances, called blocks) and literals. Equal when structure and literals are equal and names map one to one
   over the whole block (a -> b and back); `ignore_names=false` requires equal names. Returns `mapping`,
   `per network` result and `differences` (`structure`, `literal`, `name_conflict`, `name`, `network_count`,
   `language`). SimaticML blocks only (SCL blocks and DBs: `UNSUPPORTED_BY_API`, hint `diff`).
6. **DB members in `find_references`**: `"DB".a`, `DB.a`, `"DB"."a b".c`, `DB.arr[1].x` resolve to the member
   (declared spelling, case-insensitive). Global DB: `member:block:DB/a`; instance DB: the FB's member, narrowed
   to the accesses through that DB (`through_db`); a DB of a PLC data type: the UDT's member. `kind` gives read /
   write / read_write. `tia_tags find_usages` with a dotted name hints at `find_references`.
7. **`instance_of`**: `blocks.list` returns `instance_of` for instance DBs (`InstanceDB.InstanceOfName`, worker
   protocol field, optional); `tia_blocks list`, the export set manifest and `tia_db read_interface` (SimaticML
   `InstanceOfName`) show it.

## Consequences
- The rendering is tia-mcp's text, never presented as TIA's: clients that need TIA's own SD use
  `export_simatic_sd`. Differences from TIA's SD are bugs of the renderer and must come with a golden pair.
- Instructions outside the verified list keep their SimaticML name until a real export shows the SD spelling.
- Limits: TIA quotes member names that are keywords (`"Reference"`), the renderer does not (yet); case of
  instruction pins is not TIA's (lower case; equivalence is case-insensitive); FBD has no SD reference.
