//! JSON Schema generation for `schemas/worker/` (used by the `gen-schemas` binary and the drift test).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde_json::{Map, Value};

use crate::jsonrpc::{CancelParams, ErrorData, ProgressParams, RpcError};
use crate::methods::{METHODS, TypeVisitor, visit_method_types};

/// Name of the method-table file.
pub const METHODS_FILE: &str = "methods.json";

/// Default output directory: `<repo>/schemas/worker`.
pub fn default_out_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("schemas")
        .join("worker")
}

/// Recursively sort object keys so output is stable regardless of serde_json's map backend.
pub fn canonicalize(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let sorted: BTreeMap<String, Value> = m.into_iter().map(|(k, v)| (k, canonicalize(v))).collect();
            Value::Object(sorted.into_iter().collect::<Map<String, Value>>())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(canonicalize).collect()),
        other => other,
    }
}

fn pretty(v: &Value) -> String {
    let mut s = serde_json::to_string_pretty(&canonicalize(v.clone())).expect("json serializes");
    s.push('\n');
    s
}

struct Collect(BTreeMap<String, String>);

impl TypeVisitor for Collect {
    fn visit<T: JsonSchema>(&mut self) {
        let name = T::schema_name().into_owned();
        let schema = serde_json::to_value(schemars::schema_for!(T)).expect("schema serializes");
        self.0.insert(format!("{name}.schema.json"), pretty(&schema));
    }
}

/// All generated files: file name → content.
pub fn generate() -> BTreeMap<String, String> {
    let mut c = Collect(BTreeMap::new());
    visit_method_types(&mut c);
    c.visit::<ProgressParams>();
    c.visit::<CancelParams>();
    c.visit::<crate::ui_probe::UiProbeParams>();
    c.visit::<crate::ui_probe::UiProbeResult>();
    c.visit::<ErrorData>();
    c.visit::<RpcError>();
    let methods = serde_json::to_value(METHODS).expect("methods serialize");
    c.0.insert(METHODS_FILE.to_owned(), pretty(&methods));
    c.0
}

/// Write all generated files into `dir` (created if missing). Returns the file names written.
pub fn write_all(dir: &Path) -> io::Result<Vec<String>> {
    std::fs::create_dir_all(dir)?;
    let files = generate();
    for (name, content) in &files {
        std::fs::write(dir.join(name), content)?;
    }
    Ok(files.into_keys().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn list(dir: &Path) -> BTreeSet<String> {
        std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    /// Schema drift check: `schemas/worker/` must equal a fresh generation.
    #[test]
    fn committed_schemas_match_generated() {
        let tmp = tempfile::tempdir().unwrap();
        write_all(tmp.path()).unwrap();
        let committed = default_out_dir();
        let fresh_names = list(tmp.path());
        assert_eq!(
            list(&committed),
            fresh_names,
            "schemas/worker is stale: run `cargo run -p tia-protocol --bin gen-schemas`"
        );
        for name in fresh_names {
            let a = std::fs::read_to_string(tmp.path().join(&name)).unwrap();
            let b = std::fs::read_to_string(committed.join(&name))
                .unwrap()
                .replace("\r\n", "\n");
            assert_eq!(
                a, b,
                "{name} is stale: run `cargo run -p tia-protocol --bin gen-schemas`"
            );
        }
    }

    #[test]
    fn generation_is_deterministic_and_sorted() {
        let a = generate();
        assert_eq!(a, generate());
        assert!(a.contains_key("HelloResult.schema.json"));
        assert!(a.contains_key(METHODS_FILE));
        let hello: Value = serde_json::from_str(&a["HelloParams.schema.json"]).unwrap();
        assert_eq!(hello["additionalProperties"], false);
        assert!(a.values().all(|s| s.ends_with("}\n") || s.ends_with("]\n")));
    }
}
