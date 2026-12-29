//! The person's own configuration (ADR-0029): `<data dir>\config.toml` (default
//! `%LOCALAPPDATA%\tia-mcp\config.toml`) and the per-server policy requests `<data dir>\status\<pid>.mode`.
//!
//! Only a person writes them: `tia-mcp setup`, `tia-mcp config ...`, the control app, or a text editor.
//! The MCP server only reads them; no MCP action can write under the data dir's `config.toml`,
//! `status\` or `control\` (protected paths, [`protected_paths`]).
//!
//! Order of precedence of a server setting (first wins):
//! 1. a per-server request of the person (`<pid>.mode`, the control app / `tia-mcp config ... --pid`), for the
//!    rest of that server's life;
//! 2. the command line (`--mode`, `--allowed-target`, `--online-allowlist`, ...);
//! 3. the environment (`TIA_MCP_MODE`, `TIA_MCP_ALLOWED_TARGETS`, ...);
//! 4. `config.toml`;
//! 5. the built-in default (`readonly`, empty allowlist, `direct`, `Documents\Automation`).
//!
//! `mode` and `allowed_targets` are applied to a running server when the file changes (polled every second);
//! `edit_strategy` and `allowed_roots` are read at start only.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use tia_policy::{AllowEntry, EditStrategy, Mode};

/// File name of the configuration inside the data dir.
pub const CONFIG_FILE: &str = "config.toml";
/// Largest configuration file read (anything larger is an error).
pub const MAX_CONFIG_BYTES: u64 = 64 * 1024;
/// Suffix of a per-server policy request in the status folder.
pub const MODE_REQUEST_SUFFIX: &str = ".mode";
/// Largest request file read.
pub const MAX_REQUEST_BYTES: u64 = 16 * 1024;

/// `<data dir>\config.toml`.
pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CONFIG_FILE)
}

/// Paths under the data dir that no MCP action may write or name: the configuration, the status folder
/// (stop and mode requests) and the control app's folder (ADR-0029).
pub fn protected_paths(data_dir: &Path) -> Vec<PathBuf> {
    vec![
        config_path(data_dir),
        crate::status::status_dir(data_dir),
        data_dir.join("control"),
    ]
}

/// `p` with its deepest existing ancestor resolved by the file system (8.3 short names, junctions,
/// symbolic links, letter case), the rest appended as given.
fn resolved(p: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        if let Ok(c) = std::fs::canonicalize(&cur) {
            let mut r = c;
            for t in tail.iter().rev() {
                r.push(t);
            }
            return r;
        }
        match (cur.file_name().map(std::ffi::OsStr::to_os_string), cur.parent()) {
            (Some(n), Some(parent)) if !parent.as_os_str().is_empty() => {
                tail.push(n);
                cur = parent.to_path_buf();
            }
            _ => return p.to_path_buf(),
        }
    }
}

pub(crate) fn comparable(p: &Path) -> String {
    let s = resolved(p).to_string_lossy().replace('/', "\\");
    let s = s.trim_end_matches('\\').to_owned();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// `path` is one of `protected` or lies under one (compared after the file system resolved both, so an
/// 8.3 alias such as `CONFIG~1.TOM` or a junction does not get around it).
pub fn is_protected(path: &Path, protected: &[PathBuf]) -> bool {
    let p = comparable(path);
    protected.iter().any(|q| {
        let q = comparable(q);
        p == q || p.starts_with(&format!("{q}\\"))
    })
}

/// The settings a person keeps in `config.toml`. Every field is optional: a missing one falls back to
/// the default (or to the command line).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserConfig {
    pub mode: Option<Mode>,
    pub edit_strategy: Option<EditStrategy>,
    /// Allowed project roots (absolute folders).
    pub allowed_roots: Option<Vec<String>>,
    /// Online targets: `plcsim:<instance>` or `device:<ip>/<pn_name>`.
    pub allowed_targets: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    edit_strategy: Option<String>,
    #[serde(default)]
    allowed_roots: Option<Vec<String>>,
    #[serde(default)]
    allowed_targets: Option<Vec<String>>,
}

/// Check and normalize a target spec (`plcsim:<instance>` / `device:<ip>/<pn_name>`).
pub fn normalize_target(spec: &str) -> Result<String, String> {
    AllowEntry::parse_spec(spec)
        .map(|e| e.to_string())
        .map_err(|e| e.to_string())
}

fn normalize_targets(v: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for t in v {
        let n = normalize_target(t)?;
        if !out.contains(&n) {
            out.push(n);
        }
    }
    Ok(out)
}

/// Parse a configuration text. Unknown keys and invalid values are errors (a typo must not be ignored
/// silently).
pub fn parse(text: &str) -> Result<UserConfig, String> {
    let raw: RawConfig =
        toml::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.message().to_owned())?;
    let mode = raw
        .mode
        .map(|m| m.parse::<Mode>().map_err(|e| e.to_string()))
        .transpose()?;
    let edit_strategy = raw
        .edit_strategy
        .map(|s| s.parse::<EditStrategy>().map_err(|e| e.to_string()))
        .transpose()?;
    let allowed_targets = raw
        .allowed_targets
        .as_deref()
        .map(normalize_targets)
        .transpose()?;
    if let Some(roots) = &raw.allowed_roots {
        for r in roots {
            if r.trim().is_empty() || !(Path::new(r).is_absolute() || looks_absolute_windows(r)) {
                return Err(format!("allowed_roots: `{r}` is not an absolute folder"));
            }
        }
    }
    Ok(UserConfig {
        mode,
        edit_strategy,
        allowed_roots: raw.allowed_roots,
        allowed_targets,
    })
}

/// `C:\...` / `\\server\share` (checked on every OS: the file is written on Windows).
fn looks_absolute_windows(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || s.starts_with("\\\\")
}

/// Read the configuration. `Ok(None)`: there is no file.
pub fn load(path: &Path) -> Result<Option<UserConfig>, String> {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
        Ok(m) if !m.is_file() => return Err(format!("{} is not a file", path.display())),
        Ok(m) if m.len() > MAX_CONFIG_BYTES => {
            return Err(format!(
                "{} is larger than {MAX_CONFIG_BYTES} bytes",
                path.display()
            ));
        }
        Ok(_) => {}
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text)
        .map(Some)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// What identifies a version of the file (size and modification time); `None`: no file.
pub fn stamp(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok()))
}

// ---------------------------------------------------------------------------------------------
// Writing (keeps comments and unknown lines of a hand-edited file)

const HEADER: &str = "# tia-mcp configuration (ADR-0029). Written by `tia-mcp setup`, `tia-mcp config` and tia-mcp-control;\n\
# you may edit it by hand. Only a person changes it: the agent (MCP) cannot.\n\
# Command-line arguments and TIA_MCP_* environment variables of a server take precedence over this file.\n\
# mode and allowed_targets are applied to running servers within a second; edit_strategy and allowed_roots\n\
# at the next start.\n";

/// TOML basic string.
pub fn toml_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04X}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn toml_list(v: &[String]) -> String {
    let items: Vec<String> = v.iter().map(|s| toml_str(s)).collect();
    format!("[{}]", items.join(", "))
}

/// The `key = value` lines of the managed keys (`None`: the key is removed).
fn managed_lines(c: &UserConfig) -> Vec<(&'static str, Option<String>)> {
    vec![
        ("mode", c.mode.map(|m| toml_str(m.as_str()))),
        ("edit_strategy", c.edit_strategy.map(|s| toml_str(s.as_str()))),
        ("allowed_roots", c.allowed_roots.as_deref().map(toml_list)),
        ("allowed_targets", c.allowed_targets.as_deref().map(toml_list)),
    ]
}

fn key_of(line: &str) -> Option<String> {
    let t = line.trim_start();
    if t.starts_with('#') || t.starts_with('[') {
        return None;
    }
    let (k, _) = t.split_once('=')?;
    Some(k.trim().trim_matches('"').to_owned())
}

/// Bracket balance of a TOML value fragment (ignoring brackets inside strings and comments).
fn bracket_depth(s: &str) -> i32 {
    let mut d = 0;
    let mut in_str: Option<char> = None;
    let mut esc = false;
    for c in s.chars() {
        match in_str {
            Some(q) => {
                if esc {
                    esc = false;
                } else if c == '\\' && q == '"' {
                    esc = true;
                } else if c == q {
                    in_str = None;
                }
            }
            None => match c {
                '"' | '\'' => in_str = Some(c),
                '[' => d += 1,
                ']' => d -= 1,
                '#' => break,
                _ => {}
            },
        }
    }
    d
}

/// The new text of the file: the managed top-level keys set (or removed) in place, every other line
/// (comments, unknown lines) kept. A new file starts with an explanatory header.
pub fn render(existing: Option<&str>, c: &UserConfig) -> String {
    let text = existing.unwrap_or("").trim_start_matches('\u{feff}');
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines = managed_lines(c);
    let src: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let mut done: Vec<&str> = Vec::new();
    let mut i = 0;
    // Top-level keys end at the first table header.
    let mut in_top = true;
    while i < src.len() {
        let line = src[i];
        if line.trim_start().starts_with('[') && key_of(line).is_none() {
            in_top = false;
        }
        let mut end = i;
        if let Some((_, v)) = line.split_once('=')
            && key_of(line).is_some()
        {
            let mut depth = bracket_depth(v);
            while depth > 0 && end + 1 < src.len() {
                end += 1;
                depth += bracket_depth(src[end]);
            }
        }
        let managed = in_top
            .then(|| key_of(line))
            .flatten()
            .and_then(|k| lines.iter().find(|(m, _)| *m == k));
        match managed {
            Some((k, v)) => {
                if !done.contains(k) {
                    if let Some(v) = v {
                        out.push(format!("{k} = {v}"));
                    }
                    done.push(k);
                }
            }
            None => out.extend(src[i..=end].iter().map(|s| s.to_string())),
        }
        i = end + 1;
    }
    // Missing keys: after the last top-level line (before the first table), or appended.
    let missing: Vec<String> = lines
        .iter()
        .filter(|(k, v)| !done.contains(k) && v.is_some())
        .map(|(k, v)| format!("{k} = {}", v.as_deref().unwrap_or_default()))
        .collect();
    if !missing.is_empty() {
        let at = out
            .iter()
            .position(|l| l.trim_start().starts_with('[') && key_of(l).is_none())
            .unwrap_or(out.len());
        let mut tail = out.split_off(at);
        while out.last().is_some_and(|l| l.trim().is_empty()) && !tail.is_empty() {
            tail.insert(0, out.pop().unwrap_or_default());
        }
        if out.is_empty() && text.trim().is_empty() {
            out.extend(HEADER.lines().map(str::to_owned));
        }
        out.extend(missing);
        if !tail.is_empty() && !tail[0].trim().is_empty() {
            out.push(String::new());
        }
        out.extend(tail);
    }
    let mut s = out.join(nl);
    s.push_str(nl);
    s
}

/// What [`save`] changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub path: PathBuf,
    /// Text before (`None`: no file).
    pub before: Option<String>,
    pub after: String,
    /// `false`: the file already had this content (nothing written).
    pub written: bool,
}

impl Saved {
    /// `- old` / `+ new` lines of the change.
    pub fn diff(&self) -> Vec<String> {
        diff_lines(self.before.as_deref().unwrap_or(""), &self.after)
    }
}

/// Read, change with `f`, and write the configuration (atomic: temp file + rename). The result of
/// `f` is validated first; an existing file that does not parse is not rewritten.
pub fn update(path: &Path, f: impl FnOnce(&mut UserConfig)) -> Result<Saved, String> {
    let before = match std::fs::read_to_string(path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut cfg = match &before {
        Some(t) => parse(t).map_err(|e| {
            format!(
                "{}: {e}; fix the file by hand first (tia-mcp does not rewrite a file it cannot read)",
                path.display()
            )
        })?,
        None => UserConfig::default(),
    };
    f(&mut cfg);
    if let Some(t) = &cfg.allowed_targets {
        cfg.allowed_targets = Some(normalize_targets(t)?);
    }
    let after = render(before.as_deref(), &cfg);
    parse(&after).map_err(|e| format!("internal error: the new configuration does not parse: {e}"))?;
    let normalized_before = before.as_deref().map(|b| {
        if b.ends_with('\n') {
            b.to_owned()
        } else {
            format!("{b}\n")
        }
    });
    if normalized_before.as_deref() == Some(after.as_str()) {
        return Ok(Saved {
            path: path.to_path_buf(),
            before,
            after,
            written: false,
        });
    }
    write_atomic(path, after.as_bytes())?;
    Ok(Saved {
        path: path.to_path_buf(),
        before,
        after,
        written: true,
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", path.display())
    })
}

/// Line diff (`- removed`, `+ added`; unchanged lines are left out). Small files only (LCS table).
pub fn diff_lines(old: &str, new: &str) -> Vec<String> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    if a.len() * b.len() > 4_000_000 {
        let mut v: Vec<String> = a.iter().map(|l| format!("- {l}")).collect();
        v.extend(b.iter().map(|l| format!("+ {l}")));
        return v;
    }
    let mut t = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            t[i][j] = if a[i] == b[j] {
                t[i + 1][j + 1] + 1
            } else {
                t[i + 1][j].max(t[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            i += 1;
            j += 1;
        } else if t[i + 1][j] >= t[i][j + 1] {
            out.push(format!("- {}", a[i]));
            i += 1;
        } else {
            out.push(format!("+ {}", b[j]));
            j += 1;
        }
    }
    out.extend(a[i..].iter().map(|l| format!("- {l}")));
    out.extend(b[j..].iter().map(|l| format!("+ {l}")));
    out
}

// ---------------------------------------------------------------------------------------------
// Per-server requests (`<data dir>\status\<pid>.mode`)

/// A person's change of one running server's policy (the control app, `tia-mcp config ... --pid`).
/// The server reads it within a second, removes the file and applies it for the rest of its life (it
/// wins over its command line and the configuration file).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeRequest {
    /// New permission mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// New online target list (replaces the server's list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_targets: Option<Vec<String>>,
    /// Drop earlier per-server requests: follow the command line / configuration again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_config: bool,
    /// Who asked (`control app`, `tia-mcp config`), for the log and the audit.
    #[serde(default)]
    pub by: String,
}

/// `<status dir>\<pid>.mode`.
pub fn request_file(status_dir: &Path, pid: u32) -> PathBuf {
    status_dir.join(format!("{pid}{MODE_REQUEST_SUFFIX}"))
}

/// Write a request for server `pid` (atomic). The targets are validated first.
pub fn write_request(status_dir: &Path, pid: u32, r: &ModeRequest) -> Result<PathBuf, String> {
    let mut r = r.clone();
    if let Some(t) = &r.allowed_targets {
        r.allowed_targets = Some(normalize_targets(t)?);
    }
    let path = request_file(status_dir, pid);
    let bytes = serde_json::to_vec_pretty(&r).map_err(|e| e.to_string())?;
    write_atomic(&path, &bytes)?;
    Ok(path)
}

/// Take (read and remove) the request for `pid`. `None`: none; `Some(Err)`: unreadable (removed too).
pub fn take_request(status_dir: &Path, pid: u32) -> Option<Result<ModeRequest, String>> {
    let path = request_file(status_dir, pid);
    let meta = std::fs::metadata(&path).ok()?;
    let r = if !meta.is_file() {
        Err(format!("{} is not a file", path.display()))
    } else if meta.len() > MAX_REQUEST_BYTES {
        Err(format!(
            "{} is larger than {MAX_REQUEST_BYTES} bytes",
            path.display()
        ))
    } else {
        std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|b| serde_json::from_slice::<ModeRequest>(&b).map_err(|e| e.to_string()))
            .and_then(|mut r| {
                if let Some(t) = &r.allowed_targets {
                    r.allowed_targets = Some(normalize_targets(t)?);
                }
                Ok(r)
            })
    };
    let _ = std::fs::remove_file(&path);
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_the_documented_keys_and_refuses_typos() {
        let c = parse(
            "mode = \"online\"\nedit_strategy = \"copy\"\nallowed_roots = ['C:\\Projects']\n\
             allowed_targets = [\"plcsim:Line1_cpu1\", \"device:192.168.0.1/plc1\", \"plcsim:Line1_cpu1\"]\n",
        )
        .unwrap();
        assert_eq!(c.mode, Some(Mode::Online));
        assert_eq!(c.edit_strategy, Some(EditStrategy::Copy));
        assert_eq!(c.allowed_roots.as_deref(), Some(&["C:\\Projects".to_owned()][..]));
        assert_eq!(
            c.allowed_targets.as_deref(),
            Some(
                &[
                    "plcsim:Line1_cpu1".to_owned(),
                    "device:192.168.0.1/plc1".to_owned()
                ][..]
            )
        );
        assert_eq!(parse("").unwrap(), UserConfig::default());
        assert!(parse("mod = \"online\"").unwrap_err().contains("mod"));
        assert!(parse("mode = \"admin\"").is_err());
        assert!(parse("allowed_targets = [\"plc:1\"]").is_err());
        assert!(parse("allowed_roots = [\"relative\"]").is_err());
        assert!(parse("mode = ").is_err());
        // Case-insensitive like --mode.
        assert_eq!(parse("mode = \"Online\"").unwrap().mode, Some(Mode::Online));
    }

    #[test]
    fn render_keeps_comments_and_unknown_lines_and_removes_keys() {
        let old = "# mine\nmode = \"edit\" # inline\n\nallowed_targets = [\n  \"plcsim:A\",\n]\n# end\n";
        let c = UserConfig {
            mode: Some(Mode::Online),
            allowed_targets: Some(vec!["plcsim:A".into(), "plcsim:B".into()]),
            ..UserConfig::default()
        };
        let new = render(Some(old), &c);
        assert_eq!(
            new,
            "# mine\nmode = \"online\"\n\nallowed_targets = [\"plcsim:A\", \"plcsim:B\"]\n# end\n"
        );
        let c = UserConfig {
            mode: Some(Mode::Online),
            ..UserConfig::default()
        };
        assert_eq!(render(Some(&new), &c), "# mine\nmode = \"online\"\n\n# end\n");
        // A new file has the header; CRLF files stay CRLF.
        let fresh = render(None, &c);
        assert!(fresh.starts_with("# tia-mcp configuration"));
        assert!(fresh.ends_with("mode = \"online\"\n"));
        assert_eq!(parse(&fresh).unwrap(), c);
        let crlf = render(Some("# x\r\nmode = \"edit\"\r\n"), &c);
        assert_eq!(crlf, "# x\r\nmode = \"online\"\r\n");
    }

    #[test]
    fn update_writes_atomically_and_reports_the_diff() {
        let t = tempfile::tempdir().unwrap();
        let p = config_path(t.path());
        let s = update(&p, |c| c.mode = Some(Mode::Online)).unwrap();
        assert!(s.written && s.before.is_none());
        assert!(s.diff().contains(&"+ mode = \"online\"".to_owned()));
        let s = update(&p, |c| c.mode = Some(Mode::Online)).unwrap();
        assert!(!s.written, "same content: not written");
        let s = update(&p, |c| {
            c.allowed_targets
                .get_or_insert_with(Vec::new)
                .push("plcsim:Line1_cpu1".into());
        })
        .unwrap();
        assert_eq!(s.diff(), ["+ allowed_targets = [\"plcsim:Line1_cpu1\"]"]);
        let c = load(&p).unwrap().unwrap();
        assert_eq!(c.mode, Some(Mode::Online));
        // An invalid target is refused; the file is unchanged.
        assert!(update(&p, |c| c.allowed_targets = Some(vec!["x".into()])).is_err());
        assert_eq!(load(&p).unwrap().unwrap(), c);
        // A broken file is never rewritten.
        std::fs::write(&p, "mode = \"bogus\"\n").unwrap();
        assert!(update(&p, |c| c.mode = Some(Mode::Edit)).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "mode = \"bogus\"\n");
        assert!(load(&p).is_err());
        assert_eq!(load(&t.path().join("none.toml")).unwrap(), None);
    }

    #[test]
    fn requests_are_taken_once_and_validated() {
        let t = tempfile::tempdir().unwrap();
        let r = ModeRequest {
            mode: Some(Mode::Online),
            allowed_targets: Some(vec![" plcsim:X ".into()]),
            by: "test".into(),
            ..ModeRequest::default()
        };
        let path = write_request(t.path(), 42, &r).unwrap();
        assert_eq!(path, t.path().join("42.mode"));
        let got = take_request(t.path(), 42).unwrap().unwrap();
        assert_eq!(got.allowed_targets.as_deref(), Some(&["plcsim:X".to_owned()][..]));
        assert_eq!(got.mode, Some(Mode::Online));
        assert!(take_request(t.path(), 42).is_none(), "removed after reading");
        std::fs::write(request_file(t.path(), 43), b"{\"mode\":\"root\"}").unwrap();
        assert!(take_request(t.path(), 43).unwrap().is_err());
        assert!(
            !request_file(t.path(), 43).exists(),
            "a bad request is removed too"
        );
        assert!(
            write_request(
                t.path(),
                44,
                &ModeRequest {
                    allowed_targets: Some(vec!["nope".into()]),
                    ..ModeRequest::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn protected_paths_cover_config_status_and_control_even_through_aliases() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(data.join("status")).unwrap();
        std::fs::write(config_path(&data), "mode = \"edit\"\n").unwrap();
        let prot = protected_paths(&data);
        assert!(is_protected(&config_path(&data), &prot));
        assert!(is_protected(&data.join("status").join("1.mode"), &prot));
        assert!(is_protected(&data.join("status"), &prot));
        assert!(
            is_protected(&data.join("control").join("x"), &prot),
            "not existing yet"
        );
        assert!(!is_protected(&data.join("sessions").join("x"), &prot));
        assert!(!is_protected(&data.join("config.toml.txt"), &prot));
        assert!(
            !is_protected(&data, &prot),
            "the data dir itself is not protected"
        );
        if cfg!(windows) {
            assert!(is_protected(&data.join("STATUS").join("1.mode"), &prot), "case");
            assert!(is_protected(&data.join("Config.TOML"), &prot), "case");
            // The 8.3 name of config.toml (when the volume creates them) resolves to the same file.
            let alias = std::fs::read_dir(&data)
                .unwrap()
                .flatten()
                .find(|e| e.file_name() == "config.toml")
                .map(|_| data.join("CONFIG~1.TOM"));
            if let Some(a) = alias.filter(|a| a.exists()) {
                assert!(is_protected(&a, &prot), "8.3 alias");
            }
        }
    }

    #[test]
    fn diff_shows_only_changed_lines() {
        assert_eq!(diff_lines("a\nb\nc\n", "a\nx\nc\nd\n"), ["- b", "+ x", "+ d"]);
        assert!(diff_lines("same\n", "same\n").is_empty());
    }
}
