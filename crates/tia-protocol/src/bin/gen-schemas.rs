//! Writes the worker-protocol JSON Schemas into `<repo>/schemas/worker/` (or the directory given as
//! the first argument). Usage: `cargo run -p tia-protocol --bin gen-schemas [-- <out-dir>]`.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(tia_protocol::schema_gen::default_out_dir);
    match tia_protocol::schema_gen::write_all(&dir) {
        Ok(files) => {
            eprintln!("wrote {} files to {}", files.len(), dir.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("gen-schemas: {}: {e}", dir.display());
            ExitCode::FAILURE
        }
    }
}
