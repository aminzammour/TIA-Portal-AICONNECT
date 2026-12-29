//! tia-mcp — MCP server over stdio for Siemens TIA Portal Openness (`docs/mcp-design.md`).
//!
//! * [`catalog`]: the static action catalog (tool, action, class, capability, help, method).
//! * [`tools`]: per-tool input enums (`action` tag) and their `oneOf` schemas.
//! * [`core`]: the per-call policy flow (schema → catalog → capability → policy → path guard →
//!   snapshot → worker → envelope → audit) and routing to worker methods.
//! * [`local`]: `tia_server` and `tia_exports` actions answered locally.
//! * [`server`]: the `rmcp` handler (tools, resources `tia://exports/<id>`).
//! * [`client`] / [`scenario`]: stdio MCP client and scenario runner for T2 tests.

mod arg_hint;
mod attach_hint;
mod call_hints;
pub mod catalog;
mod changes;
pub mod cli;
pub mod client;
pub mod client_config;
mod code;
mod code_bulk;
mod code_members;
mod code_render;
mod code_write;
mod code_xref;
mod compile_report;
pub mod config;
pub mod config_cmd;
pub mod core;
#[cfg(test)]
mod core_tests;
mod db_interface;
pub(crate) mod direct;
pub mod discover;
mod editor;
mod export_cache;
mod export_job;
mod export_text;
pub mod exports;
mod hw_plan;
mod hw_tool;
pub mod jsonc;
pub mod lifetime;
mod local;
pub mod logfile;
mod m6;
mod online;
pub mod policy_live;
mod resolve;
pub mod respond;
mod retrieve_job;
pub mod scenario;
mod sd_export;
mod sd_guide;
mod sd_write;
pub mod server;
pub mod setup;
mod tags_tool;
/// Child processes without a console window (ADR-0027); shared with tia-mcp-control.
pub use tia_supervisor::spawn;
pub mod status;
pub mod tools;
pub mod user_config;
mod workcopy;
pub mod worker;

pub use crate::config::Config;
pub use crate::core::Core;
pub use crate::server::TiaMcpServer;
