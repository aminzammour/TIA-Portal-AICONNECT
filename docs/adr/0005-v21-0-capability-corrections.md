# ADR-0005 — Capability corrections for V21.0 vs SPEC

Date: 2026-12-08. Status: accepted.

1. `hw.hwd_yaml`: no HWD YAML API in the installed V21.0 assemblies ⇒ `unsupported` (reason "V21.1+"), AC-064 HWD part is N/A on V21.0.
2. `db.snapshot` (`ValueService.CreateSnapshot`, load snapshot/start values) requires an **online** PLC ⇒ tested at T4 (PLCSIM), not T3.
3. SIMATIC SD = Openness "documents" (`.s7dcl`, `ExportAsDocuments` / `ImportFromDocuments`) for LAD/FBD/SCL/DB/UDT (incl. F-variants); GRAPH and STL not covered ⇒ capability per language.
4. Openness has no PLCSIM control API; PLCSIM (non-Advanced) start/stop is out of reach via Openness. `tia_plcsim` relies on PLCSIM Advanced API if present, otherwise `UNSUPPORTED_BY_API`.
5. Never call `TiaPortalProcess.Dispose()` / close on an attached instance (it closes the user's TIA); attach is opt-in and warned (cached PLC credentials).