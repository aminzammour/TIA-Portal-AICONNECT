//! SIMATIC SD writes for agents (ADR-0030), on top of `blocks.import_sd` / `blocks.export`:
//!
//! - **`lad_check`** (local): syntax ([`tia_ir::sd::parse`]) and semantic rules
//!   ([`tia_ir::sd::check`], each with its evidence), findings per network with the document line;
//!   global operands against the PLC's newest export set when there is one.
//! - **TIA's messages per network**: the worker's import / compile messages (also those of a
//!   failed call, `details.messages`, which the generic error mapping drops) become diagnostics
//!   naming the network and the line of its `NETWORK` keyword
//!   ([`tia_ir::sd::edit::network_of_message_path`], [`tia_ir::sd::edit::networks_of_import_message`]).
//! - **Inline texts**: block / network titles and comments as plain text (project editing language)
//!   or `{culture: text}`; ids and `.s7res` are generated ([`tia_ir::sd::texts::write_s7res`]).
//! - **`lad_check_tia`**: TIA imports and compiles a renamed temporary copy of the document, which is
//!   deleted again; when an import error does not say which network, the networks are imported one
//!   by one.
//! - **`patch_network`**: SD export of the block, networks replaced / inserted / deleted in the
//!   lossless model, import with overwrite, compile; a failure re-imports the original document.
//! - **Input files**: documents / sources read from a file inside the allowed roots.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use tia_ir::sd::check::{self, CheckContext};
use tia_ir::sd::edit;
use tia_ir::sd::texts::{MlText, merge_texts, parse_s7res, write_s7res};
use tia_protocol::methods::rpc;
use tia_protocol::{
    BlockExportParams, DeletePathParams, Diagnostic, EmptyParams, ErrorCode, ExportFormat, ImportSdParams,
    ObjectPath, Severity,
};
use tia_supervisor::{CallError, WorkerConnection, WorkerConnectionExt};

use crate::core::{Core, rpc_call};
use crate::respond::{ToolError, ToolOutput, ToolResult};

/// Largest input file (`file`, `resources_file`, `source_file`, ...).
pub(crate) const MAX_INPUT_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Diagnostics taken from TIA's messages per call.
const MAX_TIA_DIAGNOSTICS: usize = 60;
/// `lad_check_tia`: networks imported one by one at most.
const MAX_ISOLATE: usize = 24;
/// Characters of a network text returned by `patch_network`.
const MAX_NETWORK_CHARS: usize = 4000;

/// A text given inline: plain (the project's editing language) or per culture.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum TextArg {
    /// Text in the project editing language (or `culture`).
    Plain(String),
    /// Culture -> text, e.g. `{"en-US": "Start", "it-IT": "Avvio"}`.
    Cultures(BTreeMap<String, String>),
}

/// Title / comment of one network.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetworkTextArg {
    /// 1-based network number in the document.
    pub network: u32,
    /// Network title (empty text: remove it).
    #[serde(default)]
    pub title: Option<TextArg>,
    /// Network comment (empty text: remove it).
    #[serde(default)]
    pub comment: Option<TextArg>,
}

/// What `patch_network` does at the network.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PatchOp {
    /// Replace the network with `text` (one or more networks).
    #[default]
    Replace,
    /// Insert `text` before the network.
    InsertBefore,
    /// Insert `text` after the network (`network` = count appends).
    InsertAfter,
    /// Delete the network.
    Delete,
}

/// Inline texts of an SD write.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct InlineTexts {
    pub block_title: Option<TextArg>,
    pub block_comment: Option<TextArg>,
    pub networks: Vec<NetworkTextArg>,
    pub culture: Option<String>,
}

impl InlineTexts {
    pub fn is_empty(&self) -> bool {
        self.block_title.is_none() && self.block_comment.is_none() && self.networks.is_empty()
    }
}

// ---------------------------------------------------------------------------------------------
// Input files

/// Reads a text input file (already allowed-root checked by the caller): at most
/// [`MAX_INPUT_FILE_BYTES`], UTF-8, BOM removed.
pub(crate) fn read_text_file(path: &Path, what: &str) -> Result<String, ToolError> {
    let meta = std::fs::metadata(path).map_err(|e| {
        ToolError::new(
            ErrorCode::NotFound,
            format!("{what} `{}` cannot be read: {e}", path.display()),
        )
    })?;
    if !meta.is_file() {
        return Err(ToolError::validation(format!(
            "{what} `{}` is not a file",
            path.display()
        )));
    }
    if meta.len() > MAX_INPUT_FILE_BYTES {
        return Err(ToolError::validation(format!(
            "{what} `{}` has {} bytes (at most {MAX_INPUT_FILE_BYTES})",
            path.display(),
            meta.len()
        )));
    }
    let bytes = std::fs::read(path).map_err(|e| {
        ToolError::new(
            ErrorCode::NotFound,
            format!("{what} `{}` cannot be read: {e}", path.display()),
        )
    })?;
    let text = String::from_utf8(bytes)
        .map_err(|_| ToolError::validation(format!("{what} `{}` is not UTF-8 text", path.display())))?;
    Ok(text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text))
}

/// Exactly one of `text` / `file` (file already resolved into its text).
pub(crate) fn one_of(
    text: Option<String>,
    file_text: Option<String>,
    what: &str,
    file_arg: &str,
) -> Result<String, ToolError> {
    match (text.filter(|t| !t.is_empty()), file_text) {
        (Some(t), None) | (None, Some(t)) => Ok(t),
        (Some(_), Some(_)) => Err(ToolError::validation(format!(
            "pass either {what} or {file_arg}, not both"
        ))),
        (None, None) => Err(ToolError::validation(format!(
            "{what} (text) or {file_arg} (a file inside the allowed roots) is required"
        ))),
    }
}

// ---------------------------------------------------------------------------------------------
// lad_check

fn severity(s: check::Severity) -> Severity {
    match s {
        check::Severity::Error => Severity::Error,
        check::Severity::Warning => Severity::Warning,
        check::Severity::Info => Severity::Info,
    }
}

/// Line of network `n`'s `NETWORK` keyword.
fn network_line(spans: &[edit::NetworkSpan], n: usize) -> Option<u32> {
    spans
        .get(n.checked_sub(1)?)
        .and_then(|s| u32::try_from(s.network_line).ok())
}

/// `tia_blocks(action=lad_check)`: parse error (with line), semantic findings per network,
/// kept-verbatim fallbacks, canonical layout. `globals`: names of the PLC's tags, constants and
/// blocks (lower case) when an export set is known.
pub(crate) fn lad_check(document: &str, globals: Option<(&BTreeSet<String>, &str)>) -> ToolOutput {
    use tia_ir::sd::{Element, NetworkBody, Newline, parse};
    let doc = match parse(document) {
        Ok(d) => d,
        Err(e) => {
            let mut out = ToolOutput::new(json!({
                "valid": false,
                "error": { "line": e.line, "message": e.message },
            }));
            out.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                path: None,
                line: u32::try_from(e.line).ok(),
                code: Some("SD_PARSE".into()),
                message: e.message,
            });
            return out.hint(
                "an SD document is one program unit: block pragma { ... }, ORGANIZATION_BLOCK|FUNCTION_BLOCK|FUNCTION \
                 \"Name\", sections, { S7_Language := \"LAD\" } NETWORK ... END_NETWORK, END_<KIND>; see \
                 tia_blocks(action=sd_reference, topic=\"structure\")",
            );
        }
    };
    let (mut lad_networks, mut rungs, mut elements) = (0usize, 0usize, 0usize);
    for n in &doc.block.networks {
        if let NetworkBody::Lad(rs) = &n.body {
            lad_networks += 1;
            rungs += rs.len();
            elements += rs
                .iter()
                .flat_map(|r| &r.elements)
                .filter(|e| !matches!(e, Element::Wire(_)))
                .count();
        }
    }
    let fallbacks = doc.fallbacks();
    let mut plain = doc.clone();
    plain.bom = false;
    plain.newline = Newline::Lf;
    let input = document
        .strip_prefix('\u{feff}')
        .unwrap_or(document)
        .replace("\r\n", "\n");
    let canonical = plain.print_canonical() == input;
    let exists = |n: &str| globals.is_some_and(|(g, _)| g.contains(&n.to_ascii_lowercase()));
    let ctx = CheckContext {
        global_exists: globals.map(|_| &exists as &dyn Fn(&str) -> bool),
    };
    let findings = check::check(&doc, &ctx);
    let spans = edit::network_spans(document);
    let errors = findings
        .iter()
        .filter(|f| f.severity == check::Severity::Error)
        .count();
    let warnings = findings
        .iter()
        .filter(|f| f.severity == check::Severity::Warning)
        .count();
    let list: Vec<Value> = findings
        .iter()
        .map(|f| {
            json!({
                "code": f.code,
                "severity": f.severity.as_str(),
                "network": f.network,
                "rung": f.rung,
                "line": f.network.and_then(|n| network_line(&spans, n)),
                "message": f.message,
                "evidence": f.evidence,
            })
        })
        .collect();
    let mut out = ToolOutput::new(json!({
        "valid": true,
        "kind": doc.block.kind.keyword(),
        "name": doc.block.name,
        "networks": doc.block.networks.len(),
        "lad_networks": lad_networks,
        "rungs": rungs,
        "elements": elements,
        "fallbacks": fallbacks,
        "canonical": canonical,
        "findings": list,
        "errors": errors,
        "warnings": warnings,
        "globals_checked": globals.map(|(_, src)| src),
    }));
    out.diagnostics = findings
        .iter()
        .map(|f| Diagnostic {
            severity: severity(f.severity),
            path: f.network.map(|n| format!("network {n}")),
            line: f.network.and_then(|n| network_line(&spans, n)),
            code: Some(f.code.into()),
            message: match (f.network, f.rung) {
                (Some(n), Some(r)) => format!("network {n}, rung {r}: {}", f.message),
                _ => f.message.clone(),
            },
        })
        .collect();
    out.diagnostics.extend(fallbacks.iter().map(|f| Diagnostic {
        severity: Severity::Warning,
        path: None,
        line: None,
        code: Some("SD_FALLBACK".into()),
        message: if f.ends_with(": verbatim") {
            format!(
                "kept as written (parsed and checked; only the layout differs from TIA's export layout): {f}"
            )
        } else {
            format!("kept verbatim (not understood by the parser): {f}")
        },
    }));
    if globals.is_none() {
        out = out.hint(
            "global operands were not checked: pass plc=<PLC software> after a tia_code analysis of that PLC \
             (its export set lists tags and blocks)",
        );
    }
    if errors > 0 {
        out.hint(format!(
            "fix the {errors} error(s) first (TIA refused these constructs in recorded runs); \
             tia_blocks(action=sd_reference) shows verified forms"
        ))
    } else {
        out.hint(format!(
            "tia_blocks(action=lad_check_tia, plc=..., ...) lets TIA import and compile a temporary copy; \
             tia_blocks(action=import_sd, name=\"{}\", ...) imports it in edit mode",
            doc.block.name
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// TIA messages -> networks

/// Diagnostics from the worker's messages: strings (import messages) and `{path, severity,
/// description}` (compile messages), each naming the network of `document` when TIA's text allows
/// it. `default` is the severity of plain strings.
pub(crate) fn tia_diagnostics(document: &str, messages: &[Value], default: Severity) -> Vec<Diagnostic> {
    let spans = edit::network_spans(document);
    let mut out = Vec::new();
    for m in messages {
        if out.len() >= MAX_TIA_DIAGNOSTICS {
            break;
        }
        if let Some(s) = m.as_str() {
            // The worker's own scratch path is no news for the client.
            if s.starts_with("Importing from file") {
                continue;
            }
            let nets = edit::networks_of_import_message(document, s);
            let (path, line, message) = match nets.as_deref() {
                Some([n]) => (
                    Some(format!("network {n}")),
                    network_line(&spans, *n),
                    format!("network {n}: {}", s.trim()),
                ),
                Some(more) if more.len() > 1 => (
                    None,
                    None,
                    format!(
                        "networks {} (they begin alike; lad_check_tia isolates the failing one): {}",
                        more.iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", "),
                        s.trim()
                    ),
                ),
                _ => (None, None, s.trim().to_owned()),
            };
            out.push(Diagnostic {
                severity: default,
                path,
                line,
                code: Some("TIA_IMPORT".into()),
                message,
            });
        } else if let Some(desc) = m.get("description").and_then(Value::as_str) {
            let path = m.get("path").and_then(Value::as_str).unwrap_or("");
            let sev = m
                .get("severity")
                .and_then(|v| serde_json::from_value::<Severity>(v.clone()).ok())
                .unwrap_or(default);
            let n = edit::network_of_message_path(path);
            out.push(Diagnostic {
                severity: sev,
                path: (!path.is_empty()).then(|| path.to_owned()),
                line: n.and_then(|n| network_line(&spans, n)),
                code: Some("TIA_COMPILE".into()),
                message: match n {
                    Some(n) => format!("network {n}: {}", desc.trim()),
                    None => desc.trim().to_owned(),
                },
            });
        }
    }
    out
}

/// Networks named by error diagnostics (`network N` paths and compile paths).
fn failing_networks(d: &[Diagnostic]) -> BTreeSet<usize> {
    d.iter()
        .filter(|x| x.severity == Severity::Error)
        .filter_map(|x| {
            let p = x.path.as_deref()?;
            p.strip_prefix("network ")
                .and_then(|n| n.parse().ok())
                .or_else(|| edit::network_of_message_path(p))
        })
        .collect()
}

/// A failed `blocks.import_sd` as a tool error whose diagnostics name the networks.
fn import_error(e: CallError, document: &str) -> ToolError {
    let msgs: Vec<Value> = e
        .details
        .as_ref()
        .and_then(|d| d.get("messages"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let diags = tia_diagnostics(document, &msgs, Severity::Error);
    let nets = failing_networks(&diags);
    let mut err = ToolError::from(e);
    if !nets.is_empty() {
        err.message = format!(
            "{} [network(s) {}]",
            err.message,
            nets.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    err.diagnostics = (!diags.is_empty()).then(|| Box::new(diags));
    err
}

// ---------------------------------------------------------------------------------------------
// Inline texts

fn texts_of(arg: &TextArg, culture: &str) -> BTreeMap<String, String> {
    match arg {
        TextArg::Plain(t) => BTreeMap::from([(culture.to_owned(), t.clone())]),
        TextArg::Cultures(m) => m.clone(),
    }
}

fn is_empty_text(arg: &TextArg) -> bool {
    match arg {
        TextArg::Plain(t) => t.is_empty(),
        TextArg::Cultures(m) => m.is_empty(),
    }
}

/// Sets inline texts on `document` (ids reused where the pragma has one, else new `MLC_tm<n>`) and
/// returns the document and the merged `.s7res`. A plain text needs a culture: `culture`, else
/// `default_culture` (project editing language), else the first culture of the existing texts.
pub(crate) fn apply_texts(
    document: &str,
    resources: Option<&str>,
    t: &InlineTexts,
    default_culture: Option<&str>,
) -> Result<(String, Option<String>), ToolError> {
    if t.is_empty() {
        return Ok((document.to_owned(), resources.map(str::to_owned)));
    }
    let mut doc = tia_ir::sd::parse(document).map_err(|e| {
        ToolError::validation(format!(
            "the document does not parse (line {}): {}",
            e.line, e.message
        ))
        .with_hint("check it with tia_blocks(action=lad_check)")
    })?;
    let mut base: Vec<MlText> = match resources {
        Some(r) if !r.trim().is_empty() => parse_s7res(r)
            .map_err(|e| ToolError::validation(format!("resources is not a .s7res text: {e}")))?,
        _ => Vec::new(),
    };
    let plain_used = t
        .block_title
        .iter()
        .chain(&t.block_comment)
        .chain(t.networks.iter().flat_map(|n| n.title.iter().chain(&n.comment)))
        .any(|a| matches!(a, TextArg::Plain(_)));
    let culture = t
        .culture
        .clone()
        .or_else(|| default_culture.map(str::to_owned))
        .or_else(|| base.iter().find_map(|x| x.texts.keys().next().cloned()));
    let culture = match (plain_used, culture) {
        (true, None) => {
            return Err(ToolError::validation(
                "plain texts need a language and the project's editing language is unknown",
            )
            .with_hint("pass culture (e.g. \"en-US\") or texts as {\"en-US\": \"...\"}"));
        }
        (_, c) => c.unwrap_or_default(),
    };
    let mut taken: BTreeSet<String> = edit::text_ids(&doc);
    taken.extend(base.iter().map(|x| x.id.clone()));
    let mut add = Vec::new();
    let edit_err = |e: edit::EditError| ToolError::validation(e.to_string());
    for (key, arg) in [
        (edit::BLOCK_TITLE, &t.block_title),
        (edit::BLOCK_COMMENT, &t.block_comment),
    ] {
        let Some(arg) = arg else { continue };
        if is_empty_text(arg) {
            edit::set_block_text_id(&mut doc, key, None).map_err(edit_err)?;
            continue;
        }
        let id = doc
            .header_pragmas
            .as_ref()
            .and_then(|p| p.get(key))
            .filter(|v| !v.is_empty())
            .map_or_else(|| edit::new_text_id(&mut taken), str::to_owned);
        edit::set_block_text_id(&mut doc, key, Some(&id)).map_err(edit_err)?;
        add.push(MlText {
            id,
            texts: texts_of(arg, &culture),
        });
    }
    let count = doc.block.networks.len();
    for n in &t.networks {
        let number = n.network as usize;
        if number == 0 || number > count {
            return Err(ToolError::validation(format!(
                "network_texts: network {number} does not exist (the document has {count})"
            )));
        }
        for (key, arg) in [
            (edit::NETWORK_TITLE, &n.title),
            (edit::NETWORK_COMMENT, &n.comment),
        ] {
            let Some(arg) = arg else { continue };
            if is_empty_text(arg) {
                edit::set_network_text_id(&mut doc, number, key, None).map_err(edit_err)?;
                continue;
            }
            let id = doc.block.networks[number - 1]
                .pragmas
                .as_ref()
                .and_then(|p| p.get(key))
                .filter(|v| !v.is_empty())
                .map_or_else(|| edit::new_text_id(&mut taken), str::to_owned);
            edit::set_network_text_id(&mut doc, number, key, Some(&id)).map_err(edit_err)?;
            add.push(MlText {
                id,
                texts: texts_of(arg, &culture),
            });
        }
    }
    merge_texts(&mut base, add);
    let text = doc.print();
    // TIA refuses an import whose .s7res holds ids the document does not use (real V21, t3-sd-write
    // 2026-12-11): texts are kept exactly when their id appears anywhere in the document.
    base.retain(|x| referenced(&text, &x.id));
    let res = (!base.is_empty()).then(|| write_s7res(&base));
    Ok((text, res))
}

/// Whether text id `id` is used anywhere in `document` (as a quoted pragma value).
fn referenced(document: &str, id: &str) -> bool {
    document.contains(&format!("\"{id}\""))
}

/// `resources` without the texts `document` no longer uses (unchanged when nothing is dropped).
pub(crate) fn prune_resources(
    document: &str,
    resources: Option<String>,
) -> Result<Option<String>, ToolError> {
    let Some(r) = resources else { return Ok(None) };
    let mut texts = parse_s7res(&r)
        .map_err(|e| ToolError::internal("reading the .s7res of the export", &e.to_string()))?;
    let before = texts.len();
    texts.retain(|x| referenced(document, &x.id));
    Ok(if texts.len() == before {
        Some(r)
    } else {
        (!texts.is_empty()).then(|| write_s7res(&texts))
    })
}

// ---------------------------------------------------------------------------------------------
// Worker steps

fn bounded(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

/// Splits a worker SD export into (document, resources).
fn read_sd_export(entry: &crate::exports::ExportEntry) -> Result<(String, Option<String>), ToolError> {
    let bytes = std::fs::read(&entry.path).map_err(|e| ToolError::internal("reading the SD export", &e))?;
    crate::sd_export::split_export(&bytes, &entry.media_type)
        .map(|(d, r, _)| (d.trim_start_matches('\u{feff}').to_owned(), r))
        .map_err(|e| ToolError::internal("reading the SD export zip", &e))
}

/// Field report 2026-12-14: TIA Portal ended (NonRecoverableException) while it compiled the temporary
/// copy of a document. Say that it was TIA, not the document, and what to do next.
fn tia_lost_hint(mut e: ToolError) -> ToolError {
    let lost = e.code == ErrorCode::NotConnected
        || (e.code == ErrorCode::OpennessException
            && ["non-recoverable", "NonRecoverable", "disposed", "stopped running"]
                .iter()
                .any(|s| e.message.contains(s)));
    if lost {
        e.message = format!(
            "TIA Portal stopped working while it imported or compiled the temporary copy (a TIA failure, not a \
             finding about the document): {}",
            e.message
        );
        let ours = "the document can be checked offline with tia_blocks(action=lad_check); report it if TIA fails \
                    again on the same document";
        e.hint = Some(match e.hint.take() {
            Some(h) => format!("{h}; {ours}"),
            None => format!("tia_session(action=launch) and open the project again; {ours}"),
        });
    }
    e
}

/// Temporary block name of `lad_check_tia`.
fn temp_name(seq: u64) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!("TiaMcpCheck_{nanos:x}{seq}")
}

/// Outcome of one trial import of `lad_check_tia`.
struct Trial {
    stage: &'static str,
    diagnostics: Vec<Diagnostic>,
    imported: Option<ObjectPath>,
    error: Option<String>,
}

impl Core {
    /// Default culture of inline texts: the project editing language (worker `session.status`).
    async fn editing_culture(&self, w: &dyn WorkerConnection) -> Option<String> {
        rpc_call::<rpc::SessionStatusMethod>(w, &EmptyParams {})
            .await
            .ok()?
            .project?
            .editing_culture
    }

    /// Names of the PLC's tags and blocks from the newest export set (lower case), if any.
    pub(crate) fn plc_globals(&self, plc: &str) -> Option<(BTreeSet<String>, String)> {
        let set = self.code_state().newest(plc)?;
        let p = &set.project;
        let mut names: BTreeSet<String> = p.blocks.iter().map(|b| b.name.to_ascii_lowercase()).collect();
        names.extend(
            p.tag_tables
                .iter()
                .flat_map(|t| &t.tags)
                .map(|t| t.name.to_ascii_lowercase()),
        );
        names.extend(p.udts.iter().map(|u| u.name.to_ascii_lowercase()));
        Some((names, format!("export set {} ({})", set.id, set.created_at)))
    }

    /// `tia_blocks(action=import_sd)`: inline texts, worker import + compile, TIA's messages per
    /// network (also on failure).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn import_sd(
        &self,
        w: &dyn WorkerConnection,
        plc: String,
        group: Option<ObjectPath>,
        name: String,
        document: String,
        resources: Option<String>,
        texts: InlineTexts,
        overwrite: bool,
        dry_run: bool,
    ) -> ToolResult {
        let default_culture = if texts.is_empty() {
            None
        } else {
            self.editing_culture(w).await
        };
        let (document, resources) = apply_texts(
            &document,
            resources.as_deref(),
            &texts,
            default_culture.as_deref(),
        )?;
        let p = ImportSdParams {
            plc,
            group,
            name,
            document: document.clone(),
            resources,
            overwrite,
            dry_run,
        };
        let r = w
            .call_typed::<rpc::BlocksImportSd>(&p)
            .await
            .map_err(|e| import_error(e, &document))?;
        let mut out = ToolOutput::new(crate::core::to_value(&r));
        if let Some(c) = &r.compile {
            let msgs: Vec<Value> = c.messages.iter().map(crate::core::to_value).collect();
            out.diagnostics = tia_diagnostics(&document, &msgs, Severity::Warning);
        }
        let notes: Vec<Value> = r.messages.iter().map(|m| json!(m)).collect();
        out.diagnostics
            .extend(tia_diagnostics(&document, &notes, Severity::Info));
        if !texts.is_empty() {
            out.data["texts_written"] = json!(true);
        }
        Ok(if dry_run {
            out
        } else {
            out.hint("read it back with tia_blocks(action=export_simatic_sd) or export_xml")
        })
    }

    /// One import of `document` under its (temporary) name; compile errors / import errors as
    /// diagnostics. The block is left in place on success (`imported`).
    async fn trial_import(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        group: Option<&ObjectPath>,
        name: &str,
        document: &str,
        resources: Option<&str>,
    ) -> Result<Trial, ToolError> {
        let p = ImportSdParams {
            plc: plc.to_owned(),
            group: group.cloned(),
            name: name.to_owned(),
            document: document.to_owned(),
            resources: resources.map(str::to_owned),
            overwrite: false,
            dry_run: false,
        };
        match w.call_typed::<rpc::BlocksImportSd>(&p).await {
            Ok(r) => {
                let msgs: Vec<Value> = r
                    .compile
                    .iter()
                    .flat_map(|c| &c.messages)
                    .map(crate::core::to_value)
                    .collect();
                Ok(Trial {
                    stage: "none",
                    diagnostics: tia_diagnostics(document, &msgs, Severity::Warning),
                    imported: r.imported.first().cloned(),
                    error: None,
                })
            }
            Err(e) if matches!(e.code, ErrorCode::ImportFailed | ErrorCode::CompileFailed) => {
                let stage = if e.code == ErrorCode::CompileFailed {
                    "compile"
                } else {
                    "import"
                };
                let te = import_error(e, document);
                Ok(Trial {
                    stage,
                    diagnostics: te.diagnostics.map(|d| *d).unwrap_or_default(),
                    imported: None,
                    error: Some(te.message),
                })
            }
            Err(e) => Err(ToolError::from(e)),
        }
    }

    /// Deletes a temporary block; returns what happened.
    async fn drop_temp(&self, w: &dyn WorkerConnection, path: &ObjectPath) -> String {
        match rpc_call::<rpc::BlocksDelete>(
            w,
            &DeletePathParams {
                path: path.clone(),
                dry_run: false,
            },
        )
        .await
        {
            Ok(_) => "deleted".into(),
            Err(e) if e.code == ErrorCode::NotFound => "not_found".into(),
            Err(e) => format!(
                "FAILED: {}: {} (delete `{path}` by hand)",
                e.code.as_str(),
                e.message
            ),
        }
    }

    /// `tia_blocks(action=lad_check_tia)`.
    pub(crate) async fn lad_check_tia(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        group: Option<&ObjectPath>,
        document: &str,
        resources: Option<&str>,
    ) -> ToolResult {
        let local = lad_check(document, None);
        let Ok(doc) = tia_ir::sd::parse(document) else {
            let mut out = local;
            out.data["tia"] = json!({"run": false, "reason": "the document does not parse"});
            return Ok(out);
        };
        // An error finding is a construct real TIA refused in a recorded run (sd::check RULES):
        // TIA is not asked again (no import, no compile, nothing to clean up).
        if local.data["errors"].as_u64().is_some_and(|n| n > 0) {
            let mut out = local;
            out.data["tia"] = json!({
                "run": false,
                "reason": "the document has error findings (constructs real TIA refused in recorded runs): fix them first",
            });
            return Ok(out.hint("fix the error findings (each names its evidence), then check again"));
        }
        let seq = self.code_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let name = temp_name(seq);
        let renamed = |d: &tia_ir::sd::SdDocument, n: &str| -> Result<String, ToolError> {
            let mut d = d.clone();
            edit::rename_block(&mut d, n).map_err(|e| ToolError::validation(e.to_string()))?;
            Ok(d.print())
        };
        let text = renamed(&doc, &name)?;
        let mut st = self.work.lock().await;
        let (created, snapshot_id, _, _) = self
            .code_prepare(
                w,
                &mut st,
                plc,
                format!("tia_blocks.lad_check_tia {plc}"),
                None,
                None,
            )
            .await?;
        let mut cleanup = Vec::new();
        // After a failure the worker normally removed the new block already (`not_found`); the delete is tried
        // anyway so that no temporary block is left behind (never after ALREADY_EXISTS: that block is not ours).
        let temp_path = |n: &str| -> Option<ObjectPath> {
            match group {
                Some(g) => g.join(n).ok(),
                None => ObjectPath::from_segments([plc, "Program blocks", n]).ok(),
            }
        };
        let trial = match self.trial_import(w, plc, group, &name, &text, resources).await {
            Ok(t) => t,
            Err(e) => {
                if e.code != ErrorCode::AlreadyExists
                    && let Some(p) = temp_path(&name)
                {
                    let _ = self.drop_temp(w, &p).await;
                }
                return Err(tia_lost_hint(e));
            }
        };
        if let Some(p) = trial.imported.clone().or_else(|| temp_path(&name)) {
            cleanup.push(self.drop_temp(w, &p).await);
        }
        // An import error that names no single network: import the networks one by one.
        let mut isolated = Vec::new();
        let named = failing_networks(&trial.diagnostics);
        let count = doc.block.networks.len();
        if trial.stage == "import" && named.len() != 1 && count > 1 && count <= MAX_ISOLATE {
            for k in 1..=count {
                let mut one = doc.clone();
                let keep = one.block.networks[k - 1].clone();
                one.block.networks = vec![keep];
                one.block.networks[0].blank_before = 1;
                let n = format!("{name}n{k}");
                let t = self
                    .trial_import(w, plc, group, &n, &renamed(&one, &n)?, resources)
                    .await?;
                if let Some(p) = t.imported.clone().or_else(|| temp_path(&n)) {
                    cleanup.push(self.drop_temp(w, &p).await);
                }
                isolated.push(json!({
                    "network": k,
                    "line": network_line(&edit::network_spans(document), k),
                    "stage": t.stage,
                    "ok": t.stage == "none",
                    "messages": t.diagnostics.iter().map(|d| d.message.clone()).collect::<Vec<_>>(),
                }));
            }
        }
        let ok = trial.stage == "none";
        let failing: BTreeSet<usize> = failing_networks(&trial.diagnostics)
            .into_iter()
            .chain(
                isolated
                    .iter()
                    .filter(|v| v["ok"] == json!(false))
                    .filter_map(|v| v["network"].as_u64().and_then(|n| usize::try_from(n).ok())),
            )
            .collect();
        let mut out = local;
        out.data["tia"] = json!({
            "run": true,
            "ok": ok,
            "stage": trial.stage,
            "error": trial.error,
            "temp_block": name,
            "networks_with_errors": failing,
            "isolated": isolated,
            "cleanup": cleanup,
            "imports": 1 + isolated.len(),
        });
        if let Some(info) = created {
            out.data["working_copy"] = info;
        }
        out.snapshot_id = snapshot_id;
        // TIA's diagnostics, on the document's own lines (the copy only differs in its name).
        out.diagnostics.extend(trial.diagnostics);
        if self.is_direct() {
            out = out.hint(
                "the project content is as before: the temporary block was imported and deleted again (TIA's undo \
                 list shows those steps); nothing was saved",
            );
        }
        Ok(if ok {
            out.hint(
                "TIA imported and compiled it: import it with tia_blocks(action=import_sd) or patch_network",
            )
        } else {
            out.hint(
                "fix the networks named in the diagnostics (line = their NETWORK keyword) and check again",
            )
        })
    }

    /// Whether a fresh SD export of `path` is `original` (TIA's SD export of the same state is the
    /// same text). False when it cannot be exported.
    async fn sd_unchanged(&self, w: &dyn WorkerConnection, path: &ObjectPath, original: &str) -> bool {
        let Ok(r) = rpc_call::<rpc::BlocksExport>(
            w,
            &BlockExportParams {
                path: path.clone(),
                format: ExportFormat::SimaticSd,
            },
        )
        .await
        else {
            return false;
        };
        let Ok(entry) = self.exports.register_worker_ref(&r) else {
            return false;
        };
        read_sd_export(&entry).is_ok_and(|(now, _)| now == original)
    }

    /// `tia_blocks(action=patch_network)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn patch_network(
        &self,
        w: &dyn WorkerConnection,
        path: &ObjectPath,
        network: Option<u32>,
        network_title: Option<&str>,
        op: PatchOp,
        text: Option<&str>,
        texts: InlineTexts,
        dry_run: bool,
    ) -> ToolResult {
        let segs = path.segments();
        if segs.len() < 3 || segs[1] != "Program blocks" {
            return Err(ToolError::validation(format!(
                "`{path}` is not a block path (<plc>/Program blocks/[groups/]<block>)"
            )));
        }
        let plc = segs[0].clone();
        // 1. TIA's SD of the block.
        let r = rpc_call::<rpc::BlocksExport>(
            w,
            &BlockExportParams {
                path: path.clone(),
                format: ExportFormat::SimaticSd,
            },
        )
        .await
        .map_err(|e| {
            if crate::sd_export::falls_back(&e) {
                let msg = format!(
                    "TIA does not export `{path}` as SIMATIC SD ({}), so it cannot be patched by network in SD",
                    crate::sd_export::fallback_reason(&e)
                );
                ToolError::new(ErrorCode::UnsupportedByApi, msg).with_hint(
                    "change it through SimaticML: tia_code(action=patch, path=..., ops=[replace_network ...])",
                )
            } else {
                e
            }
        })?;
        let entry = self.exports.register_worker_ref(&r)?;
        let (original, original_res) = read_sd_export(&entry)?;
        let mut doc = tia_ir::sd::parse(&original).map_err(|e| {
            ToolError::internal(
                "parsing TIA's SD export",
                &format!("line {}: {}", e.line, e.message),
            )
        })?;
        let count = doc.block.networks.len();
        // 2. Which network.
        let number = match (network, network_title) {
            (Some(n), None) => n as usize,
            (None, Some(t)) => {
                let res = original_res
                    .as_deref()
                    .and_then(|r| parse_s7res(r).ok())
                    .unwrap_or_default();
                let refs = tia_ir::sd::texts::text_refs(&original);
                let hits: Vec<usize> = refs
                    .networks
                    .iter()
                    .filter(|n| {
                        n.title.as_ref().is_some_and(|id| {
                            res.iter().find(|x| &x.id == id).is_some_and(|x| {
                                x.texts.values().any(|v| v.trim().eq_ignore_ascii_case(t.trim()))
                            })
                        })
                    })
                    .map(|n| n.number)
                    .collect();
                match hits.as_slice() {
                    [n] => *n,
                    [] => {
                        return Err(ToolError::new(
                            ErrorCode::NotFound,
                            format!("no network of `{path}` has the title `{t}`"),
                        )
                        .with_hint("export_simatic_sd lists network_texts; or pass network=<number>"));
                    }
                    more => {
                        return Err(ToolError::validation(format!(
                            "networks {more:?} of `{path}` have the title `{t}`: pass network=<number>"
                        )));
                    }
                }
            }
            _ => {
                return Err(ToolError::validation(
                    "pass exactly one of network (1-based number) and network_title",
                ));
            }
        };
        let in_range = match op {
            PatchOp::InsertAfter => number <= count,
            _ => (1..=count).contains(&number),
        };
        if !in_range || (op == PatchOp::InsertAfter && number == 0 && count > 0) {
            return Err(ToolError::validation(format!(
                "network {number} does not exist (`{path}` has {count} network(s))"
            )));
        }
        // 3. The new networks.
        let new = match (op, text) {
            (PatchOp::Delete, None) if !texts.networks.is_empty() => {
                return Err(ToolError::validation(
                    "op=delete takes no title or comment (the network is removed with its texts)",
                ));
            }
            (PatchOp::Delete, None) => Vec::new(),
            (PatchOp::Delete, Some(_)) => {
                return Err(ToolError::validation("op=delete takes no text"));
            }
            (_, None) => {
                return Err(ToolError::validation(
                    "text (or file) with the new network(s) is required",
                ));
            }
            (_, Some(t)) => {
                let mut nets = edit::parse_networks(t).map_err(|e| {
                    ToolError::validation(format!("the network text does not parse (line {}): {}", e.line, e.message))
                        .with_hint("pass [{ S7_Language := \"LAD\" }] NETWORK ... END_NETWORK, or the RUNG ... END_RUNG lines of one network")
                })?;
                // Replacing one network by one: its title / comment stay unless given.
                if op == PatchOp::Replace && nets.len() == 1 {
                    let old = doc.block.networks[number - 1].pragmas.clone();
                    let p = nets[0].pragmas.get_or_insert_with(tia_ir::sd::Pragma::new);
                    for key in [edit::NETWORK_TITLE, edit::NETWORK_COMMENT] {
                        if p.get(key).is_none()
                            && let Some(v) = old.as_ref().and_then(|o| o.get(key))
                        {
                            edit::set_sorted(p, key, Some(v));
                        }
                    }
                }
                nets
            }
        };
        let (at, remove) = match op {
            PatchOp::Replace => (number, 1),
            PatchOp::InsertBefore => (number, 0),
            PatchOp::InsertAfter => (number + 1, 0),
            PatchOp::Delete => (number, 1),
        };
        let numbers = edit::splice_networks(&mut doc, at, remove, new)
            .map_err(|e| ToolError::validation(e.to_string()))?;
        let patched = doc.print();
        // Inline texts: numbers refer to the patched block; default: the patched network(s).
        let mut texts = texts;
        for n in &mut texts.networks {
            if n.network == 0 {
                n.network = u32::try_from(*numbers.first().unwrap_or(&at)).unwrap_or(0);
            }
        }
        let default_culture = if texts.is_empty() {
            None
        } else {
            self.editing_culture(w).await
        };
        let (patched, resources) = apply_texts(
            &patched,
            original_res.as_deref(),
            &texts,
            default_culture.as_deref(),
        )?;
        // Deleted or replaced networks take their title / comment ids with them.
        let resources = prune_resources(&patched, resources)?;
        let local = lad_check(
            &patched,
            self.plc_globals(&plc).as_ref().map(|(g, s)| (g, s.as_str())),
        );
        let spans_after = edit::network_spans(&patched);
        let changed: Vec<Value> = numbers
            .iter()
            .map(|n| {
                json!({
                    "network": n,
                    "line": network_line(&spans_after, *n),
                    "text": edit::network_text(&patched, *n).map(|t| bounded(&t, MAX_NETWORK_CHARS)),
                })
            })
            .collect();
        let removed = (remove > 0).then(|| {
            json!({
                "network": number,
                "text": edit::network_text(&original, number).map(|t| bounded(&t, MAX_NETWORK_CHARS)),
            })
        });
        let mut data = json!({
            "path": path,
            "op": op_name(op),
            "network": number,
            "networks_before": count,
            "networks_after": spans_after.len(),
            "changed_networks": changed,
            "removed": removed,
            "check": {
                "errors": local.data["errors"],
                "warnings": local.data["warnings"],
                "findings": local.data["findings"],
            },
            "dry_run": dry_run,
        });
        // Only errors in the changed networks stop the import: the rest of the block is TIA's own export.
        let errors = local.data["findings"].as_array().map_or(0, |f| {
            f.iter()
                .filter(|x| x["severity"] == "error")
                .filter(|x| {
                    x["network"]
                        .as_u64()
                        .is_some_and(|n| numbers.iter().any(|m| *m as u64 == n))
                })
                .count()
        });
        if dry_run || errors > 0 {
            let mut out = ToolOutput::new(data);
            out.diagnostics = local.diagnostics;
            return Ok(if errors > 0 {
                out.hint(
                    "lad_check found errors in the changed network(s): nothing was imported; fix the network text",
                )
            } else {
                out.hint("repeat without dry_run to import the patched block")
            });
        }
        // 4. Import over the block (compiled by the worker); undo on failure.
        let mut st = self.work.lock().await;
        let (created, snapshot_id, _, _) = self
            .code_prepare(
                w,
                &mut st,
                &plc,
                format!("tia_blocks.patch_network {path}"),
                None,
                None,
            )
            .await?;
        let name = doc.block.name.clone();
        let group = {
            let g = &segs[..segs.len() - 1];
            path.parent().filter(|_| g.len() > 2)
        };
        let p = ImportSdParams {
            plc: plc.clone(),
            group: group.clone(),
            name: name.clone(),
            document: patched.clone(),
            resources,
            overwrite: true,
            dry_run: false,
        };
        let result = w.call_typed::<rpc::BlocksImportSd>(&p).await;
        let r = match result {
            Ok(r) => r,
            Err(e) => {
                let mut err = import_error(e, &patched);
                let undo = match &snapshot_id {
                    Some(_) => self.restore(w, snapshot_id.as_deref()).await,
                    // TIA rolls a failed import back as one transaction: re-import only if the
                    // block is no longer TIA's original (field report 2026-12-14).
                    None if self.sd_unchanged(w, path, &original).await => {
                        format!("nothing to roll back: `{path}` is unchanged (verified by a fresh SD export)")
                    }
                    None => {
                        let back = ImportSdParams {
                            plc: plc.clone(),
                            group,
                            name,
                            document: original.clone(),
                            resources: original_res.clone(),
                            overwrite: true,
                            dry_run: false,
                        };
                        match w.call_typed::<rpc::BlocksImportSd>(&back).await {
                            Ok(_) => format!(
                                "rolled back: TIA's original SD of `{path}` was imported again (one more undo step in TIA Portal)"
                            ),
                            Err(x) => format!(
                                "ROLLBACK FAILED (re-importing the original `{path}`: {}): Edit > Undo in TIA Portal reverts the import",
                                x.message
                            ),
                        }
                    }
                };
                err.message = format!("{}; {undo}", err.message);
                err.snapshot_id = snapshot_id;
                return Err(err.with_hint(
                    "the diagnostics name the network and its line in the patched document (changed_networks of a dry run)",
                ));
            }
        };
        data["imported"] = json!(r.imported);
        data["compile"] = r.compile.as_ref().map_or(
            Value::Null,
            |c| json!({"state": c.state, "errors": c.errors, "warnings": c.warnings}),
        );
        if let Some(info) = created {
            data["working_copy"] = info;
        }
        let mut out = ToolOutput::new(data);
        out.diagnostics = local.diagnostics;
        if let Some(c) = &r.compile {
            let msgs: Vec<Value> = c.messages.iter().map(crate::core::to_value).collect();
            out.diagnostics
                .extend(tia_diagnostics(&patched, &msgs, Severity::Warning));
        }
        out.snapshot_id = snapshot_id;
        Ok(out.hint(crate::direct::UNSAVED_HINT))
    }
}

// ---------------------------------------------------------------------------------------------
// Input files of the write actions

impl Core {
    pub(crate) fn read_input(&self, p: &str, what: &str) -> Result<String, ToolError> {
        let checked = self.check_path(Path::new(p))?;
        read_text_file(&checked, what)
    }

    /// Replaces the file arguments of a call by their text (allowed roots, size, UTF-8), so every
    /// later step (changes, resolution, dispatch) sees the text arguments only.
    pub(crate) fn load_input_files(&self, call: &mut crate::tools::ToolCall) -> Result<(), ToolError> {
        use crate::tools::{BlocksArgs, ToolCall};
        let ToolCall::Blocks(a) = call else {
            return Ok(());
        };
        let resources_of =
            |resources: &mut Option<String>, file: &mut Option<String>| -> Result<(), ToolError> {
                if let Some(f) = file.take() {
                    if resources.is_some() {
                        return Err(ToolError::validation(
                            "pass either resources or resources_file, not both",
                        ));
                    }
                    *resources = Some(self.read_input(&f, "resources_file")?);
                }
                Ok(())
            };
        match a {
            BlocksArgs::ImportSd {
                document,
                file,
                resources,
                resources_file,
                ..
            }
            | BlocksArgs::LadCheckTia {
                document,
                file,
                resources,
                resources_file,
                ..
            } => {
                let from_file = file.take().map(|f| self.read_input(&f, "file")).transpose()?;
                *document = one_of(Some(std::mem::take(document)), from_file, "document", "file")?;
                resources_of(resources, resources_file)?;
            }
            BlocksArgs::PatchNetwork { text, file, op, .. } => {
                let from_file = file.take().map(|f| self.read_input(&f, "file")).transpose()?;
                if *op != PatchOp::Delete || from_file.is_some() || !text.is_empty() {
                    *text = one_of(Some(std::mem::take(text)), from_file, "text", "file")?;
                }
            }
            BlocksArgs::ImportXml {
                document,
                export_id,
                file,
                ..
            } => {
                if let Some(f) = file.take() {
                    if document.is_some() || export_id.is_some() {
                        return Err(ToolError::validation("pass one of document, export_id and file"));
                    }
                    *document = Some(self.read_input(&f, "file")?);
                }
            }
            BlocksArgs::CreateFromSource {
                source, source_file, ..
            } => {
                let from_file = source_file
                    .take()
                    .map(|f| self.read_input(&f, "source_file"))
                    .transpose()?;
                *source = one_of(Some(std::mem::take(source)), from_file, "source", "source_file")?;
            }
            _ => {}
        }
        Ok(())
    }
}

fn op_name(op: PatchOp) -> &'static str {
    match op {
        PatchOp::Replace => "replace",
        PatchOp::InsertBefore => "insert_before",
        PatchOp::InsertAfter => "insert_after",
        PatchOp::Delete => "delete",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}\nFUNCTION \"T\" : Void\n    VAR_INPUT\n        a : Bool;\n    END_VAR\n    VAR_OUTPUT\n        q : Bool;\n    END_VAR\n\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( #a )\n            Coil( #q )\n        END_RUNG\n    END_NETWORK\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( #nope )\n            Coil( #q )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";

    #[test]
    fn lad_check_reports_findings_per_network_with_lines() {
        let out = lad_check(DOC, None);
        assert_eq!(out.data["valid"], true);
        assert_eq!(
            out.data["errors"], 1,
            "undeclared local: refused by TIA (lad-loop case 89)"
        );
        let f = &out.data["findings"][0];
        assert_eq!(f["code"], "SD_UNDECLARED_LOCAL");
        assert_eq!(f["network"], 2);
        assert_eq!(f["line"], 22, "line of the second NETWORK keyword");
        let d = &out.diagnostics[0];
        assert_eq!(d.path.as_deref(), Some("network 2"));
        assert!(d.message.starts_with("network 2, rung 1:"));
        assert!(
            out.next_hints
                .iter()
                .any(|h| h.contains("global operands were not checked"))
        );
    }

    #[test]
    fn lad_check_globals_from_a_set() {
        let g: BTreeSet<String> = ["start".to_owned()].into();
        let doc = DOC.replace(
            "Contact( #a )",
            "Contact( \"Start\" )\n            Contact( \"Nope\" )",
        );
        let out = lad_check(&doc, Some((&g, "export set x")));
        let codes: Vec<&str> = out.data["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["code"].as_str().unwrap())
            .collect();
        assert!(codes.contains(&"SD_UNKNOWN_GLOBAL"), "{codes:?}");
        assert_eq!(out.data["globals_checked"], "export set x");
    }

    #[test]
    fn compile_and_import_messages_name_networks() {
        let msgs = vec![
            json!({"path": "PLC_1/Program blocks/T (FC2)/Network 2", "severity": "error", "description": " The network does not comply with the rules for LAD."}),
            json!({"path": "", "severity": "error", "description": "Compiling finished (errors: 1; warnings: 0)"}),
            json!("Importing from file 'C:\\x\\T.s7dcl'..."),
            json!(
                "Error: \"The file contains inconsistencies. Error in Network:  S7_Language := \"LAD\"  NETWORK\r\n  RUNG wire#powerrail\r\n   Contact( #nope ...\" "
            ),
        ];
        let d = tia_diagnostics(DOC, &msgs, Severity::Error);
        assert_eq!(d.len(), 3, "the scratch-path line is dropped: {d:#?}");
        assert_eq!(d[0].line, Some(22));
        assert!(d[0].message.starts_with("network 2: The network"));
        assert_eq!(d[1].line, None);
        assert_eq!(d[2].path.as_deref(), Some("network 2"));
        assert_eq!(failing_networks(&d), BTreeSet::from([2]));
        let ambiguous = vec![json!(
            "Error in Network:  S7_Language := \"LAD\"  NETWORK RUNG wire#powerrail Cont ..."
        )];
        let d = tia_diagnostics(DOC, &ambiguous, Severity::Error);
        assert!(d[0].message.starts_with("networks 1, 2"), "{}", d[0].message);
        assert!(failing_networks(&d).is_empty());
    }

    #[test]
    fn inline_texts_generate_ids_and_s7res() {
        let t = InlineTexts {
            block_title: Some(TextArg::Plain("Motor control".into())),
            networks: vec![NetworkTextArg {
                network: 2,
                title: Some(TextArg::Cultures(BTreeMap::from([
                    ("en-US".into(), "Start: condition".into()),
                    ("it-IT".into(), "Condizione".into()),
                ]))),
                comment: Some(TextArg::Plain("line 1\nline 2".into())),
            }],
            ..InlineTexts::default()
        };
        let (doc, res) = apply_texts(DOC, None, &t, Some("en-US")).unwrap();
        assert!(doc.contains("    S7_BlockTitle := \"MLC_tm"), "{doc}");
        assert!(doc.contains("        S7_NetworkComment := \"MLC_tm"), "{doc}");
        let res = res.unwrap();
        let parsed = parse_s7res(&res).unwrap();
        assert_eq!(parsed.len(), 3);
        assert!(
            parsed
                .iter()
                .any(|x| x.texts.get("it-IT").map(String::as_str) == Some("Condizione"))
        );
        assert!(
            parsed
                .iter()
                .any(|x| x.texts.get("en-US").map(String::as_str) == Some("line 1\nline 2"))
        );
        // Again on the result: ids are reused, a text is replaced, nothing duplicated.
        let again = InlineTexts {
            networks: vec![NetworkTextArg {
                network: 2,
                title: Some(TextArg::Plain("New".into())),
                comment: Some(TextArg::Plain(String::new())),
            }],
            ..InlineTexts::default()
        };
        let (doc2, res2) = apply_texts(&doc, Some(&res), &again, None).unwrap();
        assert!(!doc2.contains("S7_NetworkComment"));
        let p2 = parse_s7res(&res2.unwrap()).unwrap();
        assert_eq!(p2.len(), 2, "the removed comment's text is dropped");
        let title = p2
            .iter()
            .find(|x| x.texts.get("en-US").map(String::as_str) == Some("New"))
            .unwrap();
        assert_eq!(
            title.texts["it-IT"], "Condizione",
            "other languages of the title stay"
        );
        // Plain text without any culture.
        let e = apply_texts(DOC, None, &again, None).unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
        let bad = InlineTexts {
            networks: vec![NetworkTextArg {
                network: 9,
                title: None,
                comment: None,
            }],
            ..InlineTexts::default()
        };
        assert!(apply_texts(DOC, None, &bad, Some("en-US")).is_err());
    }

    #[test]
    fn input_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.s7dcl");
        std::fs::write(&p, "\u{feff}abc").unwrap();
        assert_eq!(read_text_file(&p, "file").unwrap(), "abc");
        std::fs::write(&p, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(
            read_text_file(&p, "file").unwrap_err().code,
            ErrorCode::ValidationFailed
        );
        assert_eq!(
            read_text_file(&d.path().join("missing"), "file")
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
        assert_eq!(one_of(Some("a".into()), None, "document", "file").unwrap(), "a");
        assert!(one_of(Some("a".into()), Some("b".into()), "document", "file").is_err());
        assert!(one_of(None, None, "document", "file").is_err());
        assert_eq!(
            one_of(Some(String::new()), Some("b".into()), "document", "file").unwrap(),
            "b"
        );
    }
}
