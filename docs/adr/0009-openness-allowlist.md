# ADR-0009 - Openness AllowList entries written by tia-mcp (no prompt clicking)

Date: 2026-12-08. Status: accepted (owner asked to avoid approving the Openness prompt every time).

## Context
TIA Portal asks for Openness access approval per executable. "Yes" allows one session only; "Yes to all" creates a persistent entry under `HKLM\SOFTWARE\Siemens\Automation\Openness\AllowList\<exe>\Entry[ (n)]` with `Path`, `DateModified` (UTC, `yyyy/MM/dd HH:mm:ss.fff`) and `FileHash` (Base64 SHA-256). Verified on this machine by reading the entries TIA wrote and recomputing them byte-exactly (2026-12-08).

## Decision
- tia-mcp never clicks or auto-answers the approval dialog (that would defeat a security control).
- `scripts/openness-allowlist.ps1` writes the documented AllowList entries for our own executables (installed worker host, fixture tool), skipping entries that already match. Writing HKLM requires an administrator, so it elevates through UAC: the owner still consents, once per changed exe.
- Combined with ADR-0003 (stable host) and `install-worker.ps1` never replacing an installed host without `-UpdateHost`, the UAC/approval step happens only when the host or fixture tool really changes.

## Consequences
- Each `-UpdateHost` or fixture-tool rebuild must be followed by `openness-allowlist.ps1` (one UAC prompt).
- Stale entries for old hashes accumulate; a `-Prune` option can remove entries whose hash no longer matches the file (todo).
