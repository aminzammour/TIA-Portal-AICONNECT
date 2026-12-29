//! M6 tool actions: data (`tia_udt`, `tia_db`, constants and tables of `tia_tags`, block source and
//! delete of `tia_blocks`), libraries (`tia_lib`) and the generic object layer writes
//! (`tia_object` set_attributes / invoke).
//!
//! `tia_object(action=invoke)` has no static class: the worker resolves the member by reflection
//! (`object.invoke` with `dry_run`), the class of that member comes from the embedded
//! `policy/method-classes.toml` (property reads `P:` are R; unclassified methods X), then the
//! normal policy decision, working copy and snapshot apply to that class (docs/mcp-design.md).

use std::path::Path;
use std::sync::OnceLock;

use serde_json::{Value, json};
use tia_policy::MethodPolicy;
use tia_protocol::methods::rpc;
use tia_protocol::{
    BlockExportParams, CreateConstantParams, CreateFromSourceParams, CreateInstanceParams, CreateTableParams,
    DeleteConstantParams, DeletePathParams, EmptyParams, ExportFormat, ExportRef, ImportXmlParams,
    InvokeParams, LibCreateMasterCopyParams, LibInstantiateParams, LibOpenGlobalParams, LibraryParams,
    ObjectPath, SafetyClass, SetStartValuesParams, TableParams, UdtExportFormat, UdtExportParams,
};
use tia_supervisor::WorkerConnection;

use crate::core::{Core, local_page, rpc_call, to_value};
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::tools::{BlocksArgs, DbArgs, LibArgs, ObjectArgs, TagsArgs, UdtArgs};

/// `policy/method-classes.toml`, compiled in (the agent cannot change the policy at run time).
const METHOD_CLASSES: &str = include_str!("../../../policy/method-classes.toml");

/// The method policy of the generic layer (parsed once).
pub(crate) fn method_policy() -> &'static MethodPolicy {
    static P: OnceLock<MethodPolicy> = OnceLock::new();
    P.get_or_init(|| {
        MethodPolicy::from_toml_str(METHOD_CLASSES).unwrap_or_else(|e| {
            // A broken policy file is caught by tests; at run time everything falls back to X.
            tracing::error!("policy/method-classes.toml does not parse: {e}; every method is class X");
            MethodPolicy::default()
        })
    })
}

/// Safety class of a member id resolved by `object.invoke`: property reads are R, methods by the
/// method policy (unclassified = X).
pub(crate) fn member_class(member_id: &str) -> SafetyClass {
    if member_id.starts_with("P:") {
        SafetyClass::R
    } else {
        method_policy().class_of(member_id)
    }
}

/// Whether the member has an explicit or pattern entry (else the class is the default X).
pub(crate) fn member_classified(member_id: &str) -> bool {
    member_id.starts_with("P:") || method_policy().is_classified(member_id)
}

/// Hint of a refused class-D invoke (ADR-0026).
pub(crate) const D_MEMBER_HINT: &str = "online work goes through the typed actions, which check the online allowlist, \
     the one-time token and the password rule (ADR-0016 / ADR-0023): tia_online(action=go_online | go_offline | \
     compare | download_check | download), tia_hw(action=protect_plc_configuration). tia_server(action=list_actions, \
     tool=\"tia_online\") lists them. Other class-D members (passwords, protection, credentials, upload, redundancy) \
     have no typed action yet: do it in TIA Portal";

/// The typed action that covers a class-D member, if any (ADR-0026).
pub(crate) fn typed_action_for(member_id: &str) -> Option<&'static str> {
    const MAP: &[(&str, &str)] = &[
        (
            "M:Siemens.Engineering.Online.OnlineProvider.GoOnline",
            "tia_online(action=go_online)",
        ),
        (
            "M:Siemens.Engineering.Online.OnlineProvider.GoOffline",
            "tia_online(action=go_offline)",
        ),
        (
            "M:Siemens.Engineering.Download.DownloadProvider.Download(",
            "tia_online(action=download_check, then download)",
        ),
        (
            "M:Siemens.Engineering.SW.PlcSoftware.CompareToOnline",
            "tia_online(action=compare)",
        ),
        (
            "M:Siemens.Engineering.Connection.ConnectionConfiguration.ApplyConfiguration(",
            "tia_online (the target of go_online / compare / download)",
        ),
        (
            "M:Siemens.Engineering.HW.Features.PlcMasterSecretConfigurator.Protect(",
            "tia_hw(action=protect_plc_configuration)",
        ),
        (
            "M:Siemens.Engineering.HW.Features.PlcMasterSecretConfigurator.ProtectAllPlcConfigurationWithPassword(",
            "tia_hw(action=protect_plc_configuration)",
        ),
    ];
    MAP.iter()
        .find(|(p, _)| member_id.starts_with(p))
        .map(|(_, a)| *a)
}

/// `PERMISSION_MODE` for an invoke of a class-D member: never through the generic layer (ADR-0026), whatever the
/// mode and token, because it would bypass the online allowlist and the password rule of the typed actions.
pub(crate) fn d_member_refusal(member_id: &str) -> ToolError {
    let typed = typed_action_for(member_id);
    let hint = match typed {
        Some(a) => format!("use {a}. {D_MEMBER_HINT}"),
        None => D_MEMBER_HINT.to_owned(),
    };
    ToolError::new(
        tia_protocol::ErrorCode::PermissionMode,
        format!(
            "{member_id} is class D (online / device / credentials): tia_object never invokes class-D members (ADR-0026){}",
            typed.map(|a| format!("; the typed action is {a}")).unwrap_or_default()
        ),
    )
    .with_hint(hint)
}

/// The first `TYPE "Name"` / `DATA_BLOCK "Name"` of a source text, as a file name stem.
pub(crate) fn source_stem(source: &str, keyword: &str) -> Option<String> {
    for line in source.lines() {
        let t = line.trim_start();
        let Some(rest) = t.strip_prefix(keyword) else {
            continue;
        };
        if !rest.starts_with([' ', '\t']) {
            continue;
        }
        let rest = rest.trim_start();
        let name: String = if let Some(q) = rest.strip_prefix('"') {
            q.chars().take_while(|c| *c != '"').collect()
        } else {
            rest.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect()
        };
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .take(90)
            .collect();
        if !safe.is_empty() {
            return Some(safe);
        }
    }
    None
}

fn export_output(core: &Core, object: &ObjectPath, format: &str, r: &ExportRef) -> ToolResult {
    let entry = core.exports.register_worker_ref(r)?;
    Ok(ToolOutput::new(json!({
        "object": object,
        "format": format,
        "export_id": entry.export_id,
        "uri": entry.uri,
        "bytes": entry.bytes,
        "sha256": entry.sha256,
        "media_type": entry.media_type,
    }))
    .hint(format!(
        "read it with resources/read {} or tia_exports(action=read, export_id=\"{}\")",
        entry.uri, entry.export_id
    )))
}

impl Core {
    /// `blocks.import_xml` from document text (scratch file) or an export of this session.
    #[allow(clippy::too_many_arguments)] // the six fields of the three import actions, passed through
    pub(crate) async fn import_xml_from(
        &self,
        w: &dyn WorkerConnection,
        plc: String,
        group: Option<ObjectPath>,
        document: Option<String>,
        export_id: Option<String>,
        overwrite: bool,
        dry_run: bool,
    ) -> ToolResult {
        let (path, scratch) = match (document, export_id) {
            (Some(doc), None) => {
                let f = self.code_scratch_file("import.xml", &doc)?;
                (f.clone(), Some(f))
            }
            (None, Some(id)) => (self.exports.get(&id)?.path, None),
            _ => {
                return Err(ToolError::validation("pass exactly one of document / export_id"));
            }
        };
        let r = rpc_call::<rpc::BlocksImportXml>(
            w,
            &ImportXmlParams {
                plc,
                group,
                export_id: None,
                path: Some(path.to_string_lossy().into_owned()),
                overwrite,
                dry_run,
            },
        )
        .await;
        if let Some(f) = scratch {
            let _ = std::fs::remove_file(f);
        }
        let out = ToolOutput::new(to_value(r?));
        Ok(if dry_run {
            out
        } else {
            out.hint("compile with tia_blocks(action=compile) and read it back with an export")
        })
    }

    async fn create_from_source(&self, w: &dyn WorkerConnection, p: CreateFromSourceParams) -> ToolResult {
        let dry_run = p.dry_run;
        let r = rpc_call::<rpc::BlocksCreateFromSource>(w, &p).await?;
        let out = match &r.compile {
            Some(c) => {
                let mut o = crate::core::compile_output(c);
                o.data = to_value(&r);
                o
            }
            None => ToolOutput::new(to_value(&r)),
        };
        Ok(if dry_run {
            out
        } else {
            out.hint("read the result back with an export (tia_blocks export_xml / tia_udt export)")
        })
    }

    pub(crate) async fn blocks_m6(&self, w: &dyn WorkerConnection, a: BlocksArgs) -> ToolResult {
        match a {
            BlocksArgs::CreateFromSource {
                plc,
                file_name,
                source,
                group,
                overwrite,
                dry_run,
                ..
            } => {
                self.create_from_source(
                    w,
                    CreateFromSourceParams {
                        plc,
                        group,
                        file_name,
                        source_text: source,
                        overwrite,
                        dry_run,
                    },
                )
                .await
            }
            BlocksArgs::Delete { path, dry_run, .. } => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::BlocksDelete>(w, &DeletePathParams { path, dry_run }).await?,
            ))),
            BlocksArgs::ImportXml {
                plc,
                group,
                document,
                export_id,
                overwrite,
                dry_run,
                ..
            } => {
                self.import_xml_from(w, plc, group, document, export_id, overwrite, dry_run)
                    .await
            }
            _ => Err(ToolError::internal("dispatch", &"not an M6 tia_blocks action")),
        }
    }

    pub(crate) async fn udt(&self, w: &dyn WorkerConnection, a: UdtArgs) -> ToolResult {
        match a {
            UdtArgs::List { plc, cursor, limit } => {
                let r = rpc_call::<rpc::UdtList>(w, &tia_protocol::PlcParams { plc }).await?;
                local_page("udts", &r.udts, cursor, limit)
            }
            UdtArgs::Create {
                plc,
                source,
                group,
                overwrite,
                dry_run,
            } => {
                let stem = source_stem(&source, "TYPE").unwrap_or_else(|| "udt_source".into());
                self.create_from_source(
                    w,
                    CreateFromSourceParams {
                        plc,
                        group,
                        file_name: format!("{stem}.udt"),
                        source_text: source,
                        overwrite,
                        dry_run,
                    },
                )
                .await
            }
            UdtArgs::Export { path, format } => {
                let format = format.unwrap_or(UdtExportFormat::Xml);
                let r = rpc_call::<rpc::UdtExport>(
                    w,
                    &UdtExportParams {
                        path: path.clone(),
                        format,
                    },
                )
                .await?;
                let f = match format {
                    UdtExportFormat::Xml => "xml",
                    UdtExportFormat::SclSource => "scl_source",
                };
                export_output(self, &path, f, &r)
            }
            UdtArgs::Import {
                plc,
                group,
                document,
                export_id,
                overwrite,
                dry_run,
            } => {
                self.import_xml_from(w, plc, group, document, export_id, overwrite, dry_run)
                    .await
            }
            UdtArgs::Delete { path, dry_run, .. } => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::UdtDelete>(w, &DeletePathParams { path, dry_run }).await?,
            ))),
        }
    }

    pub(crate) async fn db(&self, w: &dyn WorkerConnection, a: DbArgs) -> ToolResult {
        match a {
            DbArgs::CreateGlobal {
                plc,
                source,
                group,
                overwrite,
                dry_run,
            } => {
                let stem = source_stem(&source, "DATA_BLOCK").unwrap_or_else(|| "db_source".into());
                self.create_from_source(
                    w,
                    CreateFromSourceParams {
                        plc,
                        group,
                        file_name: format!("{stem}.db"),
                        source_text: source,
                        overwrite,
                        dry_run,
                    },
                )
                .await
            }
            DbArgs::CreateInstance {
                plc,
                name,
                fb,
                group,
                dry_run,
            } => {
                let r = rpc_call::<rpc::DbCreateInstance>(
                    w,
                    &CreateInstanceParams {
                        plc,
                        group,
                        name,
                        fb,
                        dry_run,
                    },
                )
                .await?;
                Ok(match &r.compile {
                    Some(c) => {
                        let mut o = crate::core::compile_output(c);
                        o.data = to_value(&r);
                        o
                    }
                    None => ToolOutput::new(to_value(&r)),
                })
            }
            DbArgs::ReadInterface {
                path,
                member,
                depth,
                max_members,
            } => self.db_read_interface(w, path, member, depth, max_members).await,
            DbArgs::SetStartValues {
                path,
                values,
                dry_run,
            } => {
                if values.is_empty() {
                    return Err(ToolError::validation("values is empty"));
                }
                Ok(ToolOutput::new(to_value(
                    rpc_call::<rpc::DbSetStartValues>(
                        w,
                        &SetStartValuesParams {
                            path,
                            values,
                            dry_run,
                        },
                    )
                    .await?,
                )))
            }
            DbArgs::Export { path } => {
                let r = rpc_call::<rpc::BlocksExport>(
                    w,
                    &BlockExportParams {
                        path: path.clone(),
                        format: ExportFormat::Xml,
                    },
                )
                .await?;
                export_output(self, &path, "xml", &r)
            }
            DbArgs::Import {
                plc,
                group,
                document,
                export_id,
                overwrite,
                dry_run,
            } => {
                self.import_xml_from(w, plc, group, document, export_id, overwrite, dry_run)
                    .await
            }
            DbArgs::Delete { path, dry_run, .. } => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::BlocksDelete>(w, &DeletePathParams { path, dry_run }).await?,
            ))),
        }
    }

    pub(crate) async fn tags_m6(&self, w: &dyn WorkerConnection, a: TagsArgs) -> ToolResult {
        match a {
            TagsArgs::CreateTable {
                plc,
                name,
                group,
                dry_run,
            } => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::TagsCreateTable>(
                    w,
                    &CreateTableParams {
                        plc,
                        name,
                        group,
                        dry_run,
                    },
                )
                .await?,
            ))),
            TagsArgs::ListConstants { table } => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::TagsListConstants>(w, &TableParams { table }).await?,
            ))),
            TagsArgs::CreateConstant {
                table,
                name,
                datatype,
                value,
                comment,
                dry_run,
            } => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::TagsCreateConstant>(
                    w,
                    &CreateConstantParams {
                        table,
                        name,
                        datatype,
                        value,
                        comment,
                        dry_run,
                    },
                )
                .await?,
            ))),
            TagsArgs::DeleteConstant {
                table, name, dry_run, ..
            } => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::TagsDeleteConstant>(w, &DeleteConstantParams { table, name, dry_run })
                    .await?,
            ))),
            _ => Err(ToolError::internal("dispatch", &"not an M6 tia_tags action")),
        }
    }

    pub(crate) async fn lib(&self, w: &dyn WorkerConnection, a: LibArgs) -> ToolResult {
        match a {
            LibArgs::ListLibraries {} => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::LibList>(w, &EmptyParams {}).await?,
            ))),
            LibArgs::OpenGlobal { file, name } => {
                let r = rpc_call::<rpc::LibOpenGlobal>(w, &LibOpenGlobalParams { file, name }).await?;
                let path = r.path.to_string();
                Ok(ToolOutput::new(to_value(r)).hint(format!(
                    "list its content with tia_lib(action=list_types, library=\"{path}\") or list_master_copies"
                )))
            }
            LibArgs::ListTypes {
                library,
                cursor,
                limit,
            } => {
                let r = rpc_call::<rpc::LibListTypes>(w, &LibraryParams { library }).await?;
                let mut out = local_page("types", &r.types, cursor, limit)?;
                if let Value::Object(m) = &mut out.data {
                    m.insert("folders".into(), to_value(&r.folders));
                }
                Ok(out)
            }
            LibArgs::ListMasterCopies {
                library,
                cursor,
                limit,
            } => {
                let r = rpc_call::<rpc::LibListMasterCopies>(w, &LibraryParams { library }).await?;
                let mut out = local_page("master_copies", &r.master_copies, cursor, limit)?;
                if let Value::Object(m) = &mut out.data {
                    m.insert("folders".into(), to_value(&r.folders));
                }
                Ok(out)
            }
            LibArgs::CreateMasterCopy {
                source,
                folder,
                dry_run,
            } => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::LibCreateMasterCopy>(
                    w,
                    &LibCreateMasterCopyParams {
                        source,
                        folder,
                        dry_run,
                    },
                )
                .await?,
            ))),
            LibArgs::Instantiate {
                source,
                target,
                dry_run,
            } => Ok(ToolOutput::new(to_value(
                rpc_call::<rpc::LibInstantiate>(
                    w,
                    &LibInstantiateParams {
                        source,
                        target,
                        dry_run,
                    },
                )
                .await?,
            ))),
        }
    }

    /// `tia_object(action=set_attributes)` (normal W flow: working copy + snapshot before).
    pub(crate) async fn object_set(&self, w: &dyn WorkerConnection, a: ObjectArgs) -> ToolResult {
        let ObjectArgs::SetAttributes {
            path,
            service,
            values,
            dry_run,
        } = a
        else {
            return Err(ToolError::internal("dispatch", &"not set_attributes"));
        };
        if values.is_empty() {
            return Err(ToolError::validation("values is empty"));
        }
        if let Some(k) = values
            .keys()
            .find(|k| k.to_ascii_lowercase().contains("password"))
        {
            return Err(ToolError::validation(format!(
                "attribute `{k}` holds a password: passwords are never accepted, stored or echoed"
            ))
            .with_hint("set protection and passwords in TIA Portal itself"));
        }
        let tag_path = path.clone();
        let r = rpc_call::<rpc::ObjectSetAttributes>(
            w,
            &tia_protocol::SetAttributesParams {
                path,
                service,
                values: values.into_iter().collect(),
                dry_run,
            },
        )
        .await
        .map_err(|e| tag_object_hint(e, &tag_path))?;
        Ok(ToolOutput::new(to_value(r)))
    }

    /// `tia_object(action=invoke)`: resolve, classify, decide, (working copy + snapshot), call.
    pub(crate) async fn object_invoke(
        &self,
        w: &dyn WorkerConnection,
        a: ObjectArgs,
        raw_args: &Value,
    ) -> ToolResult {
        let ObjectArgs::Invoke {
            path,
            service,
            composition,
            method,
            mut args,
            signature,
            confirm: _,
            token: _,
            dry_run,
        } = a
        else {
            return Err(ToolError::internal("dispatch", &"not invoke"));
        };
        // Input files must lie in an allowed root (the worker only checks that they are absolute).
        for v in &mut args {
            if let Some(f) = v.get("$file").and_then(Value::as_str) {
                let checked = self.check_path(Path::new(f))?;
                *v = json!({ "$file": checked.to_string_lossy() });
            }
        }
        let mut p = InvokeParams {
            path,
            service,
            composition,
            method,
            args,
            signature,
            expect_member: None,
            dry_run: true,
        };
        let resolved = rpc_call::<rpc::ObjectInvoke>(w, &p)
            .await
            .map_err(|e| create_block_hint(e, p.composition.as_deref(), &p.method))?;
        let member = resolved.member_id.clone();
        let class = member_class(&member);
        let classified = member_classified(&member);
        let describe = |mut data: Value, invoked: bool| {
            if let Value::Object(m) = &mut data {
                m.insert("class".into(), json!(class.as_str()));
                m.insert("classified".into(), json!(classified));
                m.insert("invoked".into(), json!(invoked));
            }
            data
        };
        if dry_run {
            let mut out = ToolOutput::new(describe(to_value(&resolved), false));
            out.data["dry_run"] = json!(true);
            out.data["invocable"] = json!(class != SafetyClass::D);
            if class == SafetyClass::D {
                let e = d_member_refusal(&member);
                out = out.warn("CLASS_D_NOT_INVOCABLE", e.message);
                if let Some(h) = e.hint {
                    out = out.hint(h);
                }
            }
            if !classified {
                out = out.warn(
                    "METHOD_UNCLASSIFIED",
                    format!("{member} has no entry in policy/method-classes.toml: it runs as class X (confirm:true)"),
                );
            }
            return Ok(out);
        }
        if class == SafetyClass::D {
            return Err(d_member_refusal(&member));
        }
        let row = crate::catalog::lookup("tia_object", "invoke")
            .ok_or_else(|| ToolError::internal("catalog lookup", &"tia_object.invoke"))?;
        self.decide(row, class, raw_args, w).await?;
        p.dry_run = false;
        p.expect_member = Some(member.clone());
        let mut warnings = Vec::new();
        let (r, snapshot, created) = if matches!(class, SafetyClass::W | SafetyClass::X) {
            let mut st = self.work.lock().await;
            let (key, created) = self.ensure_working_copy(w, &mut st).await?;
            let mut snapshot = None;
            if self.is_direct() {
                // ADR-0020: in edit strategy direct the worker's transaction is the way back (TIA undo).
            } else if let Some(k) = &key {
                let label = format!("tia_object.invoke {member}");
                snapshot = Some(self.auto_snapshot(w, &mut st, k, label).await.map_err(|mut e| {
                    e.message = format!(
                        "snapshot before the call failed (nothing was changed): {}",
                        e.message
                    );
                    e
                })?);
            } else {
                warnings.push((
                    "NO_SNAPSHOT",
                    "no project is open: nothing to snapshot".to_owned(),
                ));
            }
            let r = rpc_call::<rpc::ObjectInvoke>(w, &p).await.map_err(|mut e| {
                if let Some(id) = &snapshot {
                    e.snapshot_id = Some(id.clone());
                    if e.hint.is_none() {
                        e.hint = Some(format!(
                            "the state before this call is snapshot {id}: tia_session(action=rollback, \
                             snapshot_id=\"{id}\", confirm=true) restores it"
                        ));
                    }
                }
                e
            })?;
            Self::count_write(&mut st, key.as_deref());
            (r, snapshot, created)
        } else {
            (rpc_call::<rpc::ObjectInvoke>(w, &p).await?, None, None)
        };
        let mut exports = Vec::new();
        for e in &r.exports {
            let entry = self.exports.register_worker_ref(e)?;
            // file_path: the file on disk (inside the data dir, an allowed root), e.g. an archive made by
            // Project.Archive that tia_session(action=retrieve_archive) takes as is (T3 t3-compile-retrieve).
            exports.push(json!({
                "export_id": entry.export_id, "uri": entry.uri, "bytes": entry.bytes,
                "sha256": entry.sha256, "media_type": entry.media_type,
                "file_path": entry.path.display().to_string(), "file_name": entry.file_name,
            }));
        }
        let mut data = describe(to_value(&r), true);
        if let Value::Object(m) = &mut data {
            m.insert("exports".into(), Value::Array(exports));
            if let Some(id) = &snapshot {
                m.insert("snapshot_id".into(), json!(id));
            }
            if let Some(info) = created {
                m.insert("working_copy".into(), info);
            }
        }
        let mut out = ToolOutput::new(data);
        out.snapshot_id = snapshot;
        for (c, m) in warnings {
            out = out.warn(c, m);
        }
        if !classified {
            out = out.warn(
                "METHOD_UNCLASSIFIED",
                format!("{member} has no entry in policy/method-classes.toml and ran as class X"),
            );
        }
        if class == SafetyClass::R && r.result.is_null() && r.return_type != "Void" {
            out = out.hint("the call returned null");
        }
        Ok(out)
    }
}

/// Field report: `tia_object(set_attributes, path=<PLC>/PLC tags/<table>/<tag>, values={Comment})` gave
/// NOT_FOUND. A failed attribute write on a path below `PLC tags` points at the typed tag actions.
pub(crate) fn tag_object_hint(e: ToolError, path: &ObjectPath) -> ToolError {
    let segs = path.segments();
    if e.code != tia_protocol::ErrorCode::NotFound
        || segs.len() < 3
        || segs.get(1).map(String::as_str) != Some(crate::resolve::PLC_TAGS)
    {
        return e;
    }
    let table = path
        .parent()
        .map_or_else(|| "<table>".to_owned(), |p| p.to_string());
    e.with_hint(format!(
        "PLC tags are changed with the typed tag actions: tia_tags(action=set_tag, table=\"{table}\", name=\"{}\", \
         comment=\"...\") (also datatype, address, comments per language, accessible / visible / writable / \
         retain); tia_tags(action=list_tags, table=...) lists them",
        path.name()
    ))
}

/// Field report: `tia_object(invoke, composition="Blocks", method="CreateOB")` → "has no method". In V21
/// `PlcBlockComposition` creates only FBs and instance DBs (`CreateFB`, `CreateInstanceDB`, coverage/V21.json);
/// other blocks come from documents.
pub(crate) fn create_block_hint(e: ToolError, composition: Option<&str>, method: &str) -> ToolError {
    if e.code != tia_protocol::ErrorCode::NotFound
        || composition != Some("Blocks")
        || !method.starts_with("Create")
        || method == "CreateFB"
        || method == "CreateInstanceDB"
    {
        return e;
    }
    e.with_hint(
        "PlcBlockComposition has no CreateOB / CreateFC / CreateDB in V21 (only CreateFB and CreateInstanceDB). \
         An OB of another type (e.g. a cyclic interrupt): tia_blocks(action=import_xml) of SimaticML with \
         `<SecondaryType>CyclicInterrupt</SecondaryType>`, `<Number>` 30..38 and `<CyclicTime>` in microseconds (take \
         the structure from tia_blocks(action=export_xml) of an existing OB); then tia_object(action=set_attributes, \
         values={\"CyclicTime\": <us>, \"PhaseOffset\": <us>}) adjusts it. tia_blocks(action=import_sd) always \
         makes a program-cycle OB (SIMATIC SD has no OB type) and create_from_source makes SCL blocks; \
         SecondaryType cannot be changed afterwards",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_policy_parses_and_classifies() {
        let p = method_policy();
        assert!(p.is_classified("M:Siemens.Engineering.HW.Device.Delete"));
        assert_eq!(
            member_class("M:Siemens.Engineering.HW.Device.Delete"),
            SafetyClass::X
        );
        assert_eq!(
            member_class("P:Siemens.Engineering.HW.Device.Name"),
            SafetyClass::R
        );
        assert_eq!(member_class("M:Not.Classified.Method"), SafetyClass::X);
        assert!(!member_classified("M:Not.Classified.Method"));
    }

    #[test]
    fn source_stems() {
        assert_eq!(
            source_stem("TYPE \"UDT_A\"\nVERSION : 0.1\n", "TYPE").as_deref(),
            Some("UDT_A")
        );
        assert_eq!(
            source_stem("  DATA_BLOCK DB_1\n", "DATA_BLOCK").as_deref(),
            Some("DB_1")
        );
        assert_eq!(source_stem("TYPES x", "TYPE"), None);
        assert_eq!(
            source_stem("DATA_BLOCK \"a b\"", "DATA_BLOCK").as_deref(),
            Some("a_b")
        );
    }
}
