//! Tokenizer for the SCL-like expression syntax inside LAD rungs.
//!
//! Tokens are byte spans into the source; the source is never modified, so any slice between
//! token boundaries is the exact original text.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokKind {
    /// Identifier or keyword.
    Ident,
    /// `"quoted identifier"`.
    Quoted,
    /// `'string'`.
    Str,
    /// Number.
    Number,
    /// Typed literal or wire: `T#5s`, `16#FF`, `wire#w1`.
    Typed,
    /// Operator / punctuation.
    Punct,
    /// `// ...`, `(* ... *)`, `/* ... */`.
    Comment,
    /// Unterminated quote or comment.
    Bad,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Token {
    pub kind: TokKind,
    pub start: usize,
    pub end: usize,
}

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn is_ident_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

const TWO_CHAR: [&[u8; 2]; 10] = [
    b":=", b"=>", b"<=", b">=", b"<>", b"..", b"**", b"+=", b"-=", b"*=",
];

pub(crate) fn tokenize(src: &str) -> Vec<Token> {
    let b = src.as_bytes();
    let n = b.len();
    let mut i = 0;
    let mut out = Vec::new();
    while i < n {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        let next = b.get(i + 1).copied().unwrap_or(0);
        let kind = if c == b'/' && next == b'/' {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            TokKind::Comment
        } else if (c == b'(' && next == b'*') || (c == b'/' && next == b'*') {
            let close = if c == b'(' { "*)" } else { "*/" };
            match src[i + 2..].find(close) {
                Some(p) => {
                    i = i + 2 + p + 2;
                    TokKind::Comment
                }
                None => {
                    i = n;
                    TokKind::Bad
                }
            }
        } else if c == b'"' {
            match src[i + 1..].find('"') {
                Some(p) => {
                    i = i + 1 + p + 1;
                    TokKind::Quoted
                }
                None => {
                    i = n;
                    TokKind::Bad
                }
            }
        } else if c == b'\'' {
            i += 1;
            let mut closed = false;
            while i < n {
                if b[i] == b'$' {
                    i += 2;
                    continue;
                }
                if b[i] == b'\'' {
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            i = i.min(n);
            if closed { TokKind::Str } else { TokKind::Bad }
        } else if is_ident_start(c) {
            while i < n && is_ident_char(b[i]) {
                i += 1;
            }
            if i < n && b[i] == b'#' {
                i = typed_tail(b, i);
                TokKind::Typed
            } else {
                TokKind::Ident
            }
        } else if c.is_ascii_digit() {
            while i < n && (b[i].is_ascii_digit() || b[i] == b'_') {
                i += 1;
            }
            if i < n && b[i] == b'#' {
                i = typed_tail(b, i);
                TokKind::Typed
            } else {
                if i + 1 < n && b[i] == b'.' && b[i + 1].is_ascii_digit() {
                    i += 1;
                    while i < n && (b[i].is_ascii_digit() || b[i] == b'_') {
                        i += 1;
                    }
                }
                if i < n && (b[i] == b'e' || b[i] == b'E') {
                    let mut j = i + 1;
                    if j < n && (b[j] == b'+' || b[j] == b'-') {
                        j += 1;
                    }
                    if j < n && b[j].is_ascii_digit() {
                        i = j;
                        while i < n && b[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
                TokKind::Number
            }
        } else {
            if i + 1 < n && TWO_CHAR.iter().any(|t| t[0] == c && t[1] == b[i + 1]) {
                i += 2;
            } else {
                i += 1;
            }
            TokKind::Punct
        };
        out.push(Token { kind, start, end: i });
    }
    out
}

/// `"abc_1"` → `abc_1` when the quoted text is a plain identifier (letter or `_` first, then
/// letters, digits, `_`); `None` for names that need their quotes (`"My Tag"`, `"1x"`, `""`).
pub(crate) fn plain_quoted(txt: &str) -> Option<&str> {
    let inner = txt.strip_prefix('"')?.strip_suffix('"')?;
    let mut ch = inner.chars();
    let first = ch.next()?;
    ((first.is_ascii_alphabetic() || first == '_') && ch.all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then_some(inner)
}

/// Consumes `#` and the body of a typed literal (`T#-5s`, `DT#2020-01-01-12:00:00`, `wire#w1`).
fn typed_tail(b: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < b.len() && (is_ident_char(b[i]) || b"_.:+-#".contains(&b[i])) {
        i += 1;
    }
    i
}

/// Canonical spelling of an expression for comparisons: tokens joined without whitespace except
/// one space between two word-like tokens; unquoted identifiers and literals lower-cased unless
/// `case_sensitive`. A quoted plain identifier right after `#` or `.` (a local name or a member
/// component: `#"a"`, `#x."M"`) is the same name as the unquoted one (TIA quotes some local names
/// on export, e.g. `#"a"`) and is written unquoted; a global `"Tag"` keeps its quotes.
pub(crate) fn canon_expr(s: &str, case_sensitive: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_word = false;
    let mut prev_punct: Option<u8> = None;
    let mut after_hash_or_dot = false;
    for mut t in tokenize(s) {
        let mut txt = &s[t.start..t.end];
        if t.kind == TokKind::Quoted
            && after_hash_or_dot
            && let Some(inner) = plain_quoted(txt)
        {
            txt = inner;
            t.kind = TokKind::Ident;
        }
        after_hash_or_dot = t.kind == TokKind::Punct && (txt == "#" || txt == ".");
        let first = txt.as_bytes()[0];
        let word = matches!(
            t.kind,
            TokKind::Ident | TokKind::Number | TokKind::Typed | TokKind::Quoted | TokKind::Str
        );
        // Keep a space wherever gluing would change the tokenization (idempotence).
        let glue_changes = (prev_word && (word || first == b'#'))
            || (t.kind == TokKind::Punct
                && prev_punct.is_some_and(|p| TWO_CHAR.iter().any(|tc| tc[0] == p && tc[1] == first)));
        if glue_changes || (t.kind == TokKind::Comment && !out.is_empty()) {
            out.push(' ');
        }
        prev_punct = (t.kind == TokKind::Punct).then(|| *txt.as_bytes().last().unwrap_or(&0));
        match t.kind {
            TokKind::Ident | TokKind::Typed | TokKind::Number if !case_sensitive => {
                out.push_str(&txt.to_lowercase());
            }
            _ => out.push_str(txt),
        }
        prev_word = word;
        if t.kind == TokKind::Comment {
            // A line comment must stay the last thing on its line.
            out.push(if txt.starts_with("//") { '\n' } else { ' ' });
            prev_word = false;
            prev_punct = None;
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(s: &str) -> Vec<(TokKind, &str)> {
        tokenize(s)
            .into_iter()
            .map(|t| (t.kind, &s[t.start..t.end]))
            .collect()
    }

    #[test]
    fn lexes_operands_and_literals() {
        let k = kinds(r#"#a.b[1] "DB".x T#5s 16#FF wire#w1 := => 1.5e3 'it$'s'"#);
        let texts: Vec<&str> = k.iter().map(|x| x.1).collect();
        assert_eq!(
            texts,
            [
                "#", "a", ".", "b", "[", "1", "]", "\"DB\"", ".", "x", "T#5s", "16#FF", "wire#w1", ":=",
                "=>", "1.5e3", "'it$'s'"
            ]
        );
        assert_eq!(k[10].0, TokKind::Typed);
        assert_eq!(k[16].0, TokKind::Str);
    }

    #[test]
    fn range_is_not_a_float() {
        let t: Vec<&str> = kinds("1..2").iter().map(|x| x.1).collect();
        assert_eq!(t, ["1", "..", "2"]);
    }

    #[test]
    fn unterminated_quote_is_bad() {
        assert_eq!(kinds("\"abc")[0].0, TokKind::Bad);
    }

    #[test]
    fn canon_ignores_spacing_and_case() {
        assert_eq!(canon_expr("#A . b [ 1 ]", false), "#a.b[1]");
        assert_eq!(canon_expr("a  OR   b", false), "a or b");
        assert_eq!(canon_expr("\"Tag\"", false), "\"Tag\"");
        assert_eq!(canon_expr("TRUE", true), "TRUE");
    }

    #[test]
    fn quoted_local_names_equal_unquoted_ones() {
        assert_eq!(canon_expr("#\"a\"", false), canon_expr("#a", false));
        assert_eq!(canon_expr("#\"A\".\"b\"[#\"i\"]", false), "#a.b[#i]");
        assert_eq!(canon_expr("#\"a\"", true), "#a");
        // Globals keep their quotes; names that need quotes keep them everywhere.
        assert_eq!(canon_expr("\"a\"", false), "\"a\"");
        assert_eq!(canon_expr("\"Db\".\"x\"", false), "\"Db\".x");
        assert_eq!(canon_expr("#\"my var\"", false), "#\"my var\"");
        assert_eq!(canon_expr("#\"1x\"", false), "#\"1x\"");
        assert_eq!(plain_quoted("\"_a1\""), Some("_a1"));
        assert_eq!(plain_quoted("\"\""), None);
        for s in ["#\"a\" + #\"b\"", "#x.\"M\" := 1;"] {
            let once = canon_expr(s, false);
            assert_eq!(canon_expr(&once, false), once, "{s}");
        }
    }

    #[test]
    fn canon_is_idempotent() {
        for s in [
            "IF #a THEN #\"M\" := 1; END_IF;",
            "x := 1; // note\ny := a : = b;",
            "(* c *) a<>b <= c",
            "T#5s + 16#FF",
        ] {
            let once = canon_expr(s, false);
            assert_eq!(canon_expr(&once, false), once, "{s}");
        }
    }
}
