//! `tia_hw`: routing of hardware actions to the M3 worker methods (`docs/worker-protocol.md` §6.2).

use serde_json::json;
use tia_protocol::methods::rpc;
use tia_protocol::{
    CatalogSearchParams, CompileParams, DEFAULT_SUBNET_TYPE, DeletePathParams, EmptyParams, ErrorCode,
    ExportRef, HwAssignIoSystemParams, HwConnectParams, HwCreateDeviceParams, HwCreateIoSystemParams,
    HwCreateSubnetParams, HwExportParams, HwGetAttributesParams, HwImportAmlParams, HwImportFileParams,
    HwListParams, HwMoveParams, HwPlugModuleParams, HwProtectPlcConfigParams, HwRenameParams,
    HwSetAttributesParams, ObjectPath, PROTECT_SCOPE_ALL, PROTECT_SCOPE_CONFIDENTIAL, PathParams,
};
use tia_supervisor::{WorkerConnection, WorkerConnectionExt};

use crate::core::{Core, compile_output, rpc_call, to_value};
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::tools::HwArgs;

/// Error of `tia_hw(action=set_topology)` (AC-065): answered locally, never reaches the worker.
pub(crate) fn set_topology_unsupported() -> ToolError {
    ToolError::new(
        ErrorCode::UnsupportedByApi,
        "port interconnections (topology) are not available as a typed tia_hw action",
    )
    .with_hint(
        "port interconnections (NetworkPort.ConnectToPort) are not typed yet; use tia_object on the port \
         objects, or configure the topology once in TIA Portal and reuse it via export_aml / import_aml",
    )
}

impl Core {
    /// Register a worker export and describe it like a block export.
    fn hw_export_output(&self, r: &ExportRef, object: Option<ObjectPath>, format: &str) -> ToolResult {
        let entry = self.exports.register_worker_ref(r)?;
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

    /// `tia_hw(action=protect_plc_configuration)` (class D, ADR-0023): the new password is typed by the person at
    /// the PC in the worker's dialog; it changes the project (working copy in edit strategy copy).
    async fn protect_plc_configuration(
        &self,
        w: &dyn WorkerConnection,
        path: ObjectPath,
        scope: Option<String>,
        interactive_password: bool,
        dry_run: bool,
    ) -> ToolResult {
        let scope = scope.unwrap_or_else(|| PROTECT_SCOPE_CONFIDENTIAL.to_owned());
        if scope != PROTECT_SCOPE_CONFIDENTIAL && scope != PROTECT_SCOPE_ALL {
            return Err(ToolError::validation(format!(
                "scope must be `{PROTECT_SCOPE_CONFIDENTIAL}` or `{PROTECT_SCOPE_ALL}`"
            )));
        }
        let params = HwProtectPlcConfigParams {
            path,
            scope,
            interactive_password,
            dry_run,
        };
        if dry_run {
            let r = rpc_call::<rpc::HwProtectPlcConfiguration>(w, &params).await?;
            return Ok(ToolOutput::new(to_value(&r)));
        }
        let mut work = self.work.lock().await;
        let (_key, created) = self.ensure_working_copy(w, &mut work).await?;
        let r = w
            .call_typed::<rpc::HwProtectPlcConfiguration>(&params)
            .await
            .map_err(crate::online::password_call_error)?;
        drop(work);
        let mut data = to_value(&r);
        if let Some(info) = created {
            data["working_copy"] = info;
        }
        let mut out = ToolOutput::new(data);
        if self.is_direct() && r.changed {
            crate::core::mark_unsaved(&mut out);
        }
        Ok(out.hint(
            "TIA Portal asks for this password at the next download to the CPU: download with \
             interactive_password:true so the person types it again in the tia-mcp dialog",
        ))
    }

    pub(crate) async fn hw(&self, w: &dyn WorkerConnection, a: HwArgs) -> ToolResult {
        let v = match a {
            HwArgs::CatalogSearch {
                filter,
                compatible_with,
                limit,
            } => {
                let r = rpc_call::<rpc::HwCatalogSearch>(
                    w,
                    &CatalogSearchParams {
                        filter,
                        compatible_with,
                        limit,
                    },
                )
                .await?;
                let truncated = r.truncated;
                let out = ToolOutput::new(to_value(&r));
                return Ok(if truncated {
                    out.hint("more entries matched: refine the filter or raise limit (max 500)")
                } else {
                    out.hint("pass an entry's type_identifier unchanged to create_device / plug_module")
                });
            }
            HwArgs::List { device } => {
                let r = rpc_call::<rpc::HwListDevices>(w, &HwListParams { device }).await?;
                let mut out = ToolOutput::new(to_value(&r));
                if r.truncated {
                    out.truncated = true;
                    out = out.hint("too many device items: list one device with device=<path>");
                }
                return Ok(out);
            }
            HwArgs::Describe { path } => {
                to_value(rpc_call::<rpc::HwDescribe>(w, &PathParams { path }).await?)
            }
            HwArgs::ListAddresses { path, recursive } => {
                let r = rpc_call::<rpc::HwListAddresses>(
                    w,
                    &tia_protocol::HwListAddressesParams { path, recursive },
                )
                .await?;
                let mut out = ToolOutput::new(to_value(&r));
                if r.truncated {
                    out.truncated = true;
                    out = out.hint("too many addresses: list one device or device item");
                }
                if !r.addresses.is_empty() {
                    out = out.hint(
                        "change a start address with tia_hw(action=set_attributes, path=<item>, scope=\"address\", \
                         index=<index>, values=[{name:\"StartAddress\", value:<n>}])",
                    );
                }
                return Ok(out);
            }
            HwArgs::ListChannels {
                path,
                recursive,
                infos,
            } => {
                let r = rpc_call::<rpc::HwListChannels>(
                    w,
                    &tia_protocol::HwListChannelsParams {
                        path,
                        recursive,
                        infos,
                    },
                )
                .await?;
                let mut out = ToolOutput::new(to_value(&r));
                if r.truncated {
                    out.truncated = true;
                    out = out.hint("too many channels: list one device or device item");
                }
                if r.channels.is_empty() {
                    out = out.hint(
                        "no channels here: Openness exposes DeviceItem.Channels only for modules with channels; module \
                         parameters may also be attributes of the module or of its sub items (tia_hw get_attributes)",
                    );
                } else {
                    if !infos {
                        out = out.hint(
                            "add infos:true to see each attribute's access mode and the enum members it accepts",
                        );
                    }
                    out = out.hint(
                        "change a channel parameter with tia_hw(action=set_attributes, path=<item>, scope=\"channel\", \
                         index=<index>, values=[{name:<attribute>, value:<value>}]) (read back after the write)",
                    );
                }
                return Ok(out);
            }
            HwArgs::GetAttributes {
                path,
                scope,
                index,
                service,
                names,
            } => to_value(
                rpc_call::<rpc::HwGetAttributes>(
                    w,
                    &HwGetAttributesParams {
                        path,
                        scope,
                        index,
                        service,
                        names,
                    },
                )
                .await?,
            ),
            HwArgs::SetAttributes {
                path,
                scope,
                index,
                service,
                values,
                dry_run,
            } => {
                if values.is_empty() {
                    return Err(ToolError::validation("values must name at least one attribute"));
                }
                to_value(
                    rpc_call::<rpc::HwSetAttributes>(
                        w,
                        &HwSetAttributesParams {
                            path,
                            scope,
                            index,
                            service,
                            values,
                            dry_run,
                        },
                    )
                    .await?,
                )
            }
            HwArgs::CreateDevice {
                type_identifier,
                name,
                item_name,
                dry_run,
            } => {
                let p = HwCreateDeviceParams {
                    type_identifier,
                    name,
                    item_name,
                    empty: false,
                    dry_run,
                };
                let r = rpc_call::<rpc::HwCreateDevice>(w, &p).await?;
                let out = ToolOutput::new(to_value(&r));
                return Ok(if dry_run {
                    out
                } else {
                    out.hint(
                        "call tia_hw(action=describe) on the device items to find interfaces and free slots",
                    )
                });
            }
            HwArgs::CreateEmptyDevice {
                type_identifier,
                name,
                dry_run,
            } => {
                let p = HwCreateDeviceParams {
                    type_identifier,
                    name,
                    item_name: None,
                    empty: true,
                    dry_run,
                };
                to_value(rpc_call::<rpc::HwCreateDevice>(w, &p).await?)
            }
            HwArgs::PlugModule {
                parent,
                type_identifier,
                name,
                position,
                dry_run,
            } => {
                let p = HwPlugModuleParams {
                    parent,
                    type_identifier,
                    name,
                    position,
                    dry_run,
                };
                to_value(rpc_call::<rpc::HwPlugModule>(w, &p).await?)
            }
            HwArgs::Move {
                path,
                parent,
                position,
                dry_run,
            } => {
                let p = HwMoveParams {
                    path,
                    parent,
                    position,
                    dry_run,
                };
                to_value(rpc_call::<rpc::HwMove>(w, &p).await?)
            }
            HwArgs::Unplug { path, dry_run, .. } => {
                to_value(rpc_call::<rpc::HwUnplug>(w, &DeletePathParams { path, dry_run }).await?)
            }
            HwArgs::DeleteDevice { path, dry_run, .. } => {
                to_value(rpc_call::<rpc::HwDeleteDevice>(w, &DeletePathParams { path, dry_run }).await?)
            }
            HwArgs::Rename {
                path,
                new_name,
                dry_run,
            } => to_value(
                rpc_call::<rpc::HwRename>(
                    w,
                    &HwRenameParams {
                        path,
                        new_name,
                        dry_run,
                    },
                )
                .await?,
            ),
            HwArgs::ListSubnets {} => to_value(rpc_call::<rpc::HwListSubnets>(w, &EmptyParams {}).await?),
            HwArgs::CreateSubnet {
                name,
                type_identifier,
                dry_run,
            } => {
                let p = HwCreateSubnetParams {
                    name,
                    type_identifier: type_identifier.unwrap_or_else(|| DEFAULT_SUBNET_TYPE.to_owned()),
                    dry_run,
                };
                to_value(rpc_call::<rpc::HwCreateSubnet>(w, &p).await?)
            }
            HwArgs::ConnectInterface {
                path,
                index,
                subnet,
                dry_run,
            } => {
                let p = HwConnectParams {
                    path,
                    index,
                    subnet,
                    dry_run,
                };
                to_value(rpc_call::<rpc::HwConnectInterface>(w, &p).await?)
            }
            HwArgs::CreateIoSystem {
                path,
                index,
                name,
                dry_run,
            } => {
                let p = HwCreateIoSystemParams {
                    path,
                    index,
                    name,
                    dry_run,
                };
                to_value(rpc_call::<rpc::HwCreateIoSystem>(w, &p).await?)
            }
            HwArgs::AssignToIoSystem {
                path,
                index,
                io_system,
                dry_run,
            } => {
                let p = HwAssignIoSystemParams {
                    path,
                    index,
                    io_system,
                    dry_run,
                };
                to_value(rpc_call::<rpc::HwAssignToIoSystem>(w, &p).await?)
            }
            HwArgs::DeleteNetwork { path, dry_run, .. } => {
                to_value(rpc_call::<rpc::HwDeleteNetwork>(w, &DeletePathParams { path, dry_run }).await?)
            }
            HwArgs::CompileHardware { path, dry_run } => {
                let r = rpc_call::<rpc::HwCompile>(w, &CompileParams::new(path, dry_run)).await?;
                let mut out = compile_output(&r);
                if !dry_run {
                    self.note_compile_modified(w, &mut out).await;
                }
                return Ok(out);
            }
            HwArgs::ProtectPlcConfiguration {
                path,
                scope,
                interactive_password,
                dry_run,
                ..
            } => {
                return self
                    .protect_plc_configuration(w, path, scope, interactive_password, dry_run)
                    .await;
            }
            HwArgs::ExportAml { path } => {
                let r = rpc_call::<rpc::HwExportAml>(w, &HwExportParams { path: path.clone() }).await?;
                return self.hw_export_output(&r, path, "aml");
            }
            HwArgs::ImportAml {
                export_id,
                path,
                mode,
                dry_run,
            } => {
                require_one_source(export_id.as_deref(), path.as_deref())?;
                let p = HwImportAmlParams {
                    export_id,
                    path,
                    mode,
                    dry_run,
                };
                let r = rpc_call::<rpc::HwImportAml>(w, &p).await?;
                let mut out = ToolOutput::new(to_value(&r));
                if r.warnings > 0 {
                    out = out.warn(
                        "AML_IMPORT_WARNINGS",
                        format!("the AML import reported {} warning(s)", r.warnings),
                    );
                }
                return Ok(out);
            }
            HwArgs::ExportHwdYaml { path } => {
                let r = rpc_call::<rpc::HwExportHwdYaml>(w, &HwExportParams { path: path.clone() }).await?;
                return self.hw_export_output(&r, path, "hwd_yaml");
            }
            HwArgs::ImportHwdYaml {
                export_id,
                path,
                dry_run,
            } => {
                require_one_source(export_id.as_deref(), path.as_deref())?;
                to_value(
                    rpc_call::<rpc::HwImportHwdYaml>(
                        w,
                        &HwImportFileParams {
                            export_id,
                            path,
                            dry_run,
                        },
                    )
                    .await?,
                )
            }
            HwArgs::Plan { spec } => return self.hw_plan(w, spec).await,
            HwArgs::Apply { .. } => {
                return Err(ToolError::internal(
                    "dispatch",
                    &"tia_hw.apply runs before dispatch",
                ));
            }
            HwArgs::SetTopology { .. } => return Err(set_topology_unsupported()),
        };
        Ok(ToolOutput::new(v))
    }
}

/// Exactly one of `export_id` / `path` (imports).
fn require_one_source(export_id: Option<&str>, path: Option<&str>) -> Result<(), ToolError> {
    match (export_id, path) {
        (Some(_), None) | (None, Some(_)) => Ok(()),
        _ => Err(ToolError::validation("pass exactly one of export_id / path")
            .with_hint("export_id of an earlier export of this session (tia_exports(action=list))")),
    }
}
