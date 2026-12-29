//! Append-only JSONL audit log (SPEC §9.7): one line per tool call, redacted arguments, no
//! project source.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use tia_protocol::{ErrorCode, SafetyClass};

use crate::redact::redact;
use crate::time_fmt::rfc3339_utc;

/// One audit record. `args` is redacted by [`AuditLog::record`] before it is written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEntry {
    /// RFC 3339 UTC, e.g. from [`AuditEntry::now_ts`].
    pub ts: String,
    pub session_id: String,
    pub tool: String,
    pub action: String,
    pub class: SafetyClass,
    pub target: Option<String>,
    pub ok: bool,
    pub error_code: Option<ErrorCode>,
    pub elapsed_ms: u64,
    pub args: serde_json::Value,
    /// Snapshot taken before this (write) call, if any: `tia_session(action=rollback)` restores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
}

impl AuditEntry {
    pub fn now_ts() -> String {
        rfc3339_utc(SystemTime::now())
    }
}

/// Append-only writer; safe to share between threads (lines never interleave).
#[derive(Debug)]
pub struct AuditLog {
    path: PathBuf,
    file: Mutex<File>,
}

impl AuditLog {
    /// Opens (creating parent directories and the file) in append mode.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(AuditLog {
            path,
            file: Mutex::new(file),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Redacts `entry.args`, serializes to one line and appends it with a single `write_all`.
    pub fn record(&self, entry: AuditEntry) -> io::Result<()> {
        let entry = AuditEntry {
            args: redact(&entry.args),
            ..entry
        };
        let mut line = serde_json::to_vec(&entry).map_err(io::Error::other)?;
        line.push(b'\n');
        let mut f = self.file.lock().unwrap_or_else(|e| e.into_inner());
        f.write_all(&line)?;
        f.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Arc;

    fn entry(i: usize, args: Value) -> AuditEntry {
        AuditEntry {
            ts: AuditEntry::now_ts(),
            session_id: "s1".into(),
            tool: "tia_blocks".into(),
            action: format!("import_{i}"),
            class: SafetyClass::W,
            target: Some("Plc_1/Program blocks/FB_Motor".into()),
            ok: i.is_multiple_of(2),
            error_code: (!i.is_multiple_of(2)).then_some(ErrorCode::ImportFailed),
            elapsed_ms: i as u64,
            args,
            snapshot_id: i.is_multiple_of(3).then(|| format!("snap-{i}")),
        }
    }

    #[test]
    fn two_entries_two_json_lines_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("deeper").join("audit.jsonl");
        let log = AuditLog::open(&path).unwrap();
        log.record(entry(
            0,
            json!({"password": "hunter2", "scl": "FUNCTION_BLOCK FB_Motor"}),
        ))
        .unwrap();
        log.record(entry(1, json!({"name": "FB_Motor"}))).unwrap();
        drop(log);
        // reopen appends
        AuditLog::open(&path)
            .unwrap()
            .record(entry(2, json!({})))
            .unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("hunter2"));
        assert!(!text.contains("FUNCTION_BLOCK"));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        let v: Vec<Value> = lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(v[0]["args"]["password"], "***");
        assert_eq!(v[0]["class"], "W");
        assert_eq!(v[0]["error_code"], Value::Null);
        assert_eq!(v[1]["error_code"], "IMPORT_FAILED");
        assert_eq!(v[1]["args"]["name"], "FB_Motor");
        let ts = v[0]["ts"].as_str().unwrap();
        assert_eq!(ts.len(), 24);
        assert!(ts.ends_with('Z') && ts.as_bytes()[10] == b'T');
        let back: AuditEntry = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(back.action, "import_1");
    }

    #[test]
    fn concurrent_writers_do_not_interleave() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let log = Arc::new(AuditLog::open(&path).unwrap());
        let threads = 8;
        let per = 200;
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let log = Arc::clone(&log);
                std::thread::spawn(move || {
                    for i in 0..per {
                        // ~400 chars of payload per line so interleaving would be visible
                        let filler = format!("t{t}-").repeat(100).chars().take(400).collect::<String>();
                        log.record(entry(i, json!({"thread": t, "i": i, "filler": filler})))
                            .unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let mut count = 0;
        for line in text.lines() {
            let v: Value = serde_json::from_str(line).expect("every line is valid JSON");
            let t = v["args"]["thread"].as_u64().unwrap();
            assert!(
                v["args"]["filler"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("t{t}-"))
            );
            count += 1;
        }
        assert_eq!(count, threads * per);
        assert!(text.ends_with('\n'));
    }
}
