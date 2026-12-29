# ADR-0030 - SIMATIC SD writing for agents: guide, checks, TIA check, network patches, inline texts

Date: 2026-12-11. Status: accepted (owner request). Builds on ADR-0018 (network numbers), ADR-0020 (direct edit),
ADR-0022 (SD export and texts), the lad-loop (tests/lad) and `tia_ir::sd`.

## Context
Agents that write LAD in SIMATIC SD failed in the field in four ways:
- they had no reference of the syntax TIA accepts;
- `lad_check` only parsed, so semantic mistakes (undeclared operands, wrong pins, constants in CALCULATE,
  instance declarations) surfaced only as TIA import / compile errors;
- those errors did not say which network failed;
- changing one network meant re-sending the whole block, with titles and comments managed by hand in a `.s7res`.

Long documents passed inline also cost the agent's context, where a file would do.

## Decision

### 1. Writing guide from verified cases only
- `tests/lad/guide.toml` holds our own prose and maps topics to lad-loop cases.
- `lad-loop --doc-only` (and every real run) renders `docs/sd-lad-guide.md` / `.json`. For each case it uses the
  golden TIA wrote back, with the run id from `tests/golden/lad/verified.json`:
  - only cases that passed on real TIA show an example;
  - refused cases show what was sent and what TIA answered;
  - cases not yet run are listed as unverified.
- `crates/tia-verify/tests/sd_guide.rs` fails when the committed guide is stale.
- tia-mcp embeds the JSON and serves it as:
  - `tia_blocks(action=sd_reference, topic? | instruction?)`, which is local;
  - MCP resources `tia://docs/sd-lad` (the index) and `tia://docs/sd-lad/<topic>`.
- No Siemens text is copied.

### 2. Semantic checks (`tia_ir::sd::check`)
- Every rule has a code, a severity and its evidence (a run id, or "docs: not verified").
  - Error severity only where TIA refused the construct in a recorded run.
  - Warning where the construct is wrong by construction but not yet seen refused.
  - Info for what is merely unverified.
- `lad_check` reports the findings per network, with the line of the network's `NETWORK` keyword.
- With `plc=`, global operands are checked against the names of the PLC's newest export set (tags, blocks, UDTs).
  - That set does not list user constants, so an unknown global is a warning, never an error.

### 3. TIA's messages per network
- Compile messages: TIA names `<block>/Network N`, which gives the network directly.
- Import messages:
  - TIA quotes the beginning of the failing network ("Error in Network: ..."), and it is matched against the
    document's networks;
  - several candidates are reported as such;
  - `lad_check_tia` isolates the failing one.
- The worker's details of a failed call (`details.messages`) were dropped by the generic error mapping. SD writes now
  turn them into diagnostics: path `network N`, line of the `NETWORK` keyword, codes `TIA_IMPORT` / `TIA_COMPILE`.
  The error message names the networks.

### 4. `lad_check_tia` (class W, composite)
- TIA imports and compiles the document under a temporary name (`TiaMcpCheck_<n>`) and the block is deleted again.
- In direct mode the open project is changed only transiently, which takes about two TIA undo steps.
- When an import error names no single network, the networks (at most 24) are imported one by one.
- The block named in the document is never touched.
- The temporary block is placed in `group` (default Program blocks). Its delete is tried after every outcome
  except `ALREADY_EXISTS`, where the block is not ours; `not_found` is the normal result after a refused import. The
  cleanup result is reported, and a failed delete names the block to remove by hand. The block is never offered to
  the editor (auto_show) nor recorded as changed.

### 5. `patch_network` (class W, composite, like `tia_code patch`)
Steps:
1. Export the block as SD. If TIA falls back, the action fails with `UNSUPPORTED_BY_API` and a hint to
   `tia_code patch`.
2. Choose the network by number or by title (any language).
3. Apply the operation: replace, insert_before, insert_after or delete. `text` is one or more `NETWORK` blocks or
   the rungs of one LAD network.
4. Replacing one network by one keeps its title and comment ids.
5. Run `lad_check` on the result. Only error findings in the changed networks stop the import; the rest of
   the block is TIA's own export and is reported only. `dry_run` stops here and returns the changed networks.
6. Import with overwrite (plus the `.s7res`) and compile.
7. On failure:
   - with a snapshot (copy mode), restore it;
   - in direct mode, re-import TIA's original document and texts, which is one more undo step.

### 6. Inline texts
`import_sd` (`block_title`, `block_comment`, `network_texts`) and `patch_network` (`title`, `comment`) take each text
either as plain text or as `{culture: text}`.
- Text ids:
  - existing ids are reused;
  - new ids are `MLC_tm<n>`, unique within the document and the `.s7res`.
- The `.s7res` is merged and rewritten. An empty text removes the pragma key. TIA refuses an .s7res whose ids the
  document does not all use (real V21, t3-sd-write 2026-12-11), so a text is kept exactly when its id appears
  anywhere in the document; `patch_network` prunes the exported .s7res the same way after deleting or replacing
  networks.
- Plain text needs a language, taken in this order:
  1. `culture`;
  2. the project editing language. `ProjectInfo.editing_culture` is new and optional in `session.status`; the V21
     worker reads `LanguageSettings.EditingLanguage.Culture`.
  3. the first culture of the existing texts.
  - If none of these is available, the call fails with `VALIDATION_FAILED`.

### 7. Input files
- These arguments take a file instead of inline text:
  - `import_sd`: `file` and `resources_file`;
  - `lad_check`: `file`;
  - `lad_check_tia`: `file` and `resources_file`;
  - `patch_network`: `file`;
  - `import_xml`: `file`;
  - `create_from_source`: `source_file`.
- Files go through the existing allowed-roots guard, including the protected config / status folders of ADR-0029.
- Limits: at most 4 MiB, UTF-8, BOM removed.
- The file text replaces the argument right after the path guard, so change summaries, resolution and audit see the
  same call as with inline text. The audit log replaces `document` and `resources` (like `source`, `text`, `xml`) with a size + digest placeholder; before this ADR `document` was logged in clear (AC-094 gap, fixed in `tia_policy::redact`).

## Consequences
- The fake worker reports SD operand errors on `<block>/Network N` and reports `editing_culture` as `en-US`.
- The guide grows with the lad-loop: a new case becomes an example only after a real run passes.
- `lad_check_tia` writes to the open project transiently (class W). It is not available in readonly mode.
