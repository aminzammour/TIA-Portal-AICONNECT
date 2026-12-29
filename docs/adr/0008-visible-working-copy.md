# ADR-0008 - Visible working copy (owner decision)

Date: 2026-12-08. Status: accepted (decided by the repository owner). **Superseded in part by ADR-0020 (2026-12-09)**: the
working copy is now edit strategy `copy` (`--edit-strategy copy`); the default, `direct`, writes the project open in
TIA Portal in Openness transactions (one undo step per call). Everything below still describes `copy`.

## Context
The owner wants to watch, in TIA Portal, the changes an agent makes through tia-mcp and check them directly. SPEC 9.1 requires that in `edit` mode the original project is never touched (writes go to a managed working copy; `promote` is an explicit step with a diff report first).

## Options considered
1. Visible working copy: tia-mcp opens the working copy in a TIA Portal instance **with user interface**; the user watches every change live; the original stays untouched until `promote`.
2. Same + opt-in flag to edit the project open in the user's own TIA in place (weakens 9.1 only when chosen).
3. Always edit the user's open project (weakens 9.1 permanently).

## Decision
Option 1 (owner choice). SPEC 9.1 is unchanged.
- `tia_project(action=create_working_copy)` / `tia_session(action=open_project, working_copy=true)` copies the project to `%LOCALAPPDATA%/tia-mcp/work/<id>/` and opens it in a TIA instance launched by tia-mcp **with UI by default** for interactive use (`ui:true`), headless for tests/CI.
- The working-copy project name/title is marked (e.g. folder `<name>.tia-mcp-wc-<id>`) so the user can tell it apart from the original in the TIA title bar.
- `promote` shows the semantic diff and requires `confirm:true`; it never runs automatically.
- Attaching to a TIA the user opened stays available read-only (`readonly` mode) and never closes that TIA (ADR-0005).

## Consequences / risks to verify at T3 with UI
- Concurrent user clicks in the UI while Openness writes: Openness may need exclusive access (`ExclusiveAccess`) during writes, which shows a TIA dialog and blocks user input for the duration; verify and document.
- Unsaved UI edits by the user in the working copy are part of the working copy; `promote` diff must include them.

## How it is exercised
`scripts/t3-ui.ps1` runs `tests/scenarios/t3-write.yaml` with `tia-mcp e2e --ui` (every `tia_session launch`
step gets `ui:true`), so the original and then the working copy open in a visible TIA Portal. It opens windows
on the user's desktop and is therefore not part of the default T3 (`scripts/t3.ps1`); run it only after warning
the user. The attach path (AC-020) is covered by `tests/scenarios/t3-attach.yaml` (check `attach-<Version>`
in `scripts/t3.ps1`): one MCP session launches TIA with UI, a second one attaches to it by pid and detaches.
