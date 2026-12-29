# API coverage ledger

How "everything Openness allows" is enforced (SPEC.md §5.4, AC-080..082). Tool: `tia-coverage`
(`crates/tia-coverage`). Exit codes: 0 ok, 1 `check` failed, 2 usage/IO/parse error.

## Workflow

1. **Inspect** — `Worker.Inspect` (C#, per TIA version) reflects every public type, property,
   method, event, constructor and field of every `Siemens.Engineering*.dll` and writes
   `coverage/raw/<version>.inventory.json`:
   `{tia_version, generated_at, assemblies:[{name,version}], members:[{id, assembly, type, kind,
   name, signature, declaring_type, is_static, obsolete}]}`. `id` is a C# XML-doc id
   (`T:Ns.Type`, `P:Ns.Type.Name`, `M:Ns.Type.Name(System.String)`, `E:…`, `F:…`); `kind` is
   `type|property|method|event|constructor|field`.
2. **Seed** — `tia-coverage seed --inventory coverage/raw/V21.inventory.json [--ledger coverage/V21.json] [--dry-run]`
   merges the inventory into the committed ledger `coverage/<version>.json`:
   - new members: first matching rule in `coverage/rules.toml`; otherwise types, properties and
     fields → `generic`, methods/constructors → `generic` if `policy/method-classes.toml`
     classifies them else `todo`, events → `todo`. These entries carry `"auto": true` and are
     re-evaluated on every seed;
   - manual entries (no `auto`) keep class, tool, reason and tests;
   - `domain` (from `coverage/domains.toml`, longest namespace prefix, default `other`), `kind`,
     `signature` and `obsolete` are refreshed from the inventory;
   - members that disappeared are removed and listed.
3. **Classify** — resolve every `todo`: add the method to `policy/method-classes.toml`
   (R/W/X/D; default for unclassified = X) so it becomes `generic`, or edit the entry by hand and
   delete `"auto"`: `typed` + `tool: "tia_x.action"` + `tests: [...]`, or `excluded` + `reason`.
4. **Check** — `tia-coverage check [--ledger-dir coverage] [--tests-index tests.json] [--method-classes policy/method-classes.toml]`
   fails on: invalid shape / schema_version ≠ 1; `todo`; a key that is not a member id; `typed`
   without a `tia_<x>.<action>` tool or without tests (or marked `auto`); `tool` on a
   non-typed entry; `excluded` without reason; a test id missing from the tests index (JSON
   array of ids; skipped with a warning if not given); a `generic` method that has no
   explicit/pattern method class; and, when `coverage/generic-tests.toml` exists (`--generic-tests`), any
   non-excluded entry of an `in_scope` domain without a test (AC-082): its own `tests`, or for a generic entry
   a `[[test]]` for its domain and member kind, i.e. a test that drives `tia_object` (describe / get / set /
   invoke, enum values by name) in that domain for that kind. Untested entries are reported per (domain, class,
   kind) with an example id. With no ledger files it passes ("no ledgers yet").
5. **Report** — `tia-coverage report [--format text|json|md] [--out docs/coverage.md]`: per
   domain total, typed, generic, excluded, todo and covered = (typed + generic) / (total −
   excluded), tested and tested % = tested / (total − excluded) (generic entries count as tested through
   `coverage/generic-tests.toml`). With `--format md --out docs/coverage.md` only the section between the markers
   below is replaced.
6. **Diff** — `tia-coverage diff coverage/V21.json coverage/V19.json [--format text|json]`:
   members added, removed, and changed (signature, kind, obsolete) — the porting to-do list.

## Ledger format (`coverage/<version>.json`, keys sorted)

```json
{ "tia_version": "V21", "schema_version": 1,
  "entries": { "M:Ns.Type.Export(System.IO.FileInfo)": {
      "class": "typed", "tool": "tia_blocks.export_xml", "tests": ["t2::blocks::export_xml"],
      "domain": "plc_software", "kind": "method", "signature": "Void Export(FileInfo)" } } }
```
Fields: `class` (`typed|generic|excluded|todo`), `tool?`, `reason?`, `tests?`, `domain`,
`kind?`, `signature?`, `obsolete?`, `auto?`.

## Current coverage

AC-082 (2026-12-08): the in-scope domains (`in_scope` of `coverage/generic-tests.toml`: project, hardware,
plc_software, tags, libraries) must be 100 % tested. Before M6 only the 20 typed hardware methods had tests
(tested %: project 0.0, hardware 0.2, plc_software 0.0, tags 0.0, libraries 0.0); with the generic-layer tests
(`tests/scenarios/t3-object.yaml` real and fake, `crates/tia-mcp/tests/e2e_m6.rs`) every non-excluded entry of
those domains is tested at the domain / member-kind level. hmi, safety and online are out of scope for M6.

<!-- tia-coverage:report:begin -->
### V21

| domain | total | typed | generic | excluded | todo | covered | tested | tested % |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| project | 2371 | 3 | 1841 | 527 | 0 | 100.0% | 1844 | 100.0% |
| hardware | 12330 | 29 | 11882 | 419 | 0 | 100.0% | 11911 | 100.0% |
| plc_software | 2208 | 5 | 1728 | 475 | 0 | 100.0% | 1733 | 100.0% |
| tags | 188 | 3 | 146 | 39 | 0 | 100.0% | 149 | 100.0% |
| libraries | 692 | 0 | 572 | 120 | 0 | 100.0% | 572 | 100.0% |
| hmi | 6696 | 0 | 5408 | 1288 | 0 | 100.0% | 0 | 0.0% |
| safety | 468 | 0 | 384 | 84 | 0 | 100.0% | 0 | 0.0% |
| online | 973 | 6 | 671 | 296 | 0 | 100.0% | 6 | 0.9% |
| addin | 522 | 0 | 0 | 522 | 0 | - | 0 | - |
| **total** | 26448 | 46 | 22632 | 3770 | 0 | 100.0% | 16215 | 71.5% |

covered = (typed + generic) / (total - excluded); tested % = tested / (total - excluded), where a typed entry is tested by its own tests and a generic one by a generic-layer test of coverage/generic-tests.toml for its domain and member kind
<!-- tia-coverage:report:end -->

## V21 classification notes (2026-12-08, `coverage/wip/V21.json`)

- **Method classes** live in `policy/method-classes.toml`: one id-prefix entry per (declaring
  type, method name), grouped by intent (R reads/queries/exports to files; W create, import, set,
  plug, connect, compile, library update, open/save/archive; X delete, remove, disconnect, close,
  clean-up, synchronize with external systems, Teamcenter calls; D online, download/upload, actual
  values, passwords/protection/credentials). Explicit ids only where a parameterless overload
  collides with another name (`Save`/`SaveAs`) or overloads differ in class (Safety
  `GlobalSettings` getter/setter pairs, user creation with a password). Entries marked
  `[VERIFY]` are inferred and need a real-API check.
- **Tool limitation:** `[[pattern]]` is a plain id prefix, so a name-wide rule such as "every
  `Delete()` is X" cannot be written; the file therefore has ~4,000 entries. A name/glob pattern
  form in `tia-coverage::method_classes` would shrink it to a few dozen rules.
- **Excluded** (`coverage/rules.toml`): add-in infrastructure; object infrastructure (`Equals`,
  `GetHashCode`, `ToString`, operators, exception serialization and constructors); dynamic
  `IEngineering*.Invoke` (would bypass per-method classes);
  worker-owned scope (`TiaPortal` constructor/`Dispose`, `TiaPortalProcess.Attach`,
  `ExclusiveAccess`, `Transaction`).
- **Known gap — events (not exposed in protocol v1, tracked for v2):**
  `TiaPortal.Authentication`, `TiaPortal.Confirmation`, `TiaPortal.Disposed`,
  `TiaPortal.Notification`, `TiaPortalProcess.Attaching`,
  `Connection.ConnectionConfiguration.OnlineLegitimation`, `Umac.UmcServer.Authentication`.
  Confirmation/Notification/Authentication/Attaching are candidates for worker-internal handling
  (dialog and approval detection); the worker does not subscribe to any of them yet.
- **Editors of the TIA UI (ADR-0018, 2026-12-09):** `ShowInEditor` of `PlcBlock`, `PlcTagTable`, `PlcType`,
  `PlcWatchTable`, `PlcForceTable`, `IShowable`, `Device` (also with `HW.View`) and `ProjectBase.ShowHwEditor(View)`
  were excluded as "UI-only" and are now **typed**: `tia_session(action=show_in_editor)` / worker `ui.show_in_editor`
  (class R, only in a session with UI), also used by `show_changes` and by the automatic opening after every
  successful write. They stay blocked in `tia_object.invoke` (the typed path checks the UI and walks up to the
  nearest showable object; a generic call would be class X as unclassified). Watch / force tables are reached by
  the same code path but not exercised by a test (the fixture has none).
