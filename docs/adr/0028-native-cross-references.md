# ADR-0028 - Native TIA cross-references for find_references (blocks, DB members, PLC data types, tags)

Date: 2026-12-10. Status: accepted for V21 (T1 / T2 on the fake; T3 on V21: run 20261210-055713-xref, `t3-xref`
23/23, `t3-render` 18/18, `t3-code` 29/29, contract case 53; run 20261210-062500-xref3 `t3-xref` 27/27 with FB
members and a UDT use). V19 not done; PLC online not tested.
Code: `crates/tia-protocol/src/xref.rs` (method `xref.references`), `workers/Worker.V21.Handlers/Handlers/XrefHandlers.cs`
(`References`), `Compat/ICrossReferences.cs` + `Compat/V21/CrossReferencesV21.cs`, `crates/tia-fake-worker/src/xref.rs`,
`crates/tia-mcp/src/code_xref.rs`, `code.rs` (`find_references` dispatch), `tools.rs` (`RefSource`).

## Context
Only PLC tags used TIA's own cross-references (`xref.tag_usages`, `PlcTag` + `CrossReferenceService`).
`tia_code(action=find_references)` for a block, a DB member (`"DB".member`, ADR-0025), an instance DB or a PLC data
type, and every "who calls X", went through the export set (ADR-0021): the first use on a real project exports every
block (979 blocks: tens of minutes cold, ~4 minutes with the batch export, several minutes after changes), although
the question concerns one object. TIA Portal answers the same question in its cross-reference view in seconds.

The Openness help (topics "Accessing Cross Reference Service on Step7" and "Getting Cross References for Step7",
docs/verified-facts.md) offers `CrossReferenceService` on OB, FB, FC, global / instance / array DBs, PLC tags,
system constants and PLC data types; the result is a tree `SourceObject` (the object; members as `Children`) ->
`ReferenceObject` (the referencing object, `UnderlyingObject` when it is an Openness object) -> `Location` (UI texts
`ReferenceLocation`, `Name`, `Address`, `TypeName`, `ReferencedAsName`, enums `Access` and `ReferenceType`).

## Decision
1. **One worker method `xref.references`** (R, long timeout until a large project is measured, capability
   `xref.references`): `{plc, kind: block|udt|tag, name, table?, member?, depth?, max_items?}`. The worker finds the
   object by name (exact, then case-insensitive) in all groups, calls `GetCrossReferences(AllObjects)` through the
   Compat layer (`ICrossReferences`: service, result walk, and the enum mapping to stable snake_case strings owned by
   tia-mcp; unknown members `other:<Name>`), descends `Children` along `member` (one name per level, quotes and
   array indexes ignored) and returns one flat item per location with TIA's texts unchanged, the stable path of the
   referencing block / type / tag when it maps (name lookups built once per request), `block_kind`, `total`,
   `truncated` (bound 5000), `instance_of` of an instance DB, and for a member TIA does not list `unmatched_member` +
   `available`. Default depth:
   all levels for DBs, PLC data types and tags (DB members), none for OB / FB / FC without `member` (their children
   are interface members used inside the block). No interpretation in the worker (SPEC 2: thin worker).
2. **`tia_code(action=find_references)` gets `source: auto | tia | export`** (default `auto`) instead of a new action
   (the existing action answers "who references X"; callers of a block = its `call` and `instance` references).
   `auto` maps the symbol (`tag:`, `block:`, `udt:`, `member:block:` / `member:udt:`, `"DB".a.b` / `DB.a`, or a plain
   name tried as tag, block, PLC data type like the analysis) to worker queries and answers from TIA when it can
   (`data.source = "tia_xref"`, no export set, `worker_ms`); it falls back to the export set with warning
   `XREF_FROM_EXPORT` (`data.source = "export_set"`) when the worker lacks the capability, the object offers no
   service, TIA lists no such member, no block / tag / type has that name, or the symbol is a form TIA cannot answer
   (local `#x`, paths). An empty native list is an answer (no export to "double-check" it). An explicit symbol
   (`block:X`, `"DB".m`, ...) TIA does not know answers `NOT_FOUND` at once (an export would not find it either).
   With a cached export set and a busy worker (a compile runs) auto reads the set, as `CACHE_NOT_REVALIDATED` does
   (AC-053): analysis never waits for the Openness thread. Other worker errors are
   returned (hint `source=export`), e.g. `PLC_ONLINE` (ADR-0026) if TIA refuses cross-references online.
   `source=tia` fails with `UNSUPPORTED_BY_API` instead of exporting; `source=export` and `cache=reuse` (which promises
   no worker call) use the export set as before.
3. **Mapping in Rust** (`code_xref.rs`): `Access` -> the kinds of the export analysis: read / write / read_write
   (incl. `*_and_symbol`), call (incl. CC / UC), instance (`instance_db`, multi-instance, parameter instance),
   declaration (`declaration`, `definition`, `interface`; `type_use` when the object asked for is a PLC data type),
   anything else `other` with the raw `access` kept. Left out and counted in `data.skipped`: items with
   `reference_type = uses` (what the object itself uses), the object's own declaration, the interface members of a
   code block unless a member was asked for. Each reference: `kind`, `location {unit, path?, network?, tia?}`
   (`tia` = TIA's location text; `network` only when the text names one: `NW<n>`, `NW <n>`, `Network <n>`),
   `member`, `access`, `reference_type`, `type_name`, `address`, `referenced_as`. Symbol ids as in ADR-0025: an
   instance DB member answers `member:block:<FB>/<member>` with `through_db` (TIA asks the DB itself, so the
   references are already those through that DB). Paged like the export answer
   (`cursor`, `limit`, `total`); `XREF_TRUNCATED` + `meta.truncated` when TIA reported more than 5000 locations.
4. **Export cache stays** for what TIA's cross-references do not give: operand text, line and SimaticML part of a
   reference, the call graph of the whole program (one native call per block would be N calls), read/write maps,
   unused objects, rename plans. `call_graph` and `explain` keep using the export set.
5. **Fake** (`--no-capability=xref.references` disables it): renders its blocks as the export set holds them and
   answers from `tia-analysis`, with TIA's texts as seen on V21: `@<block> ▶ NW<n>` (LAD / FBD), `@<block> ▶ Program
   code` (SCL), `@<instance DB> ▶ Type` with `instance_db` / `type_instance` for a DB naming its FB. Not simulated:
   the `uses` items of the object itself and an FB's accesses to its own static members (see below).

## Consequences
- A question about one object costs one worker call instead of a full export on first use: 73-285 ms per call on
  the fixture (run 20261210-055713-xref, docs/performance.md). The large project (979 blocks) is not measured yet.
- Native and export answers are compared on the same fixture by `t3-xref.yaml` (unit + kind per reference): equal
  on T3 V21 for FC_Scale, `"DB_Global".Cycles`, `DB_Motor1.Running` (external access), tags `Start` / `MotorOn`.
  Explained differences: the export kind `instance_of` (a DB naming its FB) is `instance` natively; declarations /
  declaration copies / `Init` / `Parameter` exist only in the export answer; for an instance DB member TIA also lists
  the FB's own accesses to that static member (`FB_Motor` reads and writes `#Running`), the export answer only the
  accesses through the DB from outside. SCL locations have no line natively (`Program code`), LAD ones the network.
- Verified on T3 V21: member children are named by the member; members are listed under DBs only (an OB / FB / FC
  lists none: `"FB".member` is answered from the export set by auto, `UNSUPPORTED_BY_API` with `source=tia`); a UDT
  used as a member type is one `declaration` / `type_instance` item (`type_use`); a block lists both directions; a block imported and
  not compiled yet is already listed (no fallback needed). Still [VERIFY]: behaviour with the PLC online (not
  tested), texts with a non-English UI, time on a large project.
- Callees ("what does X call / use", `reference_type = uses`) are not offered yet: TIA does return them (T3), they
  are counted in `skipped.uses`; a `direction` parameter is the next small addition.
- V19: the same service exists under the same namespace [VERIFY on a V19 install]; only `Compat/V19` needs the
  enum mapping of that version.
