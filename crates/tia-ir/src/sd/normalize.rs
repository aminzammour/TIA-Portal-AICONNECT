//! Normalization and semantic comparison ("did TIA re-export what we meant?").

use std::collections::HashMap;
use std::fmt;

use super::lexer::{canon_expr, plain_quoted};
use super::printer::pragma_inline;
use super::{
    Call, Element, Member, Network, NetworkBody, Newline, Operand, Pragma, SdDocument, VarSection, WireRef,
};

/// What [`normalize`] ignores beyond formatting, BOM, newlines and wire numbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NormalizeOptions {
    /// Drop `S7_NetworkTitle` from network pragmas.
    pub ignore_network_titles: bool,
    /// Drop `S7_NetworkComment` and `S7_BlockComment` (MLC text ids that change on re-export).
    pub ignore_comments: bool,
    /// Compare unquoted identifiers, keywords and literals case-sensitively (default: SCL rules,
    /// case-insensitive).
    pub case_sensitive: bool,
}

/// One semantic difference between an expected and an actual document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    /// Location, e.g. `network #2 / rung #1 / element #3` (1-based).
    pub path: String,
    /// Expected rendering.
    pub expected: String,
    /// Actual rendering.
    pub actual: String,
}

impl fmt::Display for Diff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: expected `{}`, found `{}`",
            self.path, self.expected, self.actual
        )
    }
}

fn norm_pragma(p: &Option<Pragma>, drop: &[&str]) -> Option<Pragma> {
    let mut p = p.clone()?;
    p.entries.retain(|e| !drop.contains(&e.key.as_str()));
    p.entries.sort_by(|a, b| a.key.cmp(&b.key));
    if p.entries.is_empty() {
        return None;
    }
    p.multiline = p.entries.len() > 1;
    Some(p)
}

struct WireMap {
    map: HashMap<String, String>,
}

impl WireMap {
    fn rename(&mut self, w: &WireRef) -> WireRef {
        match w {
            WireRef::Powerrail => WireRef::Powerrail,
            WireRef::Named(id) => {
                let n = self.map.len() + 1;
                let new = self
                    .map
                    .entry(id.clone())
                    .or_insert_with(|| format!("w{n}"))
                    .clone();
                WireRef::Named(new)
            }
        }
    }

    fn operand(&mut self, o: &Operand, cs: bool) -> Operand {
        match o.wire() {
            Some(w) => Operand {
                text: self.rename(&w).to_string(),
            },
            None => Operand {
                text: canon_expr(&o.text, cs),
            },
        }
    }
}

fn norm_ident(s: &str, cs: bool) -> String {
    if cs || s.starts_with('"') {
        s.to_string()
    } else {
        s.to_lowercase()
    }
}

/// Interface member names: `"a"` and `a` are the same name (TIA quotes some local names on
/// export); names that need their quotes (`"My Var"`) are kept as written.
fn norm_member_name(s: &str, cs: bool) -> String {
    match plain_quoted(s) {
        Some(inner) => norm_ident(inner, cs),
        None => norm_ident(s, cs),
    }
}

fn norm_call(c: &Call, wm: &mut WireMap, cs: bool) -> Call {
    Call {
        pragma: norm_pragma(&c.pragma, &[]),
        instance: c.instance.as_ref().map(|i| wm.operand(i, cs)),
        name: norm_ident(&c.name, cs),
        args: c
            .args
            .iter()
            .map(|a| super::Arg {
                name: norm_ident(&a.name, cs),
                dir: a.dir,
                value: wm.operand(&a.value, cs),
            })
            .collect(),
        positional: c.positional.iter().map(|o| wm.operand(o, cs)).collect(),
        disabled_eno: c.disabled_eno,
    }
}

fn norm_member(m: &Member, cs: bool) -> Member {
    Member {
        pragma: norm_pragma(&m.pragma, &[]),
        name: norm_member_name(&m.name, cs),
        ty: canon_expr(&m.ty, cs),
        init: m.init.as_ref().map(|i| canon_expr(i, cs)),
        children: m
            .children
            .as_ref()
            .map(|c| c.iter().map(|m| norm_member(m, cs)).collect()),
    }
}

fn norm_network(n: &Network, o: NormalizeOptions) -> Network {
    let mut drop = Vec::new();
    if o.ignore_network_titles {
        drop.push("S7_NetworkTitle");
    }
    if o.ignore_comments {
        drop.push("S7_NetworkComment");
    }
    let cs = o.case_sensitive;
    let body = match &n.body {
        NetworkBody::Raw(t) => NetworkBody::Raw(canon_lines(t, cs)),
        NetworkBody::Lad(rungs) => {
            let mut wm = WireMap { map: HashMap::new() };
            NetworkBody::Lad(
                rungs
                    .iter()
                    .map(|r| super::Rung {
                        start: wm.rename(&r.start),
                        elements: r
                            .elements
                            .iter()
                            .map(|e| match e {
                                Element::Call(c) => Element::Call(norm_call(c, &mut wm, cs)),
                                Element::Wire(w) => Element::Wire(wm.rename(w)),
                                Element::Raw(t) => Element::Raw(canon_expr(t, cs)),
                            })
                            .collect(),
                        end: r.end.as_ref().map(|w| wm.rename(w)),
                    })
                    .collect(),
            )
        }
    };
    Network {
        pragmas: norm_pragma(&n.pragmas, &drop),
        body,
        blank_before: 0,
        verbatim: None,
    }
}

/// Canonical form: no trivia (BOM, newlines, blank lines, verbatim text, pragma layout), sorted
/// pragma entries, canonical expression spelling, wires renamed `w1`, `w2`, ... per network in
/// order of first appearance.
pub fn normalize(doc: &SdDocument, o: NormalizeOptions) -> SdDocument {
    let cs = o.case_sensitive;
    let mut header_drop = Vec::new();
    if o.ignore_comments {
        header_drop.push("S7_BlockComment");
    }
    let mut d = doc.clone();
    d.clear_verbatim();
    d.bom = false;
    d.newline = Newline::Lf;
    d.trailing = "\n".to_string();
    d.header_pragmas = norm_pragma(&doc.header_pragmas, &header_drop);
    let b = &mut d.block;
    if !cs && !b.name_quoted {
        b.name = b.name.to_lowercase();
    }
    b.return_type = b.return_type.as_ref().map(|t| canon_expr(t, cs));
    b.attrs = norm_pragma(&b.attrs, &[]);
    b.blank_before_end = 0;
    b.tail_raw = b.tail_raw.as_ref().map(|t| canon_lines(t, cs));
    for s in &mut b.sections {
        match s {
            VarSection::Vars {
                keyword,
                members,
                blank_before,
                ..
            } => {
                *keyword = keyword.split_whitespace().collect::<Vec<_>>().join(" ");
                if !cs {
                    *keyword = keyword.to_uppercase();
                }
                *members = members.iter().map(|m| norm_member(m, cs)).collect();
                *blank_before = 0;
            }
            VarSection::TypeBody { members, .. } => {
                *members = members.iter().map(|m| norm_member(m, cs)).collect();
            }
            VarSection::Raw { text, blank_before } => {
                *text = canon_lines(text, cs);
                *blank_before = 0;
            }
        }
    }
    b.networks = b.networks.iter().map(|n| norm_network(n, o)).collect();
    d
}

/// [`semantic_eq_with`] with default options.
pub fn semantic_eq(expected: &SdDocument, actual: &SdDocument) -> Result<(), Vec<Diff>> {
    semantic_eq_with(expected, actual, NormalizeOptions::default())
}

/// Compares two documents after [`normalize`]; returns every difference found.
pub fn semantic_eq_with(
    expected: &SdDocument,
    actual: &SdDocument,
    o: NormalizeOptions,
) -> Result<(), Vec<Diff>> {
    let a = normalize(expected, o);
    let b = normalize(actual, o);
    if a == b {
        return Ok(());
    }
    let mut out = Vec::new();
    diff_docs(&a, &b, (expected, actual), &mut out);
    if out.is_empty() {
        // Structural difference not covered by the walkers below: report the whole document.
        out.push(Diff {
            path: "document".to_string(),
            expected: a.print_canonical(),
            actual: b.print_canonical(),
        });
    }
    Err(out)
}

fn push(out: &mut Vec<Diff>, path: impl Into<String>, e: impl Into<String>, a: impl Into<String>) {
    out.push(Diff {
        path: path.into(),
        expected: e.into(),
        actual: a.into(),
    });
}

fn opt_pragma(p: &Option<Pragma>) -> String {
    p.as_ref()
        .map(|p| format!("{{ {} }}", pragma_inline(p)))
        .unwrap_or_else(|| "(none)".to_string())
}

/// One-line rendering of an element for messages.
pub(crate) fn element_inline(e: &Element) -> String {
    match e {
        Element::Wire(w) => w.to_string(),
        Element::Raw(t) => format!("raw: {t}"),
        Element::Call(c) => {
            let mut s = String::new();
            if let Some(p) = &c.pragma {
                s.push_str(&format!("{{ {} }} ", pragma_inline(p)));
            }
            if c.disabled_eno {
                s.push_str("[ENO disabled] ");
            }
            s.push_str(&c.callee());
            let mut parts: Vec<String> = c.positional.iter().map(|o| o.text.clone()).collect();
            parts.extend(
                c.args
                    .iter()
                    .map(|a| format!("{} {} {}", a.name, a.dir.op(), a.value.text)),
            );
            s.push('(');
            s.push_str(&parts.join(", "));
            s.push(')');
            s
        }
    }
}

fn member_lines(ms: &[Member], prefix: &str, out: &mut Vec<(String, String)>) {
    for m in ms {
        let path = format!("{prefix}{}", m.name);
        let mut d = format!("{} : {}", m.name, m.ty);
        if let Some(i) = &m.init {
            d.push_str(&format!(" := {i}"));
        }
        if m.pragma.is_some() {
            d.push_str(&format!(" {}", opt_pragma(&m.pragma)));
        }
        out.push((path.clone(), d));
        if let Some(c) = &m.children {
            member_lines(c, &format!("{path}."), out);
        }
    }
}

fn section_summary(s: &VarSection) -> (String, Vec<(String, String)>) {
    let mut lines = Vec::new();
    match s {
        VarSection::Vars { keyword, members, .. } => {
            member_lines(members, "", &mut lines);
            (keyword.clone(), lines)
        }
        VarSection::TypeBody { members, .. } => {
            member_lines(members, "", &mut lines);
            ("TYPE".to_string(), lines)
        }
        VarSection::Raw { text, .. } => ("raw".to_string(), vec![(String::new(), text.clone())]),
    }
}

/// Walks the normalized documents `a`, `b`; messages render the original elements and members
/// (`orig`), which have the same shape.
fn diff_docs(a: &SdDocument, b: &SdDocument, orig: (&SdDocument, &SdDocument), out: &mut Vec<Diff>) {
    if a.header_pragmas != b.header_pragmas {
        push(
            out,
            "block pragma",
            opt_pragma(&a.header_pragmas),
            opt_pragma(&b.header_pragmas),
        );
    }
    let (x, y) = (&a.block, &b.block);
    if x.kind != y.kind {
        push(out, "block kind", x.kind.keyword(), y.kind.keyword());
    }
    if x.name != y.name || x.name_quoted != y.name_quoted {
        push(out, "block name", &x.name, &y.name);
    }
    if x.return_type != y.return_type {
        push(
            out,
            "block type",
            x.return_type.clone().unwrap_or_default(),
            y.return_type.clone().unwrap_or_default(),
        );
    }
    if x.attrs != y.attrs {
        push(
            out,
            "block attributes",
            opt_pragma(&x.attrs),
            opt_pragma(&y.attrs),
        );
    }
    if x.sections.len() != y.sections.len() {
        push(
            out,
            "interface",
            format!("{} sections", x.sections.len()),
            format!("{} sections", y.sections.len()),
        );
    }
    for (i, (sa, sb)) in x.sections.iter().zip(&y.sections).enumerate() {
        if sa == sb {
            continue;
        }
        let (ka, la) = section_summary(sa);
        let (kb, lb) = section_summary(sb);
        let path = format!("section #{} ({ka})", i + 1);
        if ka != kb {
            push(out, path.clone(), &ka, &kb);
        }
        let n = la.len().max(lb.len());
        for j in 0..n {
            match (la.get(j), lb.get(j)) {
                (Some(p), Some(q)) if p == q => {}
                (p, q) => push(
                    out,
                    format!("{path} / member #{}", j + 1),
                    p.map(|_| orig_member(orig.0, i, j))
                        .unwrap_or_else(|| "(none)".into()),
                    q.map(|_| orig_member(orig.1, i, j))
                        .unwrap_or_else(|| "(none)".into()),
                ),
            }
        }
    }
    if x.networks.len() != y.networks.len() {
        push(
            out,
            "networks",
            format!("{} networks", x.networks.len()),
            format!("{} networks", y.networks.len()),
        );
    }
    for (i, (na, nb)) in x.networks.iter().zip(&y.networks).enumerate() {
        let path = format!("network #{}", i + 1);
        if na.pragmas != nb.pragmas {
            push(
                out,
                format!("{path} / pragma"),
                opt_pragma(&na.pragmas),
                opt_pragma(&nb.pragmas),
            );
        }
        match (&na.body, &nb.body) {
            (NetworkBody::Raw(p), NetworkBody::Raw(q)) => {
                if p != q {
                    push(out, format!("{path} / body"), p, q);
                }
            }
            (NetworkBody::Lad(ra), NetworkBody::Lad(rb)) => {
                if ra.len() != rb.len() {
                    push(
                        out,
                        format!("{path} / rungs"),
                        format!("{} rungs", ra.len()),
                        format!("{} rungs", rb.len()),
                    );
                }
                for (r, (p, q)) in ra.iter().zip(rb).enumerate() {
                    let rp = format!("{path} / rung #{}", r + 1);
                    if p.start != q.start {
                        push(
                            out,
                            format!("{rp} / start"),
                            p.start.to_string(),
                            q.start.to_string(),
                        );
                    }
                    let m = p.elements.len().max(q.elements.len());
                    for e in 0..m {
                        match (p.elements.get(e), q.elements.get(e)) {
                            (Some(u), Some(v)) if u == v => {}
                            (u, v) => push(
                                out,
                                format!("{rp} / element #{}", e + 1),
                                u.map(|_| orig_element(orig.0, i, r, e))
                                    .unwrap_or_else(|| "(none)".into()),
                                v.map(|_| orig_element(orig.1, i, r, e))
                                    .unwrap_or_else(|| "(none)".into()),
                            ),
                        }
                    }
                    if p.end != q.end {
                        let f = |w: &Option<WireRef>| {
                            w.as_ref()
                                .map(ToString::to_string)
                                .unwrap_or_else(|| "(none)".into())
                        };
                        push(out, format!("{rp} / end"), f(&p.end), f(&q.end));
                    }
                }
            }
            (p, q) => {
                let k = |b: &NetworkBody| match b {
                    NetworkBody::Lad(_) => "LAD rungs",
                    NetworkBody::Raw(_) => "raw text",
                };
                push(out, format!("{path} / body kind"), k(p), k(q));
            }
        }
    }
    if x.tail_raw != y.tail_raw {
        push(
            out,
            "block tail",
            x.tail_raw.clone().unwrap_or_default(),
            y.tail_raw.clone().unwrap_or_default(),
        );
    }
}

fn orig_member(d: &SdDocument, section: usize, idx: usize) -> String {
    d.block
        .sections
        .get(section)
        .map(section_summary)
        .and_then(|(_, lines)| lines.get(idx).map(|l| l.1.clone()))
        .unwrap_or_default()
}

fn orig_element(d: &SdDocument, net: usize, rung: usize, el: usize) -> String {
    match d.block.networks.get(net).map(|n| &n.body) {
        Some(NetworkBody::Lad(rs)) => rs
            .get(rung)
            .and_then(|r| r.elements.get(el))
            .map(element_inline)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Canonical spelling of a block of raw lines, kept printable: one line, newline-terminated.
fn canon_lines(t: &str, cs: bool) -> String {
    let c = canon_expr(t, cs);
    if c.is_empty() { c } else { format!("{c}\n") }
}
