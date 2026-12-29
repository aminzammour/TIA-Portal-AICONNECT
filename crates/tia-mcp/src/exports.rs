//! Per-session export store: files under `<data-dir>/sessions/<session-id>/exports`, exposed as
//! `tia_exports` actions and MCP resources `tia://exports/<id>`. Only files inside the export
//! folder are ever read or deleted (lexical path guard + id syntax check).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tia_policy::PathGuard;
use tia_protocol::ExportRef;

use crate::respond::{MAX_DATA_BYTES, ToolError};

/// URI scheme prefix of export resources.
pub const URI_PREFIX: &str = "tia://exports/";
/// Maximum bytes per `tia_exports(action=read)`.
pub const MAX_READ: u64 = 64 * 1024;
/// Maximum bytes served by one `resources/read`.
pub const MAX_RESOURCE_BYTES: u64 = 16 * 1024 * 1024;

/// One export known to this session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportEntry {
    pub export_id: String,
    pub uri: String,
    /// Absolute path of the file, inside the data dir (an allowed root): an agent may process it with a
    /// script instead of reading it in 64 KiB pieces (ADR-0014 amendment 2026-12-15). Read-only for agents.
    #[serde(rename = "file_path")]
    pub path: PathBuf,
    pub file_name: String,
    pub bytes: u64,
    pub sha256: String,
    pub media_type: String,
    /// Short format of the file (`json`, `xml`, `scl`, `text`, ...; from the extension).
    pub format: String,
    /// `worker` (block export) or `server` (oversized response data).
    pub origin: &'static str,
}

/// The export store of one session.
#[derive(Debug)]
pub struct ExportStore {
    dir: PathBuf,
    guard: PathGuard,
    entries: Mutex<BTreeMap<String, ExportEntry>>,
    counter: AtomicU64,
}

pub fn uri_for(id: &str) -> String {
    format!("{URI_PREFIX}{id}")
}

/// Export id of a `tia://exports/<id>` URI.
pub fn parse_uri(uri: &str) -> Option<&str> {
    uri.strip_prefix(URI_PREFIX).filter(|id| valid_id(id))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Short format of an export file from its extension (`json`, `xml`, `scl`, ...; `text` for `.txt` and
/// SIMATIC SD `.s7dcl`, else `binary` when there is no extension).
fn format_of(path: &Path) -> String {
    match path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()) {
        Some(e) if e == "txt" || e == "s7dcl" => "text".into(),
        Some(e) if !e.is_empty() && e.len() <= 16 => e,
        _ => "binary".into(),
    }
}

fn not_found(id: &str) -> ToolError {
    ToolError::new(
        tia_protocol::ErrorCode::NotFound,
        format!(
            "no export `{}` in this session",
            id.chars().take(128).collect::<String>()
        ),
    )
    .with_hint("call tia_exports(action=list) for the exports of this session")
}

impl ExportStore {
    /// `dir` must be absolute.
    pub fn new(dir: PathBuf) -> Result<Self, ToolError> {
        let guard = PathGuard::new(vec![dir.clone()]).map_err(ToolError::from)?;
        Ok(ExportStore {
            dir,
            guard,
            entries: Mutex::new(BTreeMap::new()),
            counter: AtomicU64::new(0),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, ExportEntry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn ensure_dir(&self) -> Result<(), ToolError> {
        fs::create_dir_all(&self.dir).map_err(|e| ToolError::internal("creating the export folder", &e))
    }

    /// Check that `path` is a file directly or indirectly inside the export folder.
    fn inside(&self, path: &Path) -> Result<PathBuf, ToolError> {
        let checked = self.guard.check(path).map_err(|_| {
            ToolError::internal(
                "export outside the session export folder",
                &format!("refused path {}", path.display()),
            )
        })?;
        if checked == self.guard.roots().first().cloned().unwrap_or_default() {
            return Err(ToolError::internal(
                "export path is the export folder itself",
                &checked.display(),
            ));
        }
        Ok(checked)
    }

    /// Register an export written by the worker (never trusts paths outside the folder).
    pub fn register_worker_ref(&self, r: &ExportRef) -> Result<ExportEntry, ToolError> {
        if !valid_id(&r.export_id) {
            return Err(ToolError::internal(
                "worker returned an invalid export id",
                &r.export_id,
            ));
        }
        let path = self.inside(Path::new(&r.path))?;
        let meta = fs::metadata(&path).map_err(|e| ToolError::internal("worker export file missing", &e))?;
        let format = format_of(&path);
        let entry = ExportEntry {
            export_id: r.export_id.clone(),
            uri: uri_for(&r.export_id),
            file_name: path
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path,
            bytes: meta.len(),
            sha256: r.sha256.clone(),
            media_type: r.media_type.clone(),
            format,
            origin: "worker",
        };
        self.lock().insert(entry.export_id.clone(), entry.clone());
        Ok(entry)
    }

    /// Store oversized response data as a JSON export.
    pub fn store_json(&self, label: &str, value: &Value) -> Result<ExportEntry, ToolError> {
        self.ensure_dir()?;
        let bytes =
            serde_json::to_vec_pretty(value).map_err(|e| ToolError::internal("serializing data", &e))?;
        let sha = hex::encode(Sha256::digest(&bytes));
        let n = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("s{}", ExportRef::make_export_id(&sha, n));
        let safe_label: String = label
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .take(48)
            .collect();
        let file_name = format!("{safe_label}-{n}.json");
        let path = self.inside(&self.dir.join(&file_name))?;
        fs::write(&path, &bytes).map_err(|e| ToolError::internal("writing a data export", &e))?;
        let entry = ExportEntry {
            export_id: id.clone(),
            uri: uri_for(&id),
            file_name,
            path,
            bytes: bytes.len() as u64,
            sha256: sha,
            media_type: "application/json".into(),
            format: "json".into(),
            origin: "server",
        };
        self.lock().insert(id, entry.clone());
        Ok(entry)
    }

    /// Register a file the server wrote inside the export folder (e.g. `tia_code render_many`): readable with
    /// `tia_exports(action=read)` / resources like any export.
    pub fn register_file(&self, path: &Path, media_type: &str) -> Result<ExportEntry, ToolError> {
        let path = self.inside(path)?;
        let bytes = fs::read(&path).map_err(|e| ToolError::internal("reading a server file", &e))?;
        let sha = hex::encode(Sha256::digest(&bytes));
        let n = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("s{}", ExportRef::make_export_id(&sha, n));
        let entry = ExportEntry {
            export_id: id.clone(),
            uri: uri_for(&id),
            file_name: path
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default(),
            format: format_of(&path),
            path,
            bytes: bytes.len() as u64,
            sha256: sha,
            media_type: media_type.into(),
            origin: "server",
        };
        self.lock().insert(id, entry.clone());
        Ok(entry)
    }

    pub fn list(&self) -> Vec<ExportEntry> {
        self.lock().values().cloned().collect()
    }

    pub fn get(&self, id: &str) -> Result<ExportEntry, ToolError> {
        if !valid_id(id) {
            return Err(not_found(id));
        }
        self.lock().get(id).cloned().ok_or_else(|| not_found(id))
    }

    /// Read at most [`MAX_READ`] bytes from `offset`.
    pub fn read(&self, id: &str, offset: u64, length: Option<u64>) -> Result<Value, ToolError> {
        let entry = self.get(id)?;
        let path = self.inside(&entry.path)?;
        let want = length.unwrap_or(MAX_READ).clamp(1, MAX_READ);
        let mut f = fs::File::open(&path).map_err(|e| ToolError::internal("opening an export", &e))?;
        let total = f
            .metadata()
            .map_err(|e| ToolError::internal("reading export metadata", &e))?
            .len();
        if offset > total {
            return Err(ToolError::validation(format!(
                "offset {offset} is beyond the end of the export ({total} bytes)"
            )));
        }
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| ToolError::internal("seeking in an export", &e))?;
        let mut buf = Vec::with_capacity(want as usize);
        f.take(want)
            .read_to_end(&mut buf)
            .map_err(|e| ToolError::internal("reading an export", &e))?;
        let (encoding, content, used) = match std::str::from_utf8(&buf) {
            Ok(s) => ("utf-8", s.to_owned(), buf.len()),
            // A multi-byte character cut at the end of the range: stop before it.
            Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 => {
                let n = e.valid_up_to();
                ("utf-8", String::from_utf8_lossy(&buf[..n]).into_owned(), n)
            }
            Err(_) => ("base64", base64(&buf), buf.len()),
        };
        let end = offset + used as u64;
        let eof = end >= total;
        Ok(json!({
            "export_id": entry.export_id,
            "uri": entry.uri,
            "media_type": entry.media_type,
            "offset": offset,
            "length": used,
            "total_bytes": total,
            "eof": eof,
            "next_offset": if eof { Value::Null } else { json!(end) },
            "encoding": encoding,
            "content": content,
        }))
    }

    /// Whole content for `resources/read` (bounded by [`MAX_RESOURCE_BYTES`]).
    pub fn read_all(&self, id: &str) -> Result<(ExportEntry, Vec<u8>), ToolError> {
        let entry = self.get(id)?;
        let path = self.inside(&entry.path)?;
        let meta = fs::metadata(&path).map_err(|e| ToolError::internal("reading export metadata", &e))?;
        if meta.len() > MAX_RESOURCE_BYTES {
            return Err(ToolError::validation(format!(
                "export `{id}` is {} bytes; resources are served up to {MAX_RESOURCE_BYTES} bytes",
                meta.len()
            ))
            .with_hint("read it in ranges with tia_exports(action=read, offset, length)"));
        }
        let bytes = fs::read(&path).map_err(|e| ToolError::internal("reading an export", &e))?;
        Ok((entry, bytes))
    }

    /// Delete one export or all; returns the purged ids.
    pub fn purge(&self, id: Option<&str>) -> Result<Vec<String>, ToolError> {
        let targets: Vec<ExportEntry> = match id {
            Some(id) => vec![self.get(id)?],
            None => self.list(),
        };
        let mut purged = Vec::new();
        for e in targets {
            let path = self.inside(&e.path)?;
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(ToolError::internal("deleting an export", &err)),
            }
            self.lock().remove(&e.export_id);
            purged.push(e.export_id);
        }
        Ok(purged)
    }
}

/// Replace `data` by an export reference if its serialization exceeds [`MAX_DATA_BYTES`].
/// Returns `(data, truncated)`.
pub fn bound_data(store: &ExportStore, label: &str, data: Value) -> Result<(Value, bool), ToolError> {
    let size = serde_json::to_vec(&data).map(|v| v.len()).unwrap_or(usize::MAX);
    if size <= MAX_DATA_BYTES {
        return Ok((data, false));
    }
    let entry = store.store_json(label, &data)?;
    let mut out = json!({
        "delivery": "export",
        "export": entry,
        "original_bytes": size,
        "note": "the result exceeded 64 KiB and was stored as an export file: process export.file_path (JSON, \
                 inside the data dir) with a script, or read it with resources/read or tia_exports(action=read) in \
                 64 KiB pieces. Every response whose data exceeds 64 KiB is delivered like this and every smaller \
                 one inline: in a paginated result a short page (often the last) therefore comes inline; a smaller \
                 `limit` keeps every page inline",
    });
    // The paging fields of a paginated result, so the next page needs no read of the file (field report
    // 2026-12-15).
    if let (Value::Object(src), Value::Object(dst)) = (&data, &mut out) {
        for k in ["next_cursor", "total", "lines_total"] {
            if let Some(v) = src.get(k).filter(|v| v.is_string() || v.is_number()) {
                dst.insert(k.to_owned(), v.clone());
            }
        }
        if let Some(id) = src.get("set").and_then(|s| s.get("set_id")) {
            dst.insert("set_id".into(), id.clone());
        }
        if let Some(dir) = src.get("set").and_then(|s| s.get("dir")) {
            dst.insert("set_dir".into(), dir.clone());
        }
        // A compile result (it has a `listing`): its summary stays outside the file, so the outcome, the
        // per-severity totals and `project_modified` need no read of the file.
        if let Some(listing) = src.get("listing").filter(|l| l.is_object()) {
            dst.insert("listing".into(), listing.clone());
            for k in ["state", "errors", "warnings", "project_modified"] {
                if let Some(v) = src
                    .get(k)
                    .filter(|v| v.is_string() || v.is_number() || v.is_boolean())
                {
                    dst.insert(k.to_owned(), v.clone());
                }
            }
        }
    }
    Ok((out, true))
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, ExportStore) {
        let tmp = tempfile::tempdir().unwrap();
        let s = ExportStore::new(tmp.path().join("exports")).unwrap();
        s.ensure_dir().unwrap();
        (tmp, s)
    }

    fn worker_ref(s: &ExportStore, name: &str, content: &[u8]) -> ExportRef {
        let path = s.dir().join(name);
        fs::write(&path, content).unwrap();
        let sha = hex::encode(Sha256::digest(content));
        ExportRef {
            export_id: ExportRef::make_export_id(&sha, 1),
            path: path.to_string_lossy().into_owned(),
            bytes: content.len() as u64,
            sha256: sha,
            media_type: "application/xml".into(),
        }
    }

    #[test]
    fn register_read_purge() {
        let (_t, s) = store();
        let r = worker_ref(&s, "FB.xml", b"<a>hello</a>");
        let e = s.register_worker_ref(&r).unwrap();
        assert_eq!(e.uri, format!("tia://exports/{}", r.export_id));
        let v = s.read(&r.export_id, 3, Some(5)).unwrap();
        assert_eq!(v["content"], "hello");
        assert_eq!(v["eof"], false);
        assert_eq!(v["next_offset"], 8);
        let v = s.read(&r.export_id, 0, Some(10_000_000)).unwrap();
        assert_eq!(v["length"], 12);
        assert_eq!(v["eof"], true);
        assert!(s.read(&r.export_id, 100, None).is_err());
        assert_eq!(s.purge(None).unwrap(), vec![r.export_id.clone()]);
        assert!(!e.path.exists());
        assert!(s.get(&r.export_id).is_err());
    }

    #[test]
    fn read_is_bounded_to_64k() {
        let (_t, s) = store();
        let big = vec![b'x'; 200_000];
        let r = worker_ref(&s, "big.txt", &big);
        s.register_worker_ref(&r).unwrap();
        let v = s.read(&r.export_id, 0, Some(1 << 30)).unwrap();
        assert_eq!(v["length"], 65536);
        assert_eq!(v["content"].as_str().unwrap().len(), 65536);
    }

    #[test]
    fn refuses_paths_outside_the_folder() {
        let (t, s) = store();
        let outside = t.path().join("evil.xml");
        fs::write(&outside, "x").unwrap();
        let r = ExportRef {
            export_id: "abc-1".into(),
            path: outside.to_string_lossy().into_owned(),
            bytes: 1,
            sha256: "00".into(),
            media_type: "text/plain".into(),
        };
        let e = s.register_worker_ref(&r).unwrap_err();
        assert_eq!(e.code, tia_protocol::ErrorCode::Internal);
        let traversal = ExportRef {
            path: format!(
                "{}{}..{}evil.xml",
                s.dir().display(),
                std::path::MAIN_SEPARATOR,
                std::path::MAIN_SEPARATOR
            ),
            ..r
        };
        assert!(s.register_worker_ref(&traversal).is_err());
        assert!(parse_uri("tia://exports/../x").is_none());
        assert_eq!(parse_uri("tia://exports/ab-1"), Some("ab-1"));
    }

    #[test]
    fn bound_data_truncates_large_values() {
        let (_t, s) = store();
        let small = json!({"a": 1});
        assert_eq!(bound_data(&s, "x", small.clone()).unwrap(), (small, false));
        let big = json!({"items": vec!["y".repeat(100); 1000]});
        let (v, truncated) = bound_data(&s, "tree", big).unwrap();
        assert!(truncated);
        let id = v["export"]["export_id"].as_str().unwrap();
        let (_, bytes) = s.read_all(id).unwrap();
        assert!(bytes.len() > MAX_DATA_BYTES);
    }

    /// A spilled page keeps its paging fields outside the file (no read needed for the next page).
    #[test]
    fn a_spilled_page_keeps_cursor_total_and_set() {
        let (_t, s) = store();
        let page = json!({
            "findings": vec!["y".repeat(100); 1000],
            "total": 7500,
            "next_cursor": "c-1",
            "set": {"set_id": "set-1-ab", "dir": "C:\\data\\code\\set-1-ab"},
        });
        let (v, truncated) = bound_data(&s, "tia_code-lint", page).unwrap();
        assert!(truncated);
        assert_eq!(v["delivery"], "export");
        assert_eq!(v["next_cursor"], "c-1");
        assert_eq!(v["total"], 7500);
        assert_eq!(v["set_id"], "set-1-ab");
        assert_eq!(v["set_dir"], "C:\\data\\code\\set-1-ab");
        assert!(v.get("findings").is_none());
        assert!(serde_json::to_vec(&v).unwrap().len() < MAX_DATA_BYTES);
        let p = PathBuf::from(v["export"]["file_path"].as_str().unwrap());
        assert!(p.starts_with(s.dir()) && p.is_file());
        assert_eq!(format_of(Path::new("a.S7DCL")), "text");
        assert_eq!(format_of(Path::new("a.xml")), "xml");
        assert_eq!(format_of(Path::new("noext")), "binary");
    }

    /// A spilled compile result keeps its summary (state, counts, listing, project_modified) outside the file.
    #[test]
    fn a_spilled_compile_result_keeps_its_summary() {
        let (_t, s) = store();
        let msg = json!({"path": "PLC_1", "severity": "info", "description": "x".repeat(100)});
        let r = json!({
            "state": "warning",
            "errors": 0,
            "warnings": 259,
            "messages": vec![msg; 1000],
            "listing": {"truncated": true, "max": 1000, "filter": "all",
                        "listed": {"error": 0, "warning": 259, "info": 741},
                        "total": {"error": 0, "warning": 259, "info": 1229}},
            "project_modified": true,
        });
        let (v, truncated) = bound_data(&s, "tia_blocks-compile", r).unwrap();
        assert!(truncated);
        assert_eq!(v["delivery"], "export");
        assert_eq!(v["state"], "warning");
        assert_eq!(v["warnings"], 259);
        assert_eq!(v["project_modified"], true);
        assert_eq!(v["listing"]["total"]["info"], 1229);
        assert!(v.get("messages").is_none());
        // Results without a listing keep the generic shape.
        let big = json!({"state": "x", "items": vec!["y".repeat(100); 1000]});
        let (v, _) = bound_data(&s, "tree", big).unwrap();
        assert!(v.get("state").is_none());
    }

    #[test]
    fn base64_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
