//! `tia_blocks(action=export_simatic_sd)` on top of `blocks.export`:
//!
//! - **Texts**: SIMATIC SD keeps titles and comments out of the `.s7dcl` (its pragmas hold text ids
//!   `MLC_...`) and writes the texts into a `.s7res` (YAML) next to it; the worker then packs both
//!   into a `.s7dcl.zip`. The result resolves them (`texts`, `block_texts`, `network_texts`,
//!   bounded) and says where they are, so a client does not conclude that titles are missing
//!   (parsers: [`tia_ir::sd::texts`], [`tia_ir::zip`]).
//! - **Fallback**: when TIA refuses the SD export of a block (STL / GRAPH, blocks migrated from
//!   older versions: "Error when calling method 'ExportAsDocuments'", docs/verified-facts.md) the
//!   block is exported as SimaticML instead, with warning [`SD_FALLBACK_XML`] and the reason. A
//!   timeout is not retried: the Openness call cannot be cancelled and still occupies TIA (soft
//!   timeout, ADR-0019); the error then names `export_xml` as the way out.

use serde_json::{Map, Value, json};
use tia_ir::sd::texts::{MlText, parse_s7res, text_refs};
use tia_protocol::methods::rpc;
use tia_protocol::{BlockExportParams, ErrorCode, ExportFormat, ObjectPath};
use tia_supervisor::WorkerConnection;

use crate::core::{Core, rpc_call};
use crate::respond::{ToolError, ToolOutput, ToolResult};

/// Warning code of an SD export answered with SimaticML.
pub(crate) const SD_FALLBACK_XML: &str = "SD_FALLBACK_XML";
/// Texts listed in `texts` (ids beyond are counted in `texts_omitted`).
const MAX_TEXTS: usize = 200;
/// Characters of one text.
const MAX_TEXT_CHARS: usize = 500;
/// Networks listed in `network_texts`.
const MAX_NETWORKS: usize = 200;

/// Errors of the SD export that are answered with a SimaticML export: TIA (or the worker for the
/// languages SD does not cover) refused this block. Not: SD missing on this TIA version
/// (`UNSUPPORTED_ON_VERSION`, V19), missing objects, connection / project state, dialogs, approval
/// prompts, timeouts (the call still runs in TIA).
pub(crate) fn falls_back(e: &ToolError) -> bool {
    matches!(e.code, ErrorCode::UnsupportedByApi | ErrorCode::OpennessException)
}

/// Hint added to a TIMEOUT of an SD export.
pub(crate) const SD_TIMEOUT_HINT: &str = "SIMATIC SD export can hang indefinitely on some blocks of \
     projects migrated from older TIA versions (docs/verified-facts.md); once the session is ready \
     again, export this block with action=export_xml";

/// The reason line of a fallback (`CODE: message`).
pub(crate) fn fallback_reason(e: &ToolError) -> String {
    format!("{}: {}", e.code.as_str(), crate::core::truncate(&e.message, 300))
}

fn clip(s: &str) -> String {
    if s.chars().count() <= MAX_TEXT_CHARS {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(MAX_TEXT_CHARS).collect();
        t.push('…');
        t
    }
}

fn culture_map(t: &MlText) -> Value {
    Value::Object(
        t.texts
            .iter()
            .map(|(c, s)| (c.clone(), Value::String(clip(s))))
            .collect(),
    )
}

/// What an SD export file holds: `(document text, resources text, entry names)`.
pub(crate) fn split_export(
    bytes: &[u8],
    media_type: &str,
) -> Result<(String, Option<String>, Vec<String>), String> {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    if media_type != "application/zip" {
        return Ok((text(bytes), None, Vec::new()));
    }
    let entries = tia_ir::zip::read_zip(bytes)?;
    let names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
    let pick = |ext: &str| {
        entries
            .iter()
            .find(|e| e.name.to_ascii_lowercase().ends_with(ext))
            .map(|e| text(&e.data))
    };
    let doc = pick(".s7dcl").ok_or("the SD export holds no .s7dcl document")?;
    Ok((doc, pick(".s7res"), names))
}

/// Fields describing the texts of an SD export (merged into the tool result) and the hint line.
pub(crate) fn describe(bytes: &[u8], media_type: &str) -> (Map<String, Value>, String) {
    let mut out = Map::new();
    let (doc, res, names) = match split_export(bytes, media_type) {
        Ok(x) => x,
        Err(e) => {
            out.insert("texts_in".into(), json!("unknown"));
            out.insert("texts_error".into(), json!(e));
            return (
                out,
                "titles and comments of SIMATIC SD are text ids (MLC_...) whose texts are in the \
                 .s7res of the export; this export could not be read to resolve them"
                    .into(),
            );
        }
    };
    if !names.is_empty() {
        out.insert("files".into(), json!(names));
    }
    let refs = text_refs(&doc);
    let used = refs.block_title.is_some()
        || refs.block_comment.is_some()
        || refs
            .networks
            .iter()
            .any(|n| n.title.is_some() || n.comment.is_some());
    let (texts, parse_error) = match res.as_deref().map(parse_s7res) {
        Some(Ok(t)) => (t, None),
        Some(Err(e)) => (Vec::new(), Some(e)),
        None => (Vec::new(), None),
    };
    let find = |id: &Option<String>| -> Option<Value> {
        let id = id.as_ref()?;
        Some(match texts.iter().find(|t| &t.id == id) {
            Some(t) => culture_map(t),
            None => json!({ "unresolved_id": id }),
        })
    };
    let mut map = Map::new();
    for t in texts.iter().take(MAX_TEXTS) {
        map.insert(t.id.clone(), culture_map(t));
    }
    let omitted = texts.len().saturating_sub(MAX_TEXTS);
    let mut block = Map::new();
    if let Some(v) = find(&refs.block_title) {
        block.insert("title".into(), v);
    }
    if let Some(v) = find(&refs.block_comment) {
        block.insert("comment".into(), v);
    }
    let networks: Vec<Value> = refs
        .networks
        .iter()
        .filter(|n| n.title.is_some() || n.comment.is_some())
        .take(MAX_NETWORKS)
        .map(|n| {
            let mut o = Map::new();
            o.insert("number".into(), json!(n.number));
            if let Some(v) = find(&n.title) {
                o.insert("title".into(), v);
            }
            if let Some(v) = find(&n.comment) {
                o.insert("comment".into(), v);
            }
            Value::Object(o)
        })
        .collect();
    let with_texts = refs
        .networks
        .iter()
        .filter(|n| n.title.is_some() || n.comment.is_some())
        .count();
    let source = if res.is_some() { "s7res" } else { "none" };
    out.insert("texts_in".into(), json!(source));
    out.insert("texts".into(), Value::Object(map));
    if omitted > 0 {
        out.insert("texts_omitted".into(), json!(omitted));
    }
    out.insert("block_texts".into(), Value::Object(block));
    out.insert("network_texts".into(), json!(networks));
    if with_texts > MAX_NETWORKS {
        out.insert("network_texts_omitted".into(), json!(with_texts - MAX_NETWORKS));
    }
    if let Some(e) = &parse_error {
        out.insert("texts_error".into(), json!(e));
    }
    let hint = match (res.is_some(), used) {
        (true, _) => format!(
            "SIMATIC SD keeps titles and comments out of the .s7dcl: its S7_BlockTitle / \
             S7_BlockComment / S7_NetworkTitle / S7_NetworkComment pragmas hold text ids (MLC_...) \
             whose texts are in the .s7res packed in the same zip; they are resolved in \
             data.block_texts / data.network_texts ({} text(s) in data.texts), not missing; use \
             these instead of parsing the .s7res yourself (text ids are case-sensitive: MLC_37u \
             and MLC_37U are two different texts)",
            texts.len()
        ),
        (false, true) => "the .s7dcl names text ids (MLC_...) but TIA wrote no .s7res: their texts \
                          could not be resolved"
            .into(),
        (false, false) => "the block has no titles or comments in this export (TIA writes a .s7res \
                           with the texts only when there are some)"
            .into(),
    };
    (out, hint)
}

/// SD exports larger than this are returned without resolving their texts.
const MAX_DESCRIBE_BYTES: u64 = 16 * 1024 * 1024;

impl Core {
    /// `tia_blocks(action=export_simatic_sd)`: SD export with resolved texts, SimaticML when TIA
    /// refuses SD for this block.
    pub(crate) async fn export_simatic_sd(&self, w: &dyn WorkerConnection, path: ObjectPath) -> ToolResult {
        let call = |format: ExportFormat| {
            let path = path.clone();
            async move { rpc_call::<rpc::BlocksExport>(w, &BlockExportParams { path, format }).await }
        };
        let base = |entry: &crate::exports::ExportEntry, format: ExportFormat| {
            json!({
                "object": path,
                "format": format,
                "export_id": entry.export_id,
                "uri": entry.uri,
                "bytes": entry.bytes,
                "sha256": entry.sha256,
                "media_type": entry.media_type,
            })
        };
        let read_hint = |entry: &crate::exports::ExportEntry| {
            format!(
                "read it with resources/read {} or tia_exports(action=read, export_id=\"{}\")",
                entry.uri, entry.export_id
            )
        };
        match call(ExportFormat::SimaticSd).await {
            Ok(r) => {
                let entry = self.exports.register_worker_ref(&r)?;
                let mut data = base(&entry, ExportFormat::SimaticSd);
                let mut out_hint = None;
                if entry.bytes <= MAX_DESCRIBE_BYTES
                    && let Ok(bytes) = std::fs::read(&entry.path)
                {
                    let (fields, hint) = describe(&bytes, &entry.media_type);
                    if let Some(o) = data.as_object_mut() {
                        o.extend(fields);
                    }
                    out_hint = Some(hint);
                }
                let mut out = ToolOutput::new(data);
                if let Some(h) = out_hint {
                    out = out.hint(h);
                }
                Ok(out.hint(read_hint(&entry)))
            }
            Err(e) if falls_back(&e) => {
                let reason = fallback_reason(&e);
                let r = match call(ExportFormat::Xml).await {
                    Ok(r) => r,
                    Err(x) => {
                        let mut e = e;
                        e.hint = Some(format!(
                            "the SimaticML export tried instead failed too: {}",
                            fallback_reason(&x)
                        ));
                        return Err(e);
                    }
                };
                let entry = self.exports.register_worker_ref(&r)?;
                let mut data = base(&entry, ExportFormat::Xml);
                data["requested_format"] = json!(ExportFormat::SimaticSd);
                data["fallback"] = json!({ "code": SD_FALLBACK_XML, "reason": reason });
                Ok(ToolOutput::new(data)
                    .warn(
                        SD_FALLBACK_XML,
                        format!(
                            "TIA refused the SIMATIC SD export of `{path}`, exported as SimaticML XML instead ({reason})"
                        ),
                    )
                    .hint(read_hint(&entry)))
            }
            Err(e) if e.code == ErrorCode::Timeout => {
                let hint = match &e.hint {
                    Some(h) => format!("{h}; {SD_TIMEOUT_HINT}"),
                    None => SD_TIMEOUT_HINT.to_owned(),
                };
                Err(e.with_hint(hint))
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/../../tests/golden/sd/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[test]
    fn real_zip_texts_are_resolved() {
        let (d, hint) = describe(&golden("T3P_Texts.s7dcl.zip"), "application/zip");
        assert_eq!(d["texts_in"], "s7res");
        assert_eq!(d["block_texts"]["title"]["en-US"], "Block title: with colon");
        assert_eq!(
            d["block_texts"]["comment"]["en-US"],
            "line one\nline two \"quoted\" - key: value & more"
        );
        assert_eq!(
            d["network_texts"],
            json!([
                {"number": 1, "title": {"en-US": "Start condition"}, "comment": {"en-US": "Synthetic comment one"}},
                {"number": 2, "title": {"en-US": "Second network"}}
            ])
        );
        assert_eq!(d["texts"]["MLC_4GV"]["en-US"], "Second network");
        assert_eq!(d["files"].as_array().unwrap().len(), 2);
        assert!(hint.contains(".s7res"), "{hint}");
    }

    #[test]
    fn single_document_without_texts() {
        let (d, hint) = describe(&golden("T3P_Texts.s7dcl"), "text/plain");
        // The ids are there but no .s7res came with this file.
        assert_eq!(d["texts_in"], "none");
        assert_eq!(d["block_texts"]["title"]["unresolved_id"], "MLC_3GR");
        assert!(hint.contains("no .s7res"), "{hint}");
        let (d, hint) = describe(b"FUNCTION \"F\" : Void\nEND_FUNCTION\n", "text/plain");
        assert_eq!(d["network_texts"], json!([]));
        assert!(hint.contains("no titles or comments"), "{hint}");
        let (d, _) = describe(b"garbage", "application/zip");
        assert_eq!(d["texts_in"], "unknown");
    }

    #[test]
    fn fallback_only_for_refusals() {
        for (c, yes) in [
            (ErrorCode::UnsupportedByApi, true),
            (ErrorCode::OpennessException, true),
            (ErrorCode::UnsupportedOnVersion, false),
            (ErrorCode::NotFound, false),
            (ErrorCode::Timeout, false),
            (ErrorCode::TiaDialogBlocked, false),
            (ErrorCode::NotConnected, false),
            // ADR-0026: SimaticML is refused online too.
            (ErrorCode::PlcOnline, false),
        ] {
            assert_eq!(falls_back(&ToolError::new(c, "x")), yes, "{c:?}");
        }
    }
}
