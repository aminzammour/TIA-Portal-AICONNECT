# Version matrix

Built from SPEC 3.2. The V21 column holds the results of the documentation check from 2026-12-08 (details and sources in `docs/verified-facts.md`). V19 and V20 are not installed, so those columns are `unknown — not installed` (V20 facts quoted in the V21 readme as the "old" state are noted in brackets for reference, still unverified on a real V20).

Nothing in this table is a T3 result yet: "docs" = confirmed against installed documentation / XML docs / registry only.

| Topic | V19 | V20 | V21 (installed, 2100.0.121.1) |
|---|---|---|---|
| Openness assemblies | unknown — not installed | unknown — not installed [readme: `Siemens.Engineering.dll` + `Siemens.Engineering.Hmi.dll`] | modular (docs): Base, Step7, Safety, SafetyValidation, WinCC (+WinCC.Extension), WinCCUnified, TeamcenterGateway, Startdrive, Dcc, Sinumerik, Sivarc, Testsuite, ScadaExporter, CFC, SafeKinematics; installed here: Base, Step7, Safety, SafetyValidation, WinCC, WinCC.Extension, WinCCUnified, TeamcenterGateway |
| Target framework | unknown — not installed | unknown — not installed | .NET Framework 4.8 only (docs) |
| Install path | unknown — not installed | unknown — not installed [readme: `...\Portal V20\PublicAPI\V20\`] | `...\Portal V21\PublicAPI\V21\net48\` (docs + FS) |
| Registry (assembly) | unknown — not installed | unknown — not installed [readme: `Openness\20.0\PublicAPI\20.0.0.0\`] | `Openness\21.0\PublicAPI\21.0.0.0\net48\` with `AssemblyVersion`, `PublicKeyToken`, `Siemens.Engineering.Base`; `Openness\21.0\PortalVersion` (docs + REG) |
| Firewall access | unknown — not installed | unknown — not installed [readme: `Openness\20.0\Whitelist\`] | `Openness\AllowList\`, version-independent, created on first approval (docs) |
| Strong-name token | unknown — not installed | unknown — not installed [readme: `d29ec89bac048f84` Openness, `65b871d8372d6a8f` Add-Ins] | `29bfe5fdf4ba5d3b` (docs + REG) |
| Old API versions shipped | unknown — not installed | unknown — not installed | none: only API V21 (docs) |
| Threading | unknown — not installed | unknown — not installed | not thread-safe; STA-created portal must be used on the same thread; MTA recommended for multithreading (docs) |
| Text code format | unknown — not installed | unknown — not installed | SimaticML (LAD, FBD, GRAPH, SCL, STL; import V18..V21, export V21); external sources (SCL/STL/DB/UDT, ASCII); SIMATIC SD "documents" `.s7dcl` for LAD, F-LAD, FBD, F-FBD, SCL, mixed, DB, UDT, PLC documents (docs) |
| Compile diagnostics | unknown — not installed | unknown — not installed | `CompilerResultMessage`: Path, DateTime, State, Description, counts, nested Messages; **no line number** (docs) |
| Hardware catalog search | unknown — not installed | unknown — not installed | `TiaPortal.HardwareCatalog.Find(...)` (docs) |
| AML / CAx | unknown — not installed | unknown — not installed | `CaxProvider` Export/Import with `TransferResult` (docs) |
| API additions | unknown — not installed | unknown — not installed | confirmed (docs): DB snapshots (`ValueService`, online only), write protection (`PlcBlockWriteProtectionProvider`), rename via `Name`, multilingual comments, block attributes, per-device-item tags (`PlcTagProvider.GetLinkedTags`), F-activation / F-BaseID, communication connections, CiR, S7-1200 G2 parameters, `OpenWithUpgrade` |
| Reworked APIs | unknown — not installed | unknown — not installed | 22 member changes + 34 renamed-enum types + `ProgrammingLanguage.ST` (docs; see `docs/research/v21-reworked-apis.md`) |
| V21.1 features (HWD YAML, structural DB change with value retention) | n/a | n/a | HWD YAML: not present in this V21.0 install (no Yaml/Hwd members), so `unsupported` on V21.0. Structural DB change with value retention: not checked. V21.1: unknown |
| T3 run | none | none | none yet |
