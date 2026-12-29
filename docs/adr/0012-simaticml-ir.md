# ADR-0012 - Lossless SimaticML IR and typed edit ops (`tia_ir::xml`)

Date: 2026-12-08. Status: accepted. Implements SPEC §6.1 (way 2, structured IR edit), §6.2, AC-041 (T1 part),
supports AC-043. Code: `crates/tia-ir/src/xml/` (no Siemens types, no dependencies beyond `serde`, `schemars`,
`roxmltree`; builds and tests on Linux).

## Decision
- **Store = lossless XML tree** (`xml::tree`, own parser/writer). Every byte is kept: declaration, BOM, attribute
  order/quotes/spacing, raw (escaped) values, `<X />` vs `<X></X>`, whitespace text, comments, PIs, CDATA. Hence
  `write(parse(x)) == x` for any well-formed input and **unknown elements/attributes survive by construction, at their
  position**. No normalisation is needed for byte-exactness.
- **Typed IR = view** (`xml::model::BlockModel`), computed from the tree: Engineering version, schema namespaces with
  version (`Interface v5`, `FlgNet v5`, ...), block kind (`SW.Blocks.FC/FB/OB/GlobalDB/InstanceDB/ArrayDB`,
  `SW.Types.PlcStruct`), block `AttributeList`, interface sections/members (type, version, remanence, accessibility,
  informative, boolean attributes, comment, start value, struct members, informative instance sections,
  subelements), multilingual title/comment, networks (ID, language, title, comment, body). LAD/FBD bodies: `FlgNet`
  parts (`Access` with symbol/constant/address operand, `Part` with instance/equation/templates/negated/...,
  `Call`/`CallInfo`/parameters) and wires (`Powerrail`, `Openbranch`, `NameCon`, `IdentCon`, `OpenCon`). SCL bodies:
  `StructuredText` tokens (`Access`, `Token`, `Blank`, `NewLine`, others as name+rendered text) plus a best-effort
  `source_text()`. Anything else is listed in `BlockModel::unknown` (path + name) and kept in the tree.
- **Canonical writer** (`write_canonical`): TIA's export layout (declaration + newline, two-space indent, `<X />`,
  double quotes, .NET-style escaping, no trailing newline). New/edited subtrees are laid out with the same rules,
  so edited documents stay in TIA style; the golden test proves the canonical writer reproduces all 68 real exports
  byte for byte.
- **Edit ops** (`xml::spec::EditOp`, serde/JSON-schema): `add_network, replace_network, delete_network,
  move_network, set_network_title, set_network_comment, add_instruction, replace_instruction, set_operand,
  add_member, modify_member, delete_member, rename_symbol (block-local), change_type, set_comment, set_attribute`.
  `SimaticDocument::apply` runs an op on a copy, rejects it if it introduces any new validation **error**
  (`VALIDATION` + issues) and commits otherwise; `apply_all` is all-or-nothing. Each op returns
  `EditOutcome { changes: [{kind, path, before, after}], created, note }`.
- **Idempotence**: an op whose effect is already present returns an empty diff and leaves the tree unchanged:
  set-type ops compare values; `add_network` / `add_instruction` detect an identical twin (network: canonical XML
  without object IDs; box: XML without UIds plus its connections); `add_member` with an identical definition is a
  no-op (different definition = `NAME_COLLISION`); `delete_*` of a missing target (network by `id`, member) is a
  no-op with a note; `rename_symbol` with `from` absent and `to` present is a no-op. `delete_network` by `index` is
  not idempotent by nature (documented; prefer `id`).
- **IDs**: new object IDs = max hex `ID` in the document + 1 (TIA writes sequential hex IDs; it only requires
  uniqueness; confirmed on real V21, which renumbers both on export). New UIds = max UId in the `FlgNet` + 1 (unique per network/compile unit
  as the Openness help requires); allocation order: box, operands, open connectors, wires.
- **Wiring** (`add_instruction`): inputs are driven by `Powerrail` (LAD only; joins the existing power-rail wire),
  an existing pin (joins the wire that pin already drives, i.e. a branch), a new operand (`Access` + `IdentCon`)
  or `OpenCon`; outputs of one pin share one wire. First wire end = source, as in every golden.
- **rename_symbol** is block-local: the top-level interface member plus every `Access`/`Instance` with
  `Scope="LocalVariable"` whose first `Component` matches, in all networks (LAD/FBD and SCL). Project-wide rename
  (SPEC §6.4) builds on this per block.
- **change_type** removes the informative `Sections` of the old type, the `Version` (unless given) and struct
  members when the new type is not `Struct`; start values are kept (validation does not check them yet).

## Validation (`xml::validate`, before any import)
Errors: `XML_MALFORMED` (independent parse with `roxmltree`), `ID_DUPLICATE`, `NAME_COLLISION` (interface,
case-insensitive, all sections share one namespace; struct members per level), `TYPE_MISSING`, `UID_INVALID`,
`UID_DUPLICATE` (definitions = every `UId` in the `FlgNet` except `NameCon`/`IdentCon`, which are references),
`WIRE_ARITY`, `WIRE_DANGLING` (`NameCon`→Part/Call, `IdentCon`→Access), `POWERRAIL_NOT_LAD`,
`POWERRAIL_NOT_SOURCE`, `PIN_MULTIPLY_DRIVEN`, `SYMBOL_UNKNOWN` (local symbol/instance not declared),
`TYPE_MISMATCH` (only where known: bit pins of `Contact, Coil, SCoil, RCoil, PContact, NContact` (`operand`,
`bit`), `PBox/NBox` (`bit`) - names from the goldens - and `Call` parameters with a `Type`, both sides elementary).
Warnings: `NO_ENGINEERING_VERSION`, `POWERRAIL_MULTIPLE`, `PART_UNCONNECTED`, `ACCESS_UNUSED`,
`ACCESS_WITHOUT_UID`.

## Tests
- `tests/xml_golden.rs`: all 68 real V21 exports: byte-exact round trip, canonical writer == TIA bytes, semantic
  round trip (IR of re-parsed output equal), typed view without unknown nodes, no validation errors.
- `tests/xml_ops.rs`: every op (incl. undo back to the original bytes, idempotence, refused edits leave the document
  unchanged, JSON ops, unknown nodes surviving edits), every validation code.
- `tests/xml_proptest.rs`: random edit sequences (15 op kinds) on goldens with injected unknown nodes: write→parse
  gives an equal tree and IR, ops are idempotent and never add validation errors, unknown nodes survive; a guard
  test checks that every op kind succeeds on the goldens.
- `tests/xml_ext_samples.rs` (ignored): `TIA_IR_EXT_XML_SAMPLES=<dir>` round trip + validation on local exports
  (never committed). Bin `xml-roundtrip <dir>` prints byte-exact / semantic / fail counts (paths only).

## Confirmed by real exports (2026-12-08)
A local set of 213 real V21 block exports from a customer project was checked. The files stay outside the
repository and are never named here. It contains 40 FB, 169 FC and 4 OB blocks, with 8,215 networks: 7,837 LAD,
170 empty LAD, 51 SCL and 157 STL. Results:
- All 213 round trip byte-exact and none has unmodelled nodes.
- **Empty LAD network** = `<NetworkSource />`. `add_network` without instructions now writes this shape, and
  `add_instruction` creates the `FlgNet` on demand (it used to write `<FlgNet><Parts /></FlgNet>`).
- **SCL network** = `StructuredText` with namespace `.../StructuredText/v4`, using `Token/@Text`, `Blank/@Num`,
  `NewLine/@Num`, `LineComment` (attrs `Inserted`, `NoClosingBracket`) with a `Text` child, and `Access Scope="Call"`
  wrapping `Instruction`/`CallInfo` with nested tokens, `Parameter`, `NamelessParameter`. In SCL, `Symbol` and
  `Component` also carry `UId`. `source_text()` now renders these recursively; it is readable text, not TIA's printer.
- **STL** = `StatementList` with namespace `.../StatementList/v5`. It is kept verbatim as `NetworkBody::Other`.
- **Member children**: the order `AttributeList`, `Comment`, `StartValue`, then nested `Member`/`Sections`
  matches the real files.
- **Bit-slice operands**: `Component SliceAccessModifier="x<n>"` on a DInt member, wired to a contact, compiles in
  TIA. Validation now types slice operands by the slice letter (`x` Bool, `b` Byte, `w` Word, `d` DWord). Before,
  this gave false `TYPE_MISMATCH` errors. Regression test: `slice_access_types_follow_the_slice`.

## Confirmed on real TIA V21 (ir-loop, 2026-12-08)
The structured edit path was run end to end on real TIA V21 (`tia-verify` bin `ir-loop`, cases `tests/ir/cases`,
`tests/fbd/cases`; facts and run ids in `docs/verified-facts.md`, "SimaticML IR edit loop"):
- Every op kind passes at least once: edit → validate → `blocks.import_xml` (overwrite) → compile with 0 errors →
  re-export equal to the edited document modulo three normalisation rules learned from TIA: object `ID`s renumbered
  in document order, `FlgNet` `UId`s renumbered, `Accessibility="Public"` filled in for new Input/Output members.
  So new object IDs (max + 1) and new UIds (max + 1) are accepted as they are (formerly [VERIFY]).
- Unmodelled content survives: an STL network (`NetworkBody::Other`) comes back unchanged after edits around it.
- Validation refuses undeclared symbols and bit-pin type mismatches before anything reaches TIA.
- **FBD** networks built through the IR import, compile and re-export unchanged for `A`, `O`, assignment (`Coil`),
  `SCoil`, `RCoil`, `Move`, `Gt`, `Add`, `TON`, `CTU`, FB call (instance DB), FC call; goldens in
  `tests/golden/fbd/`, page `docs/fbd-instructions.md`. FBD rules learned: `en` of `Move`/calls must be wired
  (`OpenCon` is fine); a Bool box output to an operand is re-exported as an assignment `Coil`.
- **DB / UDT views**: real exports of a global DB, an instance DB and a UDT (`tests/golden/views/`) round trip
  byte-exact with the canonical writer, have no unmodelled nodes and no validation errors (formerly [VERIFY]).

## Open
- Ops on DB/UDT documents (start values of a global DB, UDT members) are not run through TIA yet; the import of
  UDT documents needs a worker method for `PlcTypeComposition.Import`.
- V19 (and V20) runs of the loop.
