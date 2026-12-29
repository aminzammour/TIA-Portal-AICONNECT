//! Multilingual texts of a SIMATIC SD export.
//!
//! `ExportAsDocuments` keeps titles and comments out of the `.s7dcl`: the header pragma holds
//! `S7_BlockTitle := "MLC_3GR"` / `S7_BlockComment := "MLC_3P4"`, the pragma before each `NETWORK`
//! `S7_NetworkTitle` / `S7_NetworkComment`, and the texts are in the `.s7res` next to it (real V21
//! export, `tests/golden/sd/T3P_Texts.s7res`):
//!
//! ```text
//! MultiLingualTexts:
//!   - id: MLC_3GR
//!     en-US: 'Block title: with colon'
//!   - id: MLC_3P4
//!     en-US: |-
//!       line one
//!       line two "quoted" - key: value & more
//! ```
//!
//! i.e. a YAML document: a list of `id` + one `culture: text` entry per language; TIA quotes a
//! text with `'...'` when plain YAML would not do and writes multi-line texts as literal block
//! scalars (`|-`). [`parse_s7res`] reads that subset of YAML (plain, single- and double-quoted
//! scalars, literal and folded block scalars); [`text_refs`] finds the text ids of the block and of
//! each network in the `.s7dcl` without parsing the code (any language).

use std::collections::BTreeMap;

/// One text of the `.s7res`: its id and the text per culture (`en-US` -> text).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MlText {
    pub id: String,
    pub texts: BTreeMap<String, String>,
}

/// Indentation (spaces) of a line.
fn indent(l: &str) -> usize {
    l.len() - l.trim_start_matches(' ').len()
}

/// `key: value` of a YAML mapping line (key plain or quoted); `None` when the line is no such pair.
fn split_key(t: &str) -> Option<(String, &str)> {
    let (key, rest) = if let Some(q) = t.strip_prefix('\'') {
        let end = q.find('\'')?;
        (q[..end].to_owned(), &q[end + 1..])
    } else if let Some(q) = t.strip_prefix('"') {
        let end = q.find('"')?;
        (q[..end].to_owned(), &q[end + 1..])
    } else {
        let at = t.find(": ").or_else(|| t.ends_with(':').then(|| t.len() - 1))?;
        (t[..at].trim_end().to_owned(), &t[at..])
    };
    let rest = rest.strip_prefix(':')?;
    if !(rest.is_empty() || rest.starts_with(' ')) || key.is_empty() {
        return None;
    }
    Some((key, rest.trim()))
}

fn unescape_double(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some(e @ ('x' | 'u' | 'U')) => {
                let n = match e {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let hex: String = it.by_ref().take(n).collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(ch) => out.push(ch),
                    None => {
                        out.push('\\');
                        out.push(e);
                        out.push_str(&hex);
                    }
                }
            }
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// The scalar that starts with `first` (text after `key:`) on line `i`; continuation lines are those
/// indented more than `key_indent`. Returns the value and the index of the next unread line.
fn scalar(lines: &[&str], i: usize, first: &str, key_indent: usize) -> (String, usize) {
    let more = |j: usize| -> bool {
        lines
            .get(j)
            .is_some_and(|l| l.trim().is_empty() || indent(l) > key_indent)
    };
    // Block scalar: `|` / `>` with optional chomping (`-`, `+`) and indentation digit.
    if let Some(h) = first.strip_prefix(['|', '>']) {
        let literal = first.starts_with('|');
        let h = h.split(" #").next().unwrap_or("").trim();
        if h.chars().all(|c| matches!(c, '-' | '+' | '1'..='9')) {
            let mut j = i + 1;
            let mut body = Vec::new();
            while more(j) {
                body.push(lines[j]);
                j += 1;
            }
            // Trailing blank lines belong to the chomping, not to the next key.
            let block_indent = body
                .iter()
                .find(|l| !l.trim().is_empty())
                .map_or(key_indent + 2, |l| indent(l));
            let rows: Vec<&str> = body.iter().map(|l| l.get(block_indent..).unwrap_or("")).collect();
            let mut text = String::new();
            for (k, r) in rows.iter().enumerate() {
                if k > 0 {
                    let prev_blank = rows[k - 1].is_empty();
                    text.push(if literal || prev_blank || r.is_empty() {
                        '\n'
                    } else {
                        ' '
                    });
                }
                text.push_str(r);
            }
            let content = text.trim_end_matches('\n').to_owned();
            let value = if h.contains('-') {
                content
            } else if h.contains('+') {
                format!("{text}\n")
            } else if content.is_empty() {
                content
            } else {
                format!("{content}\n")
            };
            return (value, j);
        }
    }
    // Flow scalars, possibly folded over several lines.
    let mut raw = first.to_owned();
    let mut j = i + 1;
    let closed = |r: &str| -> bool {
        if let Some(q) = r.strip_prefix('\'') {
            // closed when an odd quote run ends the text
            let t = q.replace("''", "");
            t.ends_with('\'')
        } else if let Some(q) = r.strip_prefix('"') {
            let mut esc = false;
            let mut end = false;
            for c in q.chars() {
                end = false;
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    end = true;
                }
            }
            end
        } else {
            true
        }
    };
    let quoted = raw.starts_with(['\'', '"']);
    loop {
        let go_on = if quoted {
            !closed(&raw) && more(j)
        } else {
            more(j) && !lines[j].trim().is_empty()
        };
        if !go_on {
            break;
        }
        let t = lines[j].trim();
        raw.push(if t.is_empty() { '\n' } else { ' ' });
        raw.push_str(t);
        j += 1;
    }
    let value = if let Some(q) = raw.strip_prefix('\'') {
        q.strip_suffix('\'').unwrap_or(q).replace("''", "'")
    } else if let Some(q) = raw.strip_prefix('"') {
        unescape_double(q.strip_suffix('"').unwrap_or(q))
    } else {
        raw.split(" #").next().unwrap_or("").trim().to_owned()
    };
    (value, j)
}

/// Texts of a `.s7res` document in file order. Errors when the document is not a
/// `MultiLingualTexts` list; entries that do not fit the shape above are skipped.
pub fn parse_s7res(text: &str) -> Result<Vec<MlText>, String> {
    let text = text.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut i = 0;
    while i < lines.len() && (lines[i].trim().is_empty() || lines[i].trim_start().starts_with('#')) {
        i += 1;
    }
    match lines.get(i).map(|l| l.trim()) {
        None => return Ok(Vec::new()),
        Some("MultiLingualTexts:") => i += 1,
        Some(other) => {
            return Err(format!(
                "not a .s7res document: expected `MultiLingualTexts:`, found `{}`",
                other.chars().take(60).collect::<String>()
            ));
        }
    }
    let mut out: Vec<MlText> = Vec::new();
    let mut item_indent = 0usize;
    while i < lines.len() {
        let l = lines[i];
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            i += 1;
            continue;
        }
        let (pair, ind) = if let Some(rest) = t.strip_prefix("- ") {
            out.push(MlText::default());
            item_indent = indent(l);
            // The pair after the dash is indented like the item's other keys.
            (rest.trim_start(), indent(l) + 2)
        } else {
            (t, indent(l))
        };
        let Some(cur) = out.last_mut() else {
            i += 1;
            continue;
        };
        if ind <= item_indent && !t.starts_with("- ") {
            // Not part of an item (unexpected top-level content): skip it.
            i += 1;
            continue;
        }
        let Some((key, first)) = split_key(pair) else {
            i += 1;
            continue;
        };
        let (value, next) = scalar(&lines, i, first, ind);
        if key == "id" {
            cur.id = value;
        } else {
            cur.texts.insert(key, value);
        }
        i = next;
    }
    out.retain(|m| !m.id.is_empty());
    Ok(out)
}

/// Text ids of one network (1-based `number` in document order).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkTextRefs {
    pub number: usize,
    pub title: Option<String>,
    pub comment: Option<String>,
}

/// Text ids referenced by a `.s7dcl` document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextRefs {
    pub block_title: Option<String>,
    pub block_comment: Option<String>,
    /// Every network, with or without texts.
    pub networks: Vec<NetworkTextRefs>,
}

/// `key := "value"` entries of a pragma block text (without the braces).
fn pragma_entries(inner: &str) -> Vec<(String, String)> {
    inner
        .split(';')
        .filter_map(|e| {
            let (k, v) = e.split_once(":=")?;
            let v = v.trim();
            let v = v
                .strip_prefix('"')
                .and_then(|x| x.strip_suffix('"'))
                .or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
                .unwrap_or(v);
            Some((k.trim().to_owned(), v.to_owned()))
        })
        .collect()
}

const UNIT_KEYWORDS: [&str; 5] = [
    "FUNCTION_BLOCK",
    "FUNCTION",
    "ORGANIZATION_BLOCK",
    "DATA_BLOCK",
    "TYPE",
];

/// The block and network text ids of a `.s7dcl` document: the header pragma (before the block
/// keyword) and the pragma right before each `NETWORK`. Network bodies are not read.
pub fn text_refs(doc: &str) -> TextRefs {
    let mut refs = TextRefs::default();
    let mut in_header = true;
    let mut in_network = false;
    let mut pragma: Option<String> = None; // open pragma text
    let mut pending: Vec<(String, String)> = Vec::new();
    let get = |e: &[(String, String)], k: &str| {
        e.iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
            .filter(|v| !v.is_empty())
    };
    for line in doc.trim_start_matches('\u{feff}').lines() {
        let t = line.trim();
        if in_network {
            if t.eq_ignore_ascii_case("END_NETWORK") {
                in_network = false;
            }
            continue;
        }
        if let Some(open) = pragma.as_mut() {
            open.push(' ');
            open.push_str(t);
            if let Some(end) = open.find('}') {
                pending = pragma_entries(&open[..end]);
                pragma = None;
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix('{') {
            match rest.find('}') {
                Some(end) => pending = pragma_entries(&rest[..end]),
                None => pragma = Some(rest.to_owned()),
            }
            continue;
        }
        if t.is_empty() {
            continue;
        }
        let first = t.split_whitespace().next().unwrap_or("");
        if in_header && UNIT_KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(first)) {
            refs.block_title = get(&pending, "S7_BlockTitle");
            refs.block_comment = get(&pending, "S7_BlockComment");
            in_header = false;
        } else if !in_header && t.eq_ignore_ascii_case("NETWORK") {
            refs.networks.push(NetworkTextRefs {
                number: refs.networks.len() + 1,
                title: get(&pending, "S7_NetworkTitle"),
                comment: get(&pending, "S7_NetworkComment"),
            });
            in_network = true;
        }
        pending.clear();
    }
    refs
}

/// Words YAML reads as something other than a string.
fn yaml_special(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "~" | "null" | "true" | "false" | "yes" | "no" | "on" | "off" | "y" | "n"
    ) || s.parse::<f64>().is_ok()
        || s.starts_with("0x")
        || s.starts_with("0o")
}

/// Whether `s` can be written as a plain YAML scalar and read back unchanged.
fn plain_ok(s: &str) -> bool {
    !s.is_empty()
        && s.trim() == s
        && !s.starts_with([
            '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`',
        ])
        && !s.contains(": ")
        && !s.contains(" #")
        && !s.ends_with(':')
        && !s.contains(['\t', '\r', '\n'])
        && !yaml_special(s)
}

/// One scalar after `key: ` (multi-line texts as a literal block at `indent` + 2).
fn yaml_scalar(s: &str, indent: usize) -> String {
    if s.contains('\n') {
        let pad = " ".repeat(indent + 2);
        let mut out = String::from("|-");
        for l in s.replace("\r\n", "\n").split('\n') {
            out.push('\n');
            if !l.is_empty() {
                out.push_str(&pad);
                out.push_str(l);
            }
        }
        out
    } else if plain_ok(s) {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "''"))
    }
}

/// Writes texts as TIA writes a `.s7res` (real V21 export `tests/golden/sd/T3P_Texts.s7res`): BOM,
/// `MultiLingualTexts:`, `  - id: <id>`, one `    <culture>: <text>` per language; plain scalars
/// where YAML reads them back unchanged, else single-quoted; multi-line texts as literal blocks
/// (`|-`). Lines end with `\n` (the worker writes CRLF). [`parse_s7res`] reads the result back
/// unchanged (tested). Texts with leading spaces on a continuation line or a trailing newline are
/// not representable by `|-` exactly and are trimmed at the end.
pub fn write_s7res(texts: &[MlText]) -> String {
    let mut out = String::from("\u{feff}MultiLingualTexts:\n");
    for t in texts {
        out.push_str("  - id: ");
        out.push_str(&yaml_scalar(&t.id, 4));
        out.push('\n');
        for (culture, text) in &t.texts {
            out.push_str("    ");
            out.push_str(culture);
            out.push_str(": ");
            out.push_str(&yaml_scalar(text.trim_end_matches('\n'), 4));
            out.push('\n');
        }
    }
    out
}

/// Merges `add` into `base` (same id: the cultures of `add` replace those of `base`); file order
/// kept, new ids appended.
pub fn merge_texts(base: &mut Vec<MlText>, add: Vec<MlText>) {
    for t in add {
        if let Some(b) = base.iter_mut().find(|b| b.id == t.id) {
            b.texts.extend(t.texts);
        } else {
            base.push(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_quoted_and_block_scalars() {
        let res = "\u{feff}MultiLingualTexts:\r\n  - id: MLC_a\r\n    en-US: Plain text\r\n    de-DE: 'It''s: quoted'\r\n  - id: MLC_b\r\n    en-US: |-\r\n      line one\r\n        indented\r\n\r\n      after blank\r\n  - id: MLC_c\r\n    en-US: \"tab\\there \\u00e8\"\r\n  - id: MLC_d\r\n    en-US: >\r\n      folded\r\n      text\r\n    it-IT: ''\r\n";
        let t = parse_s7res(res).unwrap();
        assert_eq!(t.len(), 4);
        assert_eq!(t[0].id, "MLC_a");
        assert_eq!(t[0].texts["en-US"], "Plain text");
        assert_eq!(t[0].texts["de-DE"], "It's: quoted");
        assert_eq!(t[1].texts["en-US"], "line one\n  indented\n\nafter blank");
        assert_eq!(t[2].texts["en-US"], "tab\there \u{e8}");
        assert_eq!(t[3].texts["en-US"], "folded text\n");
        assert_eq!(t[3].texts["it-IT"], "");
    }

    #[test]
    fn empty_and_foreign_documents() {
        assert_eq!(parse_s7res("").unwrap(), Vec::new());
        assert_eq!(parse_s7res("MultiLingualTexts:\n").unwrap(), Vec::new());
        assert!(parse_s7res("FUNCTION \"F\" : Void").is_err());
    }

    #[test]
    fn refs_of_header_and_networks_only() {
        let doc = "{\n    S7_BlockTitle := \"MLC_t\";\n    S7_Optimized := \"TRUE\"\n}\nFUNCTION \"F\" : Void\n    VAR_INPUT\n        a : Bool;\n    END_VAR\n\n    { S7_Language := \"SCL\" }\n    NETWORK\n        { S7_NetworkTitle := \"MLC_fake\" }\n    END_NETWORK\n    {\n        S7_Language := \"LAD\";\n        S7_NetworkComment := \"MLC_c2\"\n    }\n    NETWORK\n    END_NETWORK\nEND_FUNCTION\n";
        let r = text_refs(doc);
        assert_eq!(r.block_title.as_deref(), Some("MLC_t"));
        assert_eq!(r.block_comment, None);
        assert_eq!(r.networks.len(), 2);
        assert_eq!(
            r.networks[0],
            NetworkTextRefs {
                number: 1,
                title: None,
                comment: None
            }
        );
        assert_eq!(r.networks[1].comment.as_deref(), Some("MLC_c2"));
    }
}

#[cfg(test)]
mod writer_tests {
    use super::*;

    fn ml(id: &str, pairs: &[(&str, &str)]) -> MlText {
        MlText {
            id: id.into(),
            texts: pairs.iter().map(|(c, t)| ((*c).into(), (*t).into())).collect(),
        }
    }

    #[test]
    fn writer_round_trips_through_the_parser() {
        let texts = vec![
            ml(
                "MLC_a",
                &[("en-US", "Start condition"), ("it-IT", "Condizione di avvio")],
            ),
            ml("MLC_b", &[("en-US", "Block title: with colon")]),
            ml(
                "MLC_c",
                &[("en-US", "line one\nline two \"quoted\" - key: value & more")],
            ),
            ml("MLC_d", &[("en-US", "it's # not a comment")]),
            ml("MLC_e", &[("en-US", "- dash first")]),
            ml("MLC_f", &[("en-US", "true")]),
            ml("MLC_g", &[("en-US", "27648")]),
            ml("MLC_h", &[("en-US", " leading space")]),
            ml("MLC_i", &[("de-DE", "Größe ÄÖÜ ß")]),
            ml("MLC_j", &[("en-US", "a\n\nb")]),
        ];
        let text = write_s7res(&texts);
        assert!(text.starts_with("\u{feff}MultiLingualTexts:\n  - id: MLC_a\n    en-US: Start condition\n"));
        assert!(text.contains("    en-US: 'Block title: with colon'\n"), "{text}");
        assert!(
            text.contains("    en-US: |-\n      line one\n      line two"),
            "{text}"
        );
        assert_eq!(parse_s7res(&text).unwrap(), texts);
    }

    #[test]
    fn writer_reproduces_the_real_export() {
        let real = include_str!("../../../../tests/golden/sd/T3P_Texts.s7res");
        let parsed = parse_s7res(real).unwrap();
        assert_eq!(write_s7res(&parsed), real.replace("\r\n", "\n"));
    }

    #[test]
    fn merge_replaces_cultures_and_appends() {
        let mut base = vec![ml("MLC_a", &[("en-US", "x"), ("it-IT", "y")])];
        merge_texts(
            &mut base,
            vec![ml("MLC_a", &[("en-US", "z")]), ml("MLC_b", &[("en-US", "w")])],
        );
        assert_eq!(base[0].texts["en-US"], "z");
        assert_eq!(base[0].texts["it-IT"], "y");
        assert_eq!(base[1].id, "MLC_b");
    }
}
