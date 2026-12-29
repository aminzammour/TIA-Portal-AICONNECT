# ADR-0004 — Compile diagnostics carry no line number

Date: 2026-12-08. Status: accepted.

## Context
SPEC §13.6 / §5.1 diagnostics expect `path, line, severity`. Verified (docs/verified-facts.md): `CompilerResultMessage` exposes `Path, DateTime, State, Description, ErrorCount, WarningCount, Messages` (nested) — no line field.

## Decision
`CompileMessage.line` stays optional in the protocol and is `null` from the real worker. The MCP layer may derive a line/network hint by parsing `Description` text (best effort, flagged `derived:true`) or, for SCL sources, from external-source generation errors. Nested messages are flattened with their full path.