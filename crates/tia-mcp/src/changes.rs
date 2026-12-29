//! "Where it changed" (ADR-0018, section "Where it changed"): the result of every write that
//! changes a block, a data block or a PLC data type carries `changes` — per object the changed
//! networks (number as TIA shows it, title, added / removed / modified / moved, a short readable
//! description), interface / member changes and, for SCL blocks, changed line ranges.
//!
//! Openness cannot position the editor on a network, so this tells the user where to look in the
//! block the server opened (ADR-0018 auto-show, same paths). The analysis is
//! [`tia_analysis::summary`]; this module gets the two versions:
//! - `tia_code(action=patch)` / `tia_code(action=apply)` already hold both texts (no export);
//! - the other writes export the existing targets before the write and every written object after
//!   it (SimaticML; SCL blocks also as SCL source for line ranges), at most
//!   [`MAX_CHANGE_OBJECTS`] objects per write.
//!
//! Never fails the write: whatever cannot be computed is reported as `changes_reason` (nothing at
//! all) or per object as `{block, change: "unknown", reason}`.

use serde_json::{Value, json};
use tia_analysis::SourceFormat;
use tia_analysis::summary::{self, SummaryLimits, Version};
use tia_protocol::methods::rpc;
use tia_protocol::{ExportFormat, ObjectPath, UdtExportFormat, UdtExportParams};
use tia_supervisor::WorkerConnection;

use crate::catalog::ActionSpec;
use crate::code::file_safe;
use crate::core::{Core, rpc_call};
use crate::respond::{ToolError, ToolOutput};
use crate::tools::{BlocksArgs, DbArgs, ToolCall, UdtArgs};

/// Objects summarized per write (exports before and after each).
pub(crate) const MAX_CHANGE_OBJECTS: usize = 5;
/// An export larger than this is not compared (the summary would be too costly).
const MAX_EXPORT_BYTES: usize = 8 * 1024 * 1024;
/// Characters of the readable line in `next_hints`.
const MAX_HINT_CHARS: usize = 600;

/// One exported version of an object.
#[derive(Debug, Clone)]
pub(crate) struct Captured {
    format: SourceFormat,
    text: String,
    scl: Option<String>,
}

impl Captured {
    fn version(&self) -> Version<'_> {
        Version {
            format: self.format,
            text: &self.text,
            scl_source: self.scl.as_deref(),
        }
    }
}

/// State of one target before the write.
#[derive(Debug, Clone)]
enum Before {
    Existing(Captured),
    /// Not there before (the write creates it).
    New,
    /// Unknown: the export failed or was skipped.
    Unknown(String),
}

/// What the server knows before a write that changes blocks.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChangeProbe {
    /// Targets by name (lower case) with their state before the write.
    before: Vec<(String, Before)>,
    /// State of written objects the probe did not name (`overwrite:false`: new).
    others_new: bool,
    /// The SimaticML document of an import (the state after it when TIA cannot export the
    /// imported, not yet compiled block).
    input: Option<String>,
}

/// A target of a write: the expected path and whether it may exist already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub path: String,
    pub may_exist: bool,
}

fn is_udt_path(p: &str) -> bool {
    p.split('/').nth(1) == Some("PLC data types")
}

/// Block / PLC data type paths among the objects a write touched.
pub(crate) fn object_paths(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|p| {
            matches!(p.split('/').nth(1), Some("Program blocks" | "PLC data types"))
                && p.split('/').count() >= 3
        })
        .cloned()
        .collect()
}

fn child(plc: &str, group: Option<&ObjectPath>, system: &str, name: &str) -> String {
    match group {
        Some(g) => format!("{g}/{name}"),
        None => format!("{plc}/{system}/{name}"),
    }
}

/// Names declared by an SCL / DB / UDT source (`FUNCTION_BLOCK "X"`, `TYPE X`, ...), with whether
/// it is a PLC data type.
pub(crate) fn source_units(source: &str) -> Vec<(String, bool)> {
    const KW: &[&str] = &[
        "FUNCTION_BLOCK",
        "FUNCTION",
        "ORGANIZATION_BLOCK",
        "DATA_BLOCK",
        "TYPE",
    ];
    let mut out = Vec::new();
    for line in source.lines() {
        let t = line.trim_start();
        let mut it = t.splitn(2, [' ', '\t']);
        let Some(kw) = it.next() else { continue };
        let Some(k) = KW.iter().find(|k| k.eq_ignore_ascii_case(kw)) else {
            continue;
        };
        let rest = it.next().unwrap_or("").trim_start();
        let name: String = if let Some(q) = rest.strip_prefix('"') {
            q.chars().take_while(|c| *c != '"').collect()
        } else {
            rest.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect()
        };
        if !name.is_empty() {
            out.push((name, *k == "TYPE"));
        }
    }
    out
}

/// Name of the block / type of a SimaticML document.
fn xml_name(doc: &str) -> Option<String> {
    match summary::parse_object(SourceFormat::Xml, doc).ok()? {
        tia_analysis::Unit::Block(b) => Some(b.name),
        tia_analysis::Unit::Udt(u) => Some(u.name),
        tia_analysis::Unit::TagTable(_) => None,
    }
}

impl Core {
    /// The SimaticML document of an import (document text or export of this session).
    fn import_document(&self, call: &ToolCall) -> Option<String> {
        let (ToolCall::Blocks(BlocksArgs::ImportXml {
            document, export_id, ..
        })
        | ToolCall::Db(DbArgs::Import {
            document, export_id, ..
        })
        | ToolCall::Udt(UdtArgs::Import {
            document, export_id, ..
        })) = call
        else {
            return None;
        };
        match (document, export_id) {
            (Some(d), _) => Some(d.clone()),
            (None, Some(id)) => std::fs::read_to_string(self.exports.get(id).ok()?.path).ok(),
            _ => None,
        }
    }

    /// Targets of a block-changing write and whether objects not named are new. `None`: the call
    /// changes no block (or is a dry run).
    pub(crate) fn change_targets(&self, call: &ToolCall) -> Option<(Vec<Target>, bool)> {
        let doc_of = |_: &Option<String>, _: &Option<String>| self.import_document(call);
        let xml_target = |plc: &str, group: &Option<ObjectPath>, sys: &str, doc: Option<String>, ow: bool| {
            let t: Vec<Target> = doc
                .as_deref()
                .and_then(xml_name)
                .map(|n| Target {
                    path: child(plc, group.as_ref(), sys, &n),
                    may_exist: ow,
                })
                .into_iter()
                .collect();
            Some((t, !ow))
        };
        let src_targets = |plc: &str, group: &Option<ObjectPath>, source: &str, ow: bool| {
            let t = source_units(source)
                .into_iter()
                .map(|(n, udt)| Target {
                    path: child(
                        plc,
                        group.as_ref(),
                        if udt { "PLC data types" } else { "Program blocks" },
                        &n,
                    ),
                    may_exist: ow,
                })
                .collect();
            Some((t, !ow))
        };
        match call {
            ToolCall::Blocks(BlocksArgs::ImportSd {
                plc,
                group,
                name,
                overwrite,
                dry_run: false,
                ..
            }) => Some((
                vec![Target {
                    path: child(plc, group.as_ref(), "Program blocks", name),
                    may_exist: *overwrite,
                }],
                !*overwrite,
            )),
            ToolCall::Blocks(BlocksArgs::ImportXml {
                plc,
                group,
                document,
                export_id,
                overwrite,
                dry_run: false,
                ..
            })
            | ToolCall::Db(DbArgs::Import {
                plc,
                group,
                document,
                export_id,
                overwrite,
                dry_run: false,
                ..
            }) => xml_target(
                plc,
                group,
                "Program blocks",
                doc_of(document, export_id),
                *overwrite,
            ),
            ToolCall::Udt(UdtArgs::Import {
                plc,
                group,
                document,
                export_id,
                overwrite,
                dry_run: false,
            }) => xml_target(
                plc,
                group,
                "PLC data types",
                doc_of(document, export_id),
                *overwrite,
            ),
            ToolCall::Blocks(BlocksArgs::CreateFromSource {
                plc,
                source,
                group,
                overwrite,
                dry_run: false,
                ..
            })
            | ToolCall::Udt(UdtArgs::Create {
                plc,
                source,
                group,
                overwrite,
                dry_run: false,
            })
            | ToolCall::Db(DbArgs::CreateGlobal {
                plc,
                source,
                group,
                overwrite,
                dry_run: false,
            }) => src_targets(plc, group, source, *overwrite),
            ToolCall::Db(DbArgs::CreateInstance {
                plc,
                name,
                group,
                dry_run: false,
                ..
            }) => Some((
                vec![Target {
                    path: child(plc, group.as_ref(), "Program blocks", name),
                    may_exist: false,
                }],
                true,
            )),
            ToolCall::Db(DbArgs::SetStartValues {
                path, dry_run: false, ..
            }) => Some((
                vec![Target {
                    path: path.to_string(),
                    may_exist: true,
                }],
                false,
            )),
            _ => None,
        }
    }

    /// Before a block-changing write: export the targets that may exist (at most
    /// [`MAX_CHANGE_OBJECTS`]). Never fails.
    pub(crate) async fn changes_before(
        &self,
        w: &dyn WorkerConnection,
        call: &ToolCall,
    ) -> Option<ChangeProbe> {
        let (targets, others_new) = self.change_targets(call)?;
        let mut probe = ChangeProbe {
            before: Vec::new(),
            others_new,
            input: self.import_document(call),
        };
        for (i, t) in targets.iter().enumerate() {
            let name = t.path.rsplit('/').next().unwrap_or(&t.path).to_lowercase();
            let state = if !t.may_exist {
                Before::New
            } else if i >= MAX_CHANGE_OBJECTS {
                Before::Unknown(format!(
                    "not exported before the write (more than {MAX_CHANGE_OBJECTS} objects)"
                ))
            } else {
                match self.capture(w, &t.path).await {
                    Ok(c) => Before::Existing(c),
                    Err(e) if e.code == tia_protocol::ErrorCode::NotFound => Before::New,
                    Err(e) => Before::Unknown(format!(
                        "export before the write failed ({:?}: {})",
                        e.code,
                        crate::core::truncate(&e.message, 200)
                    )),
                }
            };
            probe.before.push((name, state));
        }
        Some(probe)
    }

    /// Export one block / PLC data type: SimaticML, plus SCL source for SCL blocks (or SCL source
    /// alone when the SimaticML cannot be read).
    async fn capture(&self, w: &dyn WorkerConnection, path: &str) -> Result<Captured, ToolError> {
        let p = ObjectPath::parse(path).map_err(|e| ToolError::validation(e.to_string()))?;
        let udt = is_udt_path(path);
        let xml = self.export_any(w, &p, udt, false).await?;
        let check = |t: &str| -> Result<(), ToolError> {
            if t.len() > MAX_EXPORT_BYTES {
                return Err(ToolError::validation(format!(
                    "the export is larger than {} MiB",
                    MAX_EXPORT_BYTES / 1024 / 1024
                )));
            }
            Ok(())
        };
        check(&xml)?;
        match summary::parse_object(SourceFormat::Xml, &xml) {
            Ok(tia_analysis::Unit::Block(b)) if b.language.eq_ignore_ascii_case("SCL") => {
                let scl = self
                    .export_any(w, &p, false, true)
                    .await
                    .ok()
                    .filter(|s| s.len() <= MAX_EXPORT_BYTES);
                Ok(Captured {
                    format: SourceFormat::Xml,
                    text: xml,
                    scl,
                })
            }
            Ok(_) => Ok(Captured {
                format: SourceFormat::Xml,
                text: xml,
                scl: None,
            }),
            Err(_) => {
                let scl = self.export_any(w, &p, udt, true).await?;
                check(&scl)?;
                summary::parse_object(SourceFormat::Scl, &scl).map_err(|e| {
                    ToolError::validation(format!(
                        "neither the SimaticML nor the SCL source export can be read: {e}"
                    ))
                })?;
                Ok(Captured {
                    format: SourceFormat::Scl,
                    scl: Some(scl.clone()),
                    text: scl,
                })
            }
        }
    }

    async fn export_any(
        &self,
        w: &dyn WorkerConnection,
        p: &ObjectPath,
        udt: bool,
        source: bool,
    ) -> Result<String, ToolError> {
        if !udt {
            let f = if source {
                ExportFormat::SclSource
            } else {
                ExportFormat::Xml
            };
            return Ok(self.export_text(w, p, f).await?.0);
        }
        let r = rpc_call::<rpc::UdtExport>(
            w,
            &UdtExportParams {
                path: p.clone(),
                format: if source {
                    UdtExportFormat::SclSource
                } else {
                    UdtExportFormat::Xml
                },
            },
        )
        .await?;
        let tmp = self
            .code_root()
            .join("tmp")
            .join(format!("changes-{}", file_safe(&r.export_id)));
        let bytes = self.take_export(&r, &tmp)?;
        let _ = std::fs::remove_file(&tmp);
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// After a successful block-changing write: export the written objects and attach `changes`
    /// (or `changes_reason`). Never fails the write.
    pub(crate) async fn attach_changes(
        &self,
        w: &dyn WorkerConnection,
        probe: Option<ChangeProbe>,
        row: &ActionSpec,
        args: &Value,
        out: &mut ToolOutput,
    ) {
        let Some(probe) = probe else { return };
        if !out.data.is_object() {
            return;
        }
        if out.data.get("changed").and_then(Value::as_bool) == Some(false) {
            out.data["changes_reason"] = json!("the write reported no change");
            return;
        }
        let paths = object_paths(&crate::editor::touched_paths(row, args, &out.data));
        if paths.is_empty() {
            out.data["changes_reason"] = json!("the write result names no block or PLC data type");
            return;
        }
        let mut entries = Vec::new();
        for p in paths.iter().take(MAX_CHANGE_OBJECTS) {
            let name = p.rsplit('/').next().unwrap_or(p).to_lowercase();
            let before = probe
                .before
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, b)| b.clone());
            let before = before.unwrap_or(if probe.others_new {
                Before::New
            } else {
                Before::Unknown("the state before the write is not known".into())
            });
            // A SimaticML import is not compiled by TIA, and TIA exports only consistent blocks:
            // the imported document is then the state after the write (TIA keeps its compile
            // units in document order, docs/verified-facts.md).
            let after = match self.capture(w, p).await {
                Err(e) if crate::code_write::is_inconsistent(&e) && probe.input.is_some() => {
                    let doc = probe.input.clone().unwrap_or_default();
                    match xml_name(&doc) {
                        Some(n) if n.to_lowercase() == name => Ok(Captured {
                            format: SourceFormat::Xml,
                            text: doc,
                            scl: None,
                        }),
                        _ => Err(e),
                    }
                }
                r => r,
            };
            let entry = match (before, after) {
                (_, Err(e)) => unknown(
                    p,
                    &format!(
                        "export after the write failed ({:?}: {})",
                        e.code,
                        crate::core::truncate(&e.message, 200)
                    ),
                ),
                (Before::Unknown(why), Ok(_)) => unknown(p, &why),
                (Before::New, Ok(a)) => summarize_value(p, None, &a),
                (Before::Existing(b), Ok(a)) => summarize_value(p, Some(&b), &a),
            };
            entries.push(entry);
        }
        attach(out, entries, paths.len().saturating_sub(MAX_CHANGE_OBJECTS));
    }
}

fn unknown(path: &str, why: &str) -> Value {
    json!({"block": path, "change": "unknown", "reason": why})
}

fn summarize_value(path: &str, before: Option<&Captured>, after: &Captured) -> Value {
    // Compare in the same format: SCL-only captures (no readable SimaticML) on one side only.
    let before_v = before.map(Captured::version);
    let before_v = match (before_v, after.format) {
        (Some(b), f) if b.format != f => {
            return unknown(
                path,
                "the versions before and after the write were exported in different formats",
            );
        }
        (b, _) => b,
    };
    match summary::summarize(path, before_v, after.version(), &SummaryLimits::default()) {
        Ok(s) => serde_json::to_value(s).unwrap_or_else(|e| unknown(path, &e.to_string())),
        Err(e) => unknown(path, &format!("the exports cannot be compared: {e}")),
    }
}

/// Summary of two texts already held by the caller (patch, apply). `scl` marks SCL sources.
pub(crate) fn summarize_texts(path: &str, before: Option<&str>, after: &str, scl: bool) -> Value {
    let v = |t: &'_ str| -> Captured {
        Captured {
            format: if scl { SourceFormat::Scl } else { SourceFormat::Xml },
            text: t.to_owned(),
            scl: scl.then(|| t.to_owned()),
        }
    };
    let b = before.map(v);
    summarize_value(path, b.as_ref(), &v(after))
}

/// Put `changes` (and the readable line) into a write result. `omitted`: objects beyond the bound.
pub(crate) fn attach(out: &mut ToolOutput, entries: Vec<Value>, omitted: usize) {
    if entries.is_empty() {
        out.data["changes_reason"] = json!("no block or PLC data type to compare");
        return;
    }
    let lines: Vec<String> = entries
        .iter()
        .map(|e| match e.get("summary").and_then(Value::as_str) {
            Some(s) => s.to_owned(),
            None => format!(
                "{}: changes not available ({})",
                e["block"].as_str().unwrap_or("?"),
                e["reason"].as_str().unwrap_or("unknown")
            ),
        })
        .collect();
    let mut text = lines.join(" | ");
    if omitted > 0 {
        text.push_str(&format!(" | {omitted} more object(s) not summarized"));
    }
    let truncated = omitted > 0 || entries.iter().any(|e| e["truncated"].as_bool() == Some(true));
    out.data["changes"] = json!({
        "blocks": entries,
        "omitted": omitted,
        "truncated": truncated,
        "summary": crate::core::truncate(&text, MAX_HINT_CHARS),
    });
    out.next_hints.insert(
        0,
        format!(
            "where it changed: {}",
            crate::core::truncate(&text, MAX_HINT_CHARS)
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_units_names_and_kinds() {
        let src = "TYPE \"UDT_A\"\nVERSION : 0.1\n STRUCT\n a : Bool;\n END_STRUCT;\nEND_TYPE\n\nFUNCTION_BLOCK FB_X\nBEGIN\nEND_FUNCTION_BLOCK\nDATA_BLOCK \"DB 1\"\nBEGIN\nEND_DATA_BLOCK\n";
        assert_eq!(
            source_units(src),
            vec![
                ("UDT_A".into(), true),
                ("FB_X".into(), false),
                ("DB 1".into(), false)
            ]
        );
        assert!(source_units("END_FUNCTION\nEND_TYPE\n").is_empty());
    }

    #[test]
    fn object_paths_keep_blocks_and_types_only() {
        let v = vec![
            "PLC_1/Program blocks/B".to_owned(),
            "PLC_1/PLC data types/U".to_owned(),
            "PLC_1/PLC tags/T".to_owned(),
            "Devices/D".to_owned(),
        ];
        assert_eq!(
            object_paths(&v),
            ["PLC_1/Program blocks/B", "PLC_1/PLC data types/U"]
        );
    }

    #[test]
    fn attach_writes_changes_and_a_hint() {
        let mut out = ToolOutput::new(json!({"changed": true}));
        let x = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/golden/lad/01_contact_coil.xml"
        ))
        .unwrap();
        let e = summarize_texts("PLC_1/Program blocks/B", None, &x, false);
        attach(&mut out, vec![e, unknown("PLC_1/Program blocks/C", "why")], 2);
        let c = &out.data["changes"];
        assert_eq!(c["omitted"], 2);
        assert_eq!(c["truncated"], true);
        assert_eq!(c["blocks"][0]["change"], "created");
        assert_eq!(c["blocks"][1]["change"], "unknown");
        assert!(
            out.next_hints[0].starts_with("where it changed: B: created (1 network)"),
            "{:?}",
            out.next_hints
        );
        let mut out = ToolOutput::new(json!({}));
        attach(&mut out, Vec::new(), 0);
        assert!(out.data["changes_reason"].is_string());
    }
}
