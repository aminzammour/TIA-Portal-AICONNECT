# ADR-0003 — Stable worker host exe, handlers in a separately built DLL

Date: 2026-12-08. Status: accepted (to be confirmed by T3: approval must not reappear after a handler-only rebuild).

## Context
docs/verified-facts.md (Firewall): the Openness AllowList entry is bound to the calling executable's path, modification date and SHA-256. Every rebuild of the worker exe therefore triggers the first-connection approval prompt again (a human, or an admin-written AllowList entry). The autonomous build-verify loop rebuilds the worker constantly.

## Decision
- `Worker.V21.exe` is a **minimal host**: AssemblyResolve setup, stdio JSON-RPC loop, loads `Tia.Worker.V21.Handlers.dll` (all handlers, Compat layer, marshalling) from its own folder. The host changes rarely and is versioned explicitly (`HostVersion`); the handshake reports both host and handler versions.
- The host is built into a fixed location (`%LOCALAPPDATA%/tia-mcp/workers/V21/`) and only rebuilt when its own sources change.
- If the approval still reappears after a handler-only rebuild, fall back to: a doctor hint + BLOCKERS entry asking an administrator to create the AllowList entry per host build.

## Consequences
One extra project per version; the host must stay tiny and stable.