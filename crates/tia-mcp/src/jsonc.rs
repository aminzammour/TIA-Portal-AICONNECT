//! A small JSONC reader and editor for client configuration files that may carry comments and trailing
//! commas (OpenCode's `opencode.json(c)`).
//!
//! [`parse`] keeps the byte span of every value, so [`set_path`] can change one value (or add one member)
//! by replacing exactly those bytes: every comment, blank line and the formatting of the rest of the file
//! survive. The caller re-parses the result and compares it with the expected tree (see
//! `client_config::merge_opencode`), so an edit that would not give exactly the intended value is never
//! written.

use crate::client_config::OJson;

/// Nesting limit (a configuration file never comes close; protects the recursive parser).
const MAX_DEPTH: usize = 128;

/// A parsed value with its span `start..end` in the text.
#[derive(Debug, Clone)]
pub struct Node {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

#[derive(Debug, Clone)]
pub enum Kind {
    Null,
    Bool(bool),
    Num(serde_json::Number),
    Str(String),
    Arr(Vec<Node>),
    Obj(Vec<Member>),
}

#[derive(Debug, Clone)]
pub struct Member {
    pub key: String,
    /// Offset of the key's opening quote.
    pub key_start: usize,
    pub value: Node,
}

impl Node {
    /// The value as an order-preserving tree (a repeated key: the last value wins, at the first position,
    /// as with [`OJson`]'s own deserializer).
    pub fn to_ojson(&self) -> OJson {
        match &self.kind {
            Kind::Null => OJson::Null,
            Kind::Bool(b) => OJson::Bool(*b),
            Kind::Num(n) => OJson::Num(n.clone()),
            Kind::Str(s) => OJson::Str(s.clone()),
            Kind::Arr(a) => OJson::Arr(a.iter().map(Node::to_ojson).collect()),
            Kind::Obj(m) => {
                let mut o = OJson::Obj(Vec::new());
                for x in m {
                    o.set(&x.key, x.value.to_ojson());
                }
                o
            }
        }
    }

    /// The member `key` of an object (the last one when repeated).
    pub fn member(&self, key: &str) -> Option<&Member> {
        match &self.kind {
            Kind::Obj(m) => m.iter().rev().find(|x| x.key == key),
            _ => None,
        }
    }
}

/// A parsed text: the root value and whether it has comments.
#[derive(Debug, Clone)]
pub struct Doc {
    pub root: Node,
    pub has_comments: bool,
}

/// Parse JSON with `//` and `/* */` comments and trailing commas. A leading BOM is not accepted here
/// (the caller strips it).
pub fn parse(text: &str) -> Result<Doc, String> {
    let mut p = Parser {
        s: text.as_bytes(),
        text,
        pos: 0,
        has_comments: false,
    };
    p.skip()?;
    let root = p.value(0)?;
    p.skip()?;
    if p.pos != p.s.len() {
        return Err(p.err("unexpected text after the value"));
    }
    Ok(Doc {
        root,
        has_comments: p.has_comments,
    })
}

struct Parser<'a> {
    s: &'a [u8],
    text: &'a str,
    pos: usize,
    has_comments: bool,
}

impl Parser<'_> {
    fn err(&self, what: &str) -> String {
        let before = self.text.get(..self.pos).unwrap_or(self.text);
        let line = before.matches('\n').count() + 1;
        let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        format!("{what} at line {line}, column {col}")
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }

    /// Skip whitespace and comments.
    fn skip(&mut self) -> Result<(), String> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n') => self.pos += 1,
                Some(b'/') if self.s.get(self.pos + 1) == Some(&b'/') => {
                    self.has_comments = true;
                    while let Some(c) = self.peek() {
                        if c == b'\n' {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                Some(b'/') if self.s.get(self.pos + 1) == Some(&b'*') => {
                    self.has_comments = true;
                    let from = self.pos;
                    self.pos += 2;
                    loop {
                        match self.peek() {
                            None => {
                                self.pos = from;
                                return Err(self.err("unterminated /* comment"));
                            }
                            Some(b'*') if self.s.get(self.pos + 1) == Some(&b'/') => {
                                self.pos += 2;
                                break;
                            }
                            _ => self.pos += 1,
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Node, String> {
        if depth > MAX_DEPTH {
            return Err(self.err("nested too deeply"));
        }
        let start = self.pos;
        let kind = match self.peek() {
            Some(b'{') => self.object(depth)?,
            Some(b'[') => self.array(depth)?,
            Some(b'"') => Kind::Str(self.string()?),
            Some(b't') => self.literal("true", Kind::Bool(true))?,
            Some(b'f') => self.literal("false", Kind::Bool(false))?,
            Some(b'n') => self.literal("null", Kind::Null)?,
            Some(c) if c == b'-' || c.is_ascii_digit() => {
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.' | b'e' | b'E') {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                let n = serde_json::from_str::<serde_json::Number>(&self.text[start..self.pos]);
                match n {
                    Ok(n) => Kind::Num(n),
                    Err(_) => {
                        self.pos = start;
                        return Err(self.err("invalid number"));
                    }
                }
            }
            None => return Err(self.err("unexpected end of the text")),
            Some(_) => return Err(self.err("unexpected character")),
        };
        Ok(Node {
            start,
            end: self.pos,
            kind,
        })
    }

    fn literal(&mut self, word: &str, kind: Kind) -> Result<Kind, String> {
        if self.s[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(kind)
        } else {
            Err(self.err("unexpected word"))
        }
    }

    fn string(&mut self) -> Result<String, String> {
        let start = self.pos;
        self.pos += 1;
        loop {
            match self.peek() {
                None => {
                    self.pos = start;
                    return Err(self.err("unterminated string"));
                }
                Some(b'\\') => self.pos += 2,
                Some(b'"') => {
                    self.pos += 1;
                    break;
                }
                Some(_) => self.pos += 1,
            }
        }
        let raw = self.text.get(start..self.pos).unwrap_or("");
        serde_json::from_str::<String>(raw).map_err(|_| {
            self.pos = start;
            self.err("invalid string")
        })
    }

    fn object(&mut self, depth: usize) -> Result<Kind, String> {
        self.pos += 1;
        let mut members = Vec::new();
        loop {
            self.skip()?;
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Kind::Obj(members));
                }
                Some(b'"') => {}
                _ => return Err(self.err("expected a member name in double quotes or '}'")),
            }
            let key_start = self.pos;
            let key = self.string()?;
            self.skip()?;
            if self.peek() != Some(b':') {
                return Err(self.err("expected ':'"));
            }
            self.pos += 1;
            self.skip()?;
            let value = self.value(depth + 1)?;
            members.push(Member {
                key,
                key_start,
                value,
            });
            self.skip()?;
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {}
                _ => return Err(self.err("expected ',' or '}'")),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Kind, String> {
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip()?;
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(Kind::Arr(items));
            }
            items.push(self.value(depth + 1)?);
            self.skip()?;
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {}
                _ => return Err(self.err("expected ',' or ']'")),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Editing

/// Start of the line that contains `pos`.
fn line_start(text: &str, pos: usize) -> usize {
    text[..pos].rfind('\n').map_or(0, |i| i + 1)
}

/// Leading whitespace of the line that contains `pos`.
fn line_indent(text: &str, pos: usize) -> &str {
    let ls = line_start(text, pos);
    let rest = &text[ls..];
    &rest[..rest.len() - rest.trim_start_matches([' ', '\t']).len()]
}

/// Whether only whitespace precedes `pos` on its line.
fn first_on_line(text: &str, pos: usize) -> bool {
    text[line_start(text, pos)..pos]
        .trim_matches([' ', '\t'])
        .is_empty()
}

/// Indentation unit of the file: that of the root's first member, else two spaces.
fn indent_unit(text: &str, root: &Node) -> String {
    if let Kind::Obj(m) = &root.kind
        && let Some(first) = m.first()
        && first_on_line(text, first.key_start)
    {
        let i = line_indent(text, first.key_start);
        if !i.is_empty() {
            return i.to_owned();
        }
    }
    "  ".to_owned()
}

/// `value` as pretty JSON whose continuation lines start with `indent`.
fn render(value: &OJson, indent: &str, unit: &str, nl: &str) -> String {
    use serde::Serialize;
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(unit.as_bytes());
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    value.serialize(&mut ser).expect("serializing to memory");
    let s = String::from_utf8(buf).expect("serde_json writes UTF-8");
    s.replace('\n', &format!("{nl}{indent}"))
}

/// Whether `text[from..]` starts (after whitespace and comments) with a comma.
fn comma_follows(text: &str, from: usize) -> bool {
    let mut p = Parser {
        s: text.as_bytes(),
        text,
        pos: from,
        has_comments: false,
    };
    p.skip().is_ok() && p.peek() == Some(b',')
}

/// How [`set_path`] treats a value that is already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetMode {
    /// Replace it (unless it is equal already).
    Always,
    /// Keep it: only a missing value is added.
    IfMissing,
}

/// Set the value at `path` (object member names from the root) in a JSONC text, editing only the bytes
/// of that value, or adding the member (and the missing objects on the way) at the end of its object.
/// Returns `None` when nothing changes. An object on the path that is not an object is an error.
pub fn set_path(text: &str, path: &[&str], value: &OJson, mode: SetMode) -> Result<Option<String>, String> {
    assert!(!path.is_empty(), "set_path needs a member name");
    let doc = parse(text)?;
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let unit = indent_unit(text, &doc.root);
    let mut node = &doc.root;
    for (i, seg) in path.iter().enumerate() {
        let Kind::Obj(members) = &node.kind else {
            return Err(if i == 0 {
                "the top level is not a JSON object".to_owned()
            } else {
                format!("\"{}\" is not a JSON object", path[..i].join("."))
            });
        };
        if let Some(m) = node.member(seg) {
            if i + 1 < path.len() {
                node = &m.value;
                continue;
            }
            if mode == SetMode::IfMissing || m.value.to_ojson() == *value {
                return Ok(None);
            }
            let indent = line_indent(text, m.key_start);
            let mut out = String::with_capacity(text.len() + 64);
            out.push_str(&text[..m.value.start]);
            out.push_str(&render(value, indent, &unit, nl));
            out.push_str(&text[m.value.end..]);
            return Ok(Some(out));
        }
        // Missing: add `"seg": <rest of the path wrapped around value>` to this object.
        let mut v = value.clone();
        for k in path[i + 1..].iter().rev() {
            v = OJson::obj(vec![(k, v)]);
        }
        let open = node.start;
        let close = node.end - 1;
        let indent = match members.first() {
            Some(f) if first_on_line(text, f.key_start) => line_indent(text, f.key_start).to_owned(),
            _ => format!("{}{unit}", line_indent(text, open)),
        };
        let key = serde_json::to_string(seg).expect("a string serializes");
        let member = format!("{key}: {}", render(&v, &indent, &unit, nl));
        let mut out = String::with_capacity(text.len() + member.len() + 16);
        // A comma after the last member (unless the file already has a trailing comma there).
        let comma_at = members
            .last()
            .map(|m| m.value.end)
            .filter(|&e| !comma_follows(text, e));
        let (insert_at, insert) = if first_on_line(text, close) {
            (line_start(text, close), format!("{indent}{member}{nl}"))
        } else {
            (
                close,
                format!("{nl}{indent}{member}{nl}{}", line_indent(text, close)),
            )
        };
        match comma_at {
            Some(c) => {
                out.push_str(&text[..c]);
                out.push(',');
                out.push_str(&text[c..insert_at]);
            }
            None => out.push_str(&text[..insert_at]),
        }
        out.push_str(&insert);
        out.push_str(&text[insert_at..]);
        return Ok(Some(out));
    }
    unreachable!("the loop returns at the last path element")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn val(t: &str) -> OJson {
        parse(t).unwrap().root.to_ojson()
    }

    #[test]
    fn parses_comments_trailing_commas_and_strings_with_slashes() {
        let t = "// head\n{\n  \"$schema\": \"https://opencode.ai/config.json\", /* c */\n  \"a\": [1, -2.5e3, true, null, \"x\\\"//y\",],\n  \"e\": \"{env:X}\",\n}\n";
        let d = parse(t).unwrap();
        assert!(d.has_comments);
        let v = d.root.to_ojson();
        assert_eq!(
            v.get("$schema"),
            Some(&OJson::str("https://opencode.ai/config.json"))
        );
        assert_eq!(v.get("e"), Some(&OJson::str("{env:X}")));
        assert_eq!(
            serde_json::to_string(v.get("a").unwrap()).unwrap(),
            r#"[1,-2500.0,true,null,"x\"//y"]"#
        );
        assert!(!parse("{\"a\": \"// not a comment\"}").unwrap().has_comments);
        // Errors name the place.
        let e = parse("{\n  \"a\": 1\n  \"b\": 2\n}").unwrap_err();
        assert!(e.contains("line 3"), "{e}");
        assert!(parse("{\"a\": 1} x").is_err());
        assert!(parse("{\"a\": /* open").is_err());
        assert!(parse("{\"a\": tru}").is_err());
        assert!(parse("{a: 1}").is_err());
        assert!(parse(&"[".repeat(500)).is_err());
    }

    #[test]
    fn replaces_only_the_value_and_keeps_comments() {
        let t = "{\n  // servers\n  \"mcp\": {\n    \"tia\": {\"command\": [\"old\"], /* mine */ \"x\": 1},\n  },\n}\n";
        let new = OJson::Arr(vec![OJson::str("C:\\a b\\tia-mcp.exe"), OJson::str("--x")]);
        let out = set_path(t, &["mcp", "tia", "command"], &new, SetMode::Always)
            .unwrap()
            .unwrap();
        assert!(out.contains("// servers") && out.contains("/* mine */"), "{out}");
        assert_eq!(
            val(&out).get("mcp").unwrap().get("tia").unwrap().get("command"),
            Some(&new)
        );
        // Equal value / IfMissing: no change.
        assert!(
            set_path(&out, &["mcp", "tia", "command"], &new, SetMode::Always)
                .unwrap()
                .is_none()
        );
        assert!(
            set_path(t, &["mcp", "tia", "x"], &OJson::Null, SetMode::IfMissing)
                .unwrap()
                .is_none()
        );
        // Not an object on the way.
        assert!(
            set_path(t, &["mcp", "tia", "x", "y"], &OJson::Null, SetMode::Always)
                .unwrap_err()
                .contains("\"mcp.tia.x\" is not a JSON object")
        );
        assert!(set_path("[]", &["a"], &OJson::Null, SetMode::Always).is_err());
    }

    #[test]
    fn adds_members_with_commas_indentation_and_newlines_of_the_file() {
        // Last member followed by a line comment: the comma goes before the comment.
        let t = "{\n    \"a\": 1 // note\n}\n";
        let out = set_path(t, &["b", "c"], &OJson::Bool(true), SetMode::Always)
            .unwrap()
            .unwrap();
        assert_eq!(
            out,
            "{\n    \"a\": 1, // note\n    \"b\": {\n        \"c\": true\n    }\n}\n"
        );
        // Trailing comma already there: no second comma.
        let t = "{\r\n  \"a\": 1,\r\n  // \"old\": 2,\r\n}\r\n";
        let out = set_path(t, &["b"], &OJson::Num(2.into()), SetMode::Always)
            .unwrap()
            .unwrap();
        assert_eq!(out, "{\r\n  \"a\": 1,\r\n  // \"old\": 2,\r\n  \"b\": 2\r\n}\r\n");
        // Empty objects, inline or not.
        let out = set_path("{\"m\": {}}", &["m", "k"], &OJson::str("v"), SetMode::Always)
            .unwrap()
            .unwrap();
        assert_eq!(val(&out), val("{\"m\": {\"k\": \"v\"}}"));
        let out = set_path("{}", &["k"], &OJson::str("v"), SetMode::IfMissing)
            .unwrap()
            .unwrap();
        assert_eq!(out, "{\n  \"k\": \"v\"\n}");
        // Tabs are kept as the unit.
        let out = set_path(
            "{\n\t\"a\": {\n\t\t\"b\": 1\n\t}\n}",
            &["a", "c"],
            &OJson::Null,
            SetMode::Always,
        )
        .unwrap()
        .unwrap();
        assert_eq!(out, "{\n\t\"a\": {\n\t\t\"b\": 1,\n\t\t\"c\": null\n\t}\n}");
    }
}
