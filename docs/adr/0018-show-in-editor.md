# ADR-0018 - Show changed objects in the TIA Portal editor

Date: 2026-12-09. Status: accepted (owner request: "open the blocks the MCP changed in the TIA UI"; updated the
same day: open them automatically after every write).

## Context
ADR-0008 lets the owner watch the agent's changes in a TIA Portal with user interface. Watching still meant
finding each changed block in the project tree by hand. Openness has `ShowInEditor()` on `PlcBlock`,
`PlcTagTable`, `PlcType`, `PlcWatchTable`, `PlcForceTable` (`IShowable`) and `Device` (also
`ShowInEditor(HW.View)`), and `ProjectBase.ShowHwEditor(HW.View)` (`View` = `Device`, `Network`, `Topology`;
coverage/raw/V21.inventory.json). They were excluded from the coverage ledger as "UI-only". There is no member
that positions an editor on a network, a rung or a line (searched the V21 inventory for Show / Navigate / Focus /
GoTo / Highlight / Editor members; docs/verified-facts.md).

## Decision
1. Worker method `ui.show_in_editor {path?, view?}` -> `{shown?, kind, view?}` (class R, capability
   `ui.show_in_editor`, docs/worker-protocol.md section 6.5). The Openness calls are behind `Compat/IEditorUi`.
   A path that cannot be shown itself opens its nearest showable ancestor (tag -> table, device item -> device).
   Without path: `ShowHwEditor(view)`. A session without user interface is refused before any Openness call:
   `UNSUPPORTED_BY_API`, `details.reason = "no_ui"`, hint "relaunch with ui=true" (the closest existing code: the
   API exists but cannot act in this session; no new error code, the 17 codes are fixed by tia-protocol).
2. MCP: one place for the agent, `tia_session`:
   - `show_in_editor {path?, view?}` (class R: allowed in readonly; opening an editor changes nothing in the
     project);
   - `show_changes {paths?, limit?}` (class R, composite): opens the objects changed by this session's successful
     writes, newest first, at most 10 (`TRUNCATED` warning beyond), each failure a `NOT_SHOWN` warning; the
     newest is opened last so it ends as the active editor.
3. **Automatic opening (default).** After every successful, non-dry-run class-W write the server opens the
   changed objects (at most 5; the others are listed in `not_shown_paths`) when the session has a UI. The write
   result carries `shown_in_editor: true|false`, `shown_paths` and, when false, `shown_reason` (`no_ui...`,
   `disabled by show:false`, `disabled by --no-auto-show`, or the error). Opening never fails the write.
   Off switches: per call `show:false` (every W action accepts `show`; the schema adds it, the parser strips it
   before the per-action types), per server `--no-auto-show` / `TIA_MCP_NO_AUTO_SHOW` (then `show:true` still
   opens). Class X (deletes) opens nothing. The server caches whether the connected TIA has a UI (launch /
   attach / status results, or the first `no_ui` refusal), so a headless session makes no extra worker call.
4. The changed objects come from the write result (`path`, `table`, `imported`, `generated`, `devices`, `created`
   of library instantiation) or else the target argument (`path`, `table`, `parent`, `target`). The hook is the
   successful write and the object path only, not the working copy: it stays valid if writes later go to the
   original project with Openness transactions. The remembered list (100 newest) is cleared when the session
   switches project (open / create / retrieve / close / disconnect / launch / attach) and on discard; a delete
   drops its path.
5. `tia_object.invoke` keeps blocking `ShowInEditor` / `ShowHwEditor` (the typed path checks the UI and walks to
   a showable object; generically they would be unclassified = class X). The coverage ledger marks the nine
   members `typed` (tool `tia_session.show_in_editor`).

## Where it changed (added 2026-12-09, owner request)
Openness opens the block but cannot position the editor on a network (above). So the write result says
exactly what changed and where, and the user goes straight to it in the block the server just opened.

1. **Field `changes`** in the result of every write that changes a block, data block or PLC data type:
   `tia_blocks` import_sd / import_xml / create_from_source, `tia_udt` create / import, `tia_db` create_global /
   create_instance / set_start_values / import, `tia_code` patch / apply (rename refactor). Shape:
   `{blocks: [..], omitted, truncated, summary}`, per object (at most 5, `omitted` counts the rest):
   - `block` (path, the same path auto-show opens), `change` = `created` | `modified` | `unchanged` |
     `unknown` (+ `reason`), `block_type`, `language`, `network_count`, block header `fields` (title,
     comment, number ...), `other_changes: true` when the export differs only in what is not itemized
     (block / member attributes);
   - `networks`: `{number, old_number?, title?, kind: added|removed|modified|moved, language, summary,
     details[], details_omitted?}`; `number` = 1-based position of the compile unit in the block, which is the
     number TIA shows (TIA keeps the compile-unit order on import and export: confirmed by real re-exports;
     the editor display itself is still to be checked visually, docs/verified-facts.md); a removed network has only `old_number`. Details are
     readable: `added NO contact "Start"`, `replaced set coil #m1 with reset coil #m1`,
     `NO contact operand: "Start" -> "Stop"`, `title set to "..."`; at most 5 per network, 20 networks;
   - `interface` (code blocks) or `members` (DBs, UDTs): `{section, name, kind, datatype, fields[],
     summary}` (`start value: 0 -> 5`, `type: Int -> DInt`, `renamed Input a1 -> startSignal`), at most 20;
   - `lines` (SCL blocks): changed ranges of the code section, `{kind, line, lines, old_line, old_lines,
     text, summary}`, line 1 = the first line after `BEGIN` of the SCL source, at most 20. TIA keeps the
     line break after `BEGIN` of an imported SCL source as an empty line 1 (real V21: the SimaticML
     `StructuredText` starts with `<NewLine>`, the SCL source export with an empty line), so the first
     statement of a source written `BEGIN` / statement is line 2 (T3 run 20261209-t3-cache-changes had
     expected 1 + 1; corrected 2026-12-09, docs/verified-facts.md; the fake worker models it);
   - `summary`: one readable line, e.g. `T_LAD_67_multi_network: network 3 "T3 where it changed" modified
     (title set to "T3 where it changed"; replaced set coil #m1 with reset coil #m1)`; the joined lines are
     also the first `next_hints` entry (`where it changed: ...`). Texts are English (the product language).
2. **How the two versions are obtained.** `tia_code` patch holds the export it patched and the patched
   document, apply holds the export set file and the edited text: no extra worker call. The other writes
   export the targets that may exist before the write (overwrite / set_start_values; targets from the
   arguments: the SD `name`, the SimaticML document's block name, the names declared in the source) and
   every written object after it: SimaticML; an SCL block also as SCL source; SCL source only when the
   SimaticML cannot be read. A SimaticML import leaves the block uncompiled and TIA exports only consistent
   blocks, so the imported document stands for the state after it. Cost: one or two exports per object and
   side, at most 5 objects; exports larger than 8 MiB are not compared.
3. **Never fails the write**, in both edit strategies (`direct` and `copy`): a failed export before or
   after, a format that cannot be read, or too many objects give `change: "unknown"` with `reason`, or
   `changes_reason` when nothing could be compared. Dry runs of `tia_code` patch also carry `changes` (what
   would change); other dry runs export nothing.
4. The analysis is `tia_analysis::summary` (pure Rust, on top of the semantic diff of ADR-0013): networks
   aligned by content (LCS); unmatched networks with equal content are `moved`; the rest paired in order
   between unchanged ones (`modified`), the leftovers `added` / `removed`. Formatting, ids and UIds do not
   count. STL networks are not modelled instruction by instruction: a change shows only through operands.
5. Found on the way: in edit strategy direct an overwrite is class X and needs `confirm:true`, but the
   overwrite-taking actions refused the argument `confirm` (unknown field). They now accept it (stripped
   by the parser like `show`, and in their schema).

## TIA Portal to the front (amendment 2026-12-15, owner request)
Opening an editor does not help when the TIA Portal window is behind the agent's window. Openness V21 has no member
for focus, for closing an editor or for positioning one (inventory: only the `ShowInEditor` / `ShowHwEditor` members
above). So:

1. `ui.show_in_editor` takes `focus` (default true). The worker measures with `GetForegroundWindow` whether a window
   of the session's TIA Portal process (`SessionState.TiaPid`, from launch / attach) is in the foreground before the
   Openness call and right after it (`foreground.before`, `foreground.after_show`; with `focus` it waits up to
   400 ms, TIA activates asynchronously). With `focus` and TIA not in front it uses public Win32 on the TIA process
   main window (`Process.MainWindowHandle`; its last active popup when TIA shows one): restore when minimized,
   `SetForegroundWindow`, then `AttachThreadInput` + `BringWindowToTop` + `SetForegroundWindow` (the technique of the
   password window, PasswordDialog.cs). When Windows still refuses (foreground lock) the taskbar button flashes.
   Nothing is clicked, typed or answered. The calls are behind `Compat/IEditorUi` (`IsForeground`, `BringToFront`;
   implementation `Handlers/TiaWindow.cs`, version independent).
2. The result says it honestly: `focused` (bool) and `foreground {requested, before, after_show, focused,
   method?, reason?}`; `method` = `already` | `show_in_editor` | `set_foreground` | `attach_thread_input`. A failed
   focus never fails the show.
3. MCP: `tia_session(action=show_in_editor, focus?)` passes it through (hint when `focused` is false);
   `show_changes` and the automatic opening after a write ask for focus only on the last editor they open (the one
   that ends active) and report `focused`.
   Verified on real V21 (visible T3 `scripts/t3-ui.ps1 -Scenario show`, run t3ui-show-v21-b): with another window in
   front, `ShowInEditor()` alone leaves TIA Portal behind; after the plain `SetForegroundWindow` from the worker TIA
   was still not in front, and the `AttachThreadInput` step brought it up (docs/verified-facts.md). The scenario asserts both, starting from a
   foreground taken by `scripts/foreground-taker.ps1` (a window of its own, never a TIA window).
4. `show_in_editor` on a block also lists where the block is used (`used_by`: calling blocks / instance uses, at
   most 20) when this session already holds an export set of that PLC: pure Rust on the cached set, no TIA call;
   `used_by_source` names the set and its age (it may predate later changes). Without a cached set nothing is added.

## Consequences
- The user sees every change right away; with many writes TIA accumulates editor tabs (bounded to 5 per write).
- Facts verified on V21 at T3 (what ShowInEditor does with and without UI) are in docs/verified-facts.md.
- V19/V20: `IShowable` and `HW.View` must be checked against their inventories when those ports start (the
  calls are behind `Compat/IEditorUi`).

## How it is exercised
T1: `tia-protocol` round trips, `tia-mcp` editor unit tests; "where it changed":
`crates/tia-analysis/tests/change_summary.rs` (before = the real V21 export an IR case starts from, after = its
real V21 re-export; goldens in `tests/golden/changes/`), `tia-mcp` changes unit tests. T2/T3: the
"where it changed" steps of `tests/scenarios/t3-direct.yaml` (fake and real worker). T2: `crates/tia-mcp/tests/e2e_show.rs`, the fake
worker (`ui:false` -> `UNSUPPORTED_BY_API`, `ui:true` -> recorded openings), `tests/scenarios/t3-show.yaml` on the
fake. T3 (visible, run only after warning the user): `scripts/t3-ui.ps1 -Scenario show` runs t3-show.yaml on the
real worker and watches the TIA it launched read-only with UI Automation (`scripts/ui-watch.ps1`).
