//! `tia-mcp` binary: MCP server over stdio (stdout is the MCP channel; logs go to stderr).

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let code = tia_mcp::cli::run().await;
    // Do not wait for the blocking stdin reader thread on runtime shutdown.
    std::process::exit(if code == ExitCode::SUCCESS { 0 } else { 1 });
}
