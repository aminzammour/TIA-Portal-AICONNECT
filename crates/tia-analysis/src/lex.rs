//! Tokenizer shared by SCL sources and SIMATIC SD documents (both use SCL lexical rules).
//!
//! Every token keeps its byte span, so the rename planner can produce exact text edits.
//! Comments are not tokens: they are collected separately (lint, rename "mentions").
//! `{ ... }` pragmas / attributes become one [`TokKind::Pragma`] token (their content contains
//! `"..."` strings that must not be mistaken for global identifiers).

/// Token class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokKind {
    /// Bare identifier or keyword (`IF`, `Contact`, `Bool`, `_`).
    Ident,
    /// `"quoted identifier"` (span includes the quotes).
    Quoted,
    /// `#` local prefix (only when followed by an identifier or quoted identifier).
    Hash,
    /// Number (`10`, `1.5`, `1e3`).
    Number,
    /// Typed literal or wire reference (`T#5s`, `16#FF`, `INT#-3`, `wire#w1`).
    Typed,
    /// `'string'`.
    Str,
    /// Absolute address (`%I0.0`, `%MW10`).
    Absolute,
    /// Operator or punctuation (`:=`, `=>`, `(`, `.`, `;`, ...).
    Op,
    /// `{ ... }` pragma or attribute list.
    Pragma,
}

/// One token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tok {
    /// Class.
    pub kind: TokKind,
    /// Byte offset of the first byte.
    pub start: usize,
    /// Byte offset after the last byte.
    pub end: usize,
    /// 1-based line.
    pub line: u32,
    /// 1-based column (characters).
    pub col: u32,
}

impl Tok {
    /// Source text of the token.
    pub fn text<'a>(&self, src: &'a str) -> &'a str {
        &src[self.start..self.end]
    }

    /// Identifier value: bare text, or the content of a quoted identifier.
    pub fn ident<'a>(&self, src: &'a str) -> &'a str {
        let t = self.text(src);
        if self.kind == TokKind::Quoted {
            let t = t.strip_prefix('"').unwrap_or(t);
            t.strip_suffix('"').unwrap_or(t)
        } else {
            t
        }
    }

    /// True for an operator token with exactly this text.
    pub fn is_op(&self, src: &str, op: &str) -> bool {
        self.kind == TokKind::Op && self.text(src) == op
    }

    /// True for a bare identifier equal (ASCII case-insensitive) to `kw`.
    pub fn is_kw(&self, src: &str, kw: &str) -> bool {
        self.kind == TokKind::Ident && self.text(src).eq_ignore_ascii_case(kw)
    }
}

/// A comment (`// ...`, `(* ... *)`, `/* ... */`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    /// Byte span (delimiters included).
    pub start: usize,
    /// End of span.
    pub end: usize,
    /// 1-based line of the first character.
    pub line: u32,
    /// Text without delimiters, trimmed.
    pub text: String,
}

/// Result of [`tokenize`].
#[derive(Debug, Clone, Default)]
pub struct Lexed {
    /// Tokens.
    pub toks: Vec<Tok>,
    /// Comments.
    pub comments: Vec<Comment>,
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Tokenizes `src`. Never fails: unknown characters become single-character operators.
pub fn tokenize(src: &str) -> Lexed {
    let mut out = Lexed::default();
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let n = chars.len();
    let byte_at = |i: usize| if i < n { chars[i].0 } else { src.len() };
    let mut i = 0usize;
    let mut line = 1u32;
    let mut line_start_char = 0usize;
    // Advances `line` for newlines in chars[from..to].
    macro_rules! track {
        ($from:expr, $to:expr) => {
            for k in $from..$to {
                if chars[k].1 == '\n' {
                    line += 1;
                    line_start_char = k + 1;
                }
            }
        };
    }
    while i < n {
        let c = chars[i].1;
        if c.is_whitespace() {
            track!(i, i + 1);
            i += 1;
            continue;
        }
        let start_i = i;
        let tok_line = line;
        let col = (i - line_start_char) as u32 + 1;
        let next = if i + 1 < n { Some(chars[i + 1].1) } else { None };
        // Comments.
        if c == '/' && next == Some('/') {
            let mut j = i;
            while j < n && chars[j].1 != '\n' {
                j += 1;
            }
            let text = src[byte_at(i) + 2..byte_at(j)].trim().to_string();
            out.comments.push(Comment {
                start: byte_at(i),
                end: byte_at(j),
                line: tok_line,
                text,
            });
            i = j;
            continue;
        }
        if (c == '(' && next == Some('*')) || (c == '/' && next == Some('*')) {
            let close = if c == '(' { ')' } else { '/' };
            let mut j = i + 2;
            while j + 1 < n && !(chars[j].1 == '*' && chars[j + 1].1 == close) {
                j += 1;
            }
            let end_j = (j + 2).min(n);
            let inner_end = if j + 1 < n { byte_at(j) } else { src.len() };
            let text = src[byte_at(i) + 2..inner_end.max(byte_at(i) + 2)]
                .trim()
                .to_string();
            out.comments.push(Comment {
                start: byte_at(i),
                end: byte_at(end_j),
                line: tok_line,
                text,
            });
            track!(i, end_j);
            i = end_j;
            continue;
        }
        let push = |kind: TokKind, end_i: usize, toks: &mut Vec<Tok>| {
            toks.push(Tok {
                kind,
                start: byte_at(start_i),
                end: byte_at(end_i),
                line: tok_line,
                col,
            });
        };
        // Pragma / attribute block.
        if c == '{' {
            let mut j = i + 1;
            let mut in_str: Option<char> = None;
            while j < n {
                let cj = chars[j].1;
                match in_str {
                    Some(q) if cj == q => in_str = None,
                    Some(_) => {}
                    None if cj == '"' || cj == '\'' => in_str = Some(cj),
                    None if cj == '}' => break,
                    None => {}
                }
                j += 1;
            }
            let end_j = (j + 1).min(n);
            push(TokKind::Pragma, end_j, &mut out.toks);
            track!(i, end_j);
            i = end_j;
            continue;
        }
        if c == '"' {
            let mut j = i + 1;
            while j < n && chars[j].1 != '"' && chars[j].1 != '\n' {
                j += 1;
            }
            let end_j = (j + 1).min(n);
            push(TokKind::Quoted, end_j, &mut out.toks);
            i = end_j;
            continue;
        }
        if c == '\'' {
            let mut j = i + 1;
            while j < n {
                if chars[j].1 == '\'' {
                    // '' is an escaped quote (SCL uses $' but be lenient).
                    if j + 1 < n && chars[j + 1].1 == '\'' {
                        j += 2;
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            let end_j = (j + 1).min(n);
            push(TokKind::Str, end_j, &mut out.toks);
            track!(i, end_j);
            i = end_j;
            continue;
        }
        if c == '%' && next.is_some_and(|x| x.is_alphabetic()) {
            let mut j = i + 1;
            while j < n && (is_ident_char(chars[j].1) || chars[j].1 == '.') {
                j += 1;
            }
            push(TokKind::Absolute, j, &mut out.toks);
            i = j;
            continue;
        }
        if c == '#' {
            push(TokKind::Hash, i + 1, &mut out.toks);
            i += 1;
            continue;
        }
        if is_ident_start(c) || c.is_ascii_digit() {
            let digit = c.is_ascii_digit();
            let mut j = i;
            if digit {
                while j < n {
                    let cj = chars[j].1;
                    let fraction = cj == '.' && j + 1 < n && chars[j + 1].1.is_ascii_digit();
                    if cj.is_ascii_digit() || cj == '_' || fraction {
                        j += 1;
                    } else if (cj == 'e' || cj == 'E')
                        && j + 1 < n
                        && (chars[j + 1].1.is_ascii_digit() || chars[j + 1].1 == '-' || chars[j + 1].1 == '+')
                    {
                        j += 2;
                    } else {
                        break;
                    }
                }
            } else {
                while j < n && is_ident_char(chars[j].1) {
                    j += 1;
                }
            }
            // Typed literal / wire reference: `T#5s`, `16#FF`, `wire#w1`, `W#16#FF`, `INT#-3`.
            if j < n
                && chars[j].1 == '#'
                && j + 1 < n
                && !chars[j + 1].1.is_whitespace()
                && chars[j + 1].1 != '"'
            {
                let mut k = j + 1;
                while k < n {
                    let ck = chars[k].1;
                    if is_ident_char(ck) || matches!(ck, '.' | ':' | '#' | '-' | '+') {
                        k += 1;
                    } else {
                        break;
                    }
                }
                push(TokKind::Typed, k, &mut out.toks);
                i = k;
                continue;
            }
            push(
                if digit { TokKind::Number } else { TokKind::Ident },
                j,
                &mut out.toks,
            );
            i = j;
            continue;
        }
        // Operators.
        let two: String = chars[i..(i + 2).min(n)].iter().map(|x| x.1).collect();
        if matches!(two.as_str(), ":=" | "=>" | "<=" | ">=" | "<>" | "**" | "..") {
            push(TokKind::Op, i + 2, &mut out.toks);
            i += 2;
            continue;
        }
        push(TokKind::Op, i + 1, &mut out.toks);
        i += 1;
    }
    out
}

/// Quotes `name` as an SCL/SD global identifier: `"name"`.
pub fn quote_global(name: &str) -> String {
    format!("\"{name}\"")
}

/// True when `name` can be written without quotes (`[A-Za-z_][A-Za-z0-9_]*`).
pub fn is_plain_ident(name: &str) -> bool {
    let mut it = name.chars();
    matches!(it.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && it.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Local reference text for `name`: `#name` or `#"name"`.
pub fn local_ref(name: &str) -> String {
    if is_plain_ident(name) {
        format!("#{name}")
    } else {
        format!("#\"{name}\"")
    }
}

/// Member/component text: `name` or `"name"`.
pub fn component_text(name: &str) -> String {
    if is_plain_ident(name) {
        name.to_string()
    } else {
        quote_global(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<(TokKind, String)> {
        tokenize(src)
            .toks
            .iter()
            .map(|t| (t.kind, t.text(src).to_string()))
            .collect()
    }

    #[test]
    fn locals_globals_typed_and_pragmas() {
        let src =
            "{ S7_Language := \"LAD\" }\n#Run := \"Tag\".x AND #\"a b\"; T#5s 16#FF wire#w1 %I0.0 // c\n";
        let k = kinds(src);
        assert_eq!(k[0].0, TokKind::Pragma);
        assert_eq!(k[1], (TokKind::Hash, "#".into()));
        assert_eq!(k[2], (TokKind::Ident, "Run".into()));
        assert_eq!(k[3], (TokKind::Op, ":=".into()));
        assert_eq!(k[4], (TokKind::Quoted, "\"Tag\"".into()));
        assert!(k.contains(&(TokKind::Typed, "T#5s".into())));
        assert!(k.contains(&(TokKind::Typed, "16#FF".into())));
        assert!(k.contains(&(TokKind::Typed, "wire#w1".into())));
        assert!(k.contains(&(TokKind::Absolute, "%I0.0".into())));
        let lx = tokenize(src);
        assert_eq!(lx.comments.len(), 1);
        assert_eq!(lx.comments[0].text, "c");
        assert_eq!(lx.comments[0].line, 2);
    }

    #[test]
    fn ranges_and_numbers() {
        let k = kinds("Array[0..3] of Bool 1.5e3");
        assert_eq!(k[2], (TokKind::Number, "0".into()));
        assert_eq!(k[3], (TokKind::Op, "..".into()));
        assert_eq!(k[4], (TokKind::Number, "3".into()));
        assert_eq!(k.last().unwrap(), &(TokKind::Number, "1.5e3".into()));
    }

    #[test]
    fn block_comments_track_lines() {
        let src = "(* a\nb *) x\n/* c */ y";
        let lx = tokenize(src);
        assert_eq!(lx.toks[0].line, 2);
        assert_eq!(lx.toks[1].line, 3);
        assert_eq!(lx.comments.len(), 2);
    }
}
