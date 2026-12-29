//! Log files of the servers (`<data dir>\logs\tia-mcp-*.log`, ADR-0024): list and tail.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How much of a log the window shows.
pub const TAIL_BYTES: u64 = 192 * 1024;

/// The log files in `dir`, newest first (at most `max`).
pub fn list(dir: &Path, max: usize) -> Vec<PathBuf> {
    let mut v: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let n = p.file_name()?.to_str()?;
            (n.starts_with("tia-mcp-") && n.ends_with(".log")).then_some(())?;
            Some((e.metadata().ok()?.modified().ok()?, p))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    v.into_iter().take(max).map(|(_, p)| p).collect()
}

/// The last `max` bytes of `path`, starting at a line boundary, as text (invalid UTF-8 replaced).
pub fn tail(path: &Path, max: u64) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(max).read_to_end(&mut buf)?;
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if start > 0
        && let Some(i) = text.find('\n')
    {
        text.drain(..=i);
    }
    Ok(text)
}

/// Level of a log line (`tracing` text format: `<time>  INFO target: message`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// The level of `line`, from the first words; `None` for continuation lines.
pub fn level_of(line: &str) -> Option<Level> {
    line.split_whitespace().take(3).find_map(|w| match w {
        "TRACE" => Some(Level::Trace),
        "DEBUG" => Some(Level::Debug),
        "INFO" => Some(Level::Info),
        "WARN" => Some(Level::Warn),
        "ERROR" => Some(Level::Error),
        _ => None,
    })
}

/// The lines of `text` at `min` or above whose text contains `query` (case-insensitive, empty: all).
/// A continuation line takes the level of the line before it.
pub fn filter<'a>(text: &'a str, min: Level, query: &str) -> Vec<(Option<Level>, &'a str)> {
    let q = query.trim().to_lowercase();
    let mut last = None;
    let mut out = Vec::new();
    for line in text.lines() {
        let lv = level_of(line).or(last);
        last = lv;
        if lv.is_some_and(|l| l < min) {
            continue;
        }
        if !q.is_empty() && !line.to_lowercase().contains(&q) {
            continue;
        }
        out.push((level_of(line), line));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_and_tail() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("tia-mcp-100-1.log");
        let b = t.path().join("tia-mcp-200-2.log");
        std::fs::write(&a, "old\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut text = String::new();
        for i in 0..100 {
            text.push_str(&format!("line {i}\n"));
        }
        std::fs::write(&b, &text).unwrap();
        std::fs::write(t.path().join("audit.jsonl"), "x").unwrap();
        assert_eq!(list(t.path(), 10), [b.clone(), a]);
        assert_eq!(list(t.path(), 1).len(), 1);
        let tl = tail(&b, 30).unwrap();
        assert!(tl.ends_with("line 99\n"), "{tl:?}");
        assert!(tl.starts_with("line "), "starts at a line boundary: {tl:?}");
        assert_eq!(tail(&b, 1 << 20).unwrap(), text);
        assert!(list(&t.path().join("none"), 5).is_empty());
    }

    #[test]
    fn levels_and_filter() {
        let text = "2026-12-09T10:00:00.1Z  INFO tia_mcp::cli: MCP client connected\n\
                    2026-12-09T10:00:01.1Z  WARN tia_mcp::worker: slow call\n\
                    \x20 continuation of the warning\n\
                    2026-12-09T10:00:02.1Z ERROR tia_mcp::core: Worker died\n\
                    2026-12-09T10:00:03.1Z DEBUG tia_mcp::core: noise\n";
        assert_eq!(level_of("x  INFO a: b"), Some(Level::Info));
        assert_eq!(level_of("  plain text"), None);
        assert_eq!(filter(text, Level::Trace, "").len(), 5);
        let warn = filter(text, Level::Warn, "");
        assert_eq!(warn.len(), 3, "{warn:?}");
        assert_eq!(warn[1].0, None, "continuation kept with its warning");
        assert_eq!(filter(text, Level::Error, "").len(), 1);
        assert_eq!(filter(text, Level::Trace, "WORKER").len(), 2);
    }
}
