//! Edits of a SIMATIC SD document for the SD write helpers of tia-mcp (ADR-0030): where each
//! network is (lines), networks replaced / inserted / deleted, the block renamed, title and
//! comment ids set, and which network a TIA import or compile message is about.
//!
//! Every edit goes through the lossless model ([`super::parse`] / [`SdDocument::print`]): the parts
//! of a document that are not edited print byte for byte as before.

use std::collections::BTreeSet;

use super::{Network, NetworkBody, ParseError, Pragma, PragmaEntry, SdDocument, parse};

/// Lines of one network of a document (1-based, inclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkSpan {
    /// 1-based position of the network in the block (TIA's "Network N").
    pub number: usize,
    /// First line: the network pragma (`{`) when there is one, else the `NETWORK` line.
    pub start_line: usize,
    /// The `NETWORK` line.
    pub network_line: usize,
    /// The `END_NETWORK` line (last line of the document when it is missing).
    pub end_line: usize,
}

/// How far back from a `NETWORK` line a pragma may start.
const MAX_PRAGMA_LINES: usize = 32;

/// Where each network of `text` is. Reads only the structure lines (`NETWORK`, `END_NETWORK`, the
/// pragma right before `NETWORK`); network bodies are not parsed.
pub fn network_spans(text: &str) -> Vec<NetworkSpan> {
    let lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !lines[i].trim().eq_ignore_ascii_case("NETWORK") {
            i += 1;
            continue;
        }
        let mut start = i;
        if i > 0 && lines[i - 1].trim_end().ends_with('}') {
            let lowest = i.saturating_sub(MAX_PRAGMA_LINES);
            let mut k = i - 1;
            loop {
                if lines[k].trim_start().starts_with('{') {
                    start = k;
                    break;
                }
                if k == lowest {
                    break;
                }
                k -= 1;
            }
        }
        let mut e = i + 1;
        while e < lines.len() && !lines[e].trim().eq_ignore_ascii_case("END_NETWORK") {
            e += 1;
        }
        out.push(NetworkSpan {
            number: out.len() + 1,
            start_line: start + 1,
            network_line: i + 1,
            end_line: (e + 1).min(lines.len()),
        });
        i = e + 1;
    }
    out
}

/// Text of network `number` (pragma included) as written in `text`.
pub fn network_text(text: &str, number: usize) -> Option<String> {
    let span = *network_spans(text).get(number.checked_sub(1)?)?;
    let lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
    Some(lines[span.start_line - 1..span.end_line].join("\n") + "\n")
}

/// Parses network text given by a client: one or more `[{ pragma }] NETWORK ... END_NETWORK`, or the
/// rungs of one LAD network alone (`RUNG ... END_RUNG`, wrapped into
/// `{ S7_Language := "LAD" } NETWORK ... END_NETWORK`). Interface sections or text outside the
/// networks are refused. LAD bodies are re-rendered in TIA's layout (indentation of the client's text
/// is not kept); other bodies (SCL) are kept as written. Error lines count from the fragment's
/// first line.
pub fn parse_networks(fragment: &str) -> Result<Vec<Network>, ParseError> {
    let body = fragment.trim_start_matches('\u{feff}');
    if body.trim().is_empty() {
        return Err(ParseError {
            line: 1,
            message: "the network text is empty".into(),
        });
    }
    let has_network = body.lines().any(|l| l.trim().eq_ignore_ascii_case("NETWORK"));
    let (inner, added) = if has_network {
        (body.to_owned(), 1)
    } else {
        (
            format!("{{ S7_Language := \"LAD\" }}\nNETWORK\n{body}\nEND_NETWORK\n"),
            3,
        )
    };
    let wrapped = format!("FUNCTION \"__fragment\" : Void\n{inner}\nEND_FUNCTION\n");
    let at = |line: usize| line.saturating_sub(added).max(1);
    let doc = parse(&wrapped).map_err(|e| ParseError {
        line: at(e.line),
        message: e.message,
    })?;
    let refuse = |m: &str| ParseError {
        line: 1,
        message: m.to_owned(),
    };
    if doc.block.tail_raw.is_some() {
        return Err(refuse(
            "text outside [{ pragma }] NETWORK ... END_NETWORK: pass only networks (or the rungs of one LAD network)",
        ));
    }
    if !doc.block.sections.is_empty() {
        return Err(refuse(
            "interface sections are not part of a network: change the interface with a whole-block import",
        ));
    }
    if doc.block.networks.is_empty() {
        return Err(refuse("no NETWORK ... END_NETWORK found"));
    }
    if !has_network
        && let Some(NetworkBody::Lad(rungs)) = doc.block.networks.first().map(|n| &n.body)
        && rungs.is_empty()
    {
        return Err(refuse("no RUNG ... END_RUNG found"));
    }
    let mut nets = doc.block.networks;
    for n in &mut nets {
        n.blank_before = 0;
        if matches!(n.body, NetworkBody::Lad(_)) {
            n.verbatim = None;
        }
    }
    Ok(nets)
}

/// Why an edit was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditError(pub String);

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EditError {}

fn editable(doc: &SdDocument) -> Result<(), EditError> {
    if doc.verbatim.is_some() {
        return Err(EditError(
            "the document is kept verbatim by the parser (structure not understood): it cannot be edited by network"
                .into(),
        ));
    }
    Ok(())
}

/// Replaces `remove` networks starting at network `number` (1-based) with `new` (`remove = 0`:
/// insert before `number`; `number = count + 1`: append; `new` empty: delete). The first network
/// keeps the blank lines before it. Returns the numbers the new networks have afterwards.
pub fn splice_networks(
    doc: &mut SdDocument,
    number: usize,
    remove: usize,
    new: Vec<Network>,
) -> Result<Vec<usize>, EditError> {
    editable(doc)?;
    let count = doc.block.networks.len();
    if number == 0 || number > count + 1 || number - 1 + remove > count {
        return Err(EditError(format!(
            "network {number}{} does not exist (the block has {count} network(s))",
            if remove > 1 {
                format!("..{}", number + remove - 1)
            } else {
                String::new()
            }
        )));
    }
    let at = number - 1;
    let lead = doc
        .block
        .networks
        .get(at)
        .map_or(if at == 0 { 1 } else { 0 }, |n| n.blank_before);
    let added = new.len();
    let mut new = new;
    if let Some(first) = new.first_mut() {
        first.blank_before = lead;
        if let Some(displaced) = doc.block.networks.get_mut(at + remove) {
            displaced.blank_before = 0;
        }
    } else if let Some(next) = doc.block.networks.get_mut(at + remove) {
        next.blank_before = lead;
    }
    doc.block.networks.splice(at..at + remove, new);
    Ok((number..number + added).collect())
}

/// Text pragma keys of a network.
pub const NETWORK_TITLE: &str = "S7_NetworkTitle";
/// See [`NETWORK_TITLE`].
pub const NETWORK_COMMENT: &str = "S7_NetworkComment";
/// Text pragma keys of the block header.
pub const BLOCK_TITLE: &str = "S7_BlockTitle";
/// See [`BLOCK_TITLE`].
pub const BLOCK_COMMENT: &str = "S7_BlockComment";

/// Sets `key` in a pragma, keeping the keys in alphabetical order as TIA writes them (real V21
/// exports: `S7_Language`, `S7_NetworkComment`, `S7_NetworkTitle`; header `S7_BlockComment`,
/// `S7_BlockTitle`, `S7_Optimized`, ...). `None` removes the key.
pub fn set_sorted(p: &mut Pragma, key: &str, value: Option<&str>) {
    match value {
        None => {
            p.remove(key);
        }
        Some(v) => {
            if let Some(e) = p.entries.iter_mut().find(|e| e.key == key) {
                e.value = v.to_owned();
            } else {
                let at = p
                    .entries
                    .iter()
                    .position(|e| e.key.as_str() > key)
                    .unwrap_or(p.entries.len());
                p.entries.insert(
                    at,
                    PragmaEntry {
                        key: key.to_owned(),
                        value: v.to_owned(),
                    },
                );
            }
            p.multiline = p.entries.len() > 1;
        }
    }
}

/// Sets (or with `None` removes) a text id of network `number`.
pub fn set_network_text_id(
    doc: &mut SdDocument,
    number: usize,
    key: &str,
    id: Option<&str>,
) -> Result<(), EditError> {
    editable(doc)?;
    let count = doc.block.networks.len();
    let n = number
        .checked_sub(1)
        .and_then(|i| doc.block.networks.get_mut(i))
        .ok_or_else(|| EditError(format!("network {number} does not exist (the block has {count})")))?;
    let p = n.pragmas.get_or_insert_with(Pragma::new);
    set_sorted(p, key, id);
    if p.entries.is_empty() {
        n.pragmas = None;
    }
    Ok(())
}

/// Sets (or removes) a text id of the block header (`S7_BlockTitle` / `S7_BlockComment`). The
/// header pragma is always written one entry per line.
pub fn set_block_text_id(doc: &mut SdDocument, key: &str, id: Option<&str>) -> Result<(), EditError> {
    editable(doc)?;
    let p = doc.header_pragmas.get_or_insert_with(Pragma::new);
    set_sorted(p, key, id);
    p.multiline = true;
    Ok(())
}

/// Every text id the document refers to (block and network titles / comments).
pub fn text_ids(doc: &SdDocument) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let mut add = |p: Option<&Pragma>, keys: &[&str]| {
        if let Some(p) = p {
            for k in keys {
                if let Some(v) = p.get(k).filter(|v| !v.is_empty()) {
                    ids.insert(v.to_owned());
                }
            }
        }
    };
    add(doc.header_pragmas.as_ref(), &[BLOCK_TITLE, BLOCK_COMMENT]);
    for n in &doc.block.networks {
        add(n.pragmas.as_ref(), &[NETWORK_TITLE, NETWORK_COMMENT]);
    }
    ids
}

/// A text id not in `taken`: `MLC_tm<n>` (TIA keeps the ids it is given on import: real V21
/// lad-loop case `68_titles_comments`).
pub fn new_text_id(taken: &mut BTreeSet<String>) -> String {
    let mut n = taken.len() + 1;
    loop {
        let id = format!("MLC_tm{n}");
        if !taken.contains(&id) {
            taken.insert(id.clone());
            return id;
        }
        n += 1;
    }
}

/// Renames the program unit (header name only; the rest of the document is unchanged).
pub fn rename_block(doc: &mut SdDocument, name: &str) -> Result<(), EditError> {
    editable(doc)?;
    if name.is_empty() || name.contains('"') {
        return Err(EditError(format!("`{name}` is not a block name")));
    }
    doc.block.name = name.to_owned();
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Messages of TIA -> networks

/// Network number of a compile message path. TIA ends the path of a network message with the
/// network: `PLC_1/Program blocks/<block> (FC2)/Network 1` (real V21, English UI, lad-loop run
/// 20261209-112517-lad7). The label word is not compared (a localized UI may name it otherwise):
/// the last segment must be one word followed by a number.
pub fn network_of_message_path(path: &str) -> Option<usize> {
    let last = path.rsplit('/').next()?.trim();
    let (word, num) = last.rsplit_once(' ')?;
    let word = word.trim();
    if word.is_empty() || !word.chars().all(char::is_alphabetic) {
        return None;
    }
    num.parse::<usize>().ok().filter(|n| *n > 0)
}

const IMPORT_MARK: &str = "Error in Network:";

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '{' | '}' | ';'))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Networks an SD import error can be about. TIA quotes the beginning of the network it refused:
/// `... Error in Network:  S7_Language := "LAD"  NETWORK\r\n  RUNG wire#powerrail\r\n   Conta ...`
/// (pragma without braces, then the text, cut after about 70 characters; real V21 lad-loop run
/// 20261209-112517-lad7 case 83). Returns `None` when the message names no network, else every
/// network of `document` whose text starts that way (several when networks begin alike, empty when
/// none matches).
pub fn networks_of_import_message(document: &str, message: &str) -> Option<Vec<usize>> {
    let at = message.find(IMPORT_MARK)?;
    let mut snip = &message[at + IMPORT_MARK.len()..];
    if let Some(e) = snip.find(" ...") {
        snip = &snip[..e];
    } else if let Some(e) = snip.rfind('"') {
        snip = &snip[..e];
    }
    let key = squash(snip);
    if key.is_empty() {
        return Some(Vec::new());
    }
    // From `NETWORK` on, for when TIA writes the pragma otherwise than we squash it.
    let key_body = key.find("NETWORK").map(|i| key[i..].to_owned());
    let lines: Vec<&str> = document.trim_start_matches('\u{feff}').lines().collect();
    let spans = network_spans(document);
    let text = |from: usize, to: usize| squash(&lines[from - 1..to].join("\n"));
    let whole: Vec<usize> = spans
        .iter()
        .filter(|s| text(s.start_line, s.end_line).starts_with(&key))
        .map(|s| s.number)
        .collect();
    if !whole.is_empty() {
        return Some(whole);
    }
    Some(
        key_body
            .map(|k| {
                spans
                    .iter()
                    .filter(|s| text(s.network_line, s.end_line).starts_with(k.as_str()))
                    .map(|s| s.number)
                    .collect()
            })
            .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "\u{feff}{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}\nFUNCTION \"T\" : Void\n    VAR_INPUT\n        a : Bool;\n    END_VAR\n    VAR_OUTPUT\n        q : Bool;\n        r : Bool;\n    END_VAR\n\n    {\n        S7_Language := \"LAD\";\n        S7_NetworkTitle := \"MLC_t1\"\n    }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( #a )\n            Coil( #q )\n        END_RUNG\n    END_NETWORK\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            I_Contact( #a )\n            Coil( #r )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";

    #[test]
    fn spans_find_pragma_and_end() {
        let s = network_spans(DOC);
        assert_eq!(s.len(), 2);
        assert_eq!(
            s[0],
            NetworkSpan {
                number: 1,
                start_line: 15,
                network_line: 19,
                end_line: 24
            }
        );
        assert_eq!(
            s[1],
            NetworkSpan {
                number: 2,
                start_line: 25,
                network_line: 26,
                end_line: 31
            }
        );
        assert!(network_text(DOC, 2).unwrap().contains("I_Contact( #a )"));
        assert_eq!(network_text(DOC, 3), None);
    }

    #[test]
    fn replace_keeps_the_rest_byte_exact() {
        let mut doc = parse(DOC).unwrap();
        let new = parse_networks("RUNG wire#powerrail\n  Contact( #a )\n  S_Coil( #r )\nEND_RUNG").unwrap();
        assert_eq!(splice_networks(&mut doc, 2, 1, new).unwrap(), vec![2]);
        let out = doc.print();
        let (head, _) = DOC.split_at(DOC.find("    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            I_Contact").unwrap());
        assert!(out.starts_with(head), "network 1 and the interface are unchanged");
        assert!(
            out.contains("            Contact( #a )\n            S_Coil( #r )\n"),
            "{out}"
        );
        assert!(!out.contains("I_Contact"));
        assert!(parse(&out).is_ok());
    }

    #[test]
    fn insert_append_delete() {
        let mut doc = parse(DOC).unwrap();
        let n = parse_networks("{ S7_Language := \"LAD\" }\nNETWORK\nRUNG wire#powerrail\nContact( #a )\nR_Coil( #q )\nEND_RUNG\nEND_NETWORK\n").unwrap();
        assert_eq!(splice_networks(&mut doc, 3, 0, n.clone()).unwrap(), vec![3]);
        assert_eq!(doc.block.networks.len(), 3);
        assert_eq!(splice_networks(&mut doc, 1, 0, n).unwrap(), vec![1]);
        assert_eq!(
            doc.block.networks[0].blank_before, 1,
            "the first network keeps the blank line"
        );
        assert_eq!(doc.block.networks[1].blank_before, 0);
        assert!(splice_networks(&mut doc, 1, 1, Vec::new()).unwrap().is_empty());
        assert_eq!(doc.block.networks[0].blank_before, 1);
        assert_eq!(doc.block.networks[0].title(), Some("MLC_t1"));
        assert!(splice_networks(&mut doc, 9, 0, Vec::new()).is_err());
        assert!(splice_networks(&mut doc, 3, 2, Vec::new()).is_err());
    }

    #[test]
    fn fragments() {
        assert!(parse_networks("  ").is_err());
        assert!(parse_networks("VAR_INPUT\n x : Bool;\nEND_VAR\nNETWORK\nEND_NETWORK").is_err());
        let two = parse_networks(
            "NETWORK\nRUNG wire#powerrail\nContact( #a )\nCoil( #q )\nEND_RUNG\nEND_NETWORK\n{ S7_Language := \"SCL\" }\nNETWORK\n#q := #a;\nEND_NETWORK\n",
        )
        .unwrap();
        assert_eq!(two.len(), 2);
        assert!(matches!(two[1].body, NetworkBody::Raw(_)));
    }

    #[test]
    fn text_ids_sorted_like_tia() {
        let mut doc = parse(DOC).unwrap();
        set_network_text_id(&mut doc, 1, NETWORK_COMMENT, Some("MLC_c1")).unwrap();
        let keys: Vec<&str> = doc.block.networks[0]
            .pragmas
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .map(|e| e.key.as_str())
            .collect();
        assert_eq!(keys, ["S7_Language", "S7_NetworkComment", "S7_NetworkTitle"]);
        set_block_text_id(&mut doc, BLOCK_TITLE, Some("MLC_b")).unwrap();
        let keys: Vec<&str> = doc
            .header_pragmas
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .map(|e| e.key.as_str())
            .collect();
        assert_eq!(
            keys,
            [
                "S7_BlockTitle",
                "S7_Optimized",
                "S7_PreferredLanguage",
                "S7_Version"
            ]
        );
        let mut ids = text_ids(&doc);
        assert_eq!(ids.len(), 3);
        let id = new_text_id(&mut ids);
        assert!(id.starts_with("MLC_tm") && ids.contains(&id));
        assert!(set_network_text_id(&mut doc, 7, NETWORK_TITLE, Some("x")).is_err());
        set_network_text_id(&mut doc, 2, NETWORK_TITLE, None).unwrap();
        assert!(doc.print().contains(
            "    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            I_Contact"
        ));
    }

    #[test]
    fn rename() {
        let mut doc = parse(DOC).unwrap();
        rename_block(&mut doc, "TiaMcpCheck_1").unwrap();
        assert!(doc.print().contains("FUNCTION \"TiaMcpCheck_1\" : Void\n"));
        assert!(rename_block(&mut doc, "a\"b").is_err());
    }

    #[test]
    fn message_paths() {
        assert_eq!(
            network_of_message_path("PLC_1/Program blocks/T_LAD_81_branch_and_rail_or (FC2)/Network 1"),
            Some(1)
        );
        assert_eq!(
            network_of_message_path("PLC_1/Program blocks/X/Netzwerk 12"),
            Some(12)
        );
        assert_eq!(network_of_message_path("PLC_1/Program blocks/T_LAD (FC2)"), None);
        assert_eq!(network_of_message_path(""), None);
        assert_eq!(
            network_of_message_path("PLC_1/Program blocks/FC 3"),
            Some(3),
            "documented ambiguity: a block named `FC 3`"
        );
    }

    #[test]
    fn import_message_names_the_network() {
        // The shape of the real V21 message (lad-loop run 20261209-112517-lad7, case 83).
        let msg = "Error: \"The file contains inconsistencies that violate ZI rules.. Error in Network:  S7_Language := \"LAD\"  NETWORK\r\n  RUNG wire#powerrail\r\n   I_Conta ...\" ";
        assert_eq!(networks_of_import_message(DOC, msg), Some(vec![2]));
        let both = "Error in Network:  S7_Language := \"LAD\"  NETWORK\r\n  RUNG wire#powerrail\r\n ...";
        assert_eq!(
            networks_of_import_message(DOC, both),
            Some(vec![2]),
            "network 1 has a title in its pragma"
        );
        let body_only = "Error in Network:  NETWORK RUNG wire#powerrail Contact( #a ) ...";
        assert_eq!(networks_of_import_message(DOC, body_only), Some(vec![1]));
        assert_eq!(
            networks_of_import_message(DOC, "Import of block(s) failed."),
            None
        );
    }
}
