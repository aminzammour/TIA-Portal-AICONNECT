# ADR-0001 — Rust toolchain: x86_64-pc-windows-gnu

Date: 2026-12-08. Status: accepted.

## Context
The dev machine has no Visual Studio / MSVC Build Tools and the user has no admin rights, so the default `x86_64-pc-windows-msvc` host cannot link.

## Decision
Use rustup with host `x86_64-pc-windows-gnu` (self-contained MinGW linker shipped by rustup), pinned in `rust-toolchain.toml`. The Rust core has no C dependencies that need MSVC. CI/Linux builds use the default host.

## Consequences
- Release binaries are GNU-ABI; fine for a standalone stdio executable (AC-006).
- If MSVC Build Tools become available later we may switch; no code depends on the ABI.
