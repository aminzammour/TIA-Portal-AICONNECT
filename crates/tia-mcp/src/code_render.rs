//! `tia_code(action=render)` and `tia_code(action=compare_blocks)` (ADR-0025): readable text of a
//! block rendered by tia-mcp from its SimaticML (`tia_ir::render`: LAD as SIMATIC SD rungs, STL,
//! SCL, FBD box list), paginated by network, and the structural comparison of two blocks apart
//! from names. Both read the export set (ADR-0014 / ADR-0021); `render` with `path` exports that one
//! block as SimaticML instead (no set needed). Rendering runs on the blocking pool, never on the
//! Openness thread.

use std::sync::Arc;

use serde_json::{Map, Value, json};
use tia_ir::render::{
    CallRef, RENDERED_BY, RenderedBlock, RenderedNetwork, Texts, compare_blocks, render_block,
};
use tia_protocol::{ErrorCode, ExportFormat, ObjectPath, Page};
use tia_supervisor::WorkerConnection;

use crate::code::{EntryKind, ExportSet};
use crate::core::Core;
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::tools::CacheMode;

/// Networks per page by default.
const DEFAULT_NETWORKS: u32 = 25;
/// Text of one network at most (characters); longer texts are cut with `truncated`.
const MAX_NETWORK_TEXT: usize = 64 * 1024;
/// Lines per page of an SCL / DB source.
const DEFAULT_SOURCE_LINES: u32 = 400;
/// Name mappings listed at most.
const MAX_MAPPING: usize = 500;

/// Where the text of a block comes from.
pub(crate) enum Source {
    /// SimaticML document (rendered).
    Xml(String),
    /// Text TIA generated itself (SCL / DB source of the export set).
    Text(String, String),
}

fn texts(t: &Texts) -> Value {
    json!(t)
}

fn calls(c: &[CallRef]) -> Value {
    Value::Array(
        c.iter()
            .map(|c| {
                json!({
                    "callee": c.callee,
                    "block_type": c.block_type,
                    "instance": c.instance,
                    "instance_kind": c.instance_kind,
                })
            })
            .collect(),
    )
}

fn network_json(n: &RenderedNetwork) -> Value {
    let (text, truncated) = if n.text.len() > MAX_NETWORK_TEXT {
        let mut end = MAX_NETWORK_TEXT;
        while !n.text.is_char_boundary(end) {
            end -= 1;
        }
        (&n.text[..end], true)
    } else {
        (n.text.as_str(), false)
    };
    let mut o = json!({
        "number": n.number,
        "language": n.language,
        "format": n.format.as_str(),
        "title": texts(&n.title),
        "comment": texts(&n.comment),
        "empty": n.empty,
        "text": text,
    });
    if truncated {
        o["truncated"] = json!(true);
    }
    if !n.unsupported.is_empty() {
        o["unsupported"] = json!(n.unsupported);
    }
    if !n.unverified_instructions.is_empty() {
        o["unverified_instructions"] = json!(n.unverified_instructions);
    }
    if !n.calls.is_empty() {
        o["calls"] = calls(&n.calls);
    }
    o
}

fn block_json(r: &RenderedBlock) -> Value {
    json!({
        "name": r.name,
        "kind": r.kind,
        "number": r.number,
        "language": r.language,
        "title": texts(&r.title),
        "comment": texts(&r.comment),
        "instance_of": r.instance_of,
        "networks_total": r.networks.len(),
    })
}

pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ToolError> + Send + 'static,
) -> Result<T, ToolError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ToolError::internal("render task", &e))?
}

fn not_in_set(block: &str) -> ToolError {
    ToolError::new(
        ErrorCode::NotFound,
        format!(
            "block `{}` is not in the export set",
            block.chars().take(120).collect::<String>()
        ),
    )
    .with_hint("tia_blocks(action=list) shows the block names; or pass `path` to export that block directly")
}

pub(crate) fn source_of(set: &ExportSet, block: &str) -> Result<Source, ToolError> {
    let e = set
        .object(EntryKind::Block, block)
        .ok_or_else(|| not_in_set(block))?;
    let bytes = set.read(&e.file)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok(if e.format == "xml" {
        Source::Xml(text)
    } else {
        Source::Text(text, e.language.clone().unwrap_or_default())
    })
}

/// Renders off the async runtime; `Err` keeps the parse message.
async fn render(xml: String) -> Result<RenderedBlock, ToolError> {
    blocking(move || {
        render_block(&xml).map_err(|m| {
            ToolError::new(
                ErrorCode::ValidationFailed,
                format!("the SimaticML of the block could not be rendered: {m}"),
            )
        })
    })
    .await
}

impl Core {
    #[allow(clippy::too_many_arguments)]
    async fn render_source(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        block: Option<&str>,
        path: Option<&ObjectPath>,
        cache: CacheMode,
        continuing: bool,
        extra: &mut Map<String, Value>,
        warnings: &mut Vec<tia_protocol::Warning>,
    ) -> Result<Source, ToolError> {
        if let Some(p) = path {
            let (text, ext) = self.export_text(w, p, ExportFormat::Xml).await?;
            extra.insert(
                "source".into(),
                json!({"from": "export", "path": p.to_string(), "ext": ext}),
            );
            return Ok(Source::Xml(text));
        }
        let block = block.ok_or_else(|| ToolError::validation("pass `block` (name) or `path`"))?;
        let (set, w2) = self.code_set_paged(w, plc, cache, continuing).await?;
        warnings.extend(w2);
        extra.insert("set".into(), set.info());
        source_of(&set, block)
    }

    /// `tia_code(action=render)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn code_render(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        block: Option<&str>,
        path: Option<&ObjectPath>,
        network: Option<u32>,
        cache: CacheMode,
        cursor: Option<String>,
        limit: Option<u32>,
    ) -> ToolResult {
        let mut extra = Map::new();
        let mut warnings = Vec::new();
        let src = self
            .render_source(
                w,
                plc,
                block,
                path,
                cache,
                cursor.is_some(),
                &mut extra,
                &mut warnings,
            )
            .await?;
        let mut out = match src {
            Source::Text(text, language) => {
                // SCL blocks and DBs are in the set as the source TIA generated: returned as is.
                extra.insert("rendered_by".into(), json!("TIA source (GenerateSource)"));
                extra.insert("language".into(), json!(language));
                let lines: Vec<Value> = text.lines().map(|l| json!(l)).collect();
                let p = Page {
                    cursor,
                    limit: Some(limit.unwrap_or(DEFAULT_SOURCE_LINES)),
                };
                let (slice, next) = p
                    .slice(&lines)
                    .map_err(|e| ToolError::validation(e.to_string()))?;
                let page: Vec<&str> = slice.iter().filter_map(Value::as_str).collect();
                extra.insert("text".into(), json!(page.join("\n") + "\n"));
                extra.insert("lines_total".into(), json!(lines.len()));
                if let Some(n) = &next {
                    extra.insert("next_cursor".into(), json!(n));
                }
                let o = ToolOutput::new(Value::Object(extra));
                if next.is_some() {
                    o.hint("more lines: repeat the call with cursor=<next_cursor>")
                } else {
                    o
                }
            }
            Source::Xml(xml) => {
                let r = Arc::new(render(xml).await?);
                extra.insert("rendered_by".into(), json!(RENDERED_BY));
                extra.insert(
                    "format_note".into(),
                    json!(
                        "LAD networks in SIMATIC SD rung syntax (equal to TIA's SD export on the verified pairs, \
                         ADR-0025); STL networks as STL text; SCL as SCL; FBD as tia-mcp's box list. Comment lines \
                         `// Network n [LANG]: title` are added by tia-mcp; titles / comments are resolved texts."
                    ),
                );
                extra.insert("block".into(), block_json(&r));
                extra.insert("header".into(), json!(r.header));
                let selected: Vec<&RenderedNetwork> = match network {
                    Some(n) => {
                        let found = r
                            .networks
                            .iter()
                            .find(|x| x.number == n as usize)
                            .ok_or_else(|| {
                                ToolError::new(
                                    ErrorCode::NotFound,
                                    format!(
                                        "network {n} does not exist (the block has {} networks)",
                                        r.networks.len()
                                    ),
                                )
                            })?;
                        vec![found]
                    }
                    None => r.networks.iter().collect(),
                };
                let items: Vec<Value> = selected.iter().map(|n| network_json(n)).collect();
                let p = Page {
                    cursor,
                    limit: Some(limit.unwrap_or(DEFAULT_NETWORKS)),
                };
                let (slice, next) = p.slice(&items).map_err(|e| {
                    ToolError::validation(e.to_string())
                        .with_hint("pass the next_cursor of the previous page unchanged")
                })?;
                extra.insert("networks".into(), Value::Array(slice.to_vec()));
                extra.insert("total".into(), json!(items.len()));
                let more = next.is_some();
                if let Some(n) = next {
                    extra.insert("next_cursor".into(), json!(n));
                }
                let mut o = ToolOutput::new(Value::Object(extra));
                let unsupported = r.unsupported_total();
                if unsupported > 0 {
                    let first: Vec<String> = r
                        .networks
                        .iter()
                        .flat_map(|n| {
                            n.unsupported
                                .iter()
                                .map(move |u| format!("network {}: {u}", n.number))
                        })
                        .take(3)
                        .collect();
                    o = o.warn(
                        "RENDER_UNSUPPORTED",
                        format!(
                            "{unsupported} construct(s) could not be rendered and are written as /* unsupported: ... */ ({})",
                            first.join("; ")
                        ),
                    );
                }
                let mut unverified: Vec<String> = r
                    .networks
                    .iter()
                    .flat_map(|n| n.unverified_instructions.clone())
                    .collect();
                unverified.sort();
                unverified.dedup();
                if !unverified.is_empty() {
                    o = o.warn(
                        "RENDER_UNVERIFIED_INSTRUCTIONS",
                        format!(
                            "instructions written with their SimaticML name (SD spelling not verified on a real export): {}",
                            unverified.join(", ")
                        ),
                    );
                }
                if more {
                    o = o.hint("more networks: repeat the call with cursor=<next_cursor>, or ask one with network=<n>");
                }
                o
            }
        };
        out.warnings.extend(warnings);
        Ok(out)
    }

    /// `tia_code(action=compare_blocks)`.
    pub(crate) async fn code_compare_blocks(
        &self,
        w: &dyn WorkerConnection,
        plc: &str,
        a: &str,
        b: &str,
        ignore_names: bool,
        cache: CacheMode,
    ) -> ToolResult {
        let (set, warnings) = self.code_set(w, plc, cache).await?;
        let (Source::Xml(xa), Source::Xml(xb)) = (source_of(&set, a)?, source_of(&set, b)?) else {
            return Err(ToolError::new(
                ErrorCode::UnsupportedByApi,
                "compare_blocks compares blocks exported as SimaticML (LAD / FBD / STL, mixed); SCL blocks and DBs \
                 are in the export set as source text",
            )
            .with_hint("for SCL blocks use tia_code(action=diff) or compare their sources"));
        };
        let (ra, rb) = tokio::try_join!(render(xa), render(xb))?;
        let res = blocking(move || Ok(compare_blocks(&ra, &rb, ignore_names))).await?;
        let mut extra = Map::new();
        extra.insert("set".into(), set.info());
        extra.insert("a".into(), json!(a));
        extra.insert("b".into(), json!(b));
        extra.insert("ignore_names".into(), json!(ignore_names));
        extra.insert("rendered_by".into(), json!(RENDERED_BY));
        extra.insert("equal".into(), json!(res.equal));
        extra.insert("networks_a".into(), json!(res.networks_a));
        extra.insert("networks_b".into(), json!(res.networks_b));
        extra.insert(
            "networks_equal".into(),
            json!(res.per_network.iter().filter(|(_, ok)| *ok).count()),
        );
        extra.insert(
            "networks_different".into(),
            json!(
                res.per_network
                    .iter()
                    .filter(|(_, ok)| !ok)
                    .map(|(n, _)| n)
                    .collect::<Vec<_>>()
            ),
        );
        extra.insert("mapping_total".into(), json!(res.mapping.len()));
        extra.insert(
            "mapping".into(),
            Value::Array(
                res.mapping
                    .iter()
                    .take(MAX_MAPPING)
                    .map(|m| json!({"a": m.a, "b": m.b, "count": m.count}))
                    .collect(),
            ),
        );
        extra.insert(
            "differences".into(),
            Value::Array(
                res.differences
                    .iter()
                    .map(|d| json!({"network": d.network, "kind": d.kind, "a": d.a, "b": d.b}))
                    .collect(),
            ),
        );
        let mut o = ToolOutput::new(Value::Object(extra));
        if !res.equal {
            o = o.hint(
                "see `differences` (structure / literal / name_conflict per network); tia_code(action=render, \
                 network=<n>) shows a network of either block",
            );
        }
        o.warnings.extend(warnings);
        Ok(o)
    }
}
