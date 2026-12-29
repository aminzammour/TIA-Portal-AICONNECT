# Legal open questions (owner decides — do not guess)

1. Repository license: decided 2026-12-29 by the owner, Apache-2.0 (`LICENSE`, `NOTICE`).
2. Is distributing a compiled worker (`Worker.V21.exe`) that references, but does not contain, Siemens Openness assemblies allowed under the TIA Portal / Openness license terms?
3. May short identifiers taken from `Siemens.Engineering*.xml` (type and member names) be committed in the coverage ledger (`coverage/<version>.json`)? Working assumption: yes, member names are interface facts, not documentation text; no doc text is copied. Owner to confirm.
4. May normalized golden exports produced by our own fixture projects (SimaticML XML) be committed under `tests/golden/`? Working assumption: yes, they are generated from our own content.
5. Portable release (`scripts/package.ps1`, ADR-0017): the zip ships our compiled `Worker.V21.exe`,
   `Tia.Worker.V21.Handlers.dll` (built against, and referencing by name and public key token, the Openness
   assemblies) and `Worker.V21.SimHost.exe` (built against the S7-PLCSIM Advanced runtime API). No Siemens file is
   shipped (guarded by `guard-siemens-binaries.ps1 -Path`). Open: does question 2 also cover handing this zip to
   third parties (customers, colleagues) outside the owner's organization, and does the PLCSIM Advanced API license
   allow distributing a program compiled against it? Until the owner decides, the package is for internal use.
6. The package also ships `scripts/openness-allowlist.ps1`, which writes the documented Openness AllowList registry
   entries for our own worker when an administrator runs it (ADR-0009). Owner to confirm that shipping such a
   helper to end users is acceptable (it never runs automatically; `tia-mcp setup` only prints the command).
7. Navigating the TIA editor to a specific network/line (as the cross-reference "go to" does) is not in the
   public Openness API (V21 inventory: only `ShowInEditor`/`ShowHwEditor`). Reaching TIA's internal navigation
   would require discovering non-public assemblies/types, i.e. decompiling or reverse engineering TIA Portal.
   Siemens Digital Industries product software terms state the customer shall not reverse engineer, decompile
   or reproduce the supplies (to the extent mandatory law permits such a restriction); Siemens DI Software EULA
   7.0/8.0 likewise forbid reverse engineering and attempts to discover source code. The TIA Portal license text
   itself was not found on the dev machine. Decision (2026-12-09): NOT implemented; use public-API alternatives
   (report changed networks in results; optional visible marker). Revisit only with written Siemens approval or
   a future public API (feature request to Siemens).
