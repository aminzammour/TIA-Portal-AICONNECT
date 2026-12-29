//! Canonical printer reproducing TIA's SD layout (4-space indentation, one construct per line).

use super::{
    Call, Element, Member, Network, NetworkBody, Newline, Pragma, Rung, SdBlock, SdDocument, VarSection,
};

const STEP: usize = 4;

fn pad(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push(' ');
    }
}

fn blank(out: &mut String, n: usize) {
    for _ in 0..n {
        out.push('\n');
    }
}

pub(crate) fn pragma(out: &mut String, p: &Pragma, indent: usize) {
    pragma_sep(out, p, indent, ";");
}

/// Element pragmas separate multi-line entries with `"; "` (trailing space), block, network and
/// member pragmas with `";"` (both as exported by V21).
pub(crate) fn pragma_sep(out: &mut String, p: &Pragma, indent: usize, sep: &str) {
    pad(out, indent);
    if p.multiline {
        out.push_str("{\n");
        let last = p.entries.len().saturating_sub(1);
        for (i, e) in p.entries.iter().enumerate() {
            pad(out, indent + STEP);
            out.push_str(&e.key);
            out.push_str(" := \"");
            out.push_str(&e.value);
            out.push('"');
            if i != last {
                out.push_str(sep);
            }
            out.push('\n');
        }
        pad(out, indent);
        out.push_str("}\n");
    } else {
        out.push_str("{ ");
        out.push_str(&pragma_inline(p));
        out.push_str(" }\n");
    }
}

/// `k := "v"; k2 := "v2"` (no braces).
pub(crate) fn pragma_inline(p: &Pragma) -> String {
    p.entries
        .iter()
        .map(|e| format!("{} := \"{}\"", e.key, e.value))
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) fn member(out: &mut String, m: &Member, indent: usize) {
    if let Some(p) = &m.pragma {
        pragma(out, p, indent);
    }
    pad(out, indent);
    out.push_str(&m.name);
    out.push_str(" : ");
    out.push_str(&m.ty);
    if let Some(children) = &m.children {
        out.push('\n');
        for c in children {
            member(out, c, indent + STEP);
        }
        pad(out, indent);
        out.push_str("END_STRUCT;\n");
    } else {
        if let Some(init) = &m.init {
            out.push_str(" := ");
            out.push_str(init);
        }
        out.push_str(";\n");
    }
}

/// Section text without its leading blank lines.
pub(crate) fn section_body(out: &mut String, s: &VarSection, use_verbatim: bool) {
    match s {
        VarSection::Vars {
            keyword,
            members,
            verbatim,
            ..
        } => {
            if let (true, Some(v)) = (use_verbatim, verbatim) {
                out.push_str(v);
                return;
            }
            pad(out, STEP);
            out.push_str(keyword);
            out.push('\n');
            for m in members {
                member(out, m, 2 * STEP);
            }
            pad(out, STEP);
            out.push_str("END_VAR\n");
        }
        VarSection::TypeBody { members, verbatim } => {
            if let (true, Some(v)) = (use_verbatim, verbatim) {
                out.push_str(v);
                return;
            }
            for m in members {
                member(out, m, STEP);
            }
        }
        VarSection::Raw { text, .. } => out.push_str(text),
    }
}

fn section(out: &mut String, s: &VarSection, use_verbatim: bool) {
    let b = match s {
        VarSection::Vars { blank_before, .. } | VarSection::Raw { blank_before, .. } => *blank_before,
        VarSection::TypeBody { .. } => 0,
    };
    blank(out, b);
    section_body(out, s, use_verbatim);
}

/// Callee and argument list, no trailing newline.
pub(crate) fn call(out: &mut String, c: &Call, indent: usize) {
    if let Some(p) = &c.pragma {
        pragma_sep(out, p, indent, "; ");
    }
    if c.disabled_eno {
        pad(out, indent);
        out.push('\n');
    }
    pad(out, indent);
    out.push_str(&c.callee());
    if c.args.is_empty() {
        if c.positional.is_empty() {
            out.push_str("()");
        } else {
            out.push_str("( ");
            let parts: Vec<&str> = c.positional.iter().map(|o| o.text.as_str()).collect();
            out.push_str(&parts.join(", "));
            out.push_str(" )");
        }
        return;
    }
    out.push_str("(\n");
    let mut lines: Vec<String> = c.positional.iter().map(|o| o.text.clone()).collect();
    for a in &c.args {
        // TIA prints an unconnected parameter as `name =>` followed by two spaces.
        let v = if a.value.text.is_empty() {
            " "
        } else {
            a.value.text.as_str()
        };
        lines.push(format!("{} {} {}", a.name, a.dir.op(), v));
    }
    let last = lines.len() - 1;
    for (i, l) in lines.iter().enumerate() {
        pad(out, indent + STEP);
        out.push_str(l);
        if i != last {
            out.push(',');
        }
        out.push('\n');
    }
    pad(out, indent);
    out.push(')');
}

pub(crate) fn element(out: &mut String, e: &Element, indent: usize) {
    match e {
        Element::Call(c) => call(out, c, indent),
        Element::Wire(w) => {
            pad(out, indent);
            out.push_str(&w.to_string());
        }
        Element::Raw(t) => {
            pad(out, indent);
            out.push_str(t);
        }
    }
    out.push('\n');
}

pub(crate) fn rung(out: &mut String, r: &Rung, indent: usize) {
    pad(out, indent);
    out.push_str("RUNG ");
    out.push_str(&r.start.to_string());
    out.push('\n');
    for e in &r.elements {
        element(out, e, indent + STEP);
    }
    pad(out, indent);
    out.push_str("END_RUNG");
    if let Some(end) = &r.end {
        out.push(' ');
        out.push_str(&end.to_string());
    }
    out.push('\n');
}

/// Body lines of a network (between `NETWORK` and `END_NETWORK`), canonical rendering.
pub(crate) fn network_body(out: &mut String, b: &NetworkBody) {
    match b {
        NetworkBody::Lad(rungs) => {
            for r in rungs {
                rung(out, r, 2 * STEP);
            }
        }
        NetworkBody::Raw(t) => out.push_str(t),
    }
}

/// Canonical text of one network (pragma, `NETWORK` ... `END_NETWORK`), `\n` newlines.
pub(crate) fn print_network(out: &mut String, n: &Network) {
    network(out, n, false);
}

fn network(out: &mut String, n: &Network, use_verbatim: bool) {
    blank(out, n.blank_before);
    if let Some(p) = &n.pragmas {
        pragma(out, p, STEP);
    }
    pad(out, STEP);
    out.push_str("NETWORK\n");
    match (&n.verbatim, use_verbatim) {
        (Some(v), true) => out.push_str(v),
        _ => network_body(out, &n.body),
    }
    pad(out, STEP);
    out.push_str("END_NETWORK\n");
}

pub(crate) fn header_line(out: &mut String, b: &SdBlock) {
    out.push_str(b.kind.keyword());
    if b.kind != super::BlockKind::Type {
        out.push(' ');
        if b.name_quoted {
            out.push('"');
            out.push_str(&b.name);
            out.push('"');
        } else {
            out.push_str(&b.name);
        }
        if let Some(rt) = &b.return_type {
            out.push_str(" : ");
            out.push_str(rt);
        }
    }
    out.push('\n');
}

/// Document text with `\n` newlines and no BOM.
pub(crate) fn document_lf(doc: &SdDocument, use_verbatim: bool) -> String {
    let mut out = String::new();
    if let Some(p) = &doc.header_pragmas {
        pragma(&mut out, p, 0);
    }
    let b = &doc.block;
    header_line(&mut out, b);
    if let Some(p) = &b.attrs {
        pragma(&mut out, p, STEP);
    }
    for s in &b.sections {
        section(&mut out, s, use_verbatim);
    }
    for n in &b.networks {
        network(&mut out, n, use_verbatim);
    }
    if let Some(t) = &b.tail_raw {
        out.push_str(t);
    }
    blank(&mut out, b.blank_before_end);
    out.push_str("END_");
    out.push_str(b.kind.keyword());
    out.push_str(&doc.trailing);
    out
}

fn finish(doc: &SdDocument, lf: &str) -> String {
    let mut out = String::with_capacity(lf.len() + lf.len() / 16 + 3);
    if doc.bom {
        out.push('\u{feff}');
    }
    match doc.newline {
        Newline::Lf => out.push_str(lf),
        Newline::CrLf => out.push_str(&lf.replace('\n', "\r\n")),
    }
    out
}

impl SdDocument {
    /// Exact text: uses `verbatim` overrides, so `print(parse(x)) == x`.
    pub fn print(&self) -> String {
        if let Some(v) = &self.verbatim {
            let mut out = String::new();
            if self.bom {
                out.push('\u{feff}');
            }
            out.push_str(v);
            return out;
        }
        finish(self, &document_lf(self, true))
    }

    /// Canonical TIA layout of the structured tree, ignoring every `verbatim` override
    /// (raw sections, raw networks and raw elements are still printed as they are).
    pub fn print_canonical(&self) -> String {
        finish(self, &document_lf(self, false))
    }
}
