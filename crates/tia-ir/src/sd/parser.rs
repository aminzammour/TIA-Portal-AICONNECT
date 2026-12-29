//! Parser: line-oriented for the file structure, token-oriented inside LAD rungs.

use std::fmt;

use super::lexer::{TokKind, Token, tokenize};
use super::{
    Arg, ArgDir, BlockKind, Call, Element, Member, Network, NetworkBody, Newline, Operand, Pragma,
    PragmaEntry, Rung, SdBlock, SdDocument, VarSection, WireRef, printer,
};

/// Fatal parse error (the text is not a single SD program unit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// 1-based line.
    pub line: usize,
    /// What went wrong.
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

fn err(line: usize, message: impl Into<String>) -> ParseError {
    ParseError {
        line: line + 1,
        message: message.into(),
    }
}

/// Parses a `.s7dcl` document. Never drops text: whatever is not understood is kept verbatim
/// (see [`SdDocument::fallbacks`]). Fails only when no `<KIND> ... END_<KIND>` unit is found.
pub fn parse(src: &str) -> Result<SdDocument, ParseError> {
    let (bom, rest) = match src.strip_prefix('\u{feff}') {
        Some(r) => (true, r),
        None => (false, src),
    };
    let newline = if rest.contains("\r\n") {
        Newline::CrLf
    } else {
        Newline::Lf
    };
    let text = match newline {
        Newline::CrLf => rest.replace("\r\n", "\n"),
        Newline::Lf => rest.to_string(),
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut doc = parse_lines(&lines, bom, newline)?;
    if doc.print() != src {
        doc.verbatim = Some(rest.to_string());
    }
    Ok(doc)
}

/// Line content without its newline.
fn body(l: &str) -> &str {
    l.strip_suffix('\n').unwrap_or(l)
}

/// Brace depth change of a line, ignoring braces inside double-quoted strings.
fn brace_delta(l: &str) -> i64 {
    let mut d = 0;
    let mut in_q = false;
    for c in l.chars() {
        match c {
            '"' => in_q = !in_q,
            '{' if !in_q => d += 1,
            '}' if !in_q => d -= 1,
            _ => {}
        }
    }
    d
}

/// Collects a `{ ... }` pragma starting at `lines[i]`; returns the pragma and the index after it.
fn collect_pragma(lines: &[&str], i: usize) -> Option<(Pragma, usize)> {
    let mut depth = 0;
    let mut j = i;
    let mut joined = String::new();
    loop {
        let l = lines.get(j)?;
        depth += brace_delta(l);
        joined.push_str(l);
        j += 1;
        if depth <= 0 {
            break;
        }
    }
    let t = joined.trim();
    let inner = t.strip_prefix('{')?.strip_suffix('}')?;
    let mut p = parse_pragma_inner(inner)?;
    p.multiline = j - i > 1;
    Some((p, j))
}

/// Parses `k := "v"; k2 := "v2"` (text between the braces).
pub(crate) fn parse_pragma_inner(inner: &str) -> Option<Pragma> {
    let mut entries = Vec::new();
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    for c in inner.chars() {
        match c {
            '"' => {
                in_q = !in_q;
                cur.push(c);
            }
            ';' if !in_q => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if in_q {
        return None;
    }
    parts.push(cur);
    for p in parts {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        let (k, v) = p.split_once(":=")?;
        let key = k.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let v = v.trim().strip_prefix('"')?.strip_suffix('"')?;
        if v.contains('"') {
            return None;
        }
        entries.push(PragmaEntry {
            key: key.to_string(),
            value: v.to_string(),
        });
    }
    Some(Pragma {
        entries,
        multiline: false,
    })
}

fn is_section_start(t: &str) -> bool {
    t == "VAR" || t.starts_with("VAR_") || t.starts_with("VAR ")
}

fn parse_lines(lines: &[&str], bom: bool, newline: Newline) -> Result<SdDocument, ParseError> {
    let mut i = 0;
    while i < lines.len() && lines[i].trim().is_empty() {
        i += 1;
    }
    let mut header_pragmas = None;
    if lines.get(i).is_some_and(|l| l.trim_start().starts_with('{')) {
        let (p, j) = collect_pragma(lines, i).ok_or_else(|| err(i, "unparseable block pragma"))?;
        header_pragmas = Some(p);
        i = j;
    }
    let header = body(lines.get(i).ok_or_else(|| err(i, "missing block header"))?);
    let header = header.trim();
    let (kw, rest) = match header.split_once(char::is_whitespace) {
        Some((k, r)) => (k, r.trim()),
        None => (header, ""),
    };
    if kw.is_empty() || !kw.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
        return Err(err(i, format!("expected a block keyword, found `{header}`")));
    }
    let kind = BlockKind::from_keyword(kw);
    let mut block = SdBlock::new(kind.clone(), "");
    if kind == BlockKind::Type {
        if !rest.is_empty() {
            return Err(err(i, "unexpected text after TYPE"));
        }
    } else {
        let (name, quoted, after) = if let Some(r) = rest.strip_prefix('"') {
            let p = r.find('"').ok_or_else(|| err(i, "unterminated block name"))?;
            (&r[..p], true, r[p + 1..].trim())
        } else {
            let p = rest
                .find(|c: char| c.is_whitespace() || c == ':')
                .unwrap_or(rest.len());
            (&rest[..p], false, rest[p..].trim())
        };
        if name.is_empty() {
            return Err(err(i, "missing block name"));
        }
        block.name = name.to_string();
        block.name_quoted = quoted;
        if let Some(rt) = after.strip_prefix(':') {
            block.return_type = Some(rt.trim().to_string());
        } else if !after.is_empty() {
            return Err(err(i, format!("unexpected header text `{after}`")));
        }
    }
    let end_kw = format!("END_{kw}");
    let end = (i + 1..lines.len())
        .rev()
        .find(|&j| lines[j].trim_start().starts_with(&end_kw))
        .ok_or_else(|| err(i, format!("missing {end_kw}")))?;
    let end_line = lines[end];
    let after_end = &end_line[end_line.find(&end_kw).unwrap_or(0) + end_kw.len()..];
    let mut trailing = after_end.to_string();
    for l in &lines[end + 1..] {
        trailing.push_str(l);
    }
    let inner = &lines[i + 1..end];
    if kind == BlockKind::Type {
        parse_type_body(inner, &mut block);
    } else {
        parse_block_body(inner, &mut block);
    }
    Ok(SdDocument {
        bom,
        newline,
        header_pragmas,
        block,
        trailing,
        verbatim: None,
    })
}

fn parse_type_body(lines: &[&str], block: &mut SdBlock) {
    if lines.is_empty() {
        return;
    }
    let text: String = lines.concat();
    let mut k = 0;
    match parse_members(lines, &mut k, false) {
        Some(members) => {
            if let Some(first) = members.first() {
                block.name = first.name.trim_matches('"').to_string();
            }
            let mut s = VarSection::TypeBody {
                members,
                verbatim: None,
            };
            let mut canon = String::new();
            printer::section_body(&mut canon, &s, false);
            if canon != text
                && let VarSection::TypeBody { verbatim, .. } = &mut s
            {
                *verbatim = Some(text);
            }
            block.sections.push(s);
        }
        None => block.sections.push(VarSection::Raw {
            text,
            blank_before: 0,
        }),
    }
}

fn parse_block_body(lines: &[&str], block: &mut SdBlock) {
    let mut k = 0;
    let mut seg_start = 0;
    let mut blank = 0;
    let mut pending: Option<(Pragma, usize)> = None; // pragma + blank lines before it
    let mut networks_started = false;
    let mut tail_from: Option<usize> = None;
    while k < lines.len() {
        let t = lines[k].trim();
        if t.is_empty() {
            blank += 1;
            k += 1;
            continue;
        }
        if is_section_start(t) && !networks_started {
            if let Some((p, pb)) = pending.take() {
                // Pragma before the first section: block attribute.
                if block.attrs.is_some() || !block.sections.is_empty() || pb != 0 || blank != 0 {
                    tail_from = Some(seg_start);
                    break;
                }
                block.attrs = Some(p);
            }
            let Some(e) = (k + 1..lines.len()).find(|&j| lines[j].trim() == "END_VAR") else {
                tail_from = Some(seg_start);
                break;
            };
            block.sections.push(parse_section(&lines[k..=e], blank));
            blank = 0;
            k = e + 1;
            seg_start = k;
            continue;
        }
        if t.starts_with('{') && pending.is_none() {
            match collect_pragma(lines, k) {
                Some((p, j)) => {
                    pending = Some((p, blank));
                    blank = 0;
                    k = j;
                    continue;
                }
                None => {
                    tail_from = Some(seg_start);
                    break;
                }
            }
        }
        if t == "NETWORK" {
            let Some(e) = (k + 1..lines.len()).find(|&j| lines[j].trim() == "END_NETWORK") else {
                tail_from = Some(seg_start);
                break;
            };
            let (pragmas, blank_before) = match pending.take() {
                Some((p, pb)) => {
                    if blank != 0 {
                        tail_from = Some(seg_start);
                        break;
                    }
                    (Some(p), pb)
                }
                None => (None, blank),
            };
            let text: String = lines[k + 1..e].concat();
            block.networks.push(build_network(pragmas, text, blank_before));
            networks_started = true;
            blank = 0;
            k = e + 1;
            seg_start = k;
            continue;
        }
        tail_from = Some(seg_start);
        break;
    }
    match tail_from {
        Some(s) => block.tail_raw = Some(lines[s..].concat()),
        None => {
            if pending.is_some() {
                block.tail_raw = Some(lines[seg_start..].concat());
            } else {
                block.blank_before_end = blank;
            }
        }
    }
}

fn parse_section(lines: &[&str], blank_before: usize) -> VarSection {
    let text: String = lines.concat();
    let keyword = lines[0].trim().to_string();
    let inner = &lines[1..lines.len() - 1];
    let mut k = 0;
    match parse_members(inner, &mut k, false) {
        Some(members) => {
            let mut s = VarSection::Vars {
                keyword,
                members,
                blank_before,
                verbatim: None,
            };
            let mut canon = String::new();
            printer::section_body(&mut canon, &s, false);
            if canon != text
                && let VarSection::Vars { verbatim, .. } = &mut s
            {
                *verbatim = Some(text);
            }
            s
        }
        None => VarSection::Raw { text, blank_before },
    }
}

/// Splits `text` at the first `:=` that is outside quotes/brackets.
fn split_init(s: &str) -> (&str, Option<&str>) {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut q: Option<u8> = None;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match q {
            Some(qc) => {
                if c == qc {
                    q = None;
                }
            }
            None => match c {
                b'"' | b'\'' => q = Some(c),
                b'[' | b'(' => depth += 1,
                b']' | b')' => depth -= 1,
                b':' if depth == 0 && b.get(i + 1) == Some(&b'=') => {
                    return (s[..i].trim(), Some(s[i + 2..].trim()));
                }
                _ => {}
            },
        }
        i += 1;
    }
    (s.trim(), None)
}

fn parse_members(lines: &[&str], k: &mut usize, in_struct: bool) -> Option<Vec<Member>> {
    let mut members = Vec::new();
    let mut pending: Option<Pragma> = None;
    loop {
        let Some(line) = lines.get(*k) else {
            return if in_struct || pending.is_some() {
                None
            } else {
                Some(members)
            };
        };
        let t = line.trim();
        if t.is_empty() {
            return None;
        }
        if t == "END_STRUCT;" {
            if !in_struct || pending.is_some() {
                return None;
            }
            *k += 1;
            return Some(members);
        }
        if t.starts_with('{') {
            if pending.is_some() {
                return None;
            }
            let (p, j) = collect_pragma(lines, *k)?;
            pending = Some(p);
            *k = j;
            continue;
        }
        // name : rest
        let (name, after) = if let Some(r) = t.strip_prefix('"') {
            let p = r.find('"')?;
            (&t[..p + 2], &r[p + 1..])
        } else {
            let p = t.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
            (&t[..p], &t[p..])
        };
        if name.is_empty() || name == "\"\"" {
            return None;
        }
        let rest = after.trim_start().strip_prefix(':')?.trim();
        if rest.is_empty() || rest.contains("//") || rest.contains("(*") {
            return None;
        }
        *k += 1;
        if let Some(leaf) = rest.strip_suffix(';') {
            let (ty, init) = split_init(leaf);
            if ty.is_empty() {
                return None;
            }
            members.push(Member {
                pragma: pending.take(),
                name: name.to_string(),
                ty: ty.to_string(),
                init: init.map(str::to_string),
                children: None,
            });
        } else if rest.to_ascii_uppercase().ends_with("STRUCT") {
            let children = parse_members(lines, k, true)?;
            members.push(Member {
                pragma: pending.take(),
                name: name.to_string(),
                ty: rest.to_string(),
                init: None,
                children: Some(children),
            });
        } else {
            return None;
        }
    }
}

fn build_network(pragmas: Option<Pragma>, text: String, blank_before: usize) -> Network {
    let lang = pragmas.as_ref().and_then(|p| p.get("S7_Language")).unwrap_or("");
    let graphic = !(lang.eq_ignore_ascii_case("SCL") || lang.eq_ignore_ascii_case("STL"));
    let mut net = Network {
        pragmas,
        body: NetworkBody::Raw(text.clone()),
        blank_before,
        verbatim: None,
    };
    if graphic && let Some(rungs) = parse_rungs(&text) {
        net.body = NetworkBody::Lad(rungs);
        let mut canon = String::new();
        printer::network_body(&mut canon, &net.body);
        if canon != text {
            net.verbatim = Some(text);
        }
    }
    net
}

/// Parses the rungs of a LAD network body (whitespace-insensitive). `None` if the body is not a
/// sequence of `RUNG ... END_RUNG`.
pub(crate) fn parse_rungs(src: &str) -> Option<Vec<Rung>> {
    let toks = tokenize(src);
    if toks.iter().any(|t| t.kind == TokKind::Bad) {
        return None;
    }
    let mut p = RungParser { src, toks, i: 0 };
    let mut rungs = Vec::new();
    while p.i < p.toks.len() {
        rungs.push(p.rung()?);
    }
    Some(rungs)
}

struct RungParser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    i: usize,
}

impl RungParser<'_> {
    fn text(&self, t: Token) -> &str {
        &self.src[t.start..t.end]
    }

    fn peek(&self) -> Option<Token> {
        self.toks.get(self.i).copied()
    }

    fn is_kw(&self, t: Token, kw: &str) -> bool {
        t.kind == TokKind::Ident && self.text(t).eq_ignore_ascii_case(kw)
    }

    fn is_punct(&self, t: Token, p: &str) -> bool {
        t.kind == TokKind::Punct && self.text(t) == p
    }

    fn wire(&self, t: Token) -> Option<WireRef> {
        if t.kind == TokKind::Typed {
            WireRef::parse(self.text(t))
        } else {
            None
        }
    }

    fn rung(&mut self) -> Option<Rung> {
        let t = self.peek()?;
        if !self.is_kw(t, "RUNG") {
            return None;
        }
        self.i += 1;
        let start = self.wire(self.peek()?)?;
        self.i += 1;
        let mut elements = Vec::new();
        let mut pending: Option<(Pragma, usize, usize)> = None;
        loop {
            let t = self.peek()?;
            if self.is_kw(t, "END_RUNG") {
                self.i += 1;
                if let Some((_, s, e)) = pending.take() {
                    elements.push(Element::Raw(self.src[s..e].to_string()));
                }
                let end = match self.peek().and_then(|n| self.wire(n)) {
                    Some(w) => {
                        self.i += 1;
                        Some(w)
                    }
                    None => None,
                };
                return Some(Rung { start, elements, end });
            }
            if self.is_punct(t, "{") && pending.is_none() {
                if let Some((p, s, e)) = self.element_pragma() {
                    pending = Some((p, s, e));
                    continue;
                }
                elements.push(self.raw());
                continue;
            }
            if let Some(w) = self.wire(t) {
                if let Some((_, s, e)) = pending.take() {
                    elements.push(Element::Raw(self.src[s..e].to_string()));
                }
                self.i += 1;
                elements.push(Element::Wire(w));
                continue;
            }
            let save = self.i;
            let blank_line = self.blank_lines_before(save) > 0;
            match self.call() {
                Some(mut c) => {
                    c.pragma = pending.take().map(|(p, _, _)| p);
                    c.disabled_eno = blank_line;
                    elements.push(Element::Call(c));
                }
                None => {
                    self.i = save;
                    if let Some((_, s, e)) = pending.take() {
                        elements.push(Element::Raw(self.src[s..e].to_string()));
                    }
                    elements.push(self.raw());
                }
            }
        }
    }

    /// Whitespace-only lines between token `i - 1` and token `i`.
    fn blank_lines_before(&self, i: usize) -> usize {
        let start = if i == 0 { 0 } else { self.toks[i - 1].end };
        let gap = &self.src[start..self.toks[i].start];
        gap.matches('\n').count().saturating_sub(1)
    }

    /// `{ ... }` at the cursor → pragma and its source span.
    fn element_pragma(&mut self) -> Option<(Pragma, usize, usize)> {
        let open = self.peek()?;
        let mut j = self.i + 1;
        while j < self.toks.len() && !self.is_punct(self.toks[j], "}") {
            if self.is_punct(self.toks[j], "{") || self.toks[j].kind == TokKind::Comment {
                return None;
            }
            j += 1;
        }
        let close = *self.toks.get(j)?;
        let inner = &self.src[open.end..close.start];
        let mut p = parse_pragma_inner(inner)?;
        p.multiline = self.src[open.start..close.end].contains('\n');
        self.i = j + 1;
        Some((p, open.start, close.end))
    }

    /// Unknown construct: tokens until the end of the line at bracket depth 0 (or `END_RUNG`).
    fn raw(&mut self) -> Element {
        let first = self.toks[self.i];
        let mut last;
        let mut depth: i64 = 0;
        loop {
            let t = self.toks[self.i];
            if t.kind == TokKind::Punct {
                match self.text(t) {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth -= 1,
                    _ => {}
                }
            }
            last = t;
            self.i += 1;
            let Some(n) = self.peek() else { break };
            if depth <= 0 && (self.src[last.end..n.start].contains('\n') || self.is_kw(n, "END_RUNG")) {
                break;
            }
        }
        Element::Raw(self.src[first.start..last.end].to_string())
    }

    /// Callee path followed by `( args )`.
    fn call(&mut self) -> Option<Call> {
        let first = self.peek()?;
        let mut last;
        if self.is_punct(first, "#") {
            self.i += 1;
        }
        let head = self.peek()?;
        if !matches!(head.kind, TokKind::Ident | TokKind::Quoted) {
            return None;
        }
        last = head;
        self.i += 1;
        loop {
            let t = self.peek()?;
            if self.is_punct(t, ".") {
                let n = *self.toks.get(self.i + 1)?;
                if !matches!(n.kind, TokKind::Ident | TokKind::Quoted) {
                    return None;
                }
                last = n;
                self.i += 2;
            } else if self.is_punct(t, "[") {
                let mut depth = 0;
                loop {
                    let t = self.peek()?;
                    if self.is_punct(t, "[") {
                        depth += 1;
                    } else if self.is_punct(t, "]") {
                        depth -= 1;
                    } else if t.kind == TokKind::Comment {
                        return None;
                    }
                    self.i += 1;
                    if depth == 0 {
                        last = t;
                        break;
                    }
                }
            } else {
                break;
            }
        }
        let open = self.peek()?;
        if !self.is_punct(open, "(") {
            return None;
        }
        self.i += 1;
        let callee = &self.src[first.start..last.end];
        let (instance, name) = split_callee(callee);
        let mut call = Call {
            pragma: None,
            instance: instance.map(Operand::new),
            name: name.to_string(),
            args: Vec::new(),
            positional: Vec::new(),
            disabled_eno: false,
        };
        if self.is_punct(self.peek()?, ")") {
            self.i += 1;
            return Some(call);
        }
        loop {
            let t = self.peek()?;
            let named = t.kind == TokKind::Ident
                && self
                    .toks
                    .get(self.i + 1)
                    .is_some_and(|n| n.kind == TokKind::Punct && matches!(self.text(*n), ":=" | "=>"));
            if named {
                let name = self.text(t).to_string();
                let dir = if self.text(self.toks[self.i + 1]) == ":=" {
                    ArgDir::In
                } else {
                    ArgDir::Out
                };
                self.i += 2;
                let value = self.value()?;
                call.args.push(Arg {
                    name,
                    dir,
                    value: Operand::new(value),
                });
            } else {
                if !call.args.is_empty() {
                    // Positional after named: canonical printing would reorder.
                    return None;
                }
                let value = self.value()?;
                if value.is_empty() {
                    return None;
                }
                call.positional.push(Operand::new(value));
            }
            let sep = self.peek()?;
            self.i += 1;
            if self.is_punct(sep, ")") {
                return Some(call);
            }
            if !self.is_punct(sep, ",") {
                return None;
            }
        }
    }

    /// Expression up to `,` or `)` at depth 0 (cursor left on the separator).
    fn value(&mut self) -> Option<&str> {
        let mut depth = 0i64;
        let mut span: Option<(usize, usize)> = None;
        loop {
            let t = self.peek()?;
            if t.kind == TokKind::Comment {
                return None;
            }
            if t.kind == TokKind::Punct {
                match self.text(t) {
                    "(" | "[" => depth += 1,
                    ")" | "]" if depth > 0 => depth -= 1,
                    ")" | "," if depth == 0 => break,
                    "{" | "}" | ";" => return None,
                    _ => {}
                }
            }
            if self.is_kw(t, "END_RUNG") || self.is_kw(t, "RUNG") {
                return None;
            }
            span = Some((span.map_or(t.start, |s| s.0), t.end));
            self.i += 1;
        }
        Some(span.map_or("", |(s, e)| &self.src[s..e]))
    }
}

/// See [`Call::instance`] for the rule.
pub(crate) fn split_callee(callee: &str) -> (Option<&str>, &str) {
    let simple = !callee.starts_with('#')
        && !callee.contains('.')
        && !callee.contains('[')
        && !callee.chars().any(char::is_whitespace);
    if simple {
        return (None, callee);
    }
    // Last '.' at depth 0 outside quotes.
    let b = callee.as_bytes();
    let mut depth = 0i32;
    let mut in_q = false;
    let mut last_dot = None;
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'"' => in_q = !in_q,
            b'[' if !in_q => depth += 1,
            b']' if !in_q => depth -= 1,
            b'.' if !in_q && depth == 0 => last_dot = Some(i),
            _ => {}
        }
    }
    if let Some(d) = last_dot {
        let tail = &callee[d + 1..];
        let ident = !tail.is_empty()
            && tail.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
            && tail.chars().all(|c| c.is_alphanumeric() || c == '_');
        if ident && d > 0 {
            return (Some(&callee[..d]), tail);
        }
    }
    (Some(callee), "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callee_split() {
        assert_eq!(split_callee("Contact"), (None, "Contact"));
        assert_eq!(split_callee("\"deviceState\""), (None, "\"deviceState\""));
        assert_eq!(split_callee("#Timers.T1.TON"), (Some("#Timers.T1"), "TON"));
        assert_eq!(split_callee("\"IDB\".TON"), (Some("\"IDB\""), "TON"));
        assert_eq!(split_callee("#Inst[1]"), (Some("#Inst[1]"), ""));
        assert_eq!(split_callee("#Inst"), (Some("#Inst"), ""));
        assert_eq!(split_callee("#a.\"q\""), (Some("#a.\"q\""), ""));
    }

    #[test]
    fn pragma_inner() {
        let p = parse_pragma_inner(r#" S7_Templates := "time_type := Time"; X := "1" "#).unwrap();
        assert_eq!(p.get("S7_Templates"), Some("time_type := Time"));
        assert_eq!(p.get("X"), Some("1"));
        assert!(parse_pragma_inner("S7_X := nope").is_none());
    }

    #[test]
    fn rungs_whitespace_insensitive() {
        let r = parse_rungs("RUNG wire#powerrail Contact(#a) Move(in:=0,out1=>#x) END_RUNG").unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].elements.len(), 2);
        let Element::Call(m) = &r[0].elements[1] else {
            panic!()
        };
        assert_eq!(m.args[1].dir, ArgDir::Out);
        assert_eq!(m.args[1].value.text, "#x");
    }

    #[test]
    fn unknown_element_is_raw() {
        let r = parse_rungs("RUNG wire#powerrail\n  ??? weird (x\n y)\n  Coil( #q )\nEND_RUNG\n").unwrap();
        assert_eq!(r[0].elements[0], Element::Raw("??? weird (x\n y)".to_string()));
        assert!(matches!(r[0].elements[1], Element::Call(_)));
    }
}
