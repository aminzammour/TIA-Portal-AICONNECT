# ADR-0020 - Direct edit: writes on the open project, one TIA undo step per call (owner decision)

Date: 2026-12-09. Status: accepted (decided by the repository owner). Supersedes in part ADR-0008 and
ADR-0010 (the working copy is no longer the default; it stays available as edit strategy `copy`).

## Context
The owner, 2026-12-09:

> "troppa sicurezza lato modifiche ... per una modifica leggera ci vuole troppo tempo. Se facciamo modifiche
> sul progetto originale molto probabilmente possiamo fare un undo e tornare indietro, quindi non serve per
> forza fare un backup dell'originale, aprire e fare le modifiche su un altro progetto e riaprirlo ...
> Facciamo in modo che si possano fare le modifiche subito, e per i refactor enormi eventualmente salvare un
> backup temporaneo e continuare però a lavorare sempre sullo stesso progetto."

Observed with the working copy (ADR-0008 / ADR-0010) on a real project of about 930 blocks: the first write
(save, copy the project, close, reopen the copy, snapshot with a hash of the whole model) and `promote` took
about 2.5 minutes each; the promote diff was limited to 64 exports. A small change cost minutes.

## Decision
A server-wide **edit strategy**, `--edit-strategy direct|copy` (env `TIA_MCP_EDIT_STRATEGY`,
`tia-mcp setup --edit-strategy`), default **direct**. `copy` is the previous behaviour, unchanged.

In `direct`:
1. **Writes change the project open in TIA Portal.** No working copy, no snapshot per write, no
   promote / discard / rollback (refused with VALIDATION_FAILED and a hint).
2. **One Openness transaction per call** (`session.configure {transactions:true}`): the worker runs every
   write method inside `TiaPortal.ExclusiveAccess(label)` + `ExclusiveAccess.Transaction(project, label)`,
   label `tia-mcp: <method> <target>` (at most 200 characters). Success: `CommitOnDispose()` -> one undo unit
   in TIA Portal named after the label. Failure (exception): the transaction is disposed without commit -> TIA
   rolls back everything the call changed. Calls that are not allowed inside a transaction (help topic
   "Transaction handling": compile, save, open/close, ...; CAx import is not allowed inside ExclusiveAccess)
   run without one and are counted as `not_transactional`; a write that compiles at the end (import_sd,
   create_from_source) commits its transaction first (`LeaveForNonTransactional`). If a transaction cannot be
   committed (`CanCommit` false after a handled Openness exception) the call is rolled back and run again
   without a transaction (`retried_without_transaction`). Counters and the last record are in
   `session.status.transactions` (and so in `tia_session(action=status)`).
3. **There is no Undo API in Openness** (no member named Undo in the V21 inventory): undoing is the user's
   Edit > Undo (Ctrl+Z) in TIA Portal. tia-mcp never pretends to undo; it says so in its hints.
4. **Nothing is saved automatically.** Write results carry `unsaved_changes: true` and the hint
   "tia_session(action=save) when satisfied; Edit > Undo (Ctrl+Z) in TIA Portal reverts it".
   `close_project`, and `disconnect` of a TIA Portal launched by the server, with unsaved changes return
   CONFIRMATION_REQUIRED unless `save:true` (save first; needs mode edit/online) or `discard:true`. An
   attached TIA Portal is never closed, so disconnecting from it needs neither.
5. **Temporary backup only before large operations**, the project stays open: bulk tag delete of 2 or more
   tags, AML / HWD import, hardware plan apply with more changes than `--backup-threshold` (default 10),
   tia_code apply (rename refactor, project-wide). The per-call option `backup` = `auto` (default) | `always`
   | `off` | `save` overrides. A backup is `snapshot.create {skip_hash:true}`: save + copy of the project
   folder (no content hash: that was the expensive part); since it copies the saved state, a project with
   unsaved changes needs `backup:"save"` (save first) or `backup:"off"` (CONFIRMATION_REQUIRED otherwise).
   `tia_session(action=list_backups)` lists them; `restore_backup` (class X, `confirm:true`) closes the
   project, replaces its folder by the backup and reopens it. The newest `--keep-backups` (default 5) are kept.
6. **Fewer confirmations.** W runs without confirmation. `confirm:true` is needed for class X (deletes,
   destructive object.invoke members, rollback-like actions such as `restore_backup`) and, in `direct`, for
   any W call with `overwrite:true` (it replaces an object of the open project: `effective_class` makes it X).
   Class D (online) keeps its token. Modes `readonly` / `edit` / `online`, the audit log, the automatic
   editor opening (ADR-0018), `show_changes` and the soft timeouts (ADR-0019) are unchanged.

`Project.Archive` was considered for the backup and not used: the help topic "Archiving" says it needs a
saved project (unsaved changes -> EngineeringTargetInvocationException), so it saves anyway like a snapshot,
the archive path is limited, and restoring means `Retrieve` into a new folder plus a project swap. The folder
copy of the existing snapshot code already does save + copy + close/replace/reopen.

## Risks and mitigations
| Risk | Mitigation |
|---|---|
| A wrong write lands in the user's project | one undo step per call (Ctrl+Z); nothing saved until the user (or the agent on request) saves; X needs confirm; overwrite is X |
| A failing call leaves half a change | the call's transaction is rolled back (verified on V21: an object.set_attributes that set an address and then failed on the name left the address unchanged) |
| Large refactor / bulk delete hard to undo by hand | temporary backup first (threshold, `backup` option), `restore_backup` |
| Unsaved work lost when the server closes TIA | close_project / disconnect need save or discard. Server ending without disconnect (amended by ADR-0027 (b), 2026-12-10): a TIA Portal launched WITH user interface is always left running (attach to it again); a headless one ends with the server and unsaved changes are lost. Not covered: the worker process itself killed (its job closes TIA). Save regularly |
| The exclusive access dialog blocks the TIA UI during each write | it lasts as long as the call; the label says what runs |
| The undo history is gone after close / restore_backup | said in the restore result; backups exist for this |
| Multi-step flows (hw apply, code apply) are several transactions | each step is one undo step; the backup (above the threshold) restores the whole |

## Verification
T1: `tia-policy` strategy tests, `tia-protocol` transaction-policy tests, `core_tests` direct tests (no working
copy, unsaved_changes, overwrite/X confirm, refused working-copy actions, backup threshold and `backup`
option, unsaved project before a backup, restore_backup, close / disconnect guard, attached TIA).
T2: `tests/scenarios/t3-direct.yaml` on the fake (the fake keeps transaction stats and rolls back failing calls).
T3: check `direct-<Version>` in `scripts/t3.ps1`; visible: `scripts/t3-ui.ps1 -Scenario direct`. The
working-copy scenarios (t3-write, t3-code, t3-hw, t3-data, t3-object, t3-show, t3-golden, t4-*) run with
`"edit_strategy": "copy"`; the fake e2e tests start the server with `--edit-strategy=copy` unless they ask for
another strategy. Facts in docs/verified-facts.md (ADR-0020 section).
