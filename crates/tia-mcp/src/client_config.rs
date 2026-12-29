//! Client configuration files written by `tia-mcp setup --client <x>` (ADR-0017).
//!
//! Non-destructive merge: only the `tia` server entry is touched, and inside it only the keys
//! tia-mcp manages (`command`, `args`, plus `type` / timeouts where the client has them); every other
//! server, key, and (for TOML) comment and line stays as it was. JSON key order is preserved
//! ([`OJson`]). A file that would not change is not written; before a file is modified a copy is kept
//! as `<file>.bak`. A JSON file that does not parse (e.g. comments) is never rewritten; OpenCode's
//! JSONC files are edited in place instead, keeping comments ([`merge_opencode`], [`crate::jsonc`]).

use std::fmt;
use std::path::{Path, PathBuf};

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};

/// Name of the server entry in every client configuration.
pub const SERVER_NAME: &str = "tia";
/// Tool timeout written where the client has a setting for it (TIA compile/open can take minutes).
pub const TOOL_TIMEOUT_SEC: u64 = 1800;

/// Supported clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Client {
    ClaudeCode,
    Cursor,
    Vscode,
    Codex,
    Gemini,
    /// OpenCode (`opencode.json(c)`, JSONC, `mcp.servers.tia` with `type: local`).
    #[value(name = "opencode")]
    OpenCode,
    /// Only print the command line and the snippets.
    Print,
}

/// `$schema` of a new OpenCode configuration file.
pub const OPENCODE_SCHEMA: &str = "https://opencode.ai/config.json";
/// OpenCode per-server startup timeout written into the entry (ms; OpenCode's default is 30 s; the first
/// start of the worker and of TIA can take longer).
pub const OPENCODE_STARTUP_MS: u64 = 60_000;
/// OpenCode per-server tool execution timeout written into the entry (ms; compile/open in TIA can take
/// minutes; OpenCode's default is 12 h, so this is a bound, not a raise).
pub const OPENCODE_EXECUTION_MS: u64 = TOOL_TIMEOUT_SEC * 1000;

/// Project folder or the user's profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Scope {
    Project,
    User,
}

impl Client {
    pub fn as_str(self) -> &'static str {
        match self {
            Client::ClaudeCode => "claude-code",
            Client::Cursor => "cursor",
            Client::Vscode => "vscode",
            Client::Codex => "codex",
            Client::Gemini => "gemini",
            Client::OpenCode => "opencode",
            Client::Print => "print",
        }
    }

    /// Scope used when `--scope` is not given.
    pub fn default_scope(self) -> Scope {
        match self {
            Client::Codex => Scope::User,
            _ => Scope::Project,
        }
    }

    /// How to raise the tool timeout of this client (long TIA operations).
    pub fn timeout_hint(self) -> &'static str {
        match self {
            Client::ClaudeCode => {
                "Claude Code: set the environment variable MCP_TOOL_TIMEOUT=1800000 (ms) before starting `claude` \
                 (e.g. PowerShell: $env:MCP_TOOL_TIMEOUT = 1800000), since compile/open in TIA can take minutes"
            }
            Client::Codex => {
                "Codex: tool_timeout_sec = 1800 and startup_timeout_sec = 30 are written into the entry"
            }
            Client::Gemini => "Gemini CLI: \"timeout\": 1800000 (ms) is written into the entry",
            Client::OpenCode => {
                "OpenCode: \"timeout\": {\"startup\": 60000, \"execution\": 1800000} (ms) is written into the entry \
                 (values you set yourself are kept; OpenCode's defaults: startup 30 s, catalog 30 s, execution 12 h)"
            }
            Client::Cursor | Client::Vscode => {
                "long TIA operations (open, compile) can take minutes; if the client offers an MCP tool timeout, raise it"
            }
            Client::Print => {
                "raise the client's MCP tool timeout to ~30 min where possible (Claude Code: MCP_TOOL_TIMEOUT=1800000; \
                 Codex: tool_timeout_sec = 1800; Gemini CLI: \"timeout\": 1800000; OpenCode: \"timeout\": \
                 {\"startup\": 60000, \"execution\": 1800000})"
            }
        }
    }
}

/// The server launch command.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerCommand {
    pub command: String,
    pub args: Vec<String>,
}

impl ServerCommand {
    /// Command line for display (quoted where needed).
    pub fn display_line(&self) -> String {
        let mut s = quote(&self.command);
        for a in &self.args {
            s.push(' ');
            s.push_str(&quote(a));
        }
        s
    }
}

fn quote(s: &str) -> String {
    if s.is_empty() || s.contains([' ', '\t', '"']) {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        s.to_owned()
    }
}

// ---------------------------------------------------------------------------------------------
// Order-preserving JSON value

/// JSON value that keeps object key order (serde_json's map is sorted in this workspace).
#[derive(Debug, Clone, PartialEq)]
pub enum OJson {
    Null,
    Bool(bool),
    Num(serde_json::Number),
    Str(String),
    Arr(Vec<OJson>),
    Obj(Vec<(String, OJson)>),
}

impl OJson {
    pub fn obj(pairs: Vec<(&str, OJson)>) -> OJson {
        OJson::Obj(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }

    pub fn str(s: &str) -> OJson {
        OJson::Str(s.to_owned())
    }

    pub fn strs(v: &[String]) -> OJson {
        OJson::Arr(v.iter().map(|s| OJson::Str(s.clone())).collect())
    }

    pub fn get(&self, key: &str) -> Option<&OJson> {
        match self {
            OJson::Obj(p) => p.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Set `key` (in place if present, appended otherwise). `self` must be an object.
    pub fn set(&mut self, key: &str, value: OJson) {
        if let OJson::Obj(p) = self {
            match p.iter_mut().find(|(k, _)| k == key) {
                Some((_, v)) => *v = value,
                None => p.push((key.to_owned(), value)),
            }
        }
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut OJson> {
        match self {
            OJson::Obj(p) => p.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn to_pretty(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).unwrap_or_default();
        s.push('\n');
        s
    }
}

impl Serialize for OJson {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            OJson::Null => s.serialize_unit(),
            OJson::Bool(b) => s.serialize_bool(*b),
            OJson::Num(n) => n.serialize(s),
            OJson::Str(v) => s.serialize_str(v),
            OJson::Arr(a) => {
                let mut seq = s.serialize_seq(Some(a.len()))?;
                for v in a {
                    seq.serialize_element(v)?;
                }
                seq.end()
            }
            OJson::Obj(p) => {
                let mut m = s.serialize_map(Some(p.len()))?;
                for (k, v) in p {
                    m.serialize_entry(k, v)?;
                }
                m.end()
            }
        }
    }
}

struct OJsonVisitor;

impl<'de> Visitor<'de> for OJsonVisitor {
    type Value = OJson;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_unit<E>(self) -> Result<OJson, E> {
        Ok(OJson::Null)
    }
    fn visit_none<E>(self) -> Result<OJson, E> {
        Ok(OJson::Null)
    }
    fn visit_bool<E>(self, v: bool) -> Result<OJson, E> {
        Ok(OJson::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<OJson, E> {
        Ok(OJson::Num(v.into()))
    }
    fn visit_u64<E>(self, v: u64) -> Result<OJson, E> {
        Ok(OJson::Num(v.into()))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<OJson, E> {
        serde_json::Number::from_f64(v)
            .map(OJson::Num)
            .ok_or_else(|| E::custom("non-finite number"))
    }
    fn visit_str<E>(self, v: &str) -> Result<OJson, E> {
        Ok(OJson::Str(v.to_owned()))
    }
    fn visit_string<E>(self, v: String) -> Result<OJson, E> {
        Ok(OJson::Str(v))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<OJson, A::Error> {
        let mut v = Vec::new();
        while let Some(x) = seq.next_element()? {
            v.push(x);
        }
        Ok(OJson::Arr(v))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<OJson, A::Error> {
        let mut o = OJson::Obj(Vec::new());
        while let Some((k, v)) = map.next_entry::<String, OJson>()? {
            o.set(&k, v);
        }
        Ok(o)
    }
}

impl<'de> Deserialize<'de> for OJson {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<OJson, D::Error> {
        d.deserialize_any(OJsonVisitor)
    }
}

// ---------------------------------------------------------------------------------------------
// Per-client targets

/// File format and where the server map lives.
#[derive(Debug, Clone, PartialEq)]
pub enum Format {
    /// JSON with the servers under `servers_key`; `managed` = the keys of the `tia` entry we set.
    Json { servers_key: &'static str },
    /// Codex `config.toml` (`[mcp_servers.tia]`).
    Toml,
    /// OpenCode `opencode.json(c)` (JSONC, `mcp.servers.tia`), edited in place keeping comments.
    OpenCode,
}

/// The file a client reads, or `None` when tia-mcp only prints a command for this client / scope.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub path: PathBuf,
    pub format: Format,
}

/// Where the configuration of `client` / `scope` lives. `project` = the project folder; `home` = the
/// user's profile; `codex_home` = `CODEX_HOME` if set.
pub fn target(
    client: Client,
    scope: Scope,
    project: &Path,
    home: Option<&Path>,
    codex_home: Option<&Path>,
) -> Option<Target> {
    let json = |path: PathBuf, servers_key| Target {
        path,
        format: Format::Json { servers_key },
    };
    match (client, scope) {
        (Client::Print, _) => None,
        (Client::ClaudeCode, Scope::Project) => Some(json(project.join(".mcp.json"), "mcpServers")),
        // ~/.claude.json holds Claude Code's whole state: never edited, `claude mcp add` is printed.
        (Client::ClaudeCode, Scope::User) => None,
        (Client::Cursor, Scope::Project) => {
            Some(json(project.join(".cursor").join("mcp.json"), "mcpServers"))
        }
        (Client::Cursor, Scope::User) => Some(json(home?.join(".cursor").join("mcp.json"), "mcpServers")),
        (Client::Vscode, Scope::Project) => Some(json(project.join(".vscode").join("mcp.json"), "servers")),
        // The user-level VS Code profile is managed by VS Code: `code --add-mcp` is printed.
        (Client::Vscode, Scope::User) => None,
        (Client::Gemini, Scope::Project) => {
            Some(json(project.join(".gemini").join("settings.json"), "mcpServers"))
        }
        (Client::Gemini, Scope::User) => {
            Some(json(home?.join(".gemini").join("settings.json"), "mcpServers"))
        }
        (Client::Codex, _) => {
            let dir = match codex_home {
                Some(c) => c.to_path_buf(),
                None => home?.join(".codex"),
            };
            Some(Target {
                path: dir.join("config.toml"),
                format: Format::Toml,
            })
        }
        (Client::OpenCode, scope) => Some(Target {
            path: opencode_pick(&opencode_candidates(scope, project, home)?)?,
            format: Format::OpenCode,
        }),
    }
}

/// The OpenCode files of a scope, in OpenCode's order of precedence (the first wins): project =
/// `.opencode/opencode.json(c)` over `opencode.json(c)` in the folder; user = `~/.config/opencode/` (also on
/// Windows, `%USERPROFILE%\.config\opencode\`; `XDG_CONFIG_HOME` / `OPENCODE_CONFIG` are not followed).
pub fn opencode_candidates(scope: Scope, project: &Path, home: Option<&Path>) -> Option<Vec<PathBuf>> {
    let names = |d: PathBuf| [d.join("opencode.jsonc"), d.join("opencode.json")];
    Some(match scope {
        Scope::Project => {
            let mut v = names(project.join(".opencode")).to_vec();
            v.extend(names(project.to_path_buf()));
            v
        }
        Scope::User => names(home?.join(".config").join("opencode")).to_vec(),
    })
}

/// The file to edit: the one that already defines `tia` (the first in precedence order), else an existing
/// file (the folder's own `opencode.jsonc` / `opencode.json` first), else a new `opencode.json` in the
/// folder (the last candidate).
fn opencode_pick(candidates: &[PathBuf]) -> Option<PathBuf> {
    if let Some(p) = candidates.iter().find(|p| opencode_defines_tia(p)) {
        return Some(p.clone());
    }
    let n = candidates.len();
    // Direct files first (last two), then `.opencode/` ones.
    let order: Vec<&PathBuf> = candidates[n.saturating_sub(2)..]
        .iter()
        .chain(&candidates[..n.saturating_sub(2)])
        .collect();
    order
        .iter()
        .find(|p| p.is_file())
        .map(|p| (*p).clone())
        .or_else(|| candidates.last().cloned())
}

/// The `tia` entry of an OpenCode configuration text (`mcp.servers.tia`), if any.
fn opencode_entry(root: &OJson) -> Option<&OJson> {
    root.get("mcp")?.get("servers")?.get(SERVER_NAME)
}

fn read_jsonc(path: &Path) -> Option<OJson> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(
        crate::jsonc::parse(text.trim_start_matches('\u{feff}'))
            .ok()?
            .root
            .to_ojson(),
    )
}

/// Whether an OpenCode file defines a `tia` server (`mcp.servers.tia`, or the older `mcp.tia`).
pub fn opencode_defines_tia(path: &Path) -> bool {
    read_jsonc(path).is_some_and(|v| {
        opencode_entry(&v).is_some() || v.get("mcp").and_then(|m| m.get(SERVER_NAME)).is_some()
    })
}

/// The managed keys of the `tia` entry for a JSON client, in the order they are written.
pub fn json_entry(client: Client, cmd: &ServerCommand) -> Vec<(&'static str, OJson)> {
    let mut v = Vec::new();
    if matches!(client, Client::ClaudeCode | Client::Vscode) {
        v.push(("type", OJson::str("stdio")));
    }
    v.push(("command", OJson::str(&cmd.command)));
    v.push(("args", OJson::strs(&cmd.args)));
    if client == Client::Gemini {
        v.push(("timeout", OJson::Num((TOOL_TIMEOUT_SEC * 1000).into())));
    }
    v
}

/// What happened to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Created,
    Updated,
    Unchanged,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Created => "created",
            Outcome::Updated => "updated",
            Outcome::Unchanged => "unchanged",
        }
    }
}

/// Merge the `tia` entry into a JSON config text (`None` = no file). Returns the new text, or `None`
/// when the entry already has exactly these values.
pub fn merge_json(
    existing: Option<&str>,
    servers_key: &str,
    entry: &[(&'static str, OJson)],
) -> Result<Option<String>, String> {
    let mut root = match existing.map(|t| t.trim_start_matches('\u{feff}')) {
        None => OJson::Obj(Vec::new()),
        Some(t) if t.trim().is_empty() => OJson::Obj(Vec::new()),
        Some(t) => serde_json::from_str::<OJson>(t).map_err(|e| {
            format!("not plain JSON ({e}); comments or trailing commas are not rewritten by tia-mcp")
        })?,
    };
    if !matches!(root, OJson::Obj(_)) {
        return Err("the top level is not a JSON object".to_owned());
    }
    if root.get(servers_key).is_none() {
        root.set(servers_key, OJson::Obj(Vec::new()));
    }
    let servers = root.get_mut(servers_key).expect("just set");
    if !matches!(servers, OJson::Obj(_)) {
        return Err(format!("\"{servers_key}\" is not a JSON object"));
    }
    let before = servers.get(SERVER_NAME).cloned();
    let mut tia = match &before {
        Some(o @ OJson::Obj(_)) => o.clone(),
        _ => OJson::Obj(Vec::new()),
    };
    for (k, v) in entry {
        tia.set(k, v.clone());
    }
    if before.as_ref() == Some(&tia) {
        return Ok(None);
    }
    servers.set(SERVER_NAME, tia);
    Ok(Some(root.to_pretty()))
}

/// Merge the `tia` entry into an OpenCode configuration text (`None` = no file). Returns the new text,
/// or `None` when nothing changes.
///
/// The file may be JSONC: it is edited in place ([`crate::jsonc::set_path`]), so comments, trailing
/// commas, the formatting and every other key stay. Set in `mcp.servers.tia`: `type` = `local`,
/// `command` = `[exe, args...]` (OpenCode has no separate `args`); added only when missing:
/// `timeout.startup` / `timeout.execution` (values of the person stay, as do `environment`, `disabled`,
/// `cwd` and the rest). The result is parsed again and must equal the intended tree, else nothing is
/// written. A new file gets `$schema`.
pub fn merge_opencode(existing: Option<&str>, cmd: &ServerCommand) -> Result<Option<String>, String> {
    use crate::jsonc::{self, SetMode};
    let (bom, text) = match existing {
        Some(t) => match t.strip_prefix('\u{feff}') {
            Some(rest) => ("\u{feff}", rest),
            None => ("", t),
        },
        None => ("", ""),
    };
    let created = text.trim().is_empty();
    let new_file = format!("{{\n  \"$schema\": \"{OPENCODE_SCHEMA}\"\n}}\n");
    let base: &str = if created { &new_file } else { text };
    let before = jsonc::parse(base)
        .map_err(|e| format!("not valid JSON/JSONC ({e}); nothing was changed"))?
        .root
        .to_ojson();
    if !matches!(before, OJson::Obj(_)) {
        return Err("the top level is not a JSON object".to_owned());
    }
    if let Some(mcp) = before.get("mcp")
        && mcp.get(SERVER_NAME).is_some()
    {
        return Err(
            "the file defines \"mcp\": { \"tia\": ... } (older layout without \"servers\"); tia-mcp writes \
             mcp.servers.tia (current OpenCode layout): move or remove the old entry by hand"
                .to_owned(),
        );
    }
    if let Some(c) = opencode_entry(&before).and_then(|e| e.get("command"))
        && !matches!(c, OJson::Arr(a) if a.iter().all(|x| matches!(x, OJson::Str(_))))
    {
        return Err(
            "mcp.servers.tia.command is not an array of strings: fix it by hand (its arguments would be lost)"
                .to_owned(),
        );
    }
    let mut command = vec![cmd.command.clone()];
    command.extend(cmd.args.iter().cloned());
    let entry = ["mcp", "servers", SERVER_NAME];
    let ops: Vec<(Vec<&str>, OJson, SetMode)> = vec![
        (
            [&entry[..], &["type"]].concat(),
            OJson::str("local"),
            SetMode::Always,
        ),
        (
            [&entry[..], &["command"]].concat(),
            OJson::strs(&command),
            SetMode::Always,
        ),
        (
            [&entry[..], &["timeout", "startup"]].concat(),
            OJson::Num(OPENCODE_STARTUP_MS.into()),
            SetMode::IfMissing,
        ),
        (
            [&entry[..], &["timeout", "execution"]].concat(),
            OJson::Num(OPENCODE_EXECUTION_MS.into()),
            SetMode::IfMissing,
        ),
    ];
    let mut out = base.to_owned();
    let mut expected = before.clone();
    for (path, value, mode) in &ops {
        if let Some(t) = jsonc::set_path(&out, path, value, *mode)? {
            out = t;
        }
        ojson_set_path(&mut expected, path, value, *mode);
    }
    if !created && out == base {
        return Ok(None);
    }
    // Safety net: the edited text must say exactly what was intended (nothing else changed).
    let after = jsonc::parse(&out)
        .map_err(|e| format!("internal error: the edited file does not parse ({e}); nothing was changed"))?
        .root
        .to_ojson();
    if after != expected {
        return Err(
            "internal error: the in-place edit did not give the intended entry; nothing was changed"
                .to_owned(),
        );
    }
    Ok(Some(format!("{bom}{out}")))
}

/// [`crate::jsonc::set_path`] on a tree (the expected result of an edit).
fn ojson_set_path(root: &mut OJson, path: &[&str], value: &OJson, mode: crate::jsonc::SetMode) {
    let (last, parents) = path.split_last().expect("a path");
    let mut node = root;
    for k in parents {
        if node.get(k).is_none() {
            node.set(k, OJson::Obj(Vec::new()));
        }
        node = node.get_mut(k).expect("just set");
    }
    if mode == crate::jsonc::SetMode::Always || node.get(last).is_none() {
        node.set(last, value.clone());
    }
}

/// TOML basic string.
fn toml_str(s: &str) -> String {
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

/// The managed `key = value` lines of the Codex entry.
pub fn toml_lines(cmd: &ServerCommand) -> Vec<(&'static str, String)> {
    let args: Vec<String> = cmd.args.iter().map(|a| toml_str(a)).collect();
    vec![
        ("command", toml_str(&cmd.command)),
        ("args", format!("[{}]", args.join(", "))),
        ("startup_timeout_sec", "30".to_owned()),
        ("tool_timeout_sec", TOOL_TIMEOUT_SEC.to_string()),
    ]
}

const TOML_HEADER: &str = "[mcp_servers.tia]";

fn is_header(line: &str) -> bool {
    line.trim_start().starts_with('[')
}

fn key_of(line: &str) -> Option<String> {
    let t = line.trim_start();
    if t.starts_with('#') || t.starts_with('[') {
        return None;
    }
    let (k, _) = t.split_once('=')?;
    Some(k.trim().trim_matches('"').to_owned())
}

/// Bracket balance of a TOML value fragment (ignoring brackets inside strings).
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

/// Merge the `[mcp_servers.tia]` table into a Codex `config.toml` text, editing only its managed
/// lines. Returns the new text, or `None` when nothing changes.
pub fn merge_toml(
    existing: Option<&str>,
    lines: &[(&'static str, String)],
) -> Result<Option<String>, String> {
    let text = existing.unwrap_or("").trim_start_matches('\u{feff}');
    if !text.trim().is_empty() {
        text.parse::<toml::Table>()
            .map_err(|e| format!("not valid TOML: {}", e.message()))?;
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let src: Vec<&str> = text.lines().collect();
    let header_at = src.iter().position(|l| {
        let t = l.trim();
        t == TOML_HEADER || t.replace(' ', "") == TOML_HEADER
    });
    let mut out: Vec<String> = Vec::new();
    match header_at {
        None => {
            if text.contains("mcp_servers.tia") {
                return Err(
                    "the file defines mcp_servers.tia in a form tia-mcp does not edit (inline or dotted keys)"
                        .to_owned(),
                );
            }
            out.extend(src.iter().map(|s| s.to_string()));
            while out.last().is_some_and(|l| l.trim().is_empty()) {
                out.pop();
            }
            if !out.is_empty() {
                out.push(String::new());
            }
            out.push(TOML_HEADER.to_owned());
            for (k, v) in lines {
                out.push(format!("{k} = {v}"));
            }
        }
        Some(h) => {
            out.extend(src[..=h].iter().map(|s| s.to_string()));
            let mut i = h + 1;
            let mut done: Vec<&str> = Vec::new();
            let mut body: Vec<String> = Vec::new();
            while i < src.len() && !is_header(src[i]) {
                let line = src[i];
                let managed = key_of(line).and_then(|k| lines.iter().find(|(m, _)| *m == k));
                // A value may span lines (multi-line arrays).
                let mut end = i;
                if let Some((_, v)) = line.split_once('=') {
                    let mut depth = bracket_depth(v);
                    while depth > 0 && end + 1 < src.len() {
                        end += 1;
                        depth += bracket_depth(src[end]);
                    }
                }
                match managed {
                    Some((k, v)) => {
                        body.push(format!("{k} = {v}"));
                        done.push(k);
                    }
                    None => body.extend(src[i..=end].iter().map(|s| s.to_string())),
                }
                i = end + 1;
            }
            // Missing managed keys go right after the header, before the other lines of the table.
            let mut missing: Vec<String> = lines
                .iter()
                .filter(|(k, _)| !done.contains(k))
                .map(|(k, v)| format!("{k} = {v}"))
                .collect();
            missing.extend(body);
            out.extend(missing);
            out.extend(src[i..].iter().map(|s| s.to_string()));
        }
    }
    let mut new_text = out.join(nl);
    new_text.push_str(nl);
    new_text
        .parse::<toml::Table>()
        .map_err(|e| format!("internal error: merged TOML does not parse: {}", e.message()))?;
    let normalized_old = if text.ends_with('\n') {
        text.to_owned()
    } else {
        format!("{text}{nl}")
    };
    if !text.is_empty() && new_text == normalized_old {
        return Ok(None);
    }
    Ok(Some(new_text))
}

/// The current text of a target and the merged text (`None`: nothing would change).
pub fn merged_target(
    t: &Target,
    client: Client,
    cmd: &ServerCommand,
) -> Result<(Option<String>, Option<String>), String> {
    let existing = match std::fs::read(&t.path) {
        Ok(b) => Some(String::from_utf8(b).map_err(|_| format!("{} is not UTF-8", t.path.display()))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("cannot read {}: {e}", t.path.display())),
    };
    let merged = match &t.format {
        Format::Json { servers_key } => {
            merge_json(existing.as_deref(), servers_key, &json_entry(client, cmd))
        }
        Format::Toml => merge_toml(existing.as_deref(), &toml_lines(cmd)),
        Format::OpenCode => merge_opencode(existing.as_deref(), cmd),
    }
    .map_err(|e| format!("{}: {e}", t.path.display()))?;
    Ok((existing, merged))
}

/// What [`write_target`] would do, without writing anything (`tia-mcp setup --dry-run`, the control
/// app's preview).
pub fn preview_target(t: &Target, client: Client, cmd: &ServerCommand) -> Result<Outcome, String> {
    Ok(match merged_target(t, client, cmd)? {
        (_, None) => Outcome::Unchanged,
        (Some(_), Some(_)) => Outcome::Updated,
        (None, Some(_)) => Outcome::Created,
    })
}

/// Merge and write a target. A modified existing file is first copied to `<file>.bak`.
/// Returns the outcome and the backup path.
pub fn write_target(
    t: &Target,
    client: Client,
    cmd: &ServerCommand,
) -> Result<(Outcome, Option<PathBuf>), String> {
    let (existing, merged) = merged_target(t, client, cmd)?;
    let Some(text) = merged else {
        return Ok((Outcome::Unchanged, None));
    };
    if let Some(dir) = t.path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let mut backup = None;
    if existing.is_some() {
        let mut b = t.path.clone().into_os_string();
        b.push(".bak");
        let b = PathBuf::from(b);
        std::fs::copy(&t.path, &b).map_err(|e| format!("cannot write backup {}: {e}", b.display()))?;
        backup = Some(b);
    }
    let mut tmp = t.path.clone().into_os_string();
    tmp.push(".tia-mcp.tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text.as_bytes()).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &t.path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", t.path.display())
    })?;
    Ok((
        if existing.is_some() {
            Outcome::Updated
        } else {
            Outcome::Created
        },
        backup,
    ))
}

/// `args` of the existing `tia` entry in a target file (`None`: no file, no entry, or unreadable).
pub fn existing_args(t: &Target) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(&t.path).ok()?;
    let text = text.trim_start_matches('\u{feff}');
    let args: Vec<String> = match &t.format {
        Format::Json { servers_key } => {
            let v: serde_json::Value = serde_json::from_str(text).ok()?;
            v.get(*servers_key)?
                .get(SERVER_NAME)?
                .get("args")?
                .as_array()?
                .iter()
                .filter_map(|a| a.as_str().map(str::to_owned))
                .collect()
        }
        Format::Toml => {
            let v: toml::Table = text.parse().ok()?;
            v.get("mcp_servers")?
                .get(SERVER_NAME)?
                .get("args")?
                .as_array()?
                .iter()
                .filter_map(|a| a.as_str().map(str::to_owned))
                .collect()
        }
        // `command` = [exe, args...]; the file may have comments (JSONC).
        Format::OpenCode => {
            let v = crate::jsonc::parse(text).ok()?.root.to_ojson();
            match opencode_entry(&v)?.get("command")? {
                OJson::Arr(a) => a
                    .iter()
                    .skip(1)
                    .filter_map(|x| match x {
                        OJson::Str(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => return None,
            }
        }
    };
    Some(args)
}

/// The settings tia-mcp writes as server arguments, read back from an `args` list. Every other argument
/// is kept verbatim in `other` (ADR-0029: setup never drops what the person put there).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServerSettings {
    pub mode: Option<String>,
    pub edit_strategy: Option<String>,
    pub tia_version: Option<String>,
    pub allowed_roots: Vec<String>,
    /// `--allowed-target` values (comma-separated lists split).
    pub allowed_targets: Vec<String>,
    /// Arguments tia-mcp does not manage, in their order (flags with their values).
    pub other: Vec<String>,
}

/// Flags of the server that take a value in the next argument when not written `--flag=value`.
const VALUE_FLAGS: &[&str] = &[
    "--worker",
    "--fake-arg",
    "--data-dir",
    "--online-allowlist",
    "--work-dir",
    "--keep-snapshots",
    "--backup-threshold",
    "--keep-backups",
    "--timeout-scale",
];

pub fn parse_server_args(args: &[String]) -> ServerSettings {
    let mut s = ServerSettings::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_owned())),
            _ => (a, None),
        };
        let mut value = || {
            inline.clone().or_else(|| {
                i += 1;
                args.get(i).cloned()
            })
        };
        match flag {
            "--mode" => s.mode = value(),
            "--edit-strategy" => s.edit_strategy = value(),
            "--tia-version" => s.tia_version = value(),
            "--allowed-root" => {
                if let Some(v) = value() {
                    s.allowed_roots.push(v);
                }
            }
            "--allowed-target" => {
                if let Some(v) = value() {
                    s.allowed_targets.extend(
                        v.split(',')
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                            .map(str::to_owned),
                    );
                }
            }
            f if inline.is_none() && VALUE_FLAGS.contains(&f) => {
                s.other.push(a.to_owned());
                if let Some(v) = args.get(i + 1) {
                    s.other.push(v.clone());
                    i += 1;
                }
            }
            _ => s.other.push(a.to_owned()),
        }
        i += 1;
    }
    s
}

/// Snippet of the configuration (what `write_target` writes for the entry), for printing.
pub fn snippet(client: Client, cmd: &ServerCommand) -> String {
    match client {
        Client::Codex => {
            let mut s = String::from(TOML_HEADER);
            for (k, v) in toml_lines(cmd) {
                s.push('\n');
                s.push_str(&format!("{k} = {v}"));
            }
            s.push('\n');
            s
        }
        Client::Print => cmd.display_line(),
        Client::OpenCode => merge_opencode(None, cmd).ok().flatten().unwrap_or_default(),
        _ => {
            let key = if client == Client::Vscode {
                "servers"
            } else {
                "mcpServers"
            };
            let entry = OJson::Obj(
                json_entry(client, cmd)
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), v))
                    .collect(),
            );
            OJson::obj(vec![(key, OJson::obj(vec![(SERVER_NAME, entry)]))]).to_pretty()
        }
    }
}

/// Commands to print where tia-mcp does not edit the file itself.
pub fn cli_commands(client: Client, scope: Scope, cmd: &ServerCommand) -> Vec<String> {
    match client {
        Client::ClaudeCode => {
            let s = match scope {
                Scope::Project => "project",
                Scope::User => "user",
            };
            vec![format!(
                "claude mcp add {SERVER_NAME} --scope {s} -- {}",
                cmd.display_line()
            )]
        }
        Client::Vscode if scope == Scope::User => {
            let mut entry = serde_json::Map::new();
            entry.insert("name".into(), SERVER_NAME.into());
            entry.insert("command".into(), cmd.command.clone().into());
            entry.insert("args".into(), cmd.args.clone().into());
            let json = serde_json::Value::Object(entry).to_string();
            vec![format!("code --add-mcp '{json}'")]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd() -> ServerCommand {
        ServerCommand {
            command: r"C:\Tools\tia mcp\tia-mcp.exe".into(),
            args: vec![],
        }
    }

    #[test]
    fn ojson_keeps_order_and_values() {
        let t = r#"{"z":1,"a":{"y":[true,null,1.5,"s"],"b":-2},"m":"x"}"#;
        let v: OJson = serde_json::from_str(t).unwrap();
        assert_eq!(serde_json::to_string(&v).unwrap(), t);
    }

    #[test]
    fn json_merge_creates_updates_and_keeps_other_entries() {
        let e = json_entry(Client::ClaudeCode, &cmd());
        let new = merge_json(None, "mcpServers", &e).unwrap().unwrap();
        let v: serde_json::Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["mcpServers"]["tia"]["type"], "stdio");
        assert_eq!(v["mcpServers"]["tia"]["command"], r"C:\Tools\tia mcp\tia-mcp.exe");
        assert_eq!(v["mcpServers"]["tia"]["args"], serde_json::json!([]));
        // Same values again: no change.
        assert!(merge_json(Some(&new), "mcpServers", &e).unwrap().is_none());

        let existing = "\u{feff}{\n  \"zeta\": 1,\n  \"mcpServers\": {\n    \"other\": {\"command\": \"x\"},\n    \"tia\": {\"command\": \"old\", \"env\": {\"A\": \"1\"}}\n  },\n  \"alpha\": true\n}";
        let mut c = cmd();
        c.args = vec!["--mode".into(), "edit".into()];
        let out = merge_json(Some(existing), "mcpServers", &json_entry(Client::Cursor, &c))
            .unwrap()
            .unwrap();
        // Other keys kept in their order; unmanaged keys of the entry kept.
        assert!(out.find("zeta").unwrap() < out.find("mcpServers").unwrap());
        assert!(out.find("mcpServers").unwrap() < out.find("alpha").unwrap());
        assert!(out.find("\"other\"").unwrap() < out.find("\"tia\"").unwrap());
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(v["mcpServers"]["tia"]["env"]["A"], "1");
        assert_eq!(
            v["mcpServers"]["tia"]["args"],
            serde_json::json!(["--mode", "edit"])
        );
        assert!(
            v["mcpServers"]["tia"].get("type").is_none(),
            "cursor has no type key"
        );
        // Gemini gets a timeout, VS Code uses "servers".
        let g = merge_json(Some("{}"), "mcpServers", &json_entry(Client::Gemini, &cmd()))
            .unwrap()
            .unwrap();
        assert!(g.contains("\"timeout\": 1800000"));
        // Not plain JSON / wrong shapes: refused.
        assert!(
            merge_json(Some("// c\n{}"), "servers", &e)
                .unwrap_err()
                .contains("comments")
        );
        assert!(merge_json(Some("[]"), "servers", &e).is_err());
        assert!(merge_json(Some(r#"{"servers": 3}"#), "servers", &e).is_err());
        assert!(merge_json(Some("  "), "servers", &e).unwrap().is_some());
    }

    #[test]
    fn toml_merge_edits_only_the_tia_table() {
        let lines = toml_lines(&cmd());
        let new = merge_toml(None, &lines).unwrap().unwrap();
        assert!(new.starts_with("[mcp_servers.tia]\ncommand = \"C:\\\\Tools\\\\tia mcp\\\\tia-mcp.exe\"\n"));
        let t: toml::Table = new.parse().unwrap();
        assert_eq!(
            t["mcp_servers"]["tia"]["tool_timeout_sec"].as_integer(),
            Some(1800)
        );
        assert!(merge_toml(Some(&new), &lines).unwrap().is_none(), "idempotent");

        let existing = "# my config\nmodel = \"x\"\n\n[mcp_servers.tia]\n# keep me\ncommand = \"old\"\nargs = [\n  \"--worker\",\n  \"W.exe\",\n]\nenv = { A = \"1\" }\n\n[mcp_servers.other]\ncommand = \"o\"\n";
        let out = merge_toml(Some(existing), &lines).unwrap().unwrap();
        assert!(out.starts_with("# my config\nmodel = \"x\"\n"));
        assert!(out.contains("# keep me"));
        assert!(out.contains("env = { A = \"1\" }"));
        assert!(!out.contains("W.exe"), "{out}");
        assert!(out.contains("[mcp_servers.other]\ncommand = \"o\""));
        let t: toml::Table = out.parse().unwrap();
        assert_eq!(t["mcp_servers"]["tia"]["args"].as_array().unwrap().len(), 0);
        assert_eq!(
            t["mcp_servers"]["tia"]["startup_timeout_sec"].as_integer(),
            Some(30)
        );
        assert!(
            merge_toml(Some(&out), &lines).unwrap().is_none(),
            "idempotent: {out}"
        );
        // Appended after other content; invalid TOML refused; inline definitions refused.
        let out = merge_toml(Some("model = \"x\"\n"), &lines).unwrap().unwrap();
        assert!(out.starts_with("model = \"x\"\n\n[mcp_servers.tia]\n"));
        assert!(merge_toml(Some("a = "), &lines).is_err());
        assert!(merge_toml(Some("mcp_servers.tia.command = \"x\"\n"), &lines).is_err());
    }

    #[test]
    fn targets_per_client_and_scope() {
        let p = Path::new("P");
        let h = Path::new("H");
        let t = |c, s| target(c, s, p, Some(h), None).map(|t| t.path);
        assert_eq!(t(Client::ClaudeCode, Scope::Project), Some(p.join(".mcp.json")));
        assert_eq!(t(Client::ClaudeCode, Scope::User), None);
        assert_eq!(
            t(Client::Cursor, Scope::User),
            Some(h.join(".cursor").join("mcp.json"))
        );
        assert_eq!(
            t(Client::Vscode, Scope::Project),
            Some(p.join(".vscode").join("mcp.json"))
        );
        assert_eq!(t(Client::Vscode, Scope::User), None);
        assert_eq!(
            t(Client::Gemini, Scope::Project),
            Some(p.join(".gemini").join("settings.json"))
        );
        assert_eq!(
            t(Client::Codex, Scope::Project),
            Some(h.join(".codex").join("config.toml"))
        );
        assert_eq!(
            target(Client::Codex, Scope::User, p, Some(h), Some(Path::new("C"))).map(|t| t.path),
            Some(Path::new("C").join("config.toml"))
        );
        assert_eq!(t(Client::Print, Scope::User), None);
        assert_eq!(Client::Codex.default_scope(), Scope::User);
        assert_eq!(Client::Cursor.default_scope(), Scope::Project);
    }

    #[test]
    fn write_target_backs_up_and_skips_identical() {
        let d = tempfile::tempdir().unwrap();
        let t = target(Client::Cursor, Scope::Project, d.path(), None, None).unwrap();
        let (o, b) = write_target(&t, Client::Cursor, &cmd()).unwrap();
        assert_eq!((o, b), (Outcome::Created, None));
        let (o, b) = write_target(&t, Client::Cursor, &cmd()).unwrap();
        assert_eq!((o, b), (Outcome::Unchanged, None));
        let before = std::fs::read_to_string(&t.path).unwrap();
        let mut c = cmd();
        c.args.push("--mode=edit".into());
        let (o, b) = write_target(&t, Client::Cursor, &c).unwrap();
        assert_eq!(o, Outcome::Updated);
        assert_eq!(std::fs::read_to_string(b.unwrap()).unwrap(), before);
        assert!(std::fs::read_to_string(&t.path).unwrap().contains("--mode=edit"));
        // Unparseable file: error, file untouched, no backup.
        let t2 = target(Client::Vscode, Scope::Project, d.path(), None, None).unwrap();
        std::fs::create_dir_all(t2.path.parent().unwrap()).unwrap();
        std::fs::write(&t2.path, "{ // comment\n}").unwrap();
        assert!(write_target(&t2, Client::Vscode, &cmd()).is_err());
        assert_eq!(std::fs::read_to_string(&t2.path).unwrap(), "{ // comment\n}");
        assert!(!d.path().join(".vscode").join("mcp.json.bak").exists());
    }

    #[test]
    fn existing_settings_are_read_back() {
        let a: Vec<String> = [
            "--mode",
            "edit",
            "--allowed-root",
            "D:/A",
            "--allowed-root=E:/B",
            "--tia-version=V21",
            "--x",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let s = parse_server_args(&a);
        assert_eq!(s.mode.as_deref(), Some("edit"));
        assert_eq!(s.tia_version.as_deref(), Some("V21"));
        assert_eq!(s.allowed_roots, ["D:/A", "E:/B"]);
        assert_eq!(s.other, ["--x"]);
        // ADR-0029: targets are read back and unknown arguments kept verbatim (with their values).
        let b: Vec<String> = [
            "--mode",
            "online",
            "--allowed-target",
            "plcsim:Line1_cpu1",
            "--data-dir",
            "D:/d",
            "--allowed-target=plcsim:A,plcsim:B",
            "--no-auto-show",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let s = parse_server_args(&b);
        assert_eq!(s.mode.as_deref(), Some("online"));
        assert_eq!(s.allowed_targets, ["plcsim:Line1_cpu1", "plcsim:A", "plcsim:B"]);
        assert_eq!(s.other, ["--data-dir", "D:/d", "--no-auto-show"]);
        assert_eq!(parse_server_args(&[]), ServerSettings::default());
        let d = tempfile::tempdir().unwrap();
        let mut c = cmd();
        c.args = a.clone();
        for client in [Client::Gemini, Client::Codex] {
            let t = target(client, Scope::User, d.path(), Some(d.path()), None).unwrap();
            assert_eq!(existing_args(&t), None);
            write_target(&t, client, &c).unwrap();
            assert_eq!(existing_args(&t), Some(a.clone()));
        }
    }

    fn oc(t: &str) -> serde_json::Value {
        let v = crate::jsonc::parse(t.trim_start_matches('\u{feff}'))
            .unwrap()
            .root
            .to_ojson();
        serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap()
    }

    #[test]
    fn opencode_new_file_layout() {
        let mut c = cmd();
        c.args = vec!["--tia-version".into(), "V21".into()];
        let new = merge_opencode(None, &c).unwrap().unwrap();
        let v = oc(&new);
        assert_eq!(v["$schema"], OPENCODE_SCHEMA);
        let e = &v["mcp"]["servers"]["tia"];
        assert_eq!(e["type"], "local");
        assert_eq!(
            e["command"],
            serde_json::json!([r"C:\Tools\tia mcp\tia-mcp.exe", "--tia-version", "V21"])
        );
        assert!(e.get("args").is_none(), "OpenCode has no args key");
        assert_eq!(
            e["timeout"],
            serde_json::json!({"startup": 60000, "execution": 1800000})
        );
        assert!(e.get("enabled").is_none() && e.get("disabled").is_none());
        // Plain JSON, the same as the snippet, idempotent.
        serde_json::from_str::<serde_json::Value>(&new).unwrap();
        assert_eq!(snippet(Client::OpenCode, &c), new);
        assert!(merge_opencode(Some(&new), &c).unwrap().is_none());
        assert!(merge_opencode(Some(" \n"), &c).unwrap().is_some());
    }

    /// JSONC with comments and trailing commas: edited in place, comments, other keys, the person's
    /// timeout values, environment and disabled are kept; arguments are read back from `command`.
    #[test]
    fn opencode_jsonc_keeps_comments_keys_and_the_persons_values() {
        let existing = "\u{feff}// my OpenCode settings\r\n{\r\n  \"$schema\": \"https://opencode.ai/config.json\",\r\n  \"model\": \"x/y\", // the model\r\n  \"mcp\": {\r\n    \"timeout\": { \"startup\": 5000 },\r\n    \"servers\": {\r\n      /* other server */\r\n      \"other\": { \"type\": \"local\", \"command\": [\"o\"], },\r\n      \"tia\": {\r\n        \"type\": \"local\",\r\n        // keep me\r\n        \"command\": [\"old.exe\", \"--mode\", \"online\", \"--no-auto-show\"],\r\n        \"environment\": { \"TIA_MCP_LOG\": \"debug\" },\r\n        \"disabled\": false,\r\n        \"timeout\": { \"execution\": 7200000, \"catalog\": 10000 },\r\n      },\r\n    },\r\n  },\r\n}\r\n";
        let d = tempfile::tempdir().unwrap();
        let t = target(Client::OpenCode, Scope::Project, d.path(), None, None).unwrap();
        assert_eq!(
            t.path,
            d.path().join("opencode.json"),
            "default: a new opencode.json"
        );
        std::fs::write(d.path().join("opencode.jsonc"), existing).unwrap();
        let t = target(Client::OpenCode, Scope::Project, d.path(), None, None).unwrap();
        assert_eq!(
            t.path,
            d.path().join("opencode.jsonc"),
            "the existing .jsonc is used"
        );
        assert_eq!(
            existing_args(&t),
            Some(vec!["--mode".into(), "online".into(), "--no-auto-show".into()])
        );
        let mut c = cmd();
        c.args = vec!["--no-auto-show".into()];
        let (o, b) = write_target(&t, Client::OpenCode, &c).unwrap();
        assert_eq!(o, Outcome::Updated);
        assert_eq!(std::fs::read_to_string(b.unwrap()).unwrap(), existing);
        let out = std::fs::read_to_string(&t.path).unwrap();
        for keep in [
            "\u{feff}// my OpenCode settings\r\n",
            "\"model\": \"x/y\", // the model\r\n",
            "/* other server */",
            "// keep me",
            "\"timeout\": { \"startup\": 5000 },",
        ] {
            assert!(out.contains(keep), "{keep:?} lost:\n{out}");
        }
        assert_eq!(
            out.matches('\n').count(),
            out.matches("\r\n").count(),
            "CRLF kept"
        );
        let v = oc(&out);
        let e = &v["mcp"]["servers"]["tia"];
        assert_eq!(
            e["command"],
            serde_json::json!([r"C:\Tools\tia mcp\tia-mcp.exe", "--no-auto-show"])
        );
        assert_eq!(e["environment"]["TIA_MCP_LOG"], "debug");
        assert_eq!(e["disabled"], false);
        assert_eq!(
            e["timeout"],
            serde_json::json!({"execution": 7200000, "catalog": 10000, "startup": 60000}),
            "the person's execution timeout stays, startup is added"
        );
        assert_eq!(v["mcp"]["servers"]["other"]["command"], serde_json::json!(["o"]));
        assert_eq!(v["mcp"]["timeout"]["startup"], 5000);
        // Rerun: unchanged, no new backup.
        assert_eq!(
            write_target(&t, Client::OpenCode, &c).unwrap(),
            (Outcome::Unchanged, None)
        );
    }

    #[test]
    fn opencode_missing_parents_wrong_shapes_and_paths() {
        let c = cmd();
        // Commented file without "mcp": the whole entry is added at the end, comments kept.
        let out = merge_opencode(
            Some("{\n  // only a comment\n  \"theme\": \"dark\" // end\n}\n"),
            &c,
        )
        .unwrap()
        .unwrap();
        assert!(
            out.contains("// only a comment") && out.contains("\"theme\": \"dark\", // end"),
            "{out}"
        );
        assert_eq!(oc(&out)["mcp"]["servers"]["tia"]["type"], "local");
        assert!(oc(&out).get("$schema").is_none(), "$schema only in a new file");
        // Refused, with a reason: broken JSONC, wrong shapes, the older layout, a string command.
        for (bad, why) in [
            ("{ \"mcp\": ", "not valid JSON/JSONC"),
            ("[]", "top level"),
            ("{\"mcp\": 1}", "\"mcp\" is not a JSON object"),
            (
                "{\"mcp\": {\"servers\": []}}",
                "\"mcp.servers\" is not a JSON object",
            ),
            (
                "{\"mcp\": {\"tia\": {\"type\": \"local\", \"command\": [\"x\"]}}}",
                "older layout",
            ),
            (
                "{\"mcp\": {\"servers\": {\"tia\": {\"command\": \"x --mode edit\"}}}}",
                "not an array",
            ),
        ] {
            let e = merge_opencode(Some(bad), &c).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
        // A file tia-mcp cannot edit is left as it is (no backup).
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("opencode.json");
        std::fs::write(&p, "{ // broken\n").unwrap();
        let t = target(Client::OpenCode, Scope::Project, d.path(), None, None).unwrap();
        assert!(write_target(&t, Client::OpenCode, &c).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{ // broken\n");
        assert!(!d.path().join("opencode.json.bak").exists());
        // Paths: .opencode/ with the tia entry wins; user scope is ~/.config/opencode/.
        let dot = d.path().join(".opencode");
        std::fs::create_dir_all(&dot).unwrap();
        std::fs::write(
            dot.join("opencode.json"),
            merge_opencode(None, &c).unwrap().unwrap(),
        )
        .unwrap();
        let t = target(Client::OpenCode, Scope::Project, d.path(), None, None).unwrap();
        assert_eq!(t.path, dot.join("opencode.json"));
        let h = d.path().join("home");
        assert_eq!(
            target(Client::OpenCode, Scope::User, d.path(), Some(&h), None)
                .unwrap()
                .path,
            h.join(".config").join("opencode").join("opencode.json")
        );
        assert!(target(Client::OpenCode, Scope::User, d.path(), None, None).is_none());
        assert_eq!(Client::OpenCode.default_scope(), Scope::Project);
        assert!(cli_commands(Client::OpenCode, Scope::Project, &c).is_empty());
    }

    #[test]
    fn snippets_and_commands() {
        let c = cmd();
        assert!(snippet(Client::Vscode, &c).contains("\"servers\""));
        assert!(snippet(Client::Codex, &c).starts_with("[mcp_servers.tia]"));
        assert_eq!(snippet(Client::Print, &c), "\"C:\\Tools\\tia mcp\\tia-mcp.exe\"");
        let cl = cli_commands(Client::ClaudeCode, Scope::User, &c);
        assert_eq!(
            cl,
            ["claude mcp add tia --scope user -- \"C:\\Tools\\tia mcp\\tia-mcp.exe\""]
        );
        assert!(cli_commands(Client::Vscode, Scope::User, &c)[0].starts_with("code --add-mcp '{"));
        assert!(cli_commands(Client::Cursor, Scope::Project, &c).is_empty());
    }
}
