//! Whole-PLC reads over the export set (ADR-0014 amendment 2026-12-15 b), for PLCs with several identical
//! machine lines:
//!
//! * `tia_code(action=compare_twins)`: pairs every block whose name holds a line token with its twin
//!   (same name with the twin line's token), normalizes both sides (line token → one placeholder in every
//!   name, declared address / number offsets) and compares them strictly with `tia_ir::render`
//!   (`compare_blocks_with` for SimaticML blocks, `compare_texts` for SCL / DB sources). Only real
//!   differences are reported, per pair and network.
//! * `tia_code(action=render_many)`: readable text of many blocks written to files in the session's export
//!   folder (one per block and / or one combined file, plus `index.json`).
//!
//! Both run on the blocking pool (rayon over the blocks), never on the Openness thread; the set files are
//! only read.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use rayon::prelude::*;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tia_analysis::lines::{Address, glob_match, has_token, replace_token};
use tia_ir::render::{
    CompareOptions, CompareResult, RENDERED_BY, compare_blocks_with, compare_texts, render_block,
};
use tia_protocol::{ErrorCode, Page};
use tia_supervisor::WorkerConnection;

use crate::code::{EntryKind, ExportSet, ManifestEntry, file_safe};
use crate::code_render::{Source, blocking, source_of};
use crate::core::Core;
use crate::respond::{ToolError, ToolOutput, ToolResult};
use crate::tools::{CodeArgs, RenderLayout};

/// Placeholder that replaces the line token of both sides.
const LINE: &str = "<line>";
/// Default differences listed per pair.
const DEFAULT_DIFFS: u32 = 20;
/// Most differences listed per pair.
const MAX_DIFFS: u32 = 200;
/// Unpaired names listed at most.
const MAX_UNPAIRED: usize = 50;
/// Default pairs per page.
const DEFAULT_PAIRS: u32 = 50;
/// Default files per page of render_many.
const DEFAULT_FILES: u32 = 100;

/// Declared normalization of a twin pair.
#[derive(Debug, Clone, Default)]
pub(crate) struct Offsets {
    /// Byte offset per area letter (`I`, `Q`, `M`).
    pub address: BTreeMap<char, i64>,
    /// Integer literal offset.
    pub literal: Option<i64>,
}

impl Offsets {
    pub(crate) fn parse(
        address: Option<&BTreeMap<String, i64>>,
        literal: Option<i64>,
    ) -> Result<Self, ToolError> {
        let mut out = Self {
            literal,
            ..Self::default()
        };
        for (k, v) in address.into_iter().flatten() {
            let c = match k.trim().trim_start_matches('%').to_ascii_uppercase().as_str() {
                "I" | "E" => 'I',
                "Q" | "A" => 'Q',
                "M" => 'M',
                _ => {
                    return Err(ToolError::validation(format!(
                        "address_offsets: `{k}` is not an area (I, Q or M)"
                    )));
                }
            };
            out.address.insert(c, *v);
        }
        Ok(out)
    }

    /// `x` (reference) and `y` (twin), lower case, count as equal under the declared offsets.
    pub(crate) fn literals_equal(&self, x: &str, y: &str) -> bool {
        if let (Some(a), Some(b)) = (Address::parse(x), Address::parse(y)) {
            let off = self.address.get(&a.area.letter()).copied().unwrap_or(0);
            return off != 0
                && a.size == b.size
                && a.shifted(off).is_some_and(|s| s.byte == b.byte && s.bit == b.bit);
        }
        let Some(off) = self.literal.filter(|o| *o != 0) else {
            return false;
        };
        let split = |t: &str| match t.rsplit_once('#') {
            Some((p, n)) => (p.to_string(), n.to_string()),
            None => (String::new(), t.to_string()),
        };
        let ((pa, na), (pb, nb)) = (split(x), split(y));
        pa == pb
            && matches!((na.parse::<i64>(), nb.parse::<i64>()), (Ok(p), Ok(q)) if q.checked_sub(p) == Some(off))
    }
}

/// Reference block → twin name, for one `(from, to)` token pair over the block names of a set.
pub(crate) fn pair_twins<'n>(
    names: &[&'n str],
    from: &str,
    to: &str,
    pattern: Option<&str>,
) -> (Vec<(&'n str, &'n str)>, Vec<&'n str>, Vec<&'n str>) {
    let by_lower: BTreeMap<String, &str> = names.iter().map(|n| (n.to_lowercase(), *n)).collect();
    let mut pairs = Vec::new();
    let mut unpaired_a = Vec::new();
    let mut matched_b: BTreeSet<&str> = BTreeSet::new();
    for &n in names {
        if !has_token(n, from) || pattern.is_some_and(|p| !glob_match(p, n)) {
            continue;
        }
        match by_lower.get(&replace_token(n, from, to).to_lowercase()) {
            Some(&b) if b != n => {
                pairs.push((n, b));
                matched_b.insert(b);
            }
            _ => unpaired_a.push(n),
        }
    }
    let unpaired_b = names
        .iter()
        .copied()
        .filter(|n| has_token(n, to) && !matched_b.contains(n))
        .filter(|n| pattern.is_none_or(|p| glob_match(p, &replace_token(n, to, from))))
        .collect();
    (pairs, unpaired_a, unpaired_b)
}

/// Comparison of one pair.
struct PairResult {
    a: String,
    b: String,
    from: String,
    to: String,
    format: &'static str,
    outcome: Result<CompareResult, String>,
}

impl PairResult {
    fn equal(&self) -> bool {
        self.outcome.as_ref().is_ok_and(|r| r.equal)
    }

    fn json(&self, max_diffs: usize) -> Value {
        let mut o = json!({"a": self.a, "b": self.b, "lines": [self.from, self.to], "format": self.format});
        match &self.outcome {
            Err(e) => {
                o["equal"] = json!(false);
                o["error"] = json!(e);
            }
            Ok(r) => {
                o["equal"] = json!(r.equal);
                let unit = if self.format == "source" {
                    "lines"
                } else {
                    "networks"
                };
                o[format!("{unit}_a")] = json!(r.networks_a);
                o[format!("{unit}_b")] = json!(r.networks_b);
                o[format!("{unit}_different")] = json!(
                    r.per_network
                        .iter()
                        .filter(|p| !p.1)
                        .map(|p| p.0)
                        .collect::<Vec<_>>()
                );
                o["differences_total"] = json!(r.differences.len());
                o["differences"] = Value::Array(
                    r.differences
                        .iter()
                        .take(max_diffs)
                        .map(|d| {
                            let mut x = json!({"kind": d.kind, "a": d.a, "b": d.b});
                            if d.network > 0 {
                                x[if self.format == "source" {
                                    "line"
                                } else {
                                    "network"
                                }] = json!(d.network);
                            }
                            x
                        })
                        .collect(),
                );
            }
        }
        o
    }
}

fn compare_pair(set: &ExportSet, a: &str, b: &str, from: &str, to: &str, off: &Offsets) -> PairResult {
    let na = |n: &str| replace_token(n, from, LINE);
    let nb = |n: &str| replace_token(n, to, LINE);
    let lit = |x: &str, y: &str| off.literals_equal(x, y);
    let opts = CompareOptions {
        ignore_names: false,
        name_a: Some(&na),
        name_b: Some(&nb),
        literals_equal: Some(&lit),
        align: true,
    };
    let mut r = PairResult {
        a: a.into(),
        b: b.into(),
        from: from.into(),
        to: to.into(),
        format: "rendered",
        outcome: Err(String::new()),
    };
    r.outcome = match (source_of(set, a), source_of(set, b)) {
        (Ok(Source::Xml(xa)), Ok(Source::Xml(xb))) => match (render_block(&xa), render_block(&xb)) {
            (Ok(ra), Ok(rb)) => Ok(compare_blocks_with(&ra, &rb, &opts)),
            (Err(e), _) | (_, Err(e)) => Err(format!("render failed: {e}")),
        },
        (Ok(Source::Text(ta, _)), Ok(Source::Text(tb, _))) => {
            r.format = "source";
            Ok(compare_texts(&ta, &tb, &opts))
        }
        (Ok(sa), Ok(_)) => {
            r.format = "mixed";
            let (x, y) = if matches!(sa, Source::Xml(_)) {
                ("SimaticML (LAD / FBD / STL)", "source (SCL / DB)")
            } else {
                ("source (SCL / DB)", "SimaticML (LAD / FBD / STL)")
            };
            Err(format!(
                "{a} is exported as {x}, {b} as {y}: the twins are written in different languages"
            ))
        }
        (Err(e), _) | (_, Err(e)) => Err(e.message),
    };
    r
}

fn block_group(path: &tia_protocol::ObjectPath) -> String {
    let s = path.segments();
    if s.len() < 2 {
        return String::new();
    }
    let inner = &s[1..s.len() - 1];
    let inner = match inner.first() {
        Some(f) if f.eq_ignore_ascii_case("Program blocks") => &inner[1..],
        _ => inner,
    };
    inner.join("/")
}

fn in_folder(entry: &ManifestEntry, plc: &str, folder: &str) -> bool {
    let mut f = folder.trim().trim_matches('/').replace('\\', "/");
    for prefix in [format!("{plc}/"), "Program blocks/".to_string()] {
        if f.len() >= prefix.len() && f[..prefix.len()].eq_ignore_ascii_case(&prefix) {
            f = f[prefix.len()..].to_string();
        }
    }
    if f.eq_ignore_ascii_case("Program blocks") || f.is_empty() {
        return true;
    }
    let g = block_group(&entry.path).to_lowercase();
    let f = f.to_lowercase();
    g == f || g.starts_with(&format!("{f}/"))
}

/// One rendered file of render_many.
struct Rendered {
    name: String,
    path: String,
    kind: Option<String>,
    language: Option<String>,
    format: &'static str,
    text: Result<String, String>,
    networks: Option<usize>,
    unsupported: usize,
}

fn render_entry(set: &ExportSet, e: &ManifestEntry) -> Rendered {
    let mut r = Rendered {
        name: e.name.clone(),
        path: e.path.to_string(),
        kind: set.project.block(&e.name).map(|b| b.kind.as_str().to_string()),
        language: e.language.clone(),
        format: "rendered",
        text: Err(String::new()),
        networks: None,
        unsupported: 0,
    };
    r.text = match source_of(set, &e.name) {
        Ok(Source::Xml(x)) => match render_block(&x) {
            Ok(b) => {
                r.networks = Some(b.networks.len());
                r.unsupported = b.unsupported_total();
                r.kind = Some(b.kind.clone());
                Ok(b.text())
            }
            Err(m) => Err(format!("the SimaticML could not be rendered: {m}")),
        },
        Ok(Source::Text(t, _)) => {
            r.format = "source";
            Ok(t)
        }
        Err(e) => Err(e.message),
    };
    r
}

impl Core {
    /// `tia_code(action=compare_twins)`.
    pub(crate) async fn code_compare_twins(&self, w: &dyn WorkerConnection, args: CodeArgs) -> ToolResult {
        let CodeArgs::CompareTwins {
            plc,
            line_map,
            pattern,
            address_offsets,
            literal_offset,
            include_equal,
            max_differences,
            report_file,
            cache,
            cursor,
            limit,
        } = args
        else {
            return Err(ToolError::internal("dispatch", &"not compare_twins"));
        };
        if line_map.is_empty() {
            return Err(ToolError::validation("line_map is empty")
                .with_hint("line_map = {\"<token of the reference line>\": \"<token of the twin line>\"}"));
        }
        for (k, v) in &line_map {
            if k.trim().is_empty() || v.trim().is_empty() || k.eq_ignore_ascii_case(v) {
                return Err(ToolError::validation(format!(
                    "line_map entry `{k}` → `{v}`: both tokens must be non-empty and different"
                )));
            }
        }
        let off = Offsets::parse(address_offsets.as_ref(), literal_offset)?;
        let max_diffs = max_differences.unwrap_or(DEFAULT_DIFFS).clamp(1, MAX_DIFFS) as usize;
        let (set, warnings) = self.code_set_paged(w, &plc, cache, cursor.is_some()).await?;
        let set2 = set.clone();
        let map = line_map.clone();
        let pat = pattern.clone();
        let off2 = off.clone();
        type Computed = (Vec<PairResult>, Vec<String>, Vec<String>);
        let (results, unpaired_a, unpaired_b): Computed = blocking(move || {
            let names: Vec<&str> = set2
                .manifest
                .iter()
                .filter(|e| e.kind == EntryKind::Block)
                .map(|e| e.name.as_str())
                .collect();
            let mut jobs = Vec::new();
            let (mut ua, mut ub) = (Vec::new(), Vec::new());
            for (from, to) in &map {
                let (pairs, a, b) = pair_twins(&names, from, to, pat.as_deref());
                jobs.extend(
                    pairs
                        .into_iter()
                        .map(|(x, y)| (x.to_string(), y.to_string(), from.clone(), to.clone())),
                );
                ua.extend(a.into_iter().map(str::to_string));
                ub.extend(b.into_iter().map(str::to_string));
            }
            let mut results: Vec<PairResult> = jobs
                .par_iter()
                .map(|(a, b, from, to)| compare_pair(&set2, a, b, from, to, &off2))
                .collect();
            results.sort_by(|x, y| (&x.a, &x.b).cmp(&(&y.a, &y.b)));
            Ok((results, ua, ub))
        })
        .await?;
        let equal = results.iter().filter(|r| r.equal()).count();
        let failed = results.iter().filter(|r| r.outcome.is_err()).count();
        let mut extra = Map::new();
        extra.insert("set".into(), set.info());
        extra.insert("line_map".into(), json!(line_map));
        extra.insert(
            "normalization".into(),
            json!({
                "names": format!("each side's line token is replaced by {LINE} in every name (word boundary, case-insensitive); names are then compared strictly"),
                "address_offsets": off.address.iter().map(|(k, v)| (k.to_string(), *v)).collect::<BTreeMap<_, _>>(),
                "literal_offset": off.literal,
            }),
        );
        extra.insert("rendered_by".into(), json!(RENDERED_BY));
        extra.insert("pairs_total".into(), json!(results.len()));
        extra.insert("equal".into(), json!(equal));
        extra.insert("different".into(), json!(results.len() - equal - failed));
        extra.insert("failed".into(), json!(failed));
        extra.insert(
            "unpaired_a".into(),
            json!({"total": unpaired_a.len(), "names": unpaired_a.iter().take(MAX_UNPAIRED).collect::<Vec<_>>()}),
        );
        extra.insert(
            "unpaired_b".into(),
            json!({"total": unpaired_b.len(), "names": unpaired_b.iter().take(MAX_UNPAIRED).collect::<Vec<_>>()}),
        );
        if report_file {
            let report = json!({
                "set_id": set.id,
                "plc": plc,
                "line_map": line_map,
                "pairs": results.iter().map(|r| r.json(MAX_DIFFS as usize)).collect::<Vec<_>>(),
                "unpaired_a": unpaired_a,
                "unpaired_b": unpaired_b,
            });
            let entry = self
                .exports
                .store_json("tia_code-compare_twins-report", &report)?;
            extra.insert("report".into(), json!(entry));
        }
        let items: Vec<Value> = results
            .iter()
            .filter(|r| include_equal || !r.equal())
            .map(|r| r.json(max_diffs))
            .collect();
        let p = Page {
            cursor,
            limit: Some(limit.unwrap_or(DEFAULT_PAIRS)),
        };
        let (slice, next) = p.slice(&items).map_err(|e| {
            ToolError::validation(e.to_string())
                .with_hint("pass the next_cursor of the previous page unchanged")
        })?;
        extra.insert("pairs".into(), Value::Array(slice.to_vec()));
        extra.insert("total".into(), json!(items.len()));
        let more = next.is_some();
        if let Some(n) = next {
            extra.insert("next_cursor".into(), json!(n));
        }
        let mut o = ToolOutput::new(Value::Object(extra));
        if results.is_empty() {
            o = o.hint(
                "no twin pair found: line_map tokens must occur in block names at a word boundary (e.g. FC_LineA_x \
                 with {\"LineA\": \"LineB\"} needs FC_LineB_x)",
            );
        } else if results.len() > equal {
            o = o.hint(
                "differences per network (kind name: a name that differs after line normalization, e.g. the other \
                 line's tag; literal; structure; network_only_in_a / _b); tia_code(action=render, block=<a or b>, \
                 network=<n>) shows a network; tia_code(action=lint, profile=bugs, lines=[...]) finds foreign-line \
                 references in all blocks",
            );
        }
        if more {
            o = o.hint("more pairs: repeat the call with cursor=<next_cursor>");
        }
        o.warnings.extend(warnings);
        Ok(o)
    }

    /// `tia_code(action=render_many)`.
    pub(crate) async fn code_render_many(&self, w: &dyn WorkerConnection, args: CodeArgs) -> ToolResult {
        let CodeArgs::RenderMany {
            plc,
            blocks,
            pattern,
            folder,
            code_only,
            layout,
            cache,
            cursor,
            limit,
        } = args
        else {
            return Err(ToolError::internal("dispatch", &"not render_many"));
        };
        let (set, warnings) = self.code_set_paged(w, &plc, cache, cursor.is_some()).await?;
        let wanted: Option<BTreeSet<String>> = blocks.as_ref().map(|v| {
            v.iter()
                .map(|b| b.trim().trim_matches('"').to_lowercase())
                .collect()
        });
        if let Some(w) = &wanted {
            let missing: Vec<&String> = w
                .iter()
                .filter(|n| {
                    !set.manifest
                        .iter()
                        .any(|e| e.kind == EntryKind::Block && e.name.to_lowercase() == **n)
                })
                .collect();
            if !missing.is_empty() {
                return Err(ToolError::new(
                    ErrorCode::NotFound,
                    format!(
                        "{} block(s) are not in the export set: {}",
                        missing.len(),
                        missing
                            .iter()
                            .take(10)
                            .map(|s| s.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
                .with_hint(
                    "tia_blocks(action=list) shows the block names; pattern / folder select by name or group",
                ));
            }
        }
        let selected: Vec<ManifestEntry> = set
            .manifest
            .iter()
            .filter(|e| e.kind == EntryKind::Block)
            .filter(|e| wanted.as_ref().is_none_or(|w| w.contains(&e.name.to_lowercase())))
            .filter(|e| pattern.as_deref().is_none_or(|p| glob_match(p, &e.name)))
            .filter(|e| folder.as_deref().is_none_or(|f| in_folder(e, &plc, f)))
            .filter(|e| !code_only || set.project.block(&e.name).is_none_or(|b| b.kind.is_code()))
            .cloned()
            .collect();
        // Same request, same folder (replaced): repeated calls do not pile up copies.
        let key = format!("{:?}|{:?}|{:?}|{code_only}|{layout:?}", wanted, pattern, folder);
        let tag = hex::encode(&Sha256::digest(key.as_bytes())[..4]);
        let dir: PathBuf = self
            .exports
            .dir()
            .join(format!("render-{}-{tag}", file_safe(&set.id)));
        let set2: Arc<ExportSet> = set.clone();
        let dir2 = dir.clone();
        let plc2 = plc.clone();
        let (index, combined, rendered) = blocking(move || {
            if dir2.exists() {
                std::fs::remove_dir_all(&dir2).map_err(|e| ToolError::internal("replacing the render folder", &e))?;
            }
            std::fs::create_dir_all(&dir2).map_err(|e| ToolError::internal("creating the render folder", &e))?;
            let rendered: Vec<Rendered> = selected.par_iter().map(|e| render_entry(&set2, e)).collect();
            let mut used: BTreeSet<String> = BTreeSet::new();
            let mut entries = Vec::new();
            let mut all = String::new();
            for (r, e) in rendered.iter().zip(&selected) {
                let mut o = json!({
                    "name": r.name, "path": r.path, "kind": r.kind, "language": r.language, "format": r.format,
                });
                match &r.text {
                    Ok(text) => {
                        if layout != RenderLayout::Combined {
                            let ext = match r.format {
                                "source" => crate::code::ext_of(&e.file).unwrap_or_else(|| ".txt".into()),
                                _ => ".txt".into(),
                            };
                            let base = file_safe(&r.name);
                            let mut file = format!("{base}{ext}");
                            let mut k = 2;
                            while !used.insert(file.to_lowercase()) {
                                file = format!("{base}~{k}{ext}");
                                k += 1;
                            }
                            std::fs::write(dir2.join(&file), text)
                                .map_err(|e| ToolError::internal("writing a rendered block", &e))?;
                            o["file"] = json!(file);
                        }
                        if layout != RenderLayout::Files {
                            all.push_str(&format!(
                                "// ===== {} ({}, {} {}) =====\n",
                                r.name,
                                r.path,
                                r.kind.as_deref().unwrap_or("?"),
                                r.language.as_deref().unwrap_or("")
                            ));
                            all.push_str(text);
                            if !text.ends_with('\n') {
                                all.push('\n');
                            }
                            all.push('\n');
                        }
                        o["bytes"] = json!(text.len());
                        if let Some(n) = r.networks {
                            o["networks"] = json!(n);
                        } else {
                            o["lines"] = json!(text.lines().count());
                        }
                        if r.unsupported > 0 {
                            o["unsupported"] = json!(r.unsupported);
                        }
                    }
                    Err(m) => o["error"] = json!(m),
                }
                entries.push(o);
            }
            let combined = if layout != RenderLayout::Files {
                let p = dir2.join("all-blocks.txt");
                std::fs::write(&p, &all).map_err(|e| ToolError::internal("writing the combined file", &e))?;
                Some(p)
            } else {
                None
            };
            let index = json!({
                "set_id": set2.id,
                "plc": plc2,
                "rendered_by": RENDERED_BY,
                "note": "LAD networks in SIMATIC SD rung syntax, STL as STL, SCL as SCL, FBD as tia-mcp's box list \
                         (rendered from SimaticML, ADR-0025); SCL blocks and DBs as the source TIA generated. Files \
                         are read-only copies for reading and scripts.",
                "layout": format!("{layout:?}").to_lowercase(),
                "blocks": entries,
            });
            let p = dir2.join("index.json");
            let bytes = serde_json::to_vec_pretty(&index).map_err(|e| ToolError::internal("index", &e))?;
            std::fs::write(&p, bytes).map_err(|e| ToolError::internal("writing index.json", &e))?;
            Ok((p, combined, index))
        })
        .await?;
        let index_entry = self.exports.register_file(&index, "application/json")?;
        let combined_entry = combined
            .map(|p| self.exports.register_file(&p, "text/plain"))
            .transpose()?;
        let list = rendered["blocks"].as_array().cloned().unwrap_or_default();
        let failed = list.iter().filter(|b| b.get("error").is_some()).count();
        let sources = list.iter().filter(|b| b["format"] == "source").count();
        let unsupported: u64 = list.iter().filter_map(|b| b["unsupported"].as_u64()).sum();
        let bytes: u64 = list.iter().filter_map(|b| b["bytes"].as_u64()).sum();
        let mut extra = Map::new();
        extra.insert("set".into(), set.info());
        extra.insert("dir".into(), json!(dir.display().to_string()));
        extra.insert(
            "dir_note".into(),
            json!("files written by tia-mcp for reading (read-only for agents); replaced by the same request, removed with the session's exports"),
        );
        extra.insert("rendered_by".into(), json!(RENDERED_BY));
        extra.insert("index".into(), json!(index_entry));
        if let Some(c) = combined_entry {
            extra.insert("combined".into(), json!(c));
        }
        extra.insert(
            "counts".into(),
            json!({
                "selected": list.len(),
                "written": list.len() - failed,
                "failed": failed,
                "rendered": list.len() - failed - sources,
                "source": sources,
                "unsupported_constructs": unsupported,
                "bytes": bytes,
            }),
        );
        let p = Page {
            cursor,
            limit: Some(limit.unwrap_or(DEFAULT_FILES)),
        };
        let (slice, next) = p.slice(&list).map_err(|e| {
            ToolError::validation(e.to_string())
                .with_hint("pass the next_cursor of the previous page unchanged")
        })?;
        extra.insert("files".into(), Value::Array(slice.to_vec()));
        extra.insert("total".into(), json!(list.len()));
        let more = next.is_some();
        if let Some(n) = next {
            extra.insert("next_cursor".into(), json!(n));
        }
        let mut o = ToolOutput::new(Value::Object(extra));
        if list.is_empty() {
            o = o.hint("no block matched blocks / pattern / folder");
        }
        if failed > 0 {
            o = o.warn(
                "RENDER_FAILED",
                format!("{failed} block(s) could not be rendered (see files[].error / index.json)"),
            );
        }
        if unsupported > 0 {
            o = o.warn(
                "RENDER_UNSUPPORTED",
                format!("{unsupported} construct(s) are written as /* unsupported: ... */ (see index.json)"),
            );
        }
        if more {
            o = o.hint("more files: repeat the call with cursor=<next_cursor> (or read index.json)");
        }
        o.warnings.extend(warnings);
        Ok(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twins_pair_by_token() {
        let names = [
            "FC_LineA_Alarms",
            "FC_LineB_Alarms",
            "LineA_Main",
            "LineB_Main",
            "LineA_Only",
            "LineB_Extra",
            "FC_LineAB",
            "Common",
        ];
        let (p, ua, ub) = pair_twins(&names, "LineA", "LineB", None);
        assert_eq!(
            p,
            vec![
                ("FC_LineA_Alarms", "FC_LineB_Alarms"),
                ("LineA_Main", "LineB_Main")
            ]
        );
        assert_eq!(ua, vec!["LineA_Only"]);
        assert_eq!(ub, vec!["LineB_Extra"]);
        let (p, _, ub) = pair_twins(&names, "LineA", "LineB", Some("FC_*"));
        assert_eq!(p, vec![("FC_LineA_Alarms", "FC_LineB_Alarms")]);
        assert!(ub.is_empty());
    }

    #[test]
    fn offsets() {
        let mut m = BTreeMap::new();
        m.insert("I".to_string(), 2);
        m.insert("%q".to_string(), 2);
        let o = Offsets::parse(Some(&m), Some(2000)).unwrap();
        assert!(o.literals_equal("%i40.1", "%i42.1"));
        assert!(o.literals_equal("%qw40", "%qw42"));
        assert!(!o.literals_equal("%i40.1", "%i42.2"));
        assert!(!o.literals_equal("%m40.1", "%m42.1"));
        assert!(o.literals_equal("40012", "42012"));
        assert!(o.literals_equal("int#40012", "int#42012"));
        assert!(!o.literals_equal("int#40012", "dint#42012"));
        assert!(!o.literals_equal("5", "6"));
        let mut bad = BTreeMap::new();
        bad.insert("Z".to_string(), 1);
        assert!(Offsets::parse(Some(&bad), None).is_err());
    }
}
