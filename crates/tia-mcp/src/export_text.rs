//! Text reads of exports (`tia_exports(action=read)` with `entry` / `line_offset` / `line_limit`,
//! ADR-0025): a file inside a zip export (the worker's `.s7dcl.zip` of a SIMATIC SD export holds the
//! `.s7dcl` and its `.s7res`) is returned as UTF-8 text, paginated by lines, never as base64. A zip
//! export read without `entry` returns its `.s7dcl` (the document) directly.

use serde_json::{Value, json};

use crate::exports::{ExportEntry, ExportStore};
use crate::respond::ToolError;

/// Lines per page by default and at most.
pub const DEFAULT_LINES: u32 = 400;
pub const MAX_LINES: u32 = 2000;
/// Upper bound of the text returned in one page (bytes).
pub const MAX_PAGE_BYTES: usize = 64 * 1024;

fn is_zip(e: &ExportEntry) -> bool {
    e.media_type == "application/zip" || e.file_name.to_ascii_lowercase().ends_with(".zip")
}

/// `true` when the read must go through [`read_text`] (zip export, entry or line paging asked).
pub fn wants_text(store: &ExportStore, id: &str, entry: Option<&str>, lines: bool) -> bool {
    entry.is_some() || lines || store.get(id).is_ok_and(|e| is_zip(&e))
}

fn decode(bytes: &[u8], what: &str) -> Result<String, ToolError> {
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8(b.to_vec()).map_err(|_| {
        ToolError::validation(format!("{what} is not UTF-8 text"))
            .with_hint("read it as bytes: tia_exports(action=read) without entry / line_offset")
    })
}

/// Text page of an export or of one file inside a zip export.
pub fn read_text(
    store: &ExportStore,
    id: &str,
    entry: Option<&str>,
    line_offset: Option<u32>,
    line_limit: Option<u32>,
) -> Result<Value, ToolError> {
    let (e, bytes) = store.read_all(id)?;
    let mut entries: Vec<String> = Vec::new();
    let (name, text) = if is_zip(&e) {
        let files = tia_ir::zip::read_zip(&bytes)
            .map_err(|m| ToolError::validation(format!("export `{id}` is not a readable zip: {m}")))?;
        entries = files.iter().map(|f| f.name.clone()).collect();
        let pick = match entry {
            Some(want) => files
                .iter()
                .find(|f| f.name == want)
                .or_else(|| files.iter().find(|f| f.name.eq_ignore_ascii_case(want)))
                .or_else(|| {
                    // `.s7res` / `.s7dcl` as a shorthand for "the entry with this extension".
                    want.starts_with('.')
                        .then(|| {
                            files
                                .iter()
                                .find(|f| f.name.to_ascii_lowercase().ends_with(&want.to_ascii_lowercase()))
                        })
                        .flatten()
                }),
            None => files
                .iter()
                .find(|f| f.name.to_ascii_lowercase().ends_with(".s7dcl"))
                .or_else(|| files.first()),
        };
        let Some(f) = pick else {
            return Err(ToolError::new(
                tia_protocol::ErrorCode::NotFound,
                format!("export `{id}` has no entry `{}`", entry.unwrap_or("(document)")),
            )
            .with_hint(format!("entries: {}", entries.join(", "))));
        };
        (f.name.clone(), decode(&f.data, &format!("entry `{}`", f.name))?)
    } else {
        if let Some(want) = entry {
            return Err(ToolError::validation(format!(
                "export `{id}` is not a zip; `entry` ({want}) applies to zip exports only"
            )));
        }
        (e.file_name.clone(), decode(&bytes, &format!("export `{id}`"))?)
    };
    let limit = line_limit.unwrap_or(DEFAULT_LINES).clamp(1, MAX_LINES) as usize;
    let start = line_offset.unwrap_or(0) as usize;
    let all: Vec<&str> = text.lines().collect();
    let total = all.len();
    if start > total {
        return Err(ToolError::validation(format!(
            "line_offset {start} is beyond the end ({total} lines)"
        )));
    }
    let mut out = String::new();
    let mut n = 0;
    for l in &all[start..total.min(start + limit)] {
        if !out.is_empty() && out.len() + l.len() + 1 > MAX_PAGE_BYTES {
            break;
        }
        out.push_str(l);
        out.push('\n');
        n += 1;
    }
    let end = start + n;
    let eof = end >= total;
    Ok(json!({
        "export_id": e.export_id,
        "uri": e.uri,
        "media_type": e.media_type,
        "entry": if is_zip(&e) { json!(name) } else { Value::Null },
        "entries": if is_zip(&e) { json!(entries) } else { Value::Null },
        "encoding": "utf-8",
        "line_offset": start,
        "lines": n,
        "total_lines": total,
        "eof": eof,
        "next_line_offset": if eof { Value::Null } else { json!(end) },
        "content": out,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;
    use std::path::Path;
    use tia_protocol::ExportRef;

    fn golden(name: &str) -> Vec<u8> {
        std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/golden/sd")
                .join(name),
        )
        .unwrap()
    }

    fn store_with(name: &str, bytes: &[u8], media: &str) -> (tempfile::TempDir, ExportStore, String) {
        let d = tempfile::tempdir().unwrap();
        let s = ExportStore::new(d.path().join("exports")).unwrap();
        s.ensure_dir().unwrap();
        let p = s.dir().join(name);
        std::fs::write(&p, bytes).unwrap();
        let sha = hex::encode(sha2::Sha256::digest(bytes));
        let r = ExportRef {
            export_id: ExportRef::make_export_id(&sha, 1),
            path: p.display().to_string(),
            bytes: bytes.len() as u64,
            sha256: sha,
            media_type: media.into(),
        };
        let e = s.register_worker_ref(&r).unwrap();
        (d, s, e.export_id)
    }

    #[test]
    fn sd_zip_returns_the_document_text_by_default_and_the_s7res_on_request() {
        let (_d, s, id) = store_with(
            "T3P_Texts.s7dcl.zip",
            &golden("T3P_Texts.s7dcl.zip"),
            "application/zip",
        );
        assert!(wants_text(&s, &id, None, false));
        let v = read_text(&s, &id, None, None, None).unwrap();
        assert_eq!(v["encoding"], "utf-8");
        assert!(v["entry"].as_str().unwrap().ends_with(".s7dcl"));
        assert!(v["content"].as_str().unwrap().contains("FUNCTION \"T3P_Texts\""));
        assert!(v["eof"].as_bool().unwrap());
        let r = read_text(&s, &id, Some(".s7res"), None, None).unwrap();
        assert!(r["content"].as_str().unwrap().contains("MultiLingualTexts"));
        let e = read_text(&s, &id, Some("nope.txt"), None, None).unwrap_err();
        assert_eq!(e.code, tia_protocol::ErrorCode::NotFound);
    }

    #[test]
    fn lines_are_paginated() {
        let (_d, s, id) = store_with(
            "T3P_Texts.s7dcl.zip",
            &golden("T3P_Texts.s7dcl.zip"),
            "application/zip",
        );
        let p1 = read_text(&s, &id, None, Some(0), Some(5)).unwrap();
        assert_eq!(p1["lines"], 5);
        assert_eq!(p1["next_line_offset"], 5);
        assert_eq!(p1["eof"], false);
        let total = p1["total_lines"].as_u64().unwrap() as u32;
        let last = read_text(&s, &id, None, Some(total - 1), Some(5)).unwrap();
        assert_eq!(last["lines"], 1);
        assert_eq!(last["eof"], true);
        assert!(read_text(&s, &id, None, Some(total + 1), None).is_err());
    }

    #[test]
    fn plain_text_export_by_lines_and_entry_refused() {
        let (_d, s, id) = store_with("a.s7dcl", b"\xEF\xBB\xBFline1\r\nline2\r\n", "text/plain");
        let v = read_text(&s, &id, None, Some(1), None).unwrap();
        assert_eq!(v["content"], "line2\n");
        assert!(v["entry"].is_null());
        assert!(read_text(&s, &id, Some("x"), None, None).is_err());
    }
}
