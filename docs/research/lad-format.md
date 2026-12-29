# LAD / FBD formats in TIA Portal V21 (research)

Research date: 2026-12-08. Installed: TIA Portal V21 (build 2100.0.121.1). TIA was **not** started; everything
below comes from files on disk. All descriptions are our own paraphrase; identifiers (element, attribute,
keyword, instruction and pin names) are quoted as identifiers only. Examples marked *illustrative* were
written by us from the documented rules; they are not copies of Siemens examples and must be checked
against a real export before any code depends on them.

Source keys used here and in `docs/verified-facts.md` ("LAD formats (research)"):

| Key | Location |
|---|---|
| **XSD:LADFBD** etc. | `C:\Program Files\Siemens\Automation\Portal V21\PublicAPI\V21\Schemas\SW.PlcBlocks.LADFBD_v5.xsd`, `SW.PlcBlocks.CompileUnitCommon_v5.xsd`, `SW.PlcBlocks.Access_v5.xsd`, `SW.Common_v3.xsd`, `SW.InterfaceSections_v5.xsd`, `SW.PlcBlocks.Graph_v6.xsd` |
| **H-SD-LAD** | Help `Help\en-US\ProgBlocksenUS.zip`, topic "Representation of LAD program code in SIMATIC SD format" |
| **H-SD-FBD** | same zip, topic "Representation of FBD program code in SIMATIC SD format" |
| **H-SD-EXP** | same zip, topic "Exporting and importing blocks in SIMATIC SD format" |
| **H-SD-MIX** | same zip, topic "Exporting blocks in SIMATIC SD format with mixed programming languages" |
| **H-KW** | `Help\en-US\ProgPLCBasicsenUS.zip`, topic "Keywords and reserved identifiers" |
| **H-OPN-BC** | `Help\en-US\TIAPortalOpennessenUS.zip`, topic "Behaviour changes" (XML examples are PNG screenshots in the zip's `images` folder) |
| **H-VCI** | `Help\en-US\ProgVersionControlInterfaceenUS.zip`, topics "Overview of export formats", "Basics of synchronization" |
| **H-RM** | `Help\en-US\ReadMeSTEP734enUS.zip`, topic "Notes on the SIMATIC SD format"; `Help\en-US\PENewsenUS.zip` topic "SIMATIC STEP 7" (what's new) |
| **H-LAD-INSTR** | `Help\en-US\ProgKOP2MenUS.zip` (LAD instruction reference S7-1200/1500), parameter tables |
| **LIB** | `Portal V21\Lib\{Base,External,Safety,Technology}\Combining\content.xml` (instruction palette of the system libraries) |
| **DLL** | UTF-16 / metadata strings in `Portal V21\Bin\Siemens.Simatic.Lang.Openness.Internal.dll`, `Siemens.Simatic.Lang.PLInterface.dll` |
| **ODK** | `Help\en-US\ODKWCCPenUS.zip` "Structure of the XML data" and `C:\Program Files\Siemens\Automation\WinCCUnified\bin\_config\SIM_ProDiagCodeViewerGraphDetails.xml` (a *different* XML dialect, corroboration only) |

---

## (i) SimaticML LAD/FBD structure derived from the XSDs

### What the XSDs cover and what they do not

- The LAD/FBD network schema is `SW.PlcBlocks.LADFBD_v5.xsd`. It includes `CompileUnitCommon_v5` -> `Access_v5`
  -> `Common_v3`. The GRAPH schema (`Graph_v6`) includes the same LAD/FBD schema (FlgNet is reused for
  GRAPH transitions/interlocks).
- **None of the shipped XSDs declares a `targetNamespace`.** The namespace used for the `FlgNet` element in
  real documents is not in the XSDs. The string `http://www.siemens.com/automation/Openness/SW/NetworkSource/FlgNet/v5`
  (and `/v1`) is present in `Siemens.Simatic.Lang.Openness.Internal.dll` (DLL), next to
  `.../NetworkSource/Graph/v6`, `.../StatementList/v5`, `.../StructuredText/v4`. That the V21 exporter writes
  exactly `.../FlgNet/v5` on `<FlgNet>` is **likely but must be confirmed by a real export**.
- The outer document (`Document`, `Engineering`, `SW.Blocks.OB/FB/FC`, `AttributeList`, `ObjectList`,
  `SW.Blocks.CompileUnit`, `NetworkSource`, `ProgrammingLanguage`, `MultilingualText` for titles/comments) is
  **not** described by any shipped XSD. Its exact shape must come from real exports (we have none yet for LAD).

### Element tree of a network (`FlgNet_T`)

```
FlgNet
  Labels?            (sequence of LabelDeclaration)
  Parts              (choice, 0..n, any order: Access | Part | Call)
  Wires?             (sequence, 1..n Wire)
```

| Element | Content model | Attributes (req = required) | Notes |
|---|---|---|---|
| `FlgNet` | `Labels?`, `Parts`, `Wires?` | none | `Parts` is mandatory (may be empty). |
| `Labels` | 0..n `LabelDeclaration` | none | |
| `LabelDeclaration` | `IntegerAttribute?`, `Label`, comments, optional `Token` | `UId` (int, optional) | from CompileUnitCommon_v5 |
| `Parts` | choice 0..n of `Access`, `Part`, `Call` | none | order not constrained by the XSD; help (H-OPN-BC) says export sorts LAD/FBD elements in code-generation order "where possible" and that wire/reference order is not reliable |
| `Part` | optional choice (`Equation` \| `Instance`), then `PartSequence_G` | `Name` (req, string, minLength 1), `UId` (req, int), `Version` (optional, pattern digits with up to 3 dots), `DisabledENO` (bool, default false) | `Name` type is `SimaticName_TP` = plain `xs:string`: **instruction names are not enumerated** |
| `Equation` | text | none | only for the Calculate box (annotation) |
| `Instance` | 1..n of (`Component` \| `AbsoluteOffset` \| `Token` \| `Address`) + comments | `Scope` (req, `Scope_TE`), `UId` (optional) | instance of a timer/counter/FB; `Token` not used in LAD/FBD (annotation) |
| `Call` | `CallInfo`, then `PartSequence_G` | `UId` (req, int) | call of a user block |
| `CallInfo` | choice 0..n of `IntegerAttribute`, `DateAttribute`, `Instance`, `NamelessParameter`, `Token`/comments, `Parameter` | `Name` (optional), `BlockType` (req: `DB FB FC OB UDT FBT FCT`), `UId` (optional) | the Access XSD annotates CallInfo "not for LAD/FBD" *inside Access*; in LAD/FBD it appears under `Call` (confirmed by H-OPN-BC screenshot) |
| `Parameter` (in CallInfo) | optional attrs elements + `Access_G` | `Name` (req), `Section` (`None Input Return Output InOut Static Temp Constant Base`), `Type` (free string), `TemplateReference`, `Informative`, `UId` | in LAD calls the parameters are declared empty and wired via `NameCon` (H-OPN-BC) |
| `PartSequence_G` | `TemplateValue*`, `AutomaticTyped*`, `Invisible*`, `Negated*`, `Comment?` (this order) | | shared by `Part` and `Call` |
| `TemplateValue` | text (the value) | `Name` (req, free), `Type` (req enum: `Cardinality`, `Type`, `Operation`), `UId` | e.g. cardinality of ADD inputs, value type, comparison operation |
| `AutomaticTyped` | empty | `Name` (optional) | template parameter chosen automatically |
| `Invisible` | empty | `Name` (optional) | hidden pin |
| `Negated` | empty | `Name` (optional) | negated pin (pin name free string) |
| `Comment` | `IntegerAttribute?`, `MultiLanguageText*` | `Inserted`, `Informative`, `UId` | Common_v3: in LAD/FBD comments are only allowed on parts |
| `Wires` | 1..n `Wire` | none | |
| `Wire` | choice 1..n of `Powerrail`, `NameCon`, `IdentCon`, `Openbranch`, `OpenCon` | `UId` (req, int) | the XSD does not say which endpoint is the source; by convention the first child is the driver (seen in the H-OPN-BC screenshot) - **to confirm** |
| `Powerrail` | empty | none | left power rail (LAD) |
| `Openbranch` | empty | none | open branch end |
| `NameCon` | empty | `UId` (req: UId of the Part/Call), `Name` (req, `PinName_TE` = free string) | **pin names are not enumerated** |
| `IdentCon` | empty | `UId` (req: UId of an `Access`) | connects an operand |
| `OpenCon` | empty | `UId` (req) | open (unconnected) connector |

`GateName_TE` is declared in the LAD/FBD XSD (free string) but not referenced.

### Operand `Access` (`Access_T`, from Access_v5)

| Item | Definition |
|---|---|
| `Access/@Scope` (required) | enum `Scope_TE`: `Undef`, `GlobalConstant`, `LocalConstant`, `GlobalVariable`, `LocalVariable`, `Instruction`, `Label`, `TypedConstant`, `AddressConstant`, `LiteralConstant`, `AlarmConstant`, `Address`, `Statusword`, `Expression`, `Unnamed`, `Call`, `CallWithType`, `UserType`, `SystemType`, `Reference`, `PredefinedVariable`, `NamedValueConstant` |
| `Access/@UId` | int, optional in the XSD (needed in practice to be referenced by `IdentCon`) |
| child (exactly one) | `Label`, `Constant`, `CallInfo`, `Instruction` (annotated not for LAD/FBD), `Indirect` (STL), `Statusword`, `PredefinedVariable` (SCL), `Expression` (SCL), `Symbol`, `Address`, `DataType`, `Reference` |
| `IntegerAttribute` (NumBLs) | annotated "not for LAD/FBD" |
| `Symbol` | choice 1..n of `Component`, `Address`, `AbsoluteOffset`, `Token`, `Access`, comments; attrs `UId`, `Scope` |
| `Component` | attrs `Name` (req), `SliceAccessModifier` (pattern `[xbwdXBWD]\d+` or `undef`), `SimpleAccessModifier` (`None` or `Periphery`/`QualityInformation` list), `AccessModifier` (`None Array Reference ReferenceToArray`), `UId`; children `Access` for array indices, `BooleanAttribute` |
| `Constant` | `ConstantType?`, `ConstantValue?`, `StringAttribute` 0..2 (Format/FormatFlags, informative), `BooleanAttribute` 0..2; attrs `Name`, `Scope` (free string), `UId` |
| `Address` | attrs `Area` (req: `None PeripheryInput PeripheryOutput Input Output Memory FB FC DB DI Timer Counter Local`), `Type`, `BlockNumber`, `BitOffset` (byte*8+bit), `Informative`, `UId` |
| `AbsoluteOffset` | `BitOffset` (req), `Type` (req) |
| `Statusword/@Combination` | `BR OV OS EQ NE GT LT GE LE UO NU STW` (S7-300/400 only) |
| `Format_TE` (informative) | `Real Bin DecSigned DecUnsigned Pointer CharSequence DecSequence Hex S5Count Time Date TimeOfDay S5Time Bool Oct Bcd DateAndTime String Any Number Char HexSequence` |

### What the XSDs do NOT fix (must come from real exports / experiments)

1. The set of valid `Part/@Name` values (instruction names) and their case.
2. The pin names used in `NameCon/@Name` per instruction (`in`, `out`, `operand`, `IN`, `PT`, `en`, `eno`, ...).
3. Which instructions need `Version`, `Instance`, `TemplateValue` (names and values), `Negated`.
4. Wire direction/ordering rules, branch representation (how `Openbranch` / multiple `NameCon` in one wire model parallel branches).
5. The namespace on `FlgNet` and the full outer document structure (`SW.Blocks.CompileUnit` / `NetworkSource` / `ProgrammingLanguage` values `LAD`, `FBD`, `F_LAD`, ...).
6. UId numbering rules: H-OPN-BC only says UIds must be unique inside a compile unit and are pure keys.

### Rules stated in the Openness help (H-OPN-BC), paraphrased

- UIds of parts, accesses, wires, statements, CallInfo and operands must be unique per compile unit; they carry no meaning beyond identity.
- Instruction `Version` may be omitted (the PLC's selected version is used); some LAD/FBD elements are unversioned and must be imported without `Version`.
- `DisabledENO` is only importable on PLCs supporting it (S7-1200/1500).
- EN/ENO usage of boxes is derived by the importer from element and wiring; IEC timer/counter boxes may show differences.
- Template operations and parameter names are matched case-insensitively and normalized on import (example given: an `Eq` operation value is corrected to `EQ`, a parameter `iN1` to `IN1`).
- On export LAD/FBD elements are sorted in code-generation order where possible; in rare cases an export is not re-importable.
- Instances are only importable where the instruction/block supports them.

---

## (ii) Real example sources found on this machine

| # | Path | What it shows | Value |
|---|---|---|---|
| 1 | `TIAPortalOpennessenUS.zip` -> `images\98933224459_DV_resource.Stream@PNG-en-US.png` (topic "Behaviour changes") | A complete small `FlgNet`: `Parts` with an `Access Scope="AlarmConstant"` and a `Call` (`CallInfo Name BlockType="FB"`, `Instance Scope="GlobalVariable"` with `Component`, `Parameter Name Section="Input" Type`), `Wires` with `Wire`: `Powerrail` -> `NameCon Name="en"`, and `IdentCon` -> `NameCon Name="Input_1"` | **Only real LAD XML in the install.** Confirms `Powerrail`, `NameCon`, `IdentCon`, pin name `en` on a call box, block parameters wired by name |
| 2 | same zip, `images\98756482315_...png` | `Part Name="Add"` with `DisabledENO`, `TemplateValue Name="Card" Type="Cardinality"` = 2 and `TemplateValue Name="SrcType" Type="Type"` = Int | Confirms `Add` spelling and two template names |
| 3 | same zip, `images\98756534027_...png` | Two `Part Name="MIN"`, one with `Version="1.0"`, template names `card` / `value_type` | Shows that names/case of templates differ per instruction (`Card`/`SrcType` vs `card`/`value_type`) - do not guess |
| 4 | same zip, `images\98756572683_...png`, `98756417803`, `98756520971` | `Access` examples for `LiteralConstant`, `TypedConstant`, `GlobalConstant`, `LocalConstant`, `AddressConstant`, `AlarmConstant`, `Address` (`Area="Memory" Type="Word" BitOffset`), `LocalVariable` with `Symbol`/`Component`/`AbsoluteOffset` | Operand encoding (shared by all languages) |
| 5 | same zip, `images\98933263115_...png` (STL) | `Instruction Name="CompType"` with `TemplateValue Type="Operation"` value `Eq` and parameter `iN1` (the case-normalization example) | Shows `Operation` template usage |
| 6 | `ProgBlocksenUS.zip` topic "Representation of LAD program code in SIMATIC SD format" (+ 2 PNG pictures of the LAD network) | Full LAD SD example of an FB (pragma, interface, one network with contact + coil), and a branch example with 4 rungs / 2 branch wires using `Contact`, `Coil`, `Not()`, `I_Contact` | **Primary source for the SD LAD grammar** |
| 7 | `ProgBlocksenUS.zip` topic "Representation of FBD program code in SIMATIC SD format" | Side-by-side FBD vs LAD SD for: AND of two inputs, TON with instance DB and `S7_Templates`, AND/OR with negation and a branch wire, `I_Coil` | Confirms `A(...)`, `O(...)`, `NOT`, pin names `in2`, `pt`, `et`, the `=>` output assignment, template pragma |
| 8 | `ProgBlocksenUS.zip` topics "Exporting and importing blocks in SIMATIC SD format" and "... with mixed programming languages" | Pragma keys, block skeletons for OB/FB/DB/UDT, empty FBD network skeleton, per-network `S7_Language` pragma, `.s7res` YAML-like comments file | File-level structure |
| 9 | `ProgPLCBasicsenUS.zip` "Keywords and reserved identifiers" | `NETWORK`, `END_NETWORK`, `RUNG`, `END_RUNG`, `WIRE`, `END_WIRE` are reserved | Grammar keywords |
| 10 | `Portal V21\Lib\Base\Combining\src\Multi Core\MutexResult\1.0.0\MutexResult_D1_V1_0_0.s7dcl` | The only `.s7dcl` file on disk: a named-value type (`{S7LibMode;}`, `TYPE ... : WORD (...)`) | Not LAD; shows a library-mode pragma only |
| 11 | `Lib\{Base,Safety}\Combining\content.xml` | LAD/FBD palette entries (`CommandID="IECPL.FLG.InsertBox"`, `ArgumentKey="elemData.ElementId"`) with editor element ids such as `LADContact`, `LADNegContact`, `Coil`, `CoilS`, `CoilR`, `NegCoil`, `PContact`, `NContact`, `PCoil`, `NCoil`, `PBox`, `NBox`, `SR`, `RS`, `CoilTON`, `Compare==`, `MOVE`, `ADD`, `CALC`, `LogicAnd`, `LogicOr` | Editor ids, **not** SimaticML names (e.g. palette `ADD` vs XML `Add` in source 2) |
| 12 | `Bin\Siemens.Simatic.Lang.PLInterface.dll` metadata strings | Internal identifiers `SCoil`, `RCoil`, `NCoil`, `PCoil`, `PContact`, `NContact`, `PBox`, `NBox`, `Sr`, `Rs`, `Eq`, `Ne`, `Gt`, `Ge`, `Lt`, `Le`, `CTU`, `CTD`, `CTUD`, `TP`, `Calc`, `Mul`, `Div`, `Not` | Hints only (internal code identifiers; not proof of XML names) |
| 13 | ODK (WinCC Professional) "Structure of the XML data" and WinCC Unified `SIM_ProDiagCodeViewerGraphDetails.xml` | A different viewer XML (`PlcViewerClient`, `FlgNet`, `Part Gate="A"/"O"/"IlCoil"/"TrCoil"`, `PCon PinName="in"/"in1".."in10"/"out"`) | Corroborates lowercase pin naming `in`, `in1..n`, `out` internally; **not SimaticML** |

Not found anywhere on disk: any SimaticML LAD/FBD `.xml` export file, any LAD `.s7dcl`, any shipped global
library (`.al21`/`.zal21`) with user LAD blocks. The Openness help shows XML only as screenshots.

---

## (iii) SIMATIC SD (`.s7dcl`) LAD/FBD grammar facts (paraphrased)

File set: an SD export writes `<name>.s7dcl` (code) and `<name>.s7res` (multilingual texts keyed by MLC ids,
only if such texts exist) (H-SD-EXP, H-VCI). V21 supports SD for LAD, F-LAD, FBD, F-FBD, SCL and mixed
blocks, DBs, UDTs; STL is not supported (blocks containing STL networks fail to export); GRAPH stays XML only
(H-SD-MIX, H-VCI). LAD blocks created before V20 Update 4 must be regenerated because the format changed (H-SD-EXP).

File structure (H-SD-EXP):
1. Block pragma in braces: `S7_Optimized`, `S7_PreferredLanguage` (`LAD`/`FBD`) or `S7_EditorMode` (`SCL`), `S7_Version` (`"0.1"`) are always written; other attributes only if non-default (e.g. `S7_BlockNumber` when manually numbered).
2. Block keyword + quoted name: `ORGANIZATION_BLOCK`, `FUNCTION_BLOCK`, `FUNCTION`, `DATA_BLOCK`, `TYPE`. No block number in the header. OB type is lost on SD export (re-import gives a cycle OB with a free number) - known limitation (H-SD-EXP, H-RM).
3. Interface sections like SCL (`VAR_INPUT ... END_VAR`, etc.); defaults omitted; member pragmas such as `S7_Access`, `S7_Visibility`.
4. One block per network: an optional language pragma `{ S7_Language := "LAD" | "FBD" | "SCL" }` then `NETWORK ... END_NETWORK`. No network numbers.
5. Block end keyword (`END_ORGANIZATION_BLOCK`, `END_FUNCTION_BLOCK`, ...).

LAD rung grammar (H-SD-LAD):
- LAD text is "based on SCL" plus the rung keywords `RUNG` / `END_RUNG` (reserved; `WIRE`/`END_WIRE` are reserved too, H-KW).
- Each rung starts with `RUNG <origin>`. Origin `wire#powerrail` = the left power rail. A rung that starts at a branch point uses `wire#<id>`; ids are generated on export as `w1`, `w2`, ... in order of appearance (letters/digits/symbols allowed).
- Elements of a rung are listed top-to-bottom in the same order as left-to-right in the editor.
- A rung that ends by joining another rung ends with `END_RUNG wire#<id>`; otherwise plain `END_RUNG`. (The prose of H-SD-LAD writes `END_RUNG wire#1`, the examples use `wire#w2`: treat the prose as a typo, verify.)
- A branch point inside a rung is written as a bare `wire#<id>` line between elements.
- Boxes are listed in the rung connected to their EN (or IN) input.
- Element syntax: `Contact( <operand> )`, `Coil( <operand> )`, `Not()`, `I_Contact( <operand> )`, `I_Coil( <operand> )`.
  Box/instance syntax: `<instance>.TON( pt := <operand>, et => <operand> )` with `:=` for inputs and `=>` for outputs, preceded by a template pragma line `{ S7_Templates := "time_type := Time" }`.
- An empty LAD network is `RUNG wire#powerrail` / `END_RUNG` (real export provided by the orchestrator; matches the rules).

FBD (H-SD-FBD): same keywords; no power rail, so a rung starts with its first operand (`RUNG #a`) or is empty (`RUNG` / `END_RUNG` in the skeleton). Logic gates are written as calls: `A( in2 := ... )` (AND), `O( in2 := ... )` (OR), `NOT` prefix for a negated gate output and `NOT <operand>` for a negated input; a branch result is consumed as `wire#w1`.

*Illustrative* LAD SD network written by us from the rules above (tag names invented, not a Siemens example; must be round-tripped through real TIA before use as a fixture):

```
{ S7_Language := "LAD" }
NETWORK
    RUNG wire#powerrail
        Contact( #Start )
        wire#w1
        Coil( #Motor )
    END_RUNG
    RUNG wire#powerrail
        Contact( #Motor )
    END_RUNG wire#w1
END_NETWORK
```

---

## (iv) Instruction and pin names: confirmed vs unknown

### Confirmed by an installed source

| Name | Context | Source |
|---|---|---|
| `Powerrail`, `Openbranch`, `NameCon`, `IdentCon`, `OpenCon`, `Wire`, `Wires`, `Parts`, `Part`, `Access`, `Call`, `CallInfo`, `TemplateValue`, `AutomaticTyped`, `Invisible`, `Negated`, `Equation`, `Instance` | SimaticML elements | XSD:LADFBD, XSD:Access |
| `TemplateValue/@Type` = `Cardinality` / `Type` / `Operation` | SimaticML | XSD:Access |
| `Part Name="Add"` with templates `Card` (Cardinality) and `SrcType` (Type) | SimaticML | H-OPN-BC screenshot |
| `Part Name="MIN"` with templates `card`, `value_type`, optional `Version="1.0"` | SimaticML | H-OPN-BC screenshot |
| pin `en` on a `Call` (block call box), block parameter names as pins (`Input_1`) | SimaticML `NameCon/@Name` | H-OPN-BC screenshot |
| `Powerrail` as wire source to `en` | SimaticML | H-OPN-BC screenshot |
| `Contact`, `Coil`, `Not`, `I_Contact`, `I_Coil` | SD LAD | H-SD-LAD, H-SD-FBD |
| `A`, `O`, `NOT`, pin `in2` | SD FBD | H-SD-FBD |
| `TON` call on an instance, pins `pt` (input) and `et` (output), template `time_type` = `Time` | SD LAD/FBD | H-SD-FBD |
| `RUNG`, `END_RUNG`, `NETWORK`, `END_NETWORK`, `WIRE`, `END_WIRE`, `wire#powerrail`, `wire#w<n>` | SD keywords | H-SD-LAD, H-KW |
| `S7_Optimized`, `S7_PreferredLanguage`, `S7_EditorMode`, `S7_Version`, `S7_BlockNumber`, `S7_Language`, `S7_Templates` | SD pragmas | H-SD-EXP, H-SD-MIX, H-SD-FBD |
| UI parameter names (documentation, upper case): TON/TOF/TP `IN PT Q ET`; TONR `IN R PT Q ET`; CTU `CU R PV Q CV`; CTD `CD LD PV Q CV`; CTUD `CU CD R LD PV QU QD CV`; SR `S R1 Q`; RS `R S1 Q`; P_TRIG `CLK Q`; R_TRIG `EN CLK ENO Q`; ADD/MIN/CALCULATE `EN IN1 IN2 INn OUT ENO`; MOVE `EN IN OUT1 ENO`; CONVERT `EN IN OUT ENO`; IN_RANGE `MIN VAL MAX` | Instruction reference, not serialization | H-LAD-INSTR |

### UNKNOWN (must be discovered by real-TIA experiments)

- SimaticML `Part/@Name` for: normally open/closed contact (`Contact` + `Negated`?), coil, set/reset coil (`SCoil`/`RCoil`?), negated coil, edge contacts/coils (`PContact`, `NContact`, `PCoil`, `NCoil`), `P_TRIG`/`N_TRIG` (`PBox`/`NBox`?), `SR`/`RS` (`Sr`/`Rs`?), comparators (`Eq`, `Ne`, `Gt`, `Ge`, `Lt`, `Le`? or one compare part with an `Operation` template?), `Move`, `Sub`/`Mul`/`Div`, `TON`/`TOF`/`TP`/`TONR`, `CTU`/`CTD`/`CTUD`, `Calc`, jumps/labels, `Not`, `R_TRIG`/`F_TRIG`.
  The DLL (source 12) and palette (source 11) give candidate spellings only.
- SimaticML `NameCon/@Name` pins of contacts/coils (`in`, `out`, `operand`?), of boxes (`en`/`eno` case, `in1`/`in2`/`out`, `IN`/`PT`/`Q`/`ET` vs lower case). Note: SD uses lower case (`pt`, `et`, `in2`) while the reference uses upper case; the import normalizes case (H-OPN-BC), the export case is unknown.
- Which instructions carry `Version` and `Instance`, template names/values for each instruction (only `Add`, `MIN`, `TON` partially known), whether `DisabledENO` is always written.
- How parallel branches/OR are encoded in XML (several `NameCon` in one `Wire`? `Openbranch`?).
- The outer SimaticML document for a LAD block and the `FlgNet` namespace written by V21.
- SD: meaning of `I_Contact` / `I_Coil` (probably the negated variants), syntax for set/reset coils, edges, comparators, MOVE/ADD boxes, SR/RS, block calls, ENO usage, `S7_Templates` for other instructions; `.s7res` structure details.

### Most promising real-TIA experiments (for the orchestrator)

1. **SD -> TIA -> SimaticML round trip (best):** write small `.s7dcl` files with the documented constructs (`Contact`, `Coil`, `Not()`, `I_Contact`, branches, `TON` with `S7_Templates`), import with `PlcBlockComposition.ImportFromDocuments`, then export the same blocks with `PlcBlock.Export` (SimaticML) and `ExportAsDocuments` (SD). This yields real, paired XML + SD for each construct and validates the grammar.
2. **Default `Main` OB** of a freshly created project (LAD by default, as the orchestrator's empty-OB export shows): export as SimaticML to get the real outer document and the empty-network shape.
3. **Undocumented instructions:** build a block in SD with SCL-like call syntax for boxes (e.g. `MOVE`, `ADD`, comparators) and read back the TIA error/result messages; anything the importer rejects stays UNKNOWN until a human draws the network once in the editor (dialog-free alternative: none found).
4. **Existing real projects on this machine** (read-only copies only; customer/licensed content must never be committed or quoted): the user's local projects under `Documents\Automation` (not named here), and the generated fixture `tmp\diag-lad\Sample\Sample.ap21`. Exporting their LAD blocks would give many real instruction/pin names at once; derived fixtures must be re-authored synthetically.
5. **Shipped libraries:** `Lib\{Base,External,Safety,Technology}\Combining\*.as21` + `content.xml` are the instruction catalogs of the system libraries (instruction/library blocks, mostly system/know-how protected); `Lib\Sys\*` are HMI libraries; `Lib\Devices\DevicesLib\DevicesLib.as20` is hardware. **None is a promising source of user LAD networks**; no `.al21`/`.zal21` global library is shipped.
