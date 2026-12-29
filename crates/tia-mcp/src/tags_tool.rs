//! `tia_tags` bulk and file actions (docs/worker-protocol.md §6.9): `create_tags_bulk`, `set_tag`,
//! `set_tags_bulk`, `rename_tag`, `export_table`, `import_table`.
//!
//! Each write is **one** worker method, so one Openness transaction and one TIA undo step (ADR-0020).
//! Before a bulk create or an import the server reads the PLC's tags (`tags.list_tables` +
//! `tags.list_tags`) and computes the conflict report in Rust (`tia_analysis::tag_table`): duplicate
//! names are errors (nothing is written, `VALIDATION_FAILED` with one diagnostic per conflict),
//! duplicate or overlapping addresses are warnings (TIA accepts them). An all-or-nothing worker
//! result with `errors` becomes `VALIDATION_FAILED` too, so a call that wrote nothing never looks
//! like a successful write.

use serde_json::{Value, json};
use tia_analysis::tag_table::{TagConflict, TagRef, parse_tag_table_xml, tag_conflicts};
use tia_protocol::methods::rpc;
use tia_protocol::{
    BulkItemError, CreateTagsBulkParams, Diagnostic, ImportTableParams, ListTagsParams, NewTag, ObjectPath,
    PlcParams, RenameTagParams, SetTagParams, SetTagsBulkParams, Severity, TableParams, TagUpdate,
};
use tia_supervisor::WorkerConnection;

use crate::core::{Core, rpc_call, to_value};
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::tools::TagsArgs;

/// At most this many tags per bulk call.
pub(crate) const MAX_BULK_TAGS: usize = 1000;

fn conflict_diagnostic(c: &TagConflict) -> Diagnostic {
    Diagnostic {
        severity: if c.is_error() {
            Severity::Error
        } else {
            Severity::Warning
        },
        path: Some(c.name.clone()),
        line: None,
        code: Some(
            serde_json::to_value(c.kind)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
        ),
        message: c.message.clone(),
    }
}

fn item_diagnostic(e: &BulkItemError) -> Diagnostic {
    Diagnostic {
        severity: Severity::Error,
        path: Some(e.name.clone()),
        line: None,
        code: Some(e.code.as_str().to_owned()),
        message: e.message.clone(),
    }
}

/// `VALIDATION_FAILED` listing every conflict / item error as a diagnostic.
fn refused(what: &str, n_errors: usize, diagnostics: Vec<Diagnostic>, hint: &str) -> ToolError {
    let mut e = ToolError::validation(format!(
        "{what}: {n_errors} error(s), nothing was written (see diagnostics)"
    ))
    .with_hint(hint);
    e.diagnostics = Some(Box::new(diagnostics));
    e
}

fn check_count(n: usize) -> Result<(), ToolError> {
    if n == 0 || n > MAX_BULK_TAGS {
        return Err(ToolError::validation(format!(
            "tags must list 1 to {MAX_BULK_TAGS} tags, got {n}"
        )));
    }
    Ok(())
}

fn plc_of(table: &ObjectPath) -> String {
    table.segments().first().cloned().unwrap_or_default()
}

/// Every tag of the PLC (all tables, all pages) as conflict-check input.
async fn plc_tags(w: &dyn WorkerConnection, plc: &str) -> Result<Vec<TagRef>, ToolError> {
    let tables = rpc_call::<rpc::TagsListTables>(w, &PlcParams { plc: plc.to_owned() }).await?;
    let mut out = Vec::new();
    for t in tables.tables {
        let mut cursor = None;
        loop {
            let page = rpc_call::<rpc::TagsListTags>(
                w,
                &ListTagsParams {
                    table: t.path.clone(),
                    cursor: cursor.take(),
                    limit: Some(tia_protocol::page::MAX_LIMIT),
                },
            )
            .await?;
            out.extend(page.tags.into_iter().map(|g| TagRef {
                table: t.path.to_string(),
                name: g.name,
                datatype: g.datatype,
                address: (!g.address.is_empty()).then_some(g.address),
            }));
            match page.next_cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
        // Constants share the name space of tags.
        if let Ok(c) = rpc_call::<rpc::TagsListConstants>(
            w,
            &TableParams {
                table: t.path.clone(),
            },
        )
        .await
        {
            out.extend(c.constants.into_iter().map(|k| TagRef {
                table: t.path.to_string(),
                name: k.name,
                datatype: k.datatype,
                address: None,
            }));
        }
    }
    Ok(out)
}

/// Conflicts as data (`conflicts`) and warnings as envelope diagnostics.
fn with_conflicts(mut out: ToolOutput, conflicts: &[TagConflict]) -> ToolOutput {
    if let Value::Object(m) = &mut out.data {
        m.insert("conflicts".into(), json!(conflicts));
    }
    out.diagnostics.extend(conflicts.iter().map(conflict_diagnostic));
    if !conflicts.is_empty() {
        out = out.warn(
            "TAG_ADDRESS_CONFLICT",
            format!(
                "{} address conflict(s) with other tags (TIA accepts overlapping addresses; check they are intended)",
                conflicts.len()
            ),
        );
    }
    out
}

impl Core {
    /// The §6.9 `tia_tags` actions.
    pub(crate) async fn tags_more(&self, w: &dyn WorkerConnection, a: TagsArgs) -> ToolResult {
        match a {
            TagsArgs::CreateTagsBulk { table, tags, dry_run } => {
                self.create_tags_bulk(w, table, tags, dry_run).await
            }
            TagsArgs::SetTag {
                table,
                name,
                datatype,
                address,
                comment,
                comments,
                accessible,
                visible,
                writable,
                retain,
                dry_run,
            } => {
                let p = SetTagParams {
                    table,
                    name,
                    datatype,
                    address,
                    comment,
                    retain,
                    accessible,
                    visible,
                    writable,
                    comments,
                    dry_run,
                };
                Ok(ToolOutput::new(to_value(
                    rpc_call::<rpc::TagsSetTag>(w, &p).await?,
                )))
            }
            TagsArgs::SetTagsBulk { table, tags, dry_run } => {
                self.set_tags_bulk(w, table, tags, dry_run).await
            }
            TagsArgs::RenameTag {
                table,
                name,
                new_name,
                dry_run,
            } => {
                let p = RenameTagParams {
                    table,
                    name,
                    new_name,
                    dry_run,
                };
                Ok(ToolOutput::new(to_value(
                    rpc_call::<rpc::TagsRenameTag>(w, &p).await?,
                )))
            }
            TagsArgs::ExportTable { table } => {
                let r = rpc_call::<rpc::TagsExportTable>(w, &TableParams { table: table.clone() }).await?;
                let entry = self.exports.register_worker_ref(&r)?;
                Ok(ToolOutput::new(json!({
                    "table": table,
                    "format": "xml",
                    "export_id": entry.export_id,
                    "uri": entry.uri,
                    "bytes": entry.bytes,
                    "sha256": entry.sha256,
                    "media_type": entry.media_type,
                }))
                .hint(format!(
                    "read it with resources/read {} or tia_exports(action=read, export_id=\"{}\"); import it with \
                     tia_tags(action=import_table, export_id=\"{}\")",
                    entry.uri, entry.export_id, entry.export_id
                )))
            }
            TagsArgs::ImportTable {
                plc,
                group,
                document,
                export_id,
                file,
                overwrite,
                dry_run,
            } => {
                self.import_table(w, plc, group, (document, export_id, file), overwrite, dry_run)
                    .await
            }
            _ => Err(ToolError::internal(
                "dispatch",
                &"tia_tags action routed to tags_more()",
            )),
        }
    }

    async fn create_tags_bulk(
        &self,
        w: &dyn WorkerConnection,
        table: ObjectPath,
        tags: Vec<NewTag>,
        dry_run: bool,
    ) -> ToolResult {
        check_count(tags.len())?;
        let existing = plc_tags(w, &plc_of(&table)).await?;
        let new: Vec<TagRef> = tags
            .iter()
            .map(|t| TagRef {
                table: table.to_string(),
                name: t.name.clone(),
                datatype: t.datatype.clone(),
                address: t.address.clone().filter(|a| !a.is_empty()),
            })
            .collect();
        let conflicts = tag_conflicts(&new, &existing, None);
        let errors = conflicts.iter().filter(|c| c.is_error()).count();
        if errors > 0 {
            return Err(refused(
                "create_tags_bulk",
                errors,
                conflicts.iter().map(conflict_diagnostic).collect(),
                "rename or drop the conflicting tags and call again (dry_run:true reports without writing)",
            ));
        }
        let r =
            rpc_call::<rpc::TagsCreateTagsBulk>(w, &CreateTagsBulkParams { table, tags, dry_run }).await?;
        if !r.errors.is_empty() {
            return Err(refused(
                "create_tags_bulk",
                r.errors.len(),
                r.errors.iter().map(item_diagnostic).collect(),
                "fix the listed tags and call again",
            ));
        }
        let warnings: Vec<TagConflict> = conflicts;
        Ok(with_conflicts(ToolOutput::new(to_value(&r)), &warnings))
    }

    async fn set_tags_bulk(
        &self,
        w: &dyn WorkerConnection,
        table: ObjectPath,
        tags: Vec<TagUpdate>,
        dry_run: bool,
    ) -> ToolResult {
        check_count(tags.len())?;
        let r = rpc_call::<rpc::TagsSetTagsBulk>(w, &SetTagsBulkParams { table, tags, dry_run }).await?;
        if !r.errors.is_empty() {
            return Err(refused(
                "set_tags_bulk",
                r.errors.len(),
                r.errors.iter().map(item_diagnostic).collect(),
                "fix the listed tags and call again (dry_run:true validates without writing)",
            ));
        }
        Ok(ToolOutput::new(to_value(&r)))
    }

    async fn import_table(
        &self,
        w: &dyn WorkerConnection,
        plc: String,
        group: Option<ObjectPath>,
        source: (Option<String>, Option<String>, Option<String>),
        overwrite: bool,
        dry_run: bool,
    ) -> ToolResult {
        // The text (for the report) and the file the worker imports (export folder).
        let (text, worker_path, scratch) = match source {
            (Some(doc), None, None) => {
                let f = self.code_scratch_file("tag-table.xml", &doc)?;
                (doc, f.clone(), Some(f))
            }
            (None, Some(id), None) => {
                let path = self.exports.get(&id)?.path;
                let text = std::fs::read_to_string(&path).map_err(|e| {
                    ToolError::validation(format!("export `{id}` cannot be read as text: {e}"))
                })?;
                (text, path, None)
            }
            (None, None, Some(file)) => {
                let text = self.read_input(&file, "file")?;
                let f = self.code_scratch_file("tag-table.xml", &text)?;
                (text, f.clone(), Some(f))
            }
            _ => {
                return Err(ToolError::validation(
                    "pass exactly one of document / export_id / file",
                ));
            }
        };
        let result = self
            .import_table_checked(w, plc, group, &text, worker_path, overwrite, dry_run)
            .await;
        if let Some(f) = scratch {
            let _ = std::fs::remove_file(f);
        }
        result
    }

    #[allow(clippy::too_many_arguments)] // the import's arguments, passed through once
    async fn import_table_checked(
        &self,
        w: &dyn WorkerConnection,
        plc: String,
        group: Option<ObjectPath>,
        text: &str,
        worker_path: std::path::PathBuf,
        overwrite: bool,
        dry_run: bool,
    ) -> ToolResult {
        let doc = parse_tag_table_xml(text).map_err(|e| {
            ToolError::validation(format!("not a SimaticML tag table: {e}"))
                .with_hint("export one with tia_tags(action=export_table); one SW.Tags.PlcTagTable per call")
        })?;
        let existing = plc_tags(w, &plc).await?;
        // The table an overwrite replaces (same name, case-insensitive) is not compared.
        let replaced = existing
            .iter()
            .find(|e| {
                ObjectPath::parse(&e.table)
                    .ok()
                    .is_some_and(|p| p.name().eq_ignore_ascii_case(&doc.name))
            })
            .map(|e| e.table.clone());
        if replaced.is_some() && !overwrite {
            return Err(ToolError::new(
                tia_protocol::ErrorCode::AlreadyExists,
                format!("tag table `{}` already exists in `{plc}`", doc.name),
            )
            .with_hint(
                "pass overwrite:true (with confirm:true) to replace it, or rename the table in the document",
            ));
        }
        let new: Vec<TagRef> = doc
            .tags
            .iter()
            .map(|t| TagRef {
                table: doc.name.clone(),
                name: t.name.clone(),
                datatype: t.datatype.clone(),
                address: t.address.clone(),
            })
            .chain(doc.constants.iter().map(|c| TagRef {
                table: doc.name.clone(),
                name: c.name.clone(),
                datatype: c.datatype.clone(),
                address: None,
            }))
            .collect();
        let conflicts = tag_conflicts(&new, &existing, replaced.as_deref());
        let errors = conflicts.iter().filter(|c| c.is_error()).count();
        if errors > 0 {
            return Err(refused(
                "import_table",
                errors,
                conflicts.iter().map(conflict_diagnostic).collect(),
                "rename the conflicting tags in the document (or in the project) and import again",
            ));
        }
        let p = ImportTableParams {
            plc,
            group,
            export_id: None,
            path: Some(worker_path.to_string_lossy().into_owned()),
            overwrite,
            dry_run,
        };
        let r = rpc_call::<rpc::TagsImportTable>(w, &p).await?;
        let mut v = to_value(&r);
        if let Value::Object(m) = &mut v {
            m.insert("table_name".into(), json!(doc.name));
            m.insert("tags".into(), json!(doc.tags.len()));
            m.insert("constants".into(), json!(doc.constants.len()));
        }
        Ok(with_conflicts(ToolOutput::new(v), &conflicts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tia_analysis::tag_table::ConflictKind;

    #[test]
    fn diagnostics_carry_kind_and_severity() {
        let c = TagConflict {
            kind: ConflictKind::AddressOverlap,
            severity: "warning".into(),
            name: "A".into(),
            address: Some("%M0.0".into()),
            other: "P/T/B".into(),
            message: "m".into(),
        };
        let d = conflict_diagnostic(&c);
        assert_eq!(d.severity, Severity::Warning);
        assert_eq!(d.code.as_deref(), Some("address_overlap"));
        let out = with_conflicts(ToolOutput::new(json!({"changed": true})), &[c]);
        assert_eq!(out.data["conflicts"][0]["kind"], "address_overlap");
        assert_eq!(out.warnings[0].code, "TAG_ADDRESS_CONFLICT");
        let e = refused("x", 1, vec![d], "h");
        assert_eq!(e.code, tia_protocol::ErrorCode::ValidationFailed);
        assert_eq!(e.diagnostics.unwrap().len(), 1);
        assert!(check_count(0).is_err() && check_count(1001).is_err() && check_count(1).is_ok());
    }
}
