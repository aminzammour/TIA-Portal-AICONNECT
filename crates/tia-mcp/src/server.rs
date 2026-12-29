//! `rmcp` server handler: tools/list, tools/call, resources/list, resources/read.

use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, Implementation, InitializeRequestParams, InitializeResult,
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::Value;

use crate::core::Core;
use crate::exports::{self, base64};
use crate::respond::to_call_result;
use crate::tools::all_tools;

const INSTRUCTIONS: &str = "tia-mcp exposes Siemens TIA Portal (Openness) as domain tools with an `action` \
discriminator. Start with tia_server(action=list_actions). Typical flow: if TIA Portal is already open (for example \
left open by an earlier tia-mcp server), tia_session(action=list_running) then tia_session(action=attach, pid=...); \
otherwise tia_session(action=launch); then tia_session(action=open_project, path=...) and tia_project / tia_blocks / \
tia_tags. Every response is an envelope {ok, data|error, warnings, diagnostics, next_hints, meta}. The permission \
mode (readonly / edit / online) is set by the person and can change while the server runs (warning POLICY_CHANGED); \
the agent cannot change it: on PERMISSION_MODE ask the user and quote the hint. Writes need mode edit, destructive \
actions also confirm:true. Large outputs are returned as export references readable via resources/read \
tia://exports/<id>.";

/// The MCP server.
#[derive(Clone)]
pub struct TiaMcpServer {
    core: Arc<Core>,
}

impl TiaMcpServer {
    pub fn new(core: Arc<Core>) -> Self {
        // Export set builds run as tasks of the session (ADR-0021).
        core.enable_background_exports();
        TiaMcpServer { core }
    }

    pub fn core(&self) -> &Arc<Core> {
        &self.core
    }

    fn note_client(&self, c: &Implementation) {
        if self.core.set_status_client(&c.name, &c.version) {
            tracing::info!(client = %c.name, version = %c.version, "MCP client connected");
        }
    }

    fn note_request_client(&self, context: &RequestContext<RoleServer>) {
        if let Some(c) = context.meta.client_info() {
            self.note_client(&c);
        }
    }
}

impl ServerHandler for TiaMcpServer {
    // The client names itself in `initialize`, or, when it skips `initialize` (MCP 2026-07-28, as
    // Claude Code does), in the `_meta` of every request. The control app shows the name.
    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        self.note_client(&request.client_info);
        context.peer.set_peer_info(request.clone());
        self.negotiate_initialize(&request)
    }

    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_server_info(
            Implementation::new("tia-mcp", env!("CARGO_PKG_VERSION")).with_title("TIA Portal MCP server"),
        )
        .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.note_request_client(&context);
        Ok(ListToolsResult::with_all_items(all_tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.note_request_client(&context);
        let args = request
            .arguments
            .map(Value::Object)
            .unwrap_or_else(|| Value::Object(Default::default()));
        let env = self.core.call(request.name.to_string(), args).await;
        Ok(to_call_result(&env).into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        self.note_request_client(&context);
        let mut resources: Vec<Resource> = crate::sd_guide::resources()
            .into_iter()
            .map(|(uri, name)| {
                Resource::new(uri, name)
                    .with_description("SIMATIC SD / LAD writing guide (examples verified on real TIA)")
                    .with_mime_type("text/markdown")
            })
            .collect();
        resources.extend(self.core.exports().list().into_iter().map(|e| {
            Resource::new(e.uri.clone(), e.file_name.clone())
                .with_description(format!("export {} ({})", e.export_id, e.origin))
                .with_mime_type(e.media_type.clone())
                .with_size(e.bytes)
        }));
        Ok(ListResourcesResult::with_all_items(resources))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.note_request_client(&context);
        if let Some(text) = crate::sd_guide::read(&request.uri) {
            let contents = ResourceContents::text(text, request.uri.clone()).with_mime_type("text/markdown");
            return Ok(ReadResourceResult::new(vec![contents]).into());
        }
        let Some(id) = exports::parse_uri(&request.uri) else {
            return Err(ErrorData::resource_not_found(
                format!("unknown resource URI (expected {}<id>)", exports::URI_PREFIX),
                None,
            ));
        };
        let (entry, bytes) = self.core.exports().read_all(id).map_err(|e| {
            let msg = format!("{}: {}", e.code, e.message);
            if e.code == tia_protocol::ErrorCode::NotFound {
                ErrorData::resource_not_found(msg, None)
            } else {
                ErrorData::invalid_params(msg, None)
            }
        })?;
        let contents = match String::from_utf8(bytes) {
            Ok(text) => ResourceContents::text(text, request.uri.clone()),
            Err(e) => ResourceContents::blob(base64(e.as_bytes()), request.uri.clone()),
        }
        .with_mime_type(entry.media_type);
        Ok(ReadResourceResult::new(vec![contents]).into())
    }
}
