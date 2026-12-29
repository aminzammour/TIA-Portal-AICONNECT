//! `tia_code` writes (SPEC §6.1 way 2, §6.4, §9; ADR-0010, ADR-0014): `patch` (typed edit ops on a
//! SimaticML block) and the rename plan / `apply`. Both run as flows before dispatch: work lock,
//! working copy, freshness check, automatic snapshot (bound to the export set of the state before the
//! write), worker calls, compile; an import failure or a compile error restores the snapshot.

use std::sync::Arc;

use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tia_analysis::{RenamePlan, SourceFormat, Symbol};
use tia_ir::xml::{EditOp, Severity as IrSeverity, SimaticDocument};
use tia_protocol::methods::rpc;
use tia_protocol::{
    CapabilityStatus, CompileParams, CompileResult, CreateFromSourceParams, Diagnostic, EmptyParams,
    ErrorCode, ExportFormat, ImportXmlParams, ObjectPath, RenameBlockParams, RenameTagParams, SetTagParams,
    Severity,
};
use tia_supervisor::{CallError, WorkerConnection, WorkerConnectionExt};

use crate::code::{EntryKind, ExportSet, MAX_PLANS, StoredRename, analyze, file_safe};
use crate::core::{Core, rpc_call};
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::tools::CacheMode;
use crate::workcopy::WorkState;

/// Edit ops per patch call.
pub(crate) const MAX_PATCH_OPS: usize = 500;
/// Text edits listed in a plan result (all are kept in the stored plan).
const MAX_LISTED_EDITS: usize = 200;
/// Templates dropped from one import text at most (each a different template / part pair).
const MAX_IMPORT_FIXES: usize = 4;

/// A declaration change done through the worker (where the declaration lives in the project).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "method")]
pub(crate) enum DeclOp {
    #[serde(rename = "tags.rename_tag")]
    RenameTag {
        table: ObjectPath,
        name: String,
        new_name: String,
    },
    #[serde(rename = "blocks.rename")]
    RenameBlock { path: ObjectPath, new_name: String },
    #[serde(rename = "tags.set_tag")]
    SetTagType {
        table: ObjectPath,
        name: String,
        datatype: String,
    },
}

/// Map the planner's worker operations onto object paths of the set; unmappable ones are conflicts.
pub(crate) fn resolve_ops(set: &ExportSet, plan: &RenamePlan) -> (Vec<DeclOp>, Vec<String>) {
    let mut ops = Vec::new();
    let mut conflicts = Vec::new();
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    for op in &plan.worker_ops {
        let p = &op.params;
        match op.method.as_str() {
            "tags.rename_tag" | "tags.set_tag" => {
                let table = s(p, "table");
                let Some(t) = set.object(EntryKind::TagTable, &table) else {
                    conflicts.push(format!("tag table `{table}` is not in the export set"));
                    continue;
                };
                ops.push(if op.method == "tags.rename_tag" {
                    DeclOp::RenameTag {
                        table: t.path.clone(),
                        name: s(p, "name"),
                        new_name: s(p, "new_name"),
                    }
                } else {
                    DeclOp::SetTagType {
                        table: t.path.clone(),
                        name: s(p, "name"),
                        datatype: s(p, "datatype"),
                    }
                });
            }
            "blocks.rename" => {
                let name = s(p, "path");
                let Some(b) = set.object(EntryKind::Block, &name) else {
                    conflicts.push(format!("block `{name}` is not in the export set"));
                    continue;
                };
                ops.push(DeclOp::RenameBlock {
                    path: b.path.clone(),
                    new_name: s(p, "new_name"),
                });
            }
            other => conflicts.push(format!("worker operation `{other}` is not supported by apply")),
        }
    }
    (ops, conflicts)
}

/// Plan id: stable for the same set, symbol and new name.
fn plan_id(set_id: &str, symbol: &str, new_name: &str) -> String {
    let h = hex::encode(Sha256::digest(format!("{set_id}\0{symbol}\0{new_name}")));
    format!("code-{}", &h[..12])
}

/// Text for "already updated" comparisons: no BOM, LF line ends, no trailing blanks.
fn norm(s: &str) -> String {
    s.trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .trim_end()
        .to_owned()
}

/// Group of a block path for import / generation (`None` = Program blocks).
fn group_of(path: &ObjectPath) -> Option<ObjectPath> {
    path.parent().filter(|p| p.segments().len() > 2)
}

/// External source file name (`<name><ext>`, ASCII letters, digits, `_`, `-` only).
fn source_file_name(name: &str, ext: &str) -> String {
    let stem: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{stem}{ext}")
}

fn compile_diags(r: &CompileResult) -> Vec<Diagnostic> {
    r.messages
        .iter()
        .map(|m| Diagnostic {
            severity: m.severity,
            path: Some(m.path.clone()),
            line: m.line,
            code: None,
            message: m.description.clone(),
        })
        .collect()
}

fn issue_diags(path: &ObjectPath, issues: &[tia_ir::xml::Issue]) -> Vec<Diagnostic> {
    issues
        .iter()
        .map(|i| Diagnostic {
            severity: if i.severity == IrSeverity::Error {
                Severity::Error
            } else {
                Severity::Warning
            },
            path: Some(format!("{path} {}", i.path)),
            line: None,
            code: Some(i.code.to_owned()),
            message: i.message.clone(),
        })
        .collect()
}

fn op_name(op: &EditOp) -> String {
    serde_json::to_value(op)
        .ok()
        .and_then(|v| v.get("op").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default()
}

/// A failed write after the snapshot: restore it and say so in the error.
struct Rollback<'a> {
    core: &'a Core,
    w: &'a dyn WorkerConnection,
    /// Snapshot (copy) or backup (direct) taken before the write; None = none (direct).
    snapshot_id: Option<String>,
    /// Direct without backup: `(plc, block, original SimaticML)` re-imported to undo a patch.
    reimport: Option<(String, ObjectPath, String)>,
}

impl Rollback<'_> {
    async fn fail(&self, code: ErrorCode, msg: String, diagnostics: Vec<Diagnostic>) -> ToolError {
        let rb = match (&self.snapshot_id, &self.reimport) {
            (None, Some((plc, path, text))) => self.core.restore_block(self.w, plc, path, text).await,
            _ => self.core.restore(self.w, self.snapshot_id.as_deref()).await,
        };
        let mut e = ToolError::new(code, format!("{msg}; {rb}")).with_hint(
            "unless the message says ROLLBACK FAILED or NOT ROLLED BACK the project is back at its state before this call",
        );
        e.snapshot_id = self.snapshot_id.clone();
        e.diagnostics = (!diagnostics.is_empty()).then(|| Box::new(diagnostics));
        e
    }
}

impl Core {
    /// Compile one block on the working copy (made if needed) so TIA can export it.
    async fn compile_for_export(
        &self,
        w: &dyn WorkerConnection,
        st: &mut WorkState,
        path: &ObjectPath,
    ) -> Result<(), ToolError> {
        let (key, _) = self.ensure_working_copy(w, st).await?;
        let r = rpc_call::<rpc::PlcCompile>(
            w,
            &CompileParams {
                path: path.clone(),
                dry_run: false,
                max_messages: None,
                severity: None,
            },
        )
        .await?;
        Self::count_write(st, key.as_deref());
        if r.errors > 0 {
            let mut e = ToolError::new(
                ErrorCode::CompileFailed,
                format!(
                    "`{path}` is inconsistent and does not compile ({} error(s)): it cannot be exported",
                    r.errors
                ),
            );
            let d = compile_diags(&r);
            e.diagnostics = (!d.is_empty()).then(|| Box::new(d));
            return Err(e);
        }
        Ok(())
    }

    /// Export; a block that is inconsistent (e.g. after a rename of a tag it uses) is compiled first.
    /// Only inside a write flow (work lock held, working copy open).
    async fn export_after_compile(
        &self,
        w: &dyn WorkerConnection,
        path: &ObjectPath,
        format: ExportFormat,
    ) -> Result<(String, Option<String>), ToolError> {
        match self.export_text(w, path, format).await {
            Err(e) if is_inconsistent(&e) => {
                let r = rpc_call::<rpc::PlcCompile>(
                    w,
                    &CompileParams {
                        path: path.clone(),
                        dry_run: false,
                        max_messages: None,
                        severity: None,
                    },
                )
                .await?;
                if r.errors > 0 {
                    return Err(e);
                }
                self.export_text(w, path, format).await
            }
            r => r,
        }
    }

    /// Project hash of the open project (`None` when no project is open).
    async fn hash_now(&self, w: &dyn WorkerConnection) -> Result<String, ToolError> {
        Ok(rpc_call::<rpc::ProjectHash>(w, &EmptyParams {}).await?.hash)
    }

    /// Working copy + snapshot for a tia_code write; binds the snapshot to the export set of the
    /// state before the write. Returns `(project key, working copy info, snapshot id, hash, bound set)`.
    pub(crate) async fn code_prepare(
        &self,
        w: &dyn WorkerConnection,
        st: &mut WorkState,
        plc: &str,
        label: String,
        expected_hash: Option<&str>,
        size: Option<crate::direct::OpSize>,
    ) -> Result<(Option<Value>, Option<String>, String, Option<String>), ToolError> {
        let before = self.hash_now(w).await?;
        let (key, created) = self.ensure_working_copy(w, st).await?;
        let fresh_copy = created
            .as_ref()
            .is_some_and(|i| i.get("reused") == Some(&json!(false)));
        let hash = if fresh_copy {
            self.hash_now(w).await?
        } else {
            before.clone()
        };
        if fresh_copy && hash != before {
            // A fresh working copy is a file copy of the saved original: same content, other path.
            self.code_state().alias(&before, &hash);
        }
        if let Some(expected) = expected_hash
            && before != expected
            && self
                .code_state()
                .by_hash(plc, &hash)
                .map(|s| s.project_hash.clone())
                .as_deref()
                != Some(expected)
        {
            return Err(ToolError::new(
                ErrorCode::PlanStale,
                "the project changed after the plan was computed",
            )
            .with_hint(
                "run tia_code(action=refactor_rename_symbol) again with the same arguments and apply the new plan_id",
            ));
        }
        if self.is_direct() {
            // ADR-0020: no snapshot per write; a backup before refactors (`size`), else the TIA undo.
            if key.is_none() {
                return Err(ToolError::new(ErrorCode::NoProjectOpen, "no project is open")
                    .with_hint("call tia_session(action=open_project) first"));
            }
            let snapshot = match size {
                Some(s) => self.backup_if_needed(w, st, s, &label).await?,
                None => None,
            };
            let bound = snapshot
                .as_deref()
                .and_then(|id| self.code_state().bind_snapshot(id, plc, &hash));
            Self::count_write(st, key.as_deref());
            return Ok((created, snapshot, hash, bound));
        }
        let supported = w
            .hello()
            .and_then(|h| h.capabilities.get("snapshot"))
            .is_none_or(|c| c.status != CapabilityStatus::Unsupported);
        let Some(k) = key.filter(|_| supported) else {
            return Err(ToolError::new(
                ErrorCode::UnsupportedOnVersion,
                "tia_code writes need a snapshot first (rollback), and none can be taken here",
            )
            .with_hint("open a project; see tia_server(action=get_capabilities), capability `snapshot`"));
        };
        let snapshot_id = self.auto_snapshot(w, st, &k, label).await.map_err(|mut e| {
            e.message = format!(
                "snapshot before the write failed (nothing was changed): {}",
                e.message
            );
            e
        })?;
        let bound = self.code_state().bind_snapshot(&snapshot_id, plc, &hash);
        Self::count_write(st, Some(k.as_str()));
        Ok((created, Some(snapshot_id), hash, bound))
    }

    /// Write `text` into the session export folder (the worker imports only from there).
    pub(crate) fn code_scratch_file(&self, name: &str, text: &str) -> Result<std::path::PathBuf, ToolError> {
        std::fs::create_dir_all(&self.cfg.export_dir)
            .map_err(|e| ToolError::internal("creating the export folder", &e))?;
        let n = self.code_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let p = self.cfg.export_dir.join(format!("code-{n}-{}", file_safe(name)));
        std::fs::write(&p, text).map_err(|e| ToolError::internal("writing the import file", &e))?;
        Ok(p)
    }

    /// Import `text` over `path`. TIA refuses some templates it writes in its own exports (field
    /// report 2026-12-14: `Card` on `Sub`): such a template is dropped from the text and the import
    /// tried again (at most [`MAX_IMPORT_FIXES`] times). Returns the imported paths and the fixes
    /// applied as `(template, part)`.
    async fn import_xml_text(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        path: &ObjectPath,
        text: &str,
    ) -> Result<(Vec<ObjectPath>, Vec<(String, String)>), ToolError> {
        let mut text = text.to_owned();
        let mut fixes: Vec<(String, String)> = Vec::new();
        loop {
            let file = self.code_scratch_file(&format!("{}.xml", path.name()), &text)?;
            let r = w
                .call_typed::<rpc::BlocksImportXml>(&ImportXmlParams {
                    plc: plc.to_owned(),
                    group: group_of(path),
                    export_id: None,
                    path: Some(file.to_string_lossy().into_owned()),
                    overwrite: true,
                    dry_run: false,
                })
                .await;
            let _ = std::fs::remove_file(&file);
            let e = match r {
                Ok(r) => return Ok((r.imported, fixes)),
                Err(e) => e,
            };
            let lines = import_messages(&e);
            let fix = (e.code == ErrorCode::ImportFailed && fixes.len() < MAX_IMPORT_FIXES)
                .then(|| {
                    lines
                        .iter()
                        .find_map(|l| tia_ir::xml::import_fix::rejected_template(l))
                })
                .flatten()
                .filter(|f| !fixes.contains(f));
            if let Some((template, part)) = fix
                && let Ok((fixed, n)) = tia_ir::xml::import_fix::drop_part_template(&text, &template, &part)
                && n > 0
            {
                tracing::info!(%path, %template, %part, removed = n, "import refused a template TIA exported; retrying without it");
                text = fixed;
                fixes.push((template, part));
                continue;
            }
            // The error carries TIA's reason (respond.rs, `import_reason`).
            return Err(ToolError::from(e));
        }
    }

    /// Undo a failed direct patch of `path` (no snapshot): first look whether the block is still the
    /// original (TIA rolls a failed import back as one transaction); only if not, import the original
    /// again (with the same import fixes), compile it and verify it by a fresh export. Returns the
    /// sentence for the error message; `ROLLBACK FAILED` / `NOT VERIFIED` when the block may differ.
    async fn restore_block(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        path: &ObjectPath,
        original: &str,
    ) -> String {
        if self.block_equals(w, path, original, &[]).await == Some(true) {
            return format!("nothing to roll back: `{path}` is unchanged (verified by a fresh export)");
        }
        let fixes = match self.import_xml_text(w, plc, path, original).await {
            Ok((_, f)) => f,
            Err(e) => {
                return format!(
                    "ROLLBACK FAILED (re-importing the original `{path}`: {}): Edit > Undo in TIA Portal reverts \
                     the import; check that `{path}` still exists",
                    e.message
                );
            }
        };
        let _ = rpc_call::<rpc::PlcCompile>(
            w,
            &CompileParams {
                path: path.clone(),
                dry_run: false,
                max_messages: None,
                severity: None,
            },
        )
        .await;
        match self.block_equals(w, path, original, &fixes).await {
            Some(true) => format!(
                "rolled back: the original `{path}` was imported again and verified by a fresh export (one more \
                 undo step in TIA Portal)"
            ),
            _ => format!(
                "rolled back, NOT VERIFIED: the original `{path}` was imported again but its export differs or \
                 failed; compare it in TIA Portal (Edit > Undo reverts the steps of this call)"
            ),
        }
    }

    /// Whether a fresh export of `path` is the text of `original` (`None`: no export). `fixes`
    /// (dropped templates) are dropped from both sides first.
    async fn block_equals(
        &self,
        w: &dyn WorkerConnection,
        path: &ObjectPath,
        original: &str,
        fixes: &[(String, String)],
    ) -> Option<bool> {
        let (now, _) = self.export_text(w, path, ExportFormat::Xml).await.ok()?;
        let drop = |t: &str| {
            fixes.iter().fold(t.to_owned(), |acc, (tpl, part)| {
                tia_ir::xml::import_fix::drop_part_template(&acc, tpl, part).map_or(acc, |(s, _)| s)
            })
        };
        // Strict: the same text (TIA exports an unchanged block byte-identically; a semantic summary
        // would miss e.g. a changed member comment).
        Some(norm(&drop(original)) == norm(&drop(&now)))
    }

    /// `tia_code(action=patch)`.
    pub(crate) async fn code_patch(
        &self,
        w: &dyn WorkerConnection,
        path: &ObjectPath,
        ops: &[EditOp],
        dry_run: bool,
    ) -> ToolResult {
        if ops.is_empty() || ops.len() > MAX_PATCH_OPS {
            return Err(ToolError::validation(format!(
                "ops must hold 1 to {MAX_PATCH_OPS} edit ops, got {}",
                ops.len()
            )));
        }
        let segs = path.segments();
        if segs.len() < 3 || segs[1] != "Program blocks" {
            return Err(ToolError::validation(format!(
                "`{path}` is not a block path (<plc>/Program blocks/[groups/]<block>)"
            )));
        }
        let plc = segs[0].clone();
        let mut st = if dry_run {
            None
        } else {
            Some(self.work.lock().await)
        };
        let text = match self.export_text(w, path, ExportFormat::Xml).await {
            Ok((t, _)) => t,
            Err(e) if is_inconsistent(&e) => {
                let Some(st) = st.as_deref_mut() else {
                    return Err(ToolError::new(
                        e.code,
                        format!("`{path}` is inconsistent (not compiled) and TIA cannot export it"),
                    )
                    .with_hint(
                        "a dry run does not compile: run tia_blocks(action=compile) on it first, or patch without dry_run 
                         (compiles it first, in the open project; edit strategy copy: on the working copy)",
                    ));
                };
                self.compile_for_export(w, st, path).await?;
                self.export_text(w, path, ExportFormat::Xml).await?.0
            }
            Err(e) => return Err(e),
        };
        let mut doc = SimaticDocument::parse(&text).map_err(|e| {
            ToolError::validation(format!("the export of `{path}` is not a SimaticML block: {e}")).with_hint(
                "patch works on SimaticML blocks (LAD / FBD / DB); change SCL blocks through their source",
            )
        })?;
        let outcomes = doc.apply_all(ops).map_err(|(i, e)| {
            let mut err = ToolError::validation(format!(
                "edit op {i} ({}) was refused: {}: {}",
                op_name(&ops[i]),
                e.code,
                e.message
            ))
            .with_hint("nothing was changed; fix the op (ops are all or nothing)");
            let d = issue_diags(path, &e.issues);
            err.diagnostics = (!d.is_empty()).then(|| Box::new(d));
            err
        })?;
        let issues = doc.validate();
        let changed = outcomes.iter().any(|o| !o.changes.is_empty());
        let mut data = json!({
            "path": path,
            "ops": ops.len(),
            "changed": changed,
            "diff": outcomes,
            "validation": issues,
        });
        let mut out_diags = issue_diags(path, &issues);
        // "Where it changed" (ADR-0018): the export and the patched document, no extra export.
        let change_entry =
            crate::changes::summarize_texts(&path.to_string(), Some(&text), &doc.write(), false);
        if dry_run || !changed {
            data["dry_run"] = json!(dry_run);
            let mut out = ToolOutput::new(data);
            if changed {
                crate::changes::attach(&mut out, vec![change_entry.clone()], 0);
            }
            out.diagnostics = out_diags;
            return Ok(if changed {
                out.hint(format!(
                    "repeat without dry_run to import it (open project; edit strategy copy: the working copy): \
                     tia_code(action=patch, path=\"{path}\", ...)"
                ))
            } else {
                out.hint("the block is already in the requested state: nothing to import")
            });
        }
        let st = st
            .as_deref_mut()
            .ok_or_else(|| ToolError::internal("patch", &"no work lock"))?;
        let (created, snapshot_id, hash, bound) = self
            .code_prepare(w, st, &plc, format!("tia_code.patch {path}"), None, None)
            .await?;
        let rb = Rollback {
            core: self,
            w,
            snapshot_id: snapshot_id.clone(),
            reimport: Some((plc.clone(), path.clone(), text.clone())),
        };
        // The working copy may differ from what was exported only if it was just made from the
        // saved original (same content): import the patched text there.
        let (imported, import_fixes) = match self.import_xml_text(w, &plc, path, &doc.write()).await {
            Ok(i) => i,
            Err(e) => {
                return Err(rb
                    .fail(
                        e.code,
                        format!("importing the patched `{path}` failed: {}", e.message),
                        out_diags,
                    )
                    .await);
            }
        };
        let compile = match rpc_call::<rpc::PlcCompile>(
            w,
            &CompileParams {
                path: path.clone(),
                dry_run: false,
                max_messages: None,
                severity: None,
            },
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                return Err(rb
                    .fail(
                        e.code,
                        format!("compiling `{path}` failed: {}", e.message),
                        out_diags,
                    )
                    .await);
            }
        };
        out_diags.extend(compile_diags(&compile));
        if compile.errors > 0 {
            return Err(rb
                .fail(
                    ErrorCode::CompileFailed,
                    format!(
                        "`{path}` does not compile after the patch ({} error(s))",
                        compile.errors
                    ),
                    out_diags,
                )
                .await);
        }
        data["imported"] = json!(imported);
        data["compile"] =
            json!({"state": compile.state, "errors": compile.errors, "warnings": compile.warnings});
        data["snapshot_id"] = json!(snapshot_id);
        data["before_set"] = json!(bound);
        data["before_hash"] = json!(hash);
        if let Some(info) = created {
            data["working_copy"] = info;
        }
        let mut out = ToolOutput::new(data);
        for (template, part) in &import_fixes {
            out = out.warn(
                "IMPORT_FIXED",
                format!(
                    "TIA refused the `{template}` template of `{part}` boxes that it writes in its own export: \
                     imported without it (docs/verified-facts.md)"
                ),
            );
        }
        crate::changes::attach(&mut out, vec![change_entry], 0);
        out.diagnostics = out_diags;
        out.snapshot_id = snapshot_id.clone();
        out = match &snapshot_id {
            Some(id) => out.hint(format!(
                "patched on the working copy; tia_session(action=rollback, snapshot_id=\"{id}\", confirm=true) \
                 undoes it"
            )),
            None => out.hint(crate::direct::UNSAVED_HINT),
        };
        Ok(match (&bound, &snapshot_id) {
            (Some(_), Some(id)) => out.hint(format!(
                "tia_code(action=diff, plc=\"{plc}\", a=\"{id}\", b=\"current\") compares with the state before"
            )),
            _ => out,
        })
    }

    /// `tia_code(action=refactor_rename_symbol)`: plan, store, describe.
    pub(crate) async fn code_rename_plan(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        symbol: &str,
        new_name: &str,
        cache: CacheMode,
    ) -> ToolResult {
        let (set, warnings) = self.code_set(w, plc, cache).await?;
        let (s, n) = (symbol.to_owned(), new_name.to_owned());
        let (sym, plan) = analyze(set.project.clone(), move |a| {
            let sym = a.symbol(&s).ok_or_else(|| {
                ToolError::new(
                    ErrorCode::NotFound,
                    format!("symbol `{s}` is not in the export set"),
                )
                .with_hint("tia_code(action=parse) lists the symbol table")
            })?;
            let plan = a.plan_rename(&sym, &n);
            Ok((sym, plan))
        })
        .await?;
        let (ops, mut conflicts) = resolve_ops(&set, &plan);
        conflicts.extend(plan.conflicts.iter().cloned());
        if matches!(sym, Symbol::Udt { .. }) {
            conflicts.push(
                "renaming a PLC data type is not supported by apply (the protocol has no rename for its declaration)"
                    .into(),
            );
        }
        let id = plan_id(&set.id, &plan.symbol, new_name);
        let affected: Vec<Value> = plan
            .affected
            .iter()
            .filter(|u| u.format != SourceFormat::TagsJson)
            .map(|u| {
                let e = set.entry(&u.file);
                json!({"unit": u.unit, "file": u.file, "format": u.format, "path": e.map(|e| e.path.clone())})
            })
            .collect();
        let complete = conflicts.is_empty() && plan.complete;
        let data = json!({
            "plan_id": id,
            "project_hash": set.project_hash,
            "set_id": set.id,
            "symbol": plan.symbol,
            "old_name": plan.old_name,
            "new_name": plan.new_name,
            "worker_ops": ops,
            "affected": affected,
            "edits_total": plan.edits.len(),
            "edits": plan.edits.iter().take(MAX_LISTED_EDITS).collect::<Vec<_>>(),
            "unreachable": plan.unreachable,
            "conflicts": conflicts,
            "complete": complete,
            "requires_confirm": conflicts.is_empty() && !plan.complete,
        });
        let mut out = ToolOutput::new(data);
        out.warnings.extend(warnings);
        out = if !conflicts.is_empty() {
            out.warn(
                "RENAME_CONFLICTS",
                format!(
                    "the plan has {} conflict(s) and cannot be applied",
                    conflicts.len()
                ),
            )
        } else if plan.complete {
            out.hint(format!("tia_code(action=apply, plan_id=\"{id}\")"))
        } else {
            out.hint(format!(
                "some references are out of reach (see unreachable); review, then tia_code(action=apply, plan_id=\"{id}\", confirm=true)"
            ))
        };
        self.code_state().insert_plan(StoredRename {
            plan_id: id,
            set,
            plan,
            ops,
            conflicts,
        });
        Ok(out)
    }

    /// `tia_code(action=apply)`: runs before dispatch (own working-copy / snapshot steps).
    pub(crate) async fn code_apply(
        &self,
        w: &dyn WorkerConnection,
        plan_id: &str,
        confirm: bool,
    ) -> ToolResult {
        let Some(stored) = self.code_state().plan(plan_id) else {
            return Err(ToolError::new(
                ErrorCode::NotFound,
                format!("plan `{plan_id}` is not known in this session"),
            )
            .with_hint(format!(
                "compute it with tia_code(action=refactor_rename_symbol); the last {MAX_PLANS} plans are kept"
            )));
        };
        if !stored.conflicts.is_empty() {
            return Err(ToolError::validation(format!(
                "plan `{plan_id}` has conflicts and cannot be applied: {}",
                stored.conflicts.join("; ")
            )));
        }
        if !stored.plan.complete && !confirm {
            return Err(ToolError::new(
                ErrorCode::ConfirmationRequired,
                format!("plan `{plan_id}` leaves references out of reach: it needs confirm:true"),
            )
            .with_hint("review `unreachable` of the plan, then repeat with confirm:true"));
        }
        let set: Arc<ExportSet> = stored.set.clone();
        let plc = set.plc.clone();
        let mut st = self.work.lock().await;
        let (created, snapshot_id, _hash, bound) = self
            .code_prepare(
                w,
                &mut st,
                &plc,
                format!("tia_code.apply {plan_id}"),
                Some(&set.project_hash),
                Some(crate::direct::OpSize::Bulk),
            )
            .await?;
        if self.is_direct()
            && let Some(id) = &snapshot_id
        {
            tracing::info!(backup = %id, "tia_code.apply: backup taken");
        }
        let rb = Rollback {
            core: self,
            w,
            snapshot_id: snapshot_id.clone(),
            reimport: None,
        };
        // 1. Declarations held by the project.
        let mut renamed_block: Option<(ObjectPath, ObjectPath)> = None;
        for op in &stored.ops {
            let r = match op {
                DeclOp::RenameTag {
                    table,
                    name,
                    new_name,
                } => rpc_call::<rpc::TagsRenameTag>(
                    w,
                    &RenameTagParams {
                        table: table.clone(),
                        name: name.clone(),
                        new_name: new_name.clone(),
                        dry_run: false,
                    },
                )
                .await
                .map(|_| ()),
                DeclOp::RenameBlock { path, new_name } => rpc_call::<rpc::BlocksRename>(
                    w,
                    &RenameBlockParams {
                        path: path.clone(),
                        new_name: new_name.clone(),
                        dry_run: false,
                    },
                )
                .await
                .map(|r| renamed_block = Some((path.clone(), r.path))),
                DeclOp::SetTagType {
                    table,
                    name,
                    datatype,
                } => rpc_call::<rpc::TagsSetTag>(
                    w,
                    &SetTagParams {
                        table: table.clone(),
                        name: name.clone(),
                        datatype: Some(datatype.clone()),
                        address: None,
                        comment: None,
                        retain: None,
                        accessible: None,
                        visible: None,
                        writable: None,
                        comments: None,
                        dry_run: false,
                    },
                )
                .await
                .map(|_| ()),
            };
            if let Err(e) = r {
                return Err(rb
                    .fail(
                        e.code,
                        format!("{} failed: {}", to_method(op), e.message),
                        Vec::new(),
                    )
                    .await);
            }
        }
        // 2. Every file with edits: already updated by TIA, or re-imported / regenerated.
        let mut units = Vec::new();
        let mut change_entries = Vec::new();
        let mut change_omitted = 0usize;
        for u in stored
            .plan
            .affected
            .iter()
            .filter(|u| u.format != SourceFormat::TagsJson)
        {
            let Some(entry) = set.entry(&u.file).cloned() else {
                return Err(rb
                    .fail(
                        ErrorCode::Internal,
                        format!("`{}` is not part of export set {}", u.file, set.id),
                        Vec::new(),
                    )
                    .await);
            };
            let original = match set.read(&u.file) {
                Ok(b) => String::from_utf8_lossy(&b).into_owned(),
                Err(e) => return Err(rb.fail(e.code, e.message, Vec::new()).await),
            };
            let expected = match tia_analysis::apply_edits(&stored.plan, &u.file, &original) {
                Ok(t) => t,
                Err(m) => {
                    return Err(rb
                        .fail(
                            ErrorCode::Internal,
                            format!("applying the edits to {}: {m}", u.file),
                            Vec::new(),
                        )
                        .await);
                }
            };
            let path = match &renamed_block {
                Some((old, new)) if *old == entry.path => new.clone(),
                _ => entry.path.clone(),
            };
            let action = match (entry.kind, u.format) {
                (EntryKind::Block, SourceFormat::Xml) => {
                    let fresh = self.export_after_compile(w, &path, ExportFormat::Xml).await;
                    match fresh {
                        Ok((t, _)) if norm(&t) == norm(&expected) => "already_updated",
                        Ok(_) => match self.import_xml_text(w, &plc, &path, &expected).await {
                            Ok(_) => "imported",
                            Err(e) => {
                                return Err(rb
                                    .fail(
                                        e.code,
                                        format!("importing `{path}` failed: {}", e.message),
                                        Vec::new(),
                                    )
                                    .await);
                            }
                        },
                        Err(e) => {
                            return Err(rb
                                .fail(
                                    e.code,
                                    format!("exporting `{path}` failed: {}", e.message),
                                    Vec::new(),
                                )
                                .await);
                        }
                    }
                }
                (kind @ (EntryKind::Block | EntryKind::Udt), SourceFormat::Scl) => {
                    let fresh = if kind == EntryKind::Block {
                        self.export_after_compile(w, &path, ExportFormat::SclSource)
                            .await
                            .ok()
                    } else {
                        None
                    };
                    if fresh.is_some_and(|(t, _)| norm(&t) == norm(&expected)) {
                        "already_updated"
                    } else {
                        let ext = entry.source_ext.clone().unwrap_or_else(|| {
                            if kind == EntryKind::Udt { ".udt" } else { ".scl" }.to_owned()
                        });
                        let p = CreateFromSourceParams {
                            plc: plc.clone(),
                            group: if kind == EntryKind::Block {
                                group_of(&path)
                            } else {
                                None
                            },
                            file_name: source_file_name(path.name(), &ext),
                            source_text: expected.trim_start_matches('\u{feff}').to_owned(),
                            overwrite: true,
                            dry_run: false,
                        };
                        match rpc_call::<rpc::BlocksCreateFromSource>(w, &p).await {
                            Ok(_) => "regenerated",
                            Err(e) => {
                                return Err(rb
                                    .fail(
                                        e.code,
                                        format!("regenerating `{path}` from source failed: {}", e.message),
                                        Vec::new(),
                                    )
                                    .await);
                            }
                        }
                    }
                }
                _ => {
                    return Err(rb
                        .fail(
                            ErrorCode::UnsupportedByApi,
                            format!("`{}` ({:?}) cannot be re-imported by apply", u.file, u.format),
                            Vec::new(),
                        )
                        .await);
                }
            };
            units.push(json!({"unit": u.unit, "path": path, "file": u.file, "action": action}));
            if change_entries.len() < crate::changes::MAX_CHANGE_OBJECTS {
                change_entries.push(crate::changes::summarize_texts(
                    &path.to_string(),
                    Some(&original),
                    &expected,
                    u.format == SourceFormat::Scl,
                ));
            } else {
                change_omitted += 1;
            }
        }
        // 3. Compile the PLC.
        let compile = match rpc_call::<rpc::PlcCompile>(
            w,
            &CompileParams {
                path: ObjectPath::from_segments([plc.as_str()])
                    .map_err(|e| ToolError::validation(e.to_string()))?,
                dry_run: false,
                max_messages: None,
                severity: None,
            },
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                return Err(rb
                    .fail(
                        e.code,
                        format!("compiling `{plc}` failed: {}", e.message),
                        Vec::new(),
                    )
                    .await);
            }
        };
        if compile.errors > 0 {
            return Err(rb
                .fail(
                    ErrorCode::CompileFailed,
                    format!(
                        "`{plc}` does not compile after the rename ({} error(s))",
                        compile.errors
                    ),
                    compile_diags(&compile),
                )
                .await);
        }
        self.code_state().remove_plan(plan_id);
        let mut data = json!({
            "plan_id": plan_id,
            "applied": true,
            "symbol": stored.plan.symbol,
            "new_name": stored.plan.new_name,
            "worker_ops": stored.ops,
            "units": units,
            "compile": {"state": compile.state, "errors": compile.errors, "warnings": compile.warnings},
            "unreachable": stored.plan.unreachable,
            "snapshot_id": snapshot_id,
            "before_set": bound,
        });
        if let Some(info) = created {
            data["working_copy"] = info;
        }
        let mut out = ToolOutput::new(data);
        crate::changes::attach(&mut out, change_entries, change_omitted);
        out.diagnostics = compile_diags(&compile);
        out.snapshot_id = snapshot_id.clone();
        let reach =
            "references outside the PLC exports (HMI, other PLCs, libraries) are listed in unreachable";
        Ok(match &snapshot_id {
            Some(id) if self.is_direct() => out.hint(format!(
                "renamed in the open project (not saved); backup {id} was taken before: \
                 tia_session(action=restore_backup, backup_id=\"{id}\", confirm=true) restores it; {reach}"
            )),
            Some(id) => out.hint(format!(
                "renamed on the working copy; tia_session(action=rollback, snapshot_id=\"{id}\", confirm=true) \
                 undoes it; {reach}"
            )),
            None => out.hint(crate::direct::UNSAVED_HINT).hint(reach),
        })
    }
}

/// An export refused because the block is not compiled (worker hint, see docs/worker-protocol.md).
pub(crate) fn is_inconsistent(e: &ToolError) -> bool {
    e.hint.as_deref().is_some_and(|h| h.contains("compile the block")) || e.message.contains("inconsistent")
}

fn to_method(op: &DeclOp) -> &'static str {
    match op {
        DeclOp::RenameTag { .. } => "tags.rename_tag",
        DeclOp::RenameBlock { .. } => "blocks.rename",
        DeclOp::SetTagType { .. } => "tags.set_tag",
    }
}

/// TIA's message lines of a failed import (`details.messages` of the worker error), else the message.
fn import_messages(e: &CallError) -> Vec<String> {
    let lines: Vec<String> = e
        .details
        .as_ref()
        .and_then(|d| d.get("messages"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    if lines.is_empty() {
        e.message.lines().map(str::to_owned).collect()
    } else {
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(norm("\u{feff}a\r\nb\n\n"), "a\nb");
        assert_eq!(source_file_name("FB Motor.x", ".scl"), "FB_Motor_x.scl");
        let p = ObjectPath::parse("PLC_1/Program blocks/FC_1").unwrap();
        assert_eq!(group_of(&p), None);
        let p = ObjectPath::parse("PLC_1/Program blocks/Motors/FB_Motor").unwrap();
        assert_eq!(group_of(&p).unwrap().to_string(), "PLC_1/Program blocks/Motors");
        assert_eq!(plan_id("s", "tag:A", "B"), plan_id("s", "tag:A", "B"));
        assert_ne!(plan_id("s", "tag:A", "B"), plan_id("s", "tag:A", "C"));
        let op = DeclOp::RenameBlock {
            path: p,
            new_name: "X".into(),
        };
        let v = serde_json::to_value(&op).unwrap();
        assert_eq!(v["method"], "blocks.rename");
        assert_eq!(to_method(&op), "blocks.rename");
    }
}
