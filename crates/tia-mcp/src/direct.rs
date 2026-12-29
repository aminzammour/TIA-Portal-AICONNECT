//! Edit strategy `direct` (ADR-0020, owner decision 2026-12-09): writes change the project open
//! in TIA Portal.
//!
//! * The worker runs every write call inside an Openness transaction (`session.configure
//!   {transactions:true}`): one undo step in TIA Portal per call, named `tia-mcp: <method>
//!   <target>`, rolled back when the call fails. There is no Openness API for Undo: undoing is the
//!   user's Edit > Undo (Ctrl+Z) in TIA Portal.
//! * Nothing is saved automatically: write results carry `unsaved_changes: true` and a hint;
//!   `close_project` / `disconnect` of a launched TIA Portal with unsaved changes need `save` or
//!   `discard` (CONFIRMATION_REQUIRED otherwise). An attached TIA Portal is never closed.
//! * Large operations take a temporary backup first (`snapshot.create` without content hash: the
//!   project is saved, its folder copied to `<data>/sessions/<id>/snapshots/<backup id>/`), the
//!   project stays open: bulk tag deletes (2 or more), AML / HWD imports, hardware plans with more
//!   changes than `--backup-threshold`, tia_code refactors (apply). The per-call option `backup`
//!   (`auto` | `always` | `off` | `save`) overrides. A backup of a project with unsaved changes
//!   needs `backup:"save"` (the backup saves first) or `backup:"off"`.
//! * `list_backups` / `restore_backup` (class X, `confirm`): restore = close, replace the project
//!   folder by the backup, reopen. The newest `--keep-backups` (default 5) are kept.

use std::collections::VecDeque;
use std::time::SystemTime;

use serde_json::{Value, json};
use tia_policy::rfc3339_utc;
use tia_protocol::methods::rpc;
use tia_protocol::{
    CapabilityStatus, EmptyParams, ErrorCode, SaveParams, SessionMode, SnapshotCreateParams,
    SnapshotRestoreParams,
};
use tia_supervisor::WorkerConnection;

use crate::core::{Core, rpc_call};
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::workcopy::{WorkState, path_key};

/// Value of the per-call option `backup` (ADR-0020).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BackupChoice {
    /// Back up when the operation is large (threshold rules).
    #[default]
    Auto,
    /// Always back up (refused when the project has unsaved changes).
    Always,
    /// Never back up: the TIA undo is the only way back.
    Off,
    /// Always back up; save unsaved changes first.
    Save,
}

impl BackupChoice {
    pub(crate) fn parse(v: &Value) -> Result<BackupChoice, String> {
        match v.as_str() {
            Some("auto") => Ok(BackupChoice::Auto),
            Some("always") => Ok(BackupChoice::Always),
            Some("off") => Ok(BackupChoice::Off),
            Some("save") => Ok(BackupChoice::Save),
            _ => Err(format!(
                "`backup` must be one of \"auto\", \"always\", \"off\", \"save\" (got {v})"
            )),
        }
    }

    pub(crate) fn from_args(args: &Value) -> BackupChoice {
        args.get("backup")
            .and_then(|v| BackupChoice::parse(v).ok())
            .unwrap_or_default()
    }
}

tokio::task_local! {
    /// The `backup` option of the call being run (set by the core around the write).
    pub(crate) static BACKUP_CHOICE: BackupChoice;
}

fn backup_choice() -> BackupChoice {
    BACKUP_CHOICE.try_with(|c| *c).unwrap_or_default()
}

/// Actions that accept the `backup` option: the large operations of ADR-0020.
pub(crate) fn takes_backup(tool: &str, action: &str) -> bool {
    matches!(
        (tool, action),
        ("tia_code", "apply")
            | ("tia_hw", "apply")
            | ("tia_hw", "import_aml")
            | ("tia_hw", "import_hwd_yaml")
            | ("tia_tags", "delete_tags_bulk")
    )
}

/// How large an operation is, for the backup rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpSize {
    /// Deletes this many objects: a backup from 2 on ("multiple deletes").
    Deletes(usize),
    /// Changes this many objects: a backup above the threshold.
    Changes(usize),
    /// An import or refactor of unknown or project-wide reach (AML / HWD import, tia_code apply):
    /// always a backup.
    Bulk,
}

/// One temporary backup (a `snapshot.create` of the open project, without content hash).
#[derive(Debug, Clone)]
pub(crate) struct BackupRec {
    pub id: String,
    pub label: String,
    /// [`path_key`] of the project file.
    pub project_key: String,
    pub project_path: String,
    pub created_at: String,
    /// The backup saved unsaved changes first (`backup:"save"`).
    pub saved_first: bool,
}

impl BackupRec {
    fn describe(&self) -> Value {
        json!({
            "backup_id": self.id,
            "label": self.label,
            "project": self.project_path,
            "created_at": self.created_at,
            "saved_first": self.saved_first,
        })
    }
}

/// Hint added to every successful write in `direct`.
pub(crate) const UNSAVED_HINT: &str = "the change is in the open project and not saved: tia_session(action=save) \
     when you are satisfied; Edit > Undo (Ctrl+Z) in TIA Portal reverts it (one undo step per tia-mcp call, named \
     \"tia-mcp: <method> <target>\")";

impl Core {
    /// The server runs the edit strategy `direct`.
    pub(crate) fn is_direct(&self) -> bool {
        self.cfg.edit_strategy.is_direct()
    }

    /// Whether an operation of `size` takes a backup under `choice`.
    pub(crate) fn wants_backup(&self, size: OpSize, choice: BackupChoice) -> bool {
        match choice {
            BackupChoice::Off => false,
            BackupChoice::Always | BackupChoice::Save => true,
            BackupChoice::Auto => match size {
                OpSize::Deletes(n) => n >= 2,
                OpSize::Changes(n) => n > self.cfg.backup_threshold,
                OpSize::Bulk => true,
            },
        }
    }

    /// `direct`: a backup before a large operation when the rule (or the call's `backup` option)
    /// asks for one. Returns its id; `None` = no backup (also always in `copy`).
    pub(crate) async fn backup_if_needed(
        &self,
        w: &dyn WorkerConnection,
        st: &mut WorkState,
        size: OpSize,
        label: &str,
    ) -> Result<Option<String>, ToolError> {
        if !self.is_direct() {
            return Ok(None);
        }
        let choice = backup_choice();
        if !self.wants_backup(size, choice) {
            return Ok(None);
        }
        self.take_backup(w, st, label, choice == BackupChoice::Save)
            .await
            .map(Some)
    }

    async fn take_backup(
        &self,
        w: &dyn WorkerConnection,
        st: &mut WorkState,
        label: &str,
        save_first: bool,
    ) -> Result<String, ToolError> {
        let unsupported = w
            .hello()
            .and_then(|h| h.capabilities.get("snapshot"))
            .is_some_and(|c| c.status == CapabilityStatus::Unsupported);
        if unsupported {
            return Err(ToolError::new(
                ErrorCode::UnsupportedOnVersion,
                "this operation takes a temporary backup first, and this worker cannot take one",
            )
            .with_hint("repeat with backup:\"off\" to go on without a backup (Edit > Undo in TIA Portal still works)"));
        }
        let st_now = rpc_call::<rpc::SessionStatusMethod>(w, &EmptyParams {}).await?;
        let Some(project) = st_now.project else {
            return Err(ToolError::new(ErrorCode::NoProjectOpen, "no project is open")
                .with_hint("call tia_session(action=open_project) first"));
        };
        if project.modified && !save_first {
            return Err(ToolError::new(
                ErrorCode::ConfirmationRequired,
                format!(
                    "nothing was changed: this large operation takes a temporary backup first, and the project `{}` \
                     has unsaved changes (a backup copies the saved project)",
                    project.path
                ),
            )
            .with_hint(
                "repeat with backup:\"save\" to save the project and back it up first, or with backup:\"off\" to go \
                 on without a backup (Edit > Undo in TIA Portal still reverts each step)",
            ));
        }
        let r = rpc_call::<rpc::SnapshotCreate>(
            w,
            &SnapshotCreateParams {
                label: format!("backup: {label}"),
                dry_run: false,
                skip_hash: true,
            },
        )
        .await
        .map_err(|mut e| {
            e.message = format!(
                "the temporary backup before the operation failed (nothing was changed): {}",
                e.message
            );
            e
        })?;
        st.backups.push_back(BackupRec {
            id: r.snapshot_id.clone(),
            label: label.to_owned(),
            project_key: path_key(&project.path),
            project_path: project.path.clone(),
            created_at: rfc3339_utc(SystemTime::now()),
            saved_first: project.modified,
        });
        while st.backups.len() > self.cfg.keep_backups {
            if let Some(old) = st.backups.pop_front() {
                self.prune_snapshot_files(&old.id);
            }
        }
        tracing::info!(backup = %r.snapshot_id, project = %project.path, "temporary backup taken");
        Ok(r.snapshot_id)
    }

    /// `tia_session(action=list_backups)`.
    pub(crate) async fn list_backups(&self, w: &dyn WorkerConnection) -> ToolResult {
        let st = self.work.lock().await;
        let open = rpc_call::<rpc::SessionStatusMethod>(w, &EmptyParams {})
            .await
            .ok()
            .and_then(|s| s.project)
            .map(|p| path_key(&p.path));
        let list: Vec<Value> = st
            .backups
            .iter()
            .rev()
            .map(|b| {
                let mut v = b.describe();
                v["of_open_project"] = json!(open.as_deref() == Some(b.project_key.as_str()));
                v
            })
            .collect();
        let mut out = ToolOutput::new(json!({
            "edit_strategy": self.cfg.edit_strategy.as_str(),
            "backups": list,
            "keep": self.cfg.keep_backups,
            "threshold": self.cfg.backup_threshold,
        }));
        if !self.is_direct() {
            out = out.hint("edit strategy copy takes snapshots instead (see tia_session(action=status))");
        } else if st.backups.is_empty() {
            out = out.hint(
                "no backup yet: one is taken before large operations (or pass backup:\"always\" to such an operation)",
            );
        }
        Ok(out)
    }

    /// `tia_session(action=restore_backup)` (confirm is checked by the policy: class X).
    pub(crate) async fn restore_backup(
        &self,
        w: &dyn WorkerConnection,
        backup_id: Option<String>,
    ) -> ToolResult {
        let mut st = self.work.lock().await;
        let Some(project) = rpc_call::<rpc::SessionStatusMethod>(w, &EmptyParams {})
            .await?
            .project
        else {
            return Err(ToolError::new(ErrorCode::NoProjectOpen, "no project is open")
                .with_hint("open the project the backup belongs to (see tia_session(action=list_backups))"));
        };
        let key = path_key(&project.path);
        let rec = match &backup_id {
            Some(id) => st.backups.iter().find(|b| &b.id == id).cloned(),
            None => st.backups.iter().rev().find(|b| b.project_key == key).cloned(),
        };
        let Some(rec) = rec else {
            return Err(ToolError::new(
                ErrorCode::NotFound,
                match &backup_id {
                    Some(id) => format!("backup `{id}` is not one of this session's backups"),
                    None => format!("there is no backup of the open project `{}`", project.path),
                },
            )
            .with_hint("see tia_session(action=list_backups)"));
        };
        if rec.project_key != key {
            return Err(ToolError::validation(format!(
                "backup `{}` belongs to `{}`, not to the open project `{}`",
                rec.id, rec.project_path, project.path
            ))
            .with_hint("open that project first"));
        }
        let r = rpc_call::<rpc::SnapshotRestore>(
            w,
            &SnapshotRestoreParams {
                snapshot_id: rec.id.clone(),
                dry_run: false,
            },
        )
        .await?;
        st.clear_touched();
        let mut out = ToolOutput::new(json!({
            "restored": true,
            "backup_id": rec.id,
            "project": rec.project_path,
            "backup_created_at": rec.created_at,
            "hash": r.hash,
            "unsaved_changes": false,
        }));
        if project.modified {
            out = out.warn(
                "UNSAVED_CHANGES_DISCARDED",
                "the unsaved changes of the project were discarded by the restore",
            );
        }
        Ok(out.hint(
            "the project was closed, its folder replaced by the backup and reopened: it is in the saved state of the \
             backup; the TIA undo history of the closed project is gone",
        ))
    }

    /// `direct`: `close_project` / `disconnect` never lose unsaved work silently. Returns whether
    /// the project was saved here. `copy` only honours an explicit `save`.
    pub(crate) async fn close_guard(
        &self,
        w: &dyn WorkerConnection,
        action: &str,
        save: bool,
        discard: bool,
    ) -> Result<bool, ToolError> {
        if save && discard {
            return Err(ToolError::validation(
                "pass either save:true or discard:true, not both",
            ));
        }
        if save && !self.mode().allows_working_copy_writes() {
            return Err(ToolError::new(
                ErrorCode::PermissionMode,
                format!("save is not allowed in mode `{}`", self.mode()),
            )
            .with_hint("pass discard:true to close without saving, or save in TIA Portal yourself"));
        }
        let status = match rpc_call::<rpc::SessionStatusMethod>(w, &EmptyParams {}).await {
            Ok(s) => s,
            // Not connected etc.: the action itself reports it.
            Err(_) => return Ok(false),
        };
        let Some(project) = status.project else {
            return Ok(false);
        };
        // An attached TIA Portal stays as it is on disconnect (nothing is closed).
        let closes_project = action == "close_project" || status.mode == SessionMode::Launched;
        if !closes_project || !project.modified {
            return Ok(false);
        }
        if save {
            rpc_call::<rpc::SessionSave>(w, &SaveParams { dry_run: false }).await?;
            return Ok(true);
        }
        if discard || !self.is_direct() {
            return Ok(false);
        }
        let what = if action == "disconnect" {
            "disconnecting (it closes the TIA Portal this server launched)"
        } else {
            "closing it"
        };
        Err(ToolError::new(
            ErrorCode::ConfirmationRequired,
            format!(
                "nothing was closed: the project `{}` has unsaved changes and {what} would lose them",
                project.path
            ),
        )
        .with_hint(format!(
            "repeat with save:true (save, then {action}) or discard:true ({action} without saving: the changes are lost)"
        )))
    }
}

/// Backups of the open project for `tia_session(action=status)`.
pub(crate) fn backups_of(backups: &VecDeque<BackupRec>, project_key: Option<&str>) -> Vec<Value> {
    backups
        .iter()
        .rev()
        .filter(|b| project_key == Some(b.project_key.as_str()))
        .map(BackupRec::describe)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_choice_parses_the_four_values_only() {
        for (s, c) in [
            ("auto", BackupChoice::Auto),
            ("always", BackupChoice::Always),
            ("off", BackupChoice::Off),
            ("save", BackupChoice::Save),
        ] {
            assert_eq!(BackupChoice::parse(&json!(s)), Ok(c));
        }
        for bad in [json!("yes"), json!(true), json!(1), json!(null)] {
            assert!(BackupChoice::parse(&bad).is_err(), "{bad}");
        }
        assert_eq!(BackupChoice::from_args(&json!({})), BackupChoice::Auto);
        assert_eq!(
            BackupChoice::from_args(&json!({"backup": "off"})),
            BackupChoice::Off
        );
    }

    #[test]
    fn large_operations_take_the_backup_option() {
        assert!(takes_backup("tia_code", "apply"));
        assert!(takes_backup("tia_hw", "apply"));
        assert!(takes_backup("tia_tags", "delete_tags_bulk"));
        assert!(takes_backup("tia_hw", "import_aml"));
        assert!(!takes_backup("tia_tags", "create_tag"));
        assert!(!takes_backup("tia_blocks", "import_xml"));
    }
}
