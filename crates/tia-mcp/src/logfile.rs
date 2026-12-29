//! Optional log file of the server (ADR-0024): `<data dir>/logs/tia-mcp-<unix seconds>-<pid>.log`,
//! level `info` (independent of `TIA_MCP_LOG`, which only drives stderr), rotated at [`MAX_BYTES`]
//! into one `.1` file, at most [`KEEP_FILES`] logs and none older than [`MAX_AGE`]. The control app
//! shows it. The server never logs tool arguments or passwords at `info`.
//!
//! On by default; `--no-log-file` / `TIA_MCP_NO_LOG_FILE=1` turns it off.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Folder below the data dir.
pub const LOGS_SUBDIR: &str = "logs";
/// A log file is rotated when it would grow beyond this.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Log files kept (newest first; rotated `.1` files count).
pub const KEEP_FILES: usize = 30;
/// Log files older than this are deleted at start.
pub const MAX_AGE: Duration = Duration::from_secs(14 * 24 * 3600);

/// `<data dir>/logs`.
pub fn logs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(LOGS_SUBDIR)
}

/// A log file that rotates itself.
#[derive(Debug)]
pub struct RotatingFile {
    path: PathBuf,
    file: File,
    written: u64,
    max: u64,
}

impl RotatingFile {
    /// Open (append) `path`, rotating at `max` bytes.
    pub fn open(path: &Path, max: u64) -> io::Result<RotatingFile> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(RotatingFile {
            path: path.to_path_buf(),
            file,
            written,
            max,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `<name>.1.log` next to the file.
    pub fn rotated_path(path: &Path) -> PathBuf {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("tia-mcp");
        path.with_file_name(format!("{stem}.1.log"))
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        let old = Self::rotated_path(&self.path);
        let _ = std::fs::remove_file(&old);
        // Renaming an open file works on Windows (std opens with FILE_SHARE_DELETE).
        std::fs::rename(&self.path, &old)?;
        self.file = OpenOptions::new().create(true).append(true).open(&self.path)?;
        self.written = 0;
        Ok(())
    }
}

impl Write for RotatingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written > 0 && self.written + buf.len() as u64 > self.max {
            // A failed rotation keeps writing to the current file.
            let _ = self.rotate();
        }
        let n = self.file.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Name of a new log file for process `pid`.
pub fn new_log_name(pid: u32) -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format!("tia-mcp-{secs}-{pid}.log")
}

/// Delete old logs: everything older than `max_age`, and beyond the `keep` newest. Returns the count.
pub fn prune(dir: &Path, keep: usize, max_age: Duration) -> usize {
    let mut logs: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?;
            (name.starts_with("tia-mcp-") && name.ends_with(".log")).then_some(())?;
            Some((e.metadata().ok()?.modified().ok()?, p))
        })
        .collect();
    logs.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut removed = 0;
    for (i, (t, p)) in logs.iter().enumerate() {
        let old = t.elapsed().is_ok_and(|a| a > max_age);
        if (i >= keep || old) && std::fs::remove_file(p).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Prune `<data dir>/logs` and open a new log file for this process.
pub fn open_for_process(data_dir: &Path) -> io::Result<RotatingFile> {
    let dir = logs_dir(data_dir);
    std::fs::create_dir_all(&dir)?;
    prune(&dir, KEEP_FILES.saturating_sub(1), MAX_AGE);
    RotatingFile::open(&dir.join(new_log_name(std::process::id())), MAX_BYTES)
}

/// Whether file logging is switched off through the environment (`TIA_MCP_NO_LOG_FILE` = 1/true/yes).
pub fn disabled_by_env() -> bool {
    std::env::var("TIA_MCP_NO_LOG_FILE")
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_and_prunes() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("tia-mcp-1-2.log");
        let mut f = RotatingFile::open(&p, 100).unwrap();
        f.write_all(&[b'a'; 80]).unwrap();
        f.write_all(&[b'b'; 40]).unwrap();
        f.flush().unwrap();
        let rotated = RotatingFile::rotated_path(&p);
        assert_eq!(rotated.file_name().unwrap(), "tia-mcp-1-2.1.log");
        assert_eq!(std::fs::read(&rotated).unwrap(), vec![b'a'; 80]);
        assert_eq!(std::fs::read(&p).unwrap(), vec![b'b'; 40]);
        // A single write larger than the limit still lands (in a fresh file).
        f.write_all(&[b'c'; 300]).unwrap();
        assert_eq!(std::fs::read(&p).unwrap().len(), 300);
        drop(f);
        for i in 0..5 {
            std::fs::write(t.path().join(format!("tia-mcp-{i}-9.log")), b"x").unwrap();
        }
        std::fs::write(t.path().join("other.txt"), b"x").unwrap();
        assert_eq!(prune(t.path(), 3, MAX_AGE), 4);
        assert!(t.path().join("other.txt").exists());
        assert_eq!(prune(t.path(), 3, MAX_AGE), 0);
    }

    #[test]
    fn names() {
        let n = new_log_name(42);
        assert!(n.starts_with("tia-mcp-") && n.ends_with("-42.log"), "{n}");
        assert_eq!(logs_dir(Path::new("d")), Path::new("d").join("logs"));
    }
}
