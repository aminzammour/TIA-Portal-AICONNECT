//! Readers for the two SCL-syntax text formats: SCL external sources (`.scl`, one or more units
//! with `BEGIN ... END_*` bodies) and SIMATIC SD documents (`.s7dcl`, one unit with
//! `NETWORK ... END_NETWORK` sections). Declarations use the same grammar in both.

use crate::body::{Analyzer, Mode, is_keyword};
use crate::lex::{Lexed, Tok, TokKind, tokenize};
use crate::model::{
    Access, AccessKind, Block, BlockKind, Location, Member, Network, SourceDoc, SourceFormat, Span, Udt, Unit,
};

/// An SCL external source.
pub struct SclDoc<'a>(pub &'a str);

/// A SIMATIC SD document.
pub struct SdDoc<'a>(pub &'a str);

impl SourceDoc for SclDoc<'_> {
    fn format(&self) -> SourceFormat {
        SourceFormat::Scl
    }
    fn units(&self, file: &str) -> Result<Vec<Unit>, String> {
        parse_units(self.0, SourceFormat::Scl, file)
    }
}

impl SourceDoc for SdDoc<'_> {
    fn format(&self) -> SourceFormat {
        SourceFormat::Sd
    }
    fn units(&self, file: &str) -> Result<Vec<Unit>, String> {
        parse_units(self.0, SourceFormat::Sd, file)
    }
}

fn span_of(t: &Tok) -> Span {
    Span {
        start: t.start,
        end: t.end,
        line: t.line,
        col: t.col,
    }
}

/// `KEY := "value"` pairs of a pragma token text.
pub fn pragma_pairs(text: &str) -> Vec<(String, String)> {
    let inner = text.trim().trim_start_matches('{').trim_end_matches('}');
    let mut out = Vec::new();
    for part in split_pragma(inner) {
        if let Some((k, v)) = part.split_once(":=") {
            let v = v.trim();
            let v = v.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(v);
            let v = v
                .strip_prefix('\'')
                .and_then(|x| x.strip_suffix('\''))
                .unwrap_or(v);
            out.push((k.trim().to_string(), v.to_string()));
        }
    }
    out
}

fn split_pragma(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut q: Option<char> = None;
    for c in s.chars() {
        match q {
            Some(x) if c == x => q = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => q = Some(c),
            None if c == ';' => {
                parts.push(std::mem::take(&mut cur));
                continue;
            }
            None => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        parts.push(cur);
    }
    parts
}

struct P<'a> {
    src: &'a str,
    lx: &'a Lexed,
    i: usize,
    format: SourceFormat,
    file: &'a str,
}

impl<'a> P<'a> {
    fn t(&self, i: usize) -> Option<&'a Tok> {
        self.lx.toks.get(i)
    }
    fn op(&self, i: usize, o: &str) -> bool {
        self.t(i).is_some_and(|t| t.is_op(self.src, o))
    }
    fn word(&self, i: usize) -> String {
        self.t(i)
            .filter(|t| t.kind == TokKind::Ident)
            .map(|t| t.text(self.src).to_ascii_uppercase())
            .unwrap_or_default()
    }
    /// Comment starting on `line` at or after byte `after`.
    fn comment_on(&self, line: u32, after: usize) -> Option<String> {
        self.lx
            .comments
            .iter()
            .find(|c| c.line == line && c.start >= after)
            .map(|c| c.text.clone())
            .filter(|s| !s.is_empty())
    }
    /// Skips the remaining tokens of the line of token `i` (header lines like `VERSION : 0.1`).
    fn skip_line(&mut self) {
        let line = self.t(self.i).map(|t| t.line).unwrap_or(0);
        while self.t(self.i).is_some_and(|t| t.line == line) {
            self.i += 1;
        }
    }

    /// Members until `END_VAR` / `END_STRUCT` (consumed, with a following `;`).
    fn members(&mut self, section: &str) -> Vec<Member> {
        let mut out = Vec::new();
        while let Some(t) = self.t(self.i) {
            let w = self.word(self.i);
            if w == "END_VAR" || w == "END_STRUCT" {
                self.i += 1;
                if self.op(self.i, ";") {
                    self.i += 1;
                }
                break;
            }
            if w.starts_with("END_") || w == "BEGIN" || w == "NETWORK" {
                break;
            }
            if t.kind == TokKind::Pragma || t.is_op(self.src, ";") {
                self.i += 1;
                continue;
            }
            if !matches!(t.kind, TokKind::Ident | TokKind::Quoted) {
                self.i += 1;
                continue;
            }
            // name [pragma] : type [:= init] ;
            let name_tok = t;
            let mut j = self.i + 1;
            while self.t(j).is_some_and(|x| x.kind == TokKind::Pragma) {
                j += 1;
            }
            if !self.op(j, ":") {
                self.i += 1;
                continue;
            }
            j += 1;
            let type_start = j;
            let mut depth = 0i32;
            let mut is_struct = false;
            while let Some(x) = self.t(j) {
                if x.is_op(self.src, "[") || x.is_op(self.src, "(") {
                    depth += 1;
                } else if x.is_op(self.src, "]") || x.is_op(self.src, ")") {
                    depth -= 1;
                } else if depth == 0 && (x.is_op(self.src, ";") || x.is_op(self.src, ":=")) {
                    break;
                } else if x.is_kw(self.src, "STRUCT") {
                    is_struct = true;
                    j += 1;
                    break;
                }
                j += 1;
            }
            let type_end = j; // exclusive
            let type_span = if type_end > type_start {
                let a = &self.lx.toks[type_start];
                let b = &self.lx.toks[type_end - 1];
                Some(Span {
                    start: a.start,
                    end: b.end,
                    line: a.line,
                    col: a.col,
                })
            } else {
                None
            };
            let datatype = type_span
                .map(|s| self.src[s.start..s.end].trim().to_string())
                .unwrap_or_default();
            let mut member = Member {
                name: name_tok.ident(self.src).to_string(),
                datatype: if is_struct && datatype.eq_ignore_ascii_case("struct") {
                    "Struct".into()
                } else {
                    datatype
                },
                section: section.to_string(),
                init: None,
                comment: None,
                children: Vec::new(),
                name_span: Some(span_of(name_tok)),
                type_span,
                line: Some(name_tok.line),
            };
            self.i = j;
            if is_struct {
                member.comment = self.comment_on(name_tok.line, name_tok.end);
                member.children = self.members("None");
                out.push(member);
                continue;
            }
            if self.op(self.i, ":=") {
                let a = self.i + 1;
                let mut k = a;
                while self.t(k).is_some_and(|x| !x.is_op(self.src, ";")) {
                    k += 1;
                }
                if k > a {
                    member.init = Some(
                        self.src[self.lx.toks[a].start..self.lx.toks[k - 1].end]
                            .trim()
                            .to_string(),
                    );
                }
                self.i = k;
            }
            let semi_end = self.t(self.i).map(|x| x.end).unwrap_or(name_tok.end);
            let semi_line = self.t(self.i).map(|x| x.line).unwrap_or(name_tok.line);
            if self.op(self.i, ";") {
                self.i += 1;
            }
            member.comment = self.comment_on(semi_line, semi_end);
            out.push(member);
        }
        out
    }
}

fn section_name(kw: &str, constant: bool, kind: Option<BlockKind>) -> &'static str {
    match kw {
        "VAR_INPUT" => "Input",
        "VAR_OUTPUT" => "Output",
        "VAR_IN_OUT" => "InOut",
        "VAR_TEMP" => "Temp",
        "VAR_STAT" => "Static",
        _ if constant => "Constant",
        _ if kind == Some(BlockKind::Fc) => "Temp",
        _ => "Static",
    }
}

/// Parses an SCL source or SD document into units.
pub fn parse_units(src: &str, format: SourceFormat, file: &str) -> Result<Vec<Unit>, String> {
    let lx = tokenize(src);
    let mut p = P {
        src,
        lx: &lx,
        i: 0,
        format,
        file,
    };
    let mut units = Vec::new();
    let mut header_lang: Option<String> = None;
    while p.i < lx.toks.len() {
        let t = &lx.toks[p.i];
        if t.kind == TokKind::Pragma {
            for (k, v) in pragma_pairs(t.text(src)) {
                if k == "S7_PreferredLanguage" {
                    header_lang = Some(v);
                }
            }
            p.i += 1;
            continue;
        }
        let w = p.word(p.i);
        let kind = match w.as_str() {
            "FUNCTION" => Some(BlockKind::Fc),
            "FUNCTION_BLOCK" => Some(BlockKind::Fb),
            "ORGANIZATION_BLOCK" => Some(BlockKind::Ob),
            "DATA_BLOCK" => Some(BlockKind::GlobalDb),
            "TYPE" => None,
            _ => {
                p.i += 1;
                continue;
            }
        };
        let header = t;
        p.i += 1;
        let Some(name_tok) = p
            .t(p.i)
            .filter(|n| matches!(n.kind, TokKind::Ident | TokKind::Quoted))
        else {
            return Err(format!("line {}: {} without a name", header.line, w));
        };
        p.i += 1;
        let name = name_tok.ident(src).to_string();
        let end_kw = format!("END_{w}");
        if kind.is_none() {
            units.push(Unit::Udt(parse_type(&mut p, name, name_tok, &end_kw)));
            continue;
        }
        let kind = kind.unwrap_or(BlockKind::Fc);
        let mut block = Block {
            name: name.clone(),
            kind,
            language: match (format, kind) {
                (_, BlockKind::GlobalDb) => "DB".into(),
                (SourceFormat::Scl, _) => "SCL".into(),
                _ => header_lang.clone().unwrap_or_else(|| "LAD".into()),
            },
            number: None,
            file: file.to_string(),
            format,
            title: None,
            comment: None,
            members: Vec::new(),
            return_type: None,
            networks: Vec::new(),
            db_type: None,
            db_type_span: None,
            name_span: Some(span_of(name_tok)),
            inits: Vec::new(),
            line: Some(name_tok.line),
        };
        block.comment = p.comment_on(name_tok.line, name_tok.end);
        if kind == BlockKind::Fc && p.op(p.i, ":") {
            p.i += 1;
            let a = p.i;
            while p
                .t(p.i)
                .is_some_and(|x| x.line == name_tok.line && x.kind != TokKind::Pragma)
            {
                p.i += 1;
            }
            if p.i > a {
                block.return_type = Some(src[lx.toks[a].start..lx.toks[p.i - 1].end].trim().to_string());
            }
        }
        let mut pending_pragma: Vec<(String, String)> = Vec::new();
        let mut net_no = 0u32;
        while let Some(t) = p.t(p.i) {
            let w = p.word(p.i);
            if w == end_kw {
                p.i += 1;
                break;
            }
            match t.kind {
                TokKind::Pragma => {
                    pending_pragma = pragma_pairs(t.text(src));
                    p.i += 1;
                    continue;
                }
                TokKind::Quoted if kind == BlockKind::GlobalDb && block.db_type.is_none() => {
                    block.db_type = Some(t.ident(src).to_string());
                    block.db_type_span = Some(span_of(t));
                    p.i += 1;
                    continue;
                }
                _ => {}
            }
            match w.as_str() {
                "TITLE" => {
                    let line = t.line;
                    let after = p
                        .t(p.i + 1)
                        .filter(|x| x.is_op(src, "=") && x.line == line)
                        .map(|x| x.end);
                    if let Some(a) = after {
                        let eol = src[a..].find('\n').map(|x| a + x).unwrap_or(src.len());
                        let title = src[a..eol].trim().trim_matches('\'').to_string();
                        if !title.is_empty() {
                            block.title = Some(title);
                        }
                    }
                    p.skip_line();
                }
                "AUTHOR" | "FAMILY" | "NAME" | "VERSION" => p.skip_line(),
                "NON_RETAIN" | "RETAIN" | "READ_ONLY" | "UNLINKED" => p.i += 1,
                "VAR_INPUT" | "VAR_OUTPUT" | "VAR_IN_OUT" | "VAR_TEMP" | "VAR" | "VAR_STAT" => {
                    p.i += 1;
                    let mut constant = false;
                    loop {
                        let m = p.word(p.i);
                        if !matches!(m.as_str(), "CONSTANT" | "RETAIN" | "NON_RETAIN" | "DB_SPECIFIC") {
                            break;
                        }
                        constant |= m == "CONSTANT";
                        p.i += 1;
                    }
                    let sec = section_name(&w, constant, Some(kind));
                    let ms = p.members(sec);
                    block.members.extend(ms);
                }
                "STRUCT" => {
                    // DB declared with a STRUCT body (older sources).
                    p.i += 1;
                    let ms = p.members("Static");
                    block.members.extend(ms);
                }
                "BEGIN" => {
                    p.i += 1;
                    let a = p.i;
                    while p.t(p.i).is_some_and(|x| !x.is_kw(src, &end_kw)) {
                        p.i += 1;
                    }
                    let b = p.i;
                    if kind == BlockKind::GlobalDb {
                        block.inits = db_inits(src, &lx.toks[a..b], file, &name);
                    } else {
                        net_no += 1;
                        let base = Location {
                            file: file.into(),
                            unit: name.clone(),
                            network: Some(net_no),
                            line: None,
                            part: None,
                        };
                        let facts = Analyzer::new(src, &lx.toks[a..b], Mode::Scl, base).run_all();
                        block.networks.push(Network {
                            index: net_no,
                            language: "SCL".into(),
                            title: None,
                            comment: None,
                            line: lx.toks.get(a).map(|x| x.line),
                            instrs: facts.instrs,
                            accesses: facts.accesses,
                            calls: facts.calls,
                            literals: facts.literals,
                            control: Some(facts.control),
                            unverified: false,
                        });
                    }
                }
                "NETWORK" => {
                    p.i += 1;
                    let a = p.i;
                    while p.t(p.i).is_some_and(|x| !x.is_kw(src, "END_NETWORK")) {
                        p.i += 1;
                    }
                    let b = p.i;
                    p.i += 1;
                    net_no += 1;
                    let get = |k: &str| {
                        pending_pragma
                            .iter()
                            .find(|(x, _)| x == k)
                            .map(|(_, v)| v.clone())
                    };
                    let language = get("S7_Language").unwrap_or_else(|| block.language.clone());
                    let mode = if language.eq_ignore_ascii_case("SCL") {
                        Mode::Scl
                    } else {
                        Mode::SdLad
                    };
                    let base = Location {
                        file: file.into(),
                        unit: name.clone(),
                        network: Some(net_no),
                        line: None,
                        part: None,
                    };
                    let facts = Analyzer::new(src, &lx.toks[a..b], mode, base).run_all();
                    block.networks.push(Network {
                        index: net_no,
                        language,
                        title: get("S7_NetworkTitle"),
                        comment: get("S7_NetworkComment"),
                        line: Some(t.line),
                        instrs: facts.instrs,
                        accesses: facts.accesses,
                        calls: facts.calls,
                        literals: facts.literals,
                        control: (mode == Mode::Scl).then_some(facts.control),
                        unverified: false,
                    });
                    pending_pragma.clear();
                }
                _ => p.i += 1,
            }
        }
        units.push(Unit::Block(block));
    }
    let _ = (p.format, p.file);
    if units.is_empty() {
        return Err("no FUNCTION/FUNCTION_BLOCK/ORGANIZATION_BLOCK/DATA_BLOCK/TYPE unit found".into());
    }
    Ok(units)
}

fn parse_type(p: &mut P<'_>, name: String, name_tok: &Tok, end_kw: &str) -> Udt {
    let mut udt = Udt {
        name,
        file: p.file.to_string(),
        format: p.format,
        members: Vec::new(),
        name_span: Some(span_of(name_tok)),
        comment: p.comment_on(name_tok.line, name_tok.end),
        line: Some(name_tok.line),
    };
    while let Some(t) = p.t(p.i) {
        let w = p.word(p.i);
        if w == end_kw {
            p.i += 1;
            break;
        }
        match w.as_str() {
            "TITLE" | "AUTHOR" | "FAMILY" | "NAME" | "VERSION" => p.skip_line(),
            "STRUCT" => {
                p.i += 1;
                udt.members = p.members("None");
            }
            _ if t.kind == TokKind::Ident
                && p.op(p.i + 1, ":")
                && !is_keyword(&w)
                && udt.members.is_empty() =>
            {
                // SD `TYPE` bodies list members without a STRUCT wrapper.
                udt.members = p.members("None");
            }
            _ => p.i += 1,
        }
    }
    udt
}

/// `BEGIN` section of a DB source: `path := value;` start values.
fn db_inits(src: &str, toks: &[Tok], file: &str, unit: &str) -> Vec<Access> {
    let base = Location {
        file: file.into(),
        unit: unit.into(),
        network: None,
        line: None,
        part: None,
    };
    let an = Analyzer::new(src, toks, Mode::Scl, base.clone());
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        if let Some((op, j)) = an.path(i, toks.len(), true)
            && toks.get(j).is_some_and(|t| t.is_op(src, ":="))
        {
            let mut loc = base.clone();
            loc.line = Some(toks[i].line);
            out.push(Access {
                operand: op,
                kind: AccessKind::Init,
                location: loc,
                instr: None,
                pin: None,
            });
            i = j + 1;
            while i < toks.len() && !toks[i].is_op(src, ";") {
                i += 1;
            }
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FB: &str = "FUNCTION_BLOCK \"FB_Motor\"\n{ S7_Optimized_Access := 'TRUE' }\nVERSION : 0.1\n   VAR_INPUT\n      Start : Bool;   // start cmd\n      Stop : Bool;\n   END_VAR\n\n   VAR_OUTPUT\n      Running : Bool;\n   END_VAR\n\n   VAR\n      state : Int;\n   END_VAR\n\n\nBEGIN\n\t#Running := #Start AND NOT #Stop;\n\tIF #Running THEN\n\t    #state := 1;\n\tELSE\n\t    #state := 0;\n\tEND_IF;\nEND_FUNCTION_BLOCK\n";

    #[test]
    fn scl_fb_source() {
        let u = parse_units(FB, SourceFormat::Scl, "FB_Motor.scl").unwrap();
        let Unit::Block(b) = &u[0] else { panic!() };
        assert_eq!(b.name, "FB_Motor");
        assert_eq!(b.kind, BlockKind::Fb);
        assert_eq!(b.members.len(), 4);
        assert_eq!(b.members[0].section, "Input");
        assert_eq!(b.members[0].comment.as_deref(), Some("start cmd"));
        assert_eq!(b.members[3].section, "Static");
        assert_eq!(b.networks.len(), 1);
        assert_eq!(b.networks[0].control.unwrap().cyclomatic, 2);
        let ns = b.name_span.unwrap();
        assert_eq!(&FB[ns.start..ns.end], "\"FB_Motor\"");
    }

    #[test]
    fn scl_db_udt_and_inits() {
        let src = "TYPE \"UDT_Motor\"\nVERSION : 0.1\n   STRUCT\n      Speed : Real;\n      Running : Bool;\n   END_STRUCT;\n\nEND_TYPE\n\nDATA_BLOCK \"DB_Motor1\"\n{ S7_Optimized_Access := 'TRUE' }\nVERSION : 0.1\nNON_RETAIN\n\"FB_Motor\"\n\nBEGIN\n   Start := TRUE;\nEND_DATA_BLOCK\n";
        let u = parse_units(src, SourceFormat::Scl, "x.scl").unwrap();
        assert_eq!(u.len(), 2);
        let Unit::Udt(t) = &u[0] else { panic!() };
        assert_eq!(
            t.members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            ["Speed", "Running"]
        );
        let Unit::Block(d) = &u[1] else { panic!() };
        assert_eq!(d.db_type.as_deref(), Some("FB_Motor"));
        assert_eq!(d.inits.len(), 1);
        assert_eq!(d.inits[0].operand.root(), "Start");
    }

    #[test]
    fn sd_struct_members_and_networks() {
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/golden/lad/68_titles_comments.s7dcl"
        ))
        .unwrap();
        let u = parse_units(&src, SourceFormat::Sd, "68.s7dcl").unwrap();
        let Unit::Block(b) = &u[0] else { panic!() };
        assert_eq!(b.networks.len(), 2);
        assert_eq!(b.networks[0].title.as_deref(), Some("MLC_t1"));
        assert_eq!(b.networks[0].comment.as_deref(), Some("MLC_c1"));
        assert_eq!(b.networks[1].comment, None);
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/golden/lad/64_contact_struct.s7dcl"
        ))
        .unwrap();
        let u = parse_units(&src, SourceFormat::Sd, "64.s7dcl").unwrap();
        let Unit::Block(b) = &u[0] else { panic!() };
        assert_eq!(b.members[0].name, "st");
        assert_eq!(b.members[0].children.len(), 2);
        assert_eq!(b.members[1].name, "q");
        assert_eq!(b.members[1].section, "Output");
    }
}
