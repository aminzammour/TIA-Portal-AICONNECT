//! Lossless XML concrete syntax tree (CST).
//!
//! Every byte of the source is kept: the XML declaration, BOM, whitespace between attributes,
//! the quote character and the escaped (raw) form of every attribute value and text node,
//! `<X />` vs `<X></X>`, comments, processing instructions and CDATA sections. Hence
//! `write(parse(x)) == x` for every well-formed input (byte-exact round trip).
//!
//! Edits go through [`XmlDocument::insert_at`], [`XmlDocument::remove_at`] and
//! [`XmlDocument::replace_at`], which keep the surrounding indentation in the style of the
//! document (TIA style: two spaces per level, `<X />` for empty elements).

use std::fmt;

/// A parse error with a 1-based line and column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlError {
    pub line: usize,
    pub col: usize,
    pub message: String,
}

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.col, self.message)
    }
}

impl std::error::Error for XmlError {}

/// A node of the tree. Text-like payloads are kept in their raw (escaped) source form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Element(Element),
    /// Raw character data, entity references not resolved.
    Text(String),
    /// Content between `<![CDATA[` and `]]>`.
    CData(String),
    /// Content between `<!--` and `-->`.
    Comment(String),
    /// Content between `<?` and `?>` (the XML declaration is a `Pi` too).
    Pi(String),
    /// Content between `<!DOCTYPE` and the closing `>`.
    Doctype(String),
}

/// One attribute exactly as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    /// Whitespace before the attribute name.
    pub ws: String,
    pub name: String,
    /// Everything between the name and the opening quote (`=` plus optional whitespace).
    pub eq: String,
    pub quote: char,
    /// The value as written (escaped).
    pub raw: String,
}

impl Attr {
    pub fn value(&self) -> String {
        unescape(&self.raw)
    }
}

/// An element. `children` holds every node between start and end tag, whitespace included.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<Attr>,
    /// Whitespace before `>` or `/>` of the start tag.
    pub ws_end: String,
    pub self_closing: bool,
    pub children: Vec<Node>,
    /// Whitespace between the end-tag name and `>`.
    pub close_ws: String,
}

/// A whole document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlDocument {
    pub bom: bool,
    pub prolog: Vec<Node>,
    pub root: Element,
    pub epilog: Vec<Node>,
}

const UNIT: &str = "  ";

// ---------------------------------------------------------------------------------------------
// Escaping
// ---------------------------------------------------------------------------------------------

/// Resolves the five predefined entities and character references. Unknown references are kept.
pub fn unescape(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        let after = &rest[p..];
        let Some(end) = after.find(';') else {
            out.push_str(after);
            return out;
        };
        let ent = &after[1..end];
        let rep = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match rep {
            Some(c) => out.push(c),
            None => out.push_str(&after[..=end]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Escapes character data (`&`, `<`, `>`), as .NET's XmlWriter does.
pub fn escape_text(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '\r' => o.push_str("&#xD;"),
            _ => o.push(c),
        }
    }
    o
}

/// Escapes an attribute value for a double-quoted attribute.
pub fn escape_attr(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\n' => o.push_str("&#xA;"),
            '\r' => o.push_str("&#xD;"),
            '\t' => o.push_str("&#x9;"),
            _ => o.push(c),
        }
    }
    o
}

fn escape_attr_quote(s: &str, quote: char) -> String {
    let e = escape_attr(s);
    if quote == '\'' {
        e.replace("&quot;", "\"").replace('\'', "&apos;")
    } else {
        e
    }
}

// ---------------------------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------------------------

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == ':' || (c as u32) > 0x7f
}

fn is_name_char(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == '-' || c == '.' || c == '\u{b7}'
}

fn is_xml_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

impl<'a> Parser<'a> {
    fn err(&self, message: impl Into<String>) -> XmlError {
        let before = &self.s[..self.i.min(self.s.len())];
        let line = before.matches('\n').count() + 1;
        let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        XmlError {
            line,
            col,
            message: message.into(),
        }
    }

    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }

    fn at_end(&self) -> bool {
        self.i >= self.s.len()
    }

    fn starts(&self, p: &str) -> bool {
        self.rest().starts_with(p)
    }

    fn until(&mut self, pat: &str, what: &str) -> Result<&'a str, XmlError> {
        match self.rest().find(pat) {
            Some(p) => {
                let r = &self.rest()[..p];
                self.i += p + pat.len();
                Ok(r)
            }
            None => Err(self.err(format!("unterminated {what}"))),
        }
    }

    fn ws(&mut self) -> &'a str {
        let r = self.rest();
        let n = r.find(|c: char| !is_xml_ws(c)).unwrap_or(r.len());
        self.i += n;
        &r[..n]
    }

    fn name(&mut self) -> Result<&'a str, XmlError> {
        let r = self.rest();
        let mut chars = r.char_indices();
        match chars.next() {
            Some((_, c)) if is_name_start(c) => {}
            _ => return Err(self.err("expected a name")),
        }
        let n = chars.find(|&(_, c)| !is_name_char(c)).map_or(r.len(), |(p, _)| p);
        self.i += n;
        Ok(&r[..n])
    }

    fn check_refs(&self, raw: &str, at: usize) -> Result<(), XmlError> {
        let mut rest = raw;
        let mut off = 0;
        while let Some(p) = rest.find('&') {
            let after = &rest[p + 1..];
            let end = after.find(';').ok_or_else(|| {
                Parser {
                    s: self.s,
                    i: at + off + p,
                }
                .err("'&' without terminating ';'")
            })?;
            let ent = &after[..end];
            let ok = matches!(ent, "lt" | "gt" | "amp" | "quot" | "apos")
                || ent
                    .strip_prefix("#x")
                    .is_some_and(|h| u32::from_str_radix(h, 16).ok().and_then(char::from_u32).is_some())
                || ent
                    .strip_prefix('#')
                    .is_some_and(|d| d.parse::<u32>().ok().and_then(char::from_u32).is_some());
            if !ok {
                return Err(Parser {
                    s: self.s,
                    i: at + off + p,
                }
                .err(format!("unknown entity reference '&{ent};'")));
            }
            off += p + 1 + end + 1;
            rest = &after[end + 1..];
        }
        Ok(())
    }

    /// Misc node outside the root element (or `None` at the start of an element).
    fn misc(&mut self) -> Result<Option<Node>, XmlError> {
        if self.starts("<?") {
            self.i += 2;
            return Ok(Some(Node::Pi(
                self.until("?>", "processing instruction")?.to_string(),
            )));
        }
        if self.starts("<!--") {
            self.i += 4;
            return Ok(Some(Node::Comment(self.until("-->", "comment")?.to_string())));
        }
        if self.starts("<!DOCTYPE") {
            self.i += 9;
            let start = self.i;
            let mut depth = 0i32;
            for (p, c) in self.rest().char_indices() {
                match c {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    '>' if depth <= 0 => {
                        let body = self.s[start..start + p].to_string();
                        self.i = start + p + 1;
                        return Ok(Some(Node::Doctype(body)));
                    }
                    _ => {}
                }
            }
            return Err(self.err("unterminated DOCTYPE"));
        }
        Ok(None)
    }

    fn document(mut self) -> Result<XmlDocument, XmlError> {
        let bom = self.s.starts_with('\u{feff}');
        if bom {
            self.i = '\u{feff}'.len_utf8();
        }
        let mut prolog = Vec::new();
        let root = loop {
            if self.at_end() {
                return Err(self.err("no root element"));
            }
            if let Some(n) = self.misc()? {
                prolog.push(n);
            } else if self.starts("<") {
                break self.element()?;
            } else {
                let ws = self.ws();
                if ws.is_empty() {
                    return Err(self.err("text outside the root element"));
                }
                prolog.push(Node::Text(ws.to_string()));
            }
        };
        let mut epilog = Vec::new();
        while !self.at_end() {
            if let Some(n) = self.misc()? {
                if matches!(n, Node::Doctype(_)) {
                    return Err(self.err("DOCTYPE after the root element"));
                }
                epilog.push(n);
            } else if self.starts("<") {
                return Err(self.err("more than one root element"));
            } else {
                let ws = self.ws();
                if ws.is_empty() {
                    return Err(self.err("text after the root element"));
                }
                epilog.push(Node::Text(ws.to_string()));
            }
        }
        Ok(XmlDocument {
            bom,
            prolog,
            root,
            epilog,
        })
    }

    fn element(&mut self) -> Result<Element, XmlError> {
        self.i += 1; // '<'
        let name = self.name()?.to_string();
        let mut el = Element {
            name,
            ..Element::default()
        };
        loop {
            let ws = self.ws();
            if self.starts("/>") {
                el.ws_end = ws.to_string();
                el.self_closing = true;
                self.i += 2;
                return Ok(el);
            }
            if self.starts(">") {
                el.ws_end = ws.to_string();
                self.i += 1;
                break;
            }
            if self.at_end() {
                return Err(self.err("unterminated start tag"));
            }
            if ws.is_empty() {
                return Err(self.err("expected whitespace before attribute"));
            }
            let an = self.name()?.to_string();
            let eq_start = self.i;
            self.ws();
            if !self.starts("=") {
                return Err(self.err(format!("expected '=' after attribute '{an}'")));
            }
            self.i += 1;
            self.ws();
            let eq = self.s[eq_start..self.i].to_string();
            let quote = match self.rest().chars().next() {
                Some(q @ ('"' | '\'')) => q,
                _ => return Err(self.err("expected a quoted attribute value")),
            };
            self.i += 1;
            let vstart = self.i;
            let raw = self.until(&quote.to_string(), "attribute value")?;
            if raw.contains('<') {
                return Err(Parser { s: self.s, i: vstart }.err("'<' in attribute value"));
            }
            self.check_refs(raw, vstart)?;
            if el.attrs.iter().any(|a| a.name == an) {
                return Err(self.err(format!("duplicate attribute '{an}'")));
            }
            el.attrs.push(Attr {
                ws: ws.to_string(),
                name: an,
                eq,
                quote,
                raw: raw.to_string(),
            });
        }
        loop {
            if self.at_end() {
                return Err(self.err(format!("element '{}' is not closed", el.name)));
            }
            if self.starts("</") {
                self.i += 2;
                let n = self.name()?;
                if n != el.name {
                    return Err(self.err(format!("end tag '{n}' does not match '{}'", el.name)));
                }
                el.close_ws = self.ws().to_string();
                if !self.starts(">") {
                    return Err(self.err("expected '>'"));
                }
                self.i += 1;
                return Ok(el);
            }
            if self.starts("<![CDATA[") {
                self.i += 9;
                el.children
                    .push(Node::CData(self.until("]]>", "CDATA section")?.to_string()));
            } else if self.starts("<!DOCTYPE") {
                return Err(self.err("DOCTYPE inside an element"));
            } else if let Some(n) = self.misc()? {
                el.children.push(n);
            } else if self.starts("<") {
                el.children.push(Node::Element(self.element()?));
            } else {
                let start = self.i;
                let n = self.rest().find('<').unwrap_or(self.rest().len());
                let t = &self.rest()[..n];
                self.check_refs(t, start)?;
                if t.contains("]]>") {
                    return Err(self.err("']]>' in character data"));
                }
                self.i += n;
                el.children.push(Node::Text(t.to_string()));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------------------------

fn write_node(n: &Node, out: &mut String) {
    match n {
        Node::Element(e) => write_element(e, out),
        Node::Text(t) => out.push_str(t),
        Node::CData(t) => {
            out.push_str("<![CDATA[");
            out.push_str(t);
            out.push_str("]]>");
        }
        Node::Comment(t) => {
            out.push_str("<!--");
            out.push_str(t);
            out.push_str("-->");
        }
        Node::Pi(t) => {
            out.push_str("<?");
            out.push_str(t);
            out.push_str("?>");
        }
        Node::Doctype(t) => {
            out.push_str("<!DOCTYPE");
            out.push_str(t);
            out.push('>');
        }
    }
}

fn write_element(e: &Element, out: &mut String) {
    out.push('<');
    out.push_str(&e.name);
    for a in &e.attrs {
        out.push_str(&a.ws);
        out.push_str(&a.name);
        out.push_str(&a.eq);
        out.push(a.quote);
        out.push_str(&a.raw);
        out.push(a.quote);
    }
    out.push_str(&e.ws_end);
    if e.self_closing {
        out.push_str("/>");
        return;
    }
    out.push('>');
    for c in &e.children {
        write_node(c, out);
    }
    out.push_str("</");
    out.push_str(&e.name);
    out.push_str(&e.close_ws);
    out.push('>');
}

fn is_ws_text(n: &Node) -> bool {
    matches!(n, Node::Text(t) if t.chars().all(is_xml_ws))
}

fn canonical_element(e: &Element, indent: &str, out: &mut String) {
    out.push('<');
    out.push_str(&e.name);
    for a in &e.attrs {
        out.push(' ');
        out.push_str(&a.name);
        out.push_str("=\"");
        out.push_str(&escape_attr(&a.value()));
        out.push('"');
    }
    let has_el = e
        .children
        .iter()
        .any(|c| !matches!(c, Node::Text(_) | Node::CData(_)));
    let content: Vec<&Node> = if has_el {
        e.children.iter().filter(|c| !is_ws_text(c)).collect()
    } else {
        e.children.iter().collect()
    };
    if content.is_empty() || (!has_el && content.iter().all(|c| matches!(c, Node::Text(t) if t.is_empty()))) {
        out.push_str(" />");
        return;
    }
    out.push('>');
    if has_el {
        let inner = format!("{indent}{UNIT}");
        for c in content {
            out.push('\n');
            out.push_str(&inner);
            match c {
                Node::Element(ce) => canonical_element(ce, &inner, out),
                Node::Text(t) => out.push_str(&escape_text(&unescape(t))),
                other => write_node(other, out),
            }
        }
        out.push('\n');
        out.push_str(indent);
    } else {
        for c in content {
            match c {
                Node::Text(t) => out.push_str(&escape_text(&unescape(t))),
                other => write_node(other, out),
            }
        }
    }
    out.push_str("</");
    out.push_str(&e.name);
    out.push('>');
}

// ---------------------------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------------------------

impl XmlDocument {
    /// Parses a document. Checks well-formedness (tag nesting, attribute syntax and
    /// uniqueness, entity references); namespaces are not resolved here.
    pub fn parse(s: &str) -> Result<Self, XmlError> {
        Parser { s, i: 0 }.document()
    }

    /// Writes the document back exactly as stored.
    pub fn write(&self) -> String {
        let mut out = String::new();
        if self.bom {
            out.push('\u{feff}');
        }
        for n in &self.prolog {
            write_node(n, &mut out);
        }
        write_element(&self.root, &mut out);
        for n in &self.epilog {
            write_node(n, &mut out);
        }
        out
    }

    /// Writes the document in TIA's export style: XML declaration, newline, two-space indent,
    /// `<X />` for empty elements, `"` quotes, canonical escaping, no trailing newline.
    /// Whitespace-only text between elements is regenerated; other content is kept.
    pub fn write_canonical(&self) -> String {
        let mut out = String::new();
        if self.bom {
            out.push('\u{feff}');
        }
        for n in &self.prolog {
            if !is_ws_text(n) {
                write_node(n, &mut out);
                out.push('\n');
            }
        }
        canonical_element(&self.root, "", &mut out);
        for n in &self.epilog {
            if !is_ws_text(n) {
                out.push('\n');
                write_node(n, &mut out);
            }
        }
        out
    }

    /// The element at `path` (indices among element children, starting below the root).
    pub fn get(&self, path: &[usize]) -> Option<&Element> {
        let mut e = &self.root;
        for &k in path {
            e = e.elements().nth(k)?;
        }
        Some(e)
    }

    pub fn get_mut(&mut self, path: &[usize]) -> Option<&mut Element> {
        let mut e = &mut self.root;
        for &k in path {
            e = e.elements_mut().nth(k)?;
        }
        Some(e)
    }

    /// The indentation (whitespace at the start of its line) of the element at `path`.
    pub fn indent_at(&self, path: &[usize]) -> String {
        let mut e = &self.root;
        let mut indent = String::new();
        for &k in path {
            indent = e.indent_of_child(k, &indent);
            match e.elements().nth(k) {
                Some(c) => e = c,
                None => break,
            }
        }
        indent
    }

    /// Inserts `el` as the `k`-th element child of the element at `parent` (k may equal the
    /// number of element children), formatting it in the document's indentation style.
    pub fn insert_at(&mut self, parent: &[usize], k: usize, el: Element) -> bool {
        let indent = self.indent_at(parent);
        match self.get_mut(parent) {
            Some(p) => p.insert_element(k, el, &indent),
            None => false,
        }
    }

    /// Removes the element at `path` together with the whitespace that preceded it.
    pub fn remove_at(&mut self, path: &[usize]) -> Option<Element> {
        let (&k, parent) = path.split_last()?;
        self.get_mut(parent)?.remove_element(k)
    }

    /// Replaces the element at `path`, re-indenting the new subtree if it carries no layout.
    pub fn replace_at(&mut self, path: &[usize], el: Element) -> Option<Element> {
        let (&k, parent) = path.split_last()?;
        let indent = self.indent_at(parent);
        self.get_mut(parent)?.replace_element(k, el, &indent)
    }
}

impl Element {
    /// A new element without attributes or children (written as `<name />`).
    pub fn new(name: impl Into<String>) -> Self {
        Element {
            name: name.into(),
            ws_end: " ".into(),
            self_closing: true,
            ..Element::default()
        }
    }

    /// Builder: adds or replaces an attribute.
    pub fn with_attr(mut self, name: &str, value: &str) -> Self {
        self.set_attr(name, value);
        self
    }

    /// Builder: appends an element child (no layout; see [`Element::pretty`]).
    pub fn with_child(mut self, child: Element) -> Self {
        self.push_child(child);
        self
    }

    /// Builder: sets the text content.
    pub fn with_text(mut self, text: &str) -> Self {
        self.set_text(text);
        self
    }

    pub fn push_child(&mut self, child: Element) {
        if self.self_closing {
            self.self_closing = false;
            self.ws_end.clear();
        }
        self.children.push(Node::Element(child));
    }

    /// Local name (without a namespace prefix).
    pub fn local_name(&self) -> &str {
        self.name.rsplit(':').next().unwrap_or(&self.name)
    }

    pub fn attr(&self, name: &str) -> Option<String> {
        self.attrs.iter().find(|a| a.name == name).map(Attr::value)
    }

    pub fn has_attr(&self, name: &str) -> bool {
        self.attrs.iter().any(|a| a.name == name)
    }

    /// Sets an attribute. Existing attributes keep their position, quote style and spacing.
    pub fn set_attr(&mut self, name: &str, value: &str) {
        if let Some(a) = self.attrs.iter_mut().find(|a| a.name == name) {
            if a.value() != value {
                a.raw = escape_attr_quote(value, a.quote);
            }
        } else {
            self.attrs.push(Attr {
                ws: " ".into(),
                name: name.into(),
                eq: "=".into(),
                quote: '"',
                raw: escape_attr(value),
            });
        }
    }

    pub fn remove_attr(&mut self, name: &str) -> Option<String> {
        let p = self.attrs.iter().position(|a| a.name == name)?;
        Some(self.attrs.remove(p).value())
    }

    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|c| match c {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    pub fn elements_mut(&mut self) -> impl Iterator<Item = &mut Element> {
        self.children.iter_mut().filter_map(|c| match c {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    pub fn child(&self, name: &str) -> Option<&Element> {
        self.elements().find(|e| e.name == name)
    }

    pub fn child_mut(&mut self, name: &str) -> Option<&mut Element> {
        self.elements_mut().find(|e| e.name == name)
    }

    /// Element-child index of the first child named `name`.
    pub fn child_index(&self, name: &str) -> Option<usize> {
        self.elements().position(|e| e.name == name)
    }

    pub fn element_count(&self) -> usize {
        self.elements().count()
    }

    /// Concatenated, unescaped text and CDATA content of the direct children.
    pub fn text(&self) -> String {
        let mut s = String::new();
        for c in &self.children {
            match c {
                Node::Text(t) => s.push_str(&unescape(t)),
                Node::CData(t) => s.push_str(t),
                _ => {}
            }
        }
        s
    }

    /// Replaces all children by `text`; an empty text gives `<X />` (TIA style).
    pub fn set_text(&mut self, text: &str) {
        if self.elements().next().is_none() && self.text() == text {
            return;
        }
        self.children.clear();
        if text.is_empty() {
            if !self.self_closing {
                self.self_closing = true;
                self.ws_end = " ".into();
            }
        } else {
            if self.self_closing {
                self.self_closing = false;
                self.ws_end.clear();
            }
            self.children.push(Node::Text(escape_text(text)));
        }
    }

    /// Writes this subtree exactly as stored.
    pub fn to_xml(&self) -> String {
        let mut s = String::new();
        write_element(self, &mut s);
        s
    }

    /// Writes this subtree in canonical TIA style (indentation relative to column 0).
    pub fn to_canonical(&self) -> String {
        let mut s = String::new();
        canonical_element(self, "", &mut s);
        s
    }

    fn element_node_index(&self, k: usize) -> Option<usize> {
        self.children
            .iter()
            .enumerate()
            .filter(|(_, c)| matches!(c, Node::Element(_)))
            .nth(k)
            .map(|(i, _)| i)
    }

    /// Indentation of element child `k`, read from the whitespace before it; falls back to
    /// the whitespace before the first child, then to `own_indent` plus two spaces.
    pub fn indent_of_child(&self, k: usize, own_indent: &str) -> String {
        let ws_before = |ni: usize| -> Option<String> {
            if ni == 0 {
                return None;
            }
            match &self.children[ni - 1] {
                Node::Text(t) if t.contains('\n') && t.chars().all(is_xml_ws) => {
                    Some(t.rsplit('\n').next().unwrap_or("").to_string())
                }
                _ => None,
            }
        };
        if let Some(ni) = self.element_node_index(k)
            && let Some(i) = ws_before(ni)
        {
            return i;
        }
        if let Some(ni) = self.element_node_index(0)
            && let Some(i) = ws_before(ni)
        {
            return i;
        }
        format!("{own_indent}{UNIT}")
    }

    /// Lays out a subtree that has no layout of its own (built with [`Element::new`]):
    /// children on their own lines, indented by two spaces per level below `indent`.
    /// Elements with non-whitespace text (mixed content) are left untouched.
    pub fn pretty(&mut self, indent: &str) {
        let has_el = self.children.iter().any(|c| matches!(c, Node::Element(_)));
        if !has_el {
            return;
        }
        let mixed = self
            .children
            .iter()
            .any(|c| matches!(c, Node::Text(_) | Node::CData(_)) && !is_ws_text(c));
        if mixed {
            return;
        }
        let inner = format!("{indent}{UNIT}");
        let old = std::mem::take(&mut self.children);
        for c in old {
            if is_ws_text(&c) {
                continue;
            }
            self.children.push(Node::Text(format!("\n{inner}")));
            match c {
                Node::Element(mut e) => {
                    e.pretty(&inner);
                    self.children.push(Node::Element(e));
                }
                other => self.children.push(other),
            }
        }
        self.children.push(Node::Text(format!("\n{indent}")));
        if self.self_closing {
            self.self_closing = false;
            self.ws_end.clear();
        }
    }

    /// Inserts `el` as element child `k` (clamped), laid out at the children's indentation.
    pub fn insert_element(&mut self, k: usize, mut el: Element, own_indent: &str) -> bool {
        let n = self.element_count();
        let k = k.min(n);
        let ci = self.indent_of_child(k.min(n.saturating_sub(1)), own_indent);
        let ci = if n == 0 { format!("{own_indent}{UNIT}") } else { ci };
        if !has_layout(&el) {
            el.pretty(&ci);
        }
        if n == 0 {
            if self.children.iter().any(|c| !is_ws_text(c)) {
                // Text-only content: append without layout.
                self.children.push(Node::Element(el));
            } else {
                self.children = vec![
                    Node::Text(format!("\n{ci}")),
                    Node::Element(el),
                    Node::Text(format!("\n{own_indent}")),
                ];
            }
            if self.self_closing {
                self.self_closing = false;
                self.ws_end.clear();
            }
            return true;
        }
        if k < n {
            let ni = self.element_node_index(k).unwrap_or(0);
            self.children.insert(ni, Node::Text(format!("\n{ci}")));
            self.children.insert(ni, Node::Element(el));
            self.merge_texts();
        } else {
            let ni = self.element_node_index(n - 1).unwrap_or(0);
            self.children.insert(ni + 1, Node::Element(el));
            self.children.insert(ni + 1, Node::Text(format!("\n{ci}")));
            self.merge_texts();
        }
        true
    }

    /// Removes element child `k` and the whitespace before it; an element left without
    /// content becomes `<X />`.
    pub fn remove_element(&mut self, k: usize) -> Option<Element> {
        let ni = self.element_node_index(k)?;
        let Node::Element(el) = self.children.remove(ni) else {
            return None;
        };
        // ws0 E0 ws1 E1 ws_end: removing Ek together with ws_k keeps the remaining layout.
        if ni > 0 && is_ws_text(&self.children[ni - 1]) {
            self.children.remove(ni - 1);
        }
        if self.children.iter().all(is_ws_text) {
            self.children.clear();
            self.self_closing = true;
            self.ws_end = " ".into();
        }
        self.merge_texts();
        Some(el)
    }

    /// Replaces element child `k`; a new subtree without layout is laid out at its position.
    pub fn replace_element(&mut self, k: usize, mut el: Element, own_indent: &str) -> Option<Element> {
        let ci = self.indent_of_child(k, own_indent);
        let ni = self.element_node_index(k)?;
        if !has_layout(&el) {
            el.pretty(&ci);
        }
        match std::mem::replace(&mut self.children[ni], Node::Element(el)) {
            Node::Element(old) => Some(old),
            _ => None,
        }
    }

    fn merge_texts(&mut self) {
        let old = std::mem::take(&mut self.children);
        for c in old {
            if let (Node::Text(t), Some(Node::Text(prev))) = (&c, self.children.last_mut()) {
                prev.push_str(t);
                continue;
            }
            if matches!(&c, Node::Text(t) if t.is_empty()) {
                continue;
            }
            self.children.push(c);
        }
    }

    /// Depth-first visit of this element and all descendants.
    pub fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a Element)) {
        f(self);
        for c in self.elements() {
            c.walk(f);
        }
    }

    /// Depth-first mutable visit of this element and all descendants.
    pub fn walk_mut(&mut self, f: &mut dyn FnMut(&mut Element)) {
        f(self);
        for c in self.elements_mut() {
            c.walk_mut(f);
        }
    }
}

/// True if the subtree contains whitespace text nodes (it was parsed or already laid out).
fn has_layout(e: &Element) -> bool {
    e.children.iter().any(|c| match c {
        Node::Text(t) => t.contains('\n'),
        Node::Element(ce) => has_layout(ce),
        _ => false,
    })
}

/// Parses an XML fragment holding exactly one element (no declaration needed).
pub fn parse_fragment(s: &str) -> Result<Element, XmlError> {
    let d = XmlDocument::parse(s.trim())?;
    if d.prolog.iter().any(|n| !matches!(n, Node::Text(_))) || !d.epilog.iter().all(is_ws_text) {
        return Err(XmlError {
            line: 1,
            col: 1,
            message: "a fragment must be a single element".into(),
        });
    }
    Ok(d.root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_exact_odd_formatting() {
        let s = "\u{feff}<?xml version='1.0'?>\r\n<!-- c --><a  x = 'v&amp;1' y=\"2\"\t><b/><![CDATA[<z>]]>t&#x41;<?pi x?></a >\n";
        let d = XmlDocument::parse(s).unwrap();
        assert_eq!(d.write(), s);
        assert_eq!(d.root.attr("x").as_deref(), Some("v&1"));
    }

    #[test]
    fn errors() {
        for bad in [
            "<a>",
            "<a></b>",
            "<a x='1' x='2'/>",
            "<a>&foo;</a>",
            "<a/><b/>",
            "text<a/>",
            "<a x='<'/>",
        ] {
            assert!(XmlDocument::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn insert_and_remove_restore_layout() {
        let s = "<r>\n  <s Name=\"a\" />\n  <t>\n    <m />\n  </t>\n</r>";
        let mut d = XmlDocument::parse(s).unwrap();
        d.insert_at(&[0], 0, Element::new("m").with_child(Element::new("k")));
        assert_eq!(
            d.write(),
            "<r>\n  <s Name=\"a\">\n    <m>\n      <k />\n    </m>\n  </s>\n  <t>\n    <m />\n  </t>\n</r>"
        );
        d.remove_at(&[0, 0]);
        assert_eq!(d.write(), s);
        d.insert_at(&[1], 1, Element::new("n"));
        assert_eq!(
            d.write(),
            "<r>\n  <s Name=\"a\" />\n  <t>\n    <m />\n    <n />\n  </t>\n</r>"
        );
        d.remove_at(&[1, 1]);
        assert_eq!(d.write(), s);
        d.insert_at(&[1], 0, Element::new("n"));
        d.remove_at(&[1, 0]);
        assert_eq!(d.write(), s);
        assert_eq!(d.write_canonical(), s);
    }
}
