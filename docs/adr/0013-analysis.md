# ADR-0013 - Code analysis on export sets (`tia-analysis`)

Date: 2026-12-08. Status: accepted. Implements SPEC §6.3 and the planning half of §6.4; AC-050, AC-051, AC-052 (T1).
Code: `crates/tia-analysis` (pure Rust, no Siemens types, builds and tests on Linux). Default lint rules:
`policy/lint-rules.toml`. The MCP side (`tia_code`, `tia_xref`) wires it to exports; that is not part of this ADR.

## Decision
- **Input = a directory of exports**, never the Openness thread (AC-053 by construction): SimaticML `.xml`
  (`blocks.export xml`), SCL sources `.scl` (`blocks.export` / `udt.export scl_source`), SIMATIC SD `.s7dcl`,
  and tag lists `*.tags.json` in the `tags.list_tags` result shape (`{name?, tags:[{name,datatype,address,comment?}]}`;
  the protocol has no tag-table file export). `Loader` reads, hashes and parses files in parallel (rayon) and caches
  parse results by `(sha256, path)`; `Project.hash` = sha256 over the sorted `(path, sha256)` list.
- **Own small model, not the IR.** `Project { blocks, udts, tag_tables, files, texts }` with per-network accesses
  (operand, read/write kind, location = file/unit/network/line/SimaticML UId), calls, normalized instructions and
  literals. Readers implement `trait SourceDoc { format(), units(file) }`, so the SimaticML IR being built in
  `tia-ir/src/xml` can feed the same model through an adapter later; `tia-ir` is not a dependency today.
- **One tokenizer for SCL and SD** (same lexical rules; `{...}` pragmas are single tokens so their `"..."` strings are
  not mistaken for global names). Spans are kept for every name, so the rename planner emits exact byte edits.
- **Read/write rules.** SCL: assignment target = write, everything else read; call `p => x` write, `p := x` read,
  refined to read-write when the callee declares `p` in `InOut`. LAD (SD elements and SimaticML parts): contacts read;
  `Coil`/`SCoil`/`RCoil`/`Rs`/`Sr` operand write; edge memory `bit` and `Inc`/`Dec` operand read-write; other box pins
  by direction (SimaticML: wire `IdentCon`→`NameCon` = into the pin = read, reverse = write; `CallInfo/Parameter/@Section`
  decides for calls); instances (`#T1.TON`, `#sub(...)`, `"IDB"(...)`) count as read and write.
- **SD ↔ SimaticML equivalence** is a test, not an assumption: for every verified LAD golden pair both readers must
  give the same accesses, instruction multisets and fingerprints. SD element names map to SimaticML part names
  (`I_Contact`→negated `Contact`, `S_Coil`→`SCoil`, `S_RS`→`Rs`, `P_Trig`→`PBox`, `GT_Contact`→`Gt`, `Calculate`→`Calc`,
  `GatherBlock`→`GATHER_BLK`, `Limit`→`LIMIT` with pins `min/max`→`MN/MX`, ...); pins compare lower case without `_`.
  Block instance calls are named after the instance in both (`call:IDB`, `call:#sub`).
- **Resolution** (`Index`): symbols `tag:X`, `block:X`, `udt:X`, `member:block:B/a.b`, `member:udt:U/a.b`. Paths are
  resolved component by component through interfaces, STRUCTs, UDTs, multi-instance FB types and DBs (an instance DB's
  members are its FB's, a typed DB's its UDT's), so `"DB_Motor1".Running` is a reference to `member:block:FB_Motor/Running`.
  Name lookup is exact, then ASCII case-insensitive **[VERIFY]** TIA's case rules. An SCL/SD `DATA_BLOCK` naming an FB of
  the set is an instance DB; a SimaticML instance DB gets its FB from call sites (`CallInfo/@Name` + global `Instance`).
- **Analyses**: find_references; call graph (Tarjan SCCs for cycles; depth = longest chain below a node with cycles
  cut; roots = OBs); read/write map per global operand and per block; unused blocks/tags/UDTs, orphaned instance DBs,
  blocks unreachable from OBs; duplicate networks (exact fingerprint = sorted instruction renders for graphic networks,
  ordered for SCL; structural = locals erased); metrics (networks, instructions, operands, SCL cyclomatic = 1 +
  IF/ELSIF/FOR/WHILE/REPEAT/CASE labels, nesting, statements).
- **Lint** from TOML (`deny_unknown_fields`, `version = 1`): rule ids `naming` (prefix/suffix/style/max_len per kind, no
  regex dependency), `comment-coverage`, `network-size`, `magic-number`, `unused-local`, `complexity`, `multiple-writers`
  (double coil). Each finding: rule, severity, location, symbol, message.
- **`explain(block)`** returns `BlockDigest` (schema id `tia-analysis/explain/v1`, JSON Schema via schemars; a test
  validates every digest of the fixture set and checks the schema rejects a bad one).
- **Semantic diff** of two export sets (exports, projects, project vs snapshot are all "two sets"): blocks
  added/removed/changed with header fields, interface member diff (STRUCT members by path; `_.X` ≡ `"X"`), networks
  aligned by LCS on fingerprints, unmatched pairs compared at instruction/operand level; UDT member diff; tag diff
  (table, type, address, comment). Formatting and export format do not count.
- **Rename planner** (`plan_rename`): text edits for every reference with a span (SCL tokens, SD tokens, SimaticML
  `Component/@Name`, `CallInfo/@Name`, `Parameter/@Name`, `NameCon/@Name`, `Member/@Name`, `Member/@Datatype`
  (`&quot;X&quot;`), `<Name>`), offsets in file bytes (BOM included); worker ops for declarations held by the project
  (`tags.rename_tag`, `blocks.rename`, `tags.set_tag` datatype for tags typed with a renamed UDT); conflicts (existing
  name, sibling member, non-identifier parameter name, quotes); unreachable: static categories (HMI, other PLCs,
  libraries, watch/force tables) plus concrete ones (`unverified_format`, `unresolved_path`, `comment_mention`,
  `no_text_occurrence`). `complete` = no conflict and nothing concrete but comment mentions. Applying (snapshot,
  import, compile, rollback) belongs to the MCP layer (SPEC §6.4).

## Not verified against real exports **[VERIFY]**
- `SW.Types.*` SimaticML documents (read generically: `AttributeList/Name` + `Interface/Sections`).
- Non-`FlgNet` SimaticML networks (StructuredText, STL, GRAPH): symbolic `Access` and `CallInfo` are collected with
  access kind `unknown`, the network is flagged `unverified`, and the rename planner lists such references as
  unreachable instead of editing them.
- SD `DATA_BLOCK` / `TYPE` documents and SD SCL networks (parsed with the SCL declaration/statement grammar).
- SD network titles/comments are text ids into `.s7res` (not read), so they differ from SimaticML texts in a diff.
- SimaticML OB exports carry system inputs (`Initial_Call`, `Remanence`) and a title that the SD export omits
  (golden 66): a real format difference, visible in a cross-format diff.
- Whether tags and blocks share one name space for conflicts (treated as shared).

## Consequences
- Every new LAD instruction golden pair is automatically part of the SD ↔ SimaticML equivalence test.
- Real customer exports can be exercised locally with `TIA_ANALYSIS_EXT_SAMPLES=<dir> cargo test -p tia-analysis --
  --ignored external_samples` (prints counts only; such data is never committed).
