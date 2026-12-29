//! Machine lines (several identical lines in one PLC): which line a block, tag, DB or address belongs
//! to, by a name token, a name pattern or an address range. Used by the `foreign-line` lint rule and by
//! the twin comparison of `tia_code` (ADR-0014 amendment 2026-12-15 b).
//!
//! Matching is generic and declared by the caller; nothing about a naming scheme is built in:
//! * **token**: the name contains the token (ASCII case-insensitive) at a word boundary: the character
//!   before is not a letter or digit (or the token starts upper case after a lower-case letter, as in
//!   `fcLineA`), the character after is not a letter or digit (or it is an upper-case letter after a
//!   token ending in a digit, as in `L1Motor`). So `L1` matches `L1_Motor`, `FC_L1`, `L1Motor`, but not
//!   `L10_Motor` or `PL1`.
//! * **pattern**: a glob over the whole name, ASCII case-insensitive: `*` any run, `?` one character.
//! * **address range**: `%I40.0..%I47.7`, `%QB40..%QB47`, `%MW400..%MW498` (areas I, Q, M; size X, B, W, D).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One machine line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LineSpec {
    /// Line name used in the findings.
    pub name: String,
    /// Name token of the line (word boundary, case-insensitive). Used for blocks and for tags / DBs /
    /// members when no pattern is given; when neither `token` nor `block_pattern` is given, `name` is the
    /// token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Glob (`*`, `?`, case-insensitive) over block names of the line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_pattern: Option<String>,
    /// Glob over tag names, DB names and member names of the line (default: `block_pattern`, else the token).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_pattern: Option<String>,
    /// Absolute address ranges of the line (`%I40.0..%I47.7`, `%QW40..%QW46`, `%M400.0..%M499.7`): absolute
    /// operands and tags with an address inside belong to the line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub address_ranges: Vec<String>,
}

/// True when `name` contains `token` at a word boundary (ASCII case-insensitive).
pub fn has_token(name: &str, token: &str) -> bool {
    !token_positions(name, token).is_empty()
}

/// Byte offsets of every occurrence of `token` in `name` at a word boundary.
pub fn token_positions(name: &str, token: &str) -> Vec<usize> {
    let lower_name = name.to_ascii_lowercase();
    let lower_tok = token.to_ascii_lowercase();
    let mut found = Vec::new();
    if !token.is_empty() && lower_tok.len() <= lower_name.len() {
        let mut from = 0;
        while let Some(p) = lower_name[from..].find(&lower_tok) {
            let at = from + p;
            let end = at + lower_tok.len();
            if boundary_before(name, at) && boundary_after(name, end, token) {
                found.push(at);
                from = end;
            } else {
                from = at + lower_name[at..].chars().next().map_or(1, char::len_utf8);
            }
            if from >= lower_name.len() {
                break;
            }
        }
    }
    found
}

fn boundary_before(name: &str, at: usize) -> bool {
    let Some(prev) = name[..at].chars().next_back() else {
        return true;
    };
    if !prev.is_alphanumeric() {
        return true;
    }
    // camelCase start: `fcLineA` (upper-case letter after a lower-case one).
    prev.is_lowercase() && name[at..].chars().next().is_some_and(char::is_uppercase)
}

fn boundary_after(name: &str, end: usize, token: &str) -> bool {
    let Some(next) = name[end..].chars().next() else {
        return true;
    };
    if !next.is_alphanumeric() {
        return true;
    }
    // `L1Motor`: a token ending in a digit followed by an upper-case word.
    token.chars().next_back().is_some_and(|c| c.is_ascii_digit()) && next.is_uppercase()
}

/// Replaces every word-boundary occurrence of `token` in `name` by `with`.
pub fn replace_token(name: &str, token: &str, with: &str) -> String {
    let pos = token_positions(name, token);
    if pos.is_empty() {
        return name.to_string();
    }
    let mut out = String::with_capacity(name.len() + with.len());
    let mut last = 0;
    for p in pos {
        out.push_str(&name[last..p]);
        out.push_str(with);
        last = p + token.len();
    }
    out.push_str(&name[last..]);
    out
}

/// Glob match over the whole `name` (`*` any run, `?` one character), ASCII case-insensitive.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().map(|c| c.to_ascii_lowercase()).collect();
    let n: Vec<char> = name.chars().map(|c| c.to_ascii_lowercase()).collect();
    let (mut pi, mut ni) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Memory area of an absolute address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Area {
    /// Process image input (`%I`).
    I,
    /// Process image output (`%Q`).
    Q,
    /// Bit memory (`%M`).
    M,
}

impl Area {
    /// Letter.
    pub fn letter(self) -> char {
        match self {
            Self::I => 'I',
            Self::Q => 'Q',
            Self::M => 'M',
        }
    }
}

/// An absolute address as a bit range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address {
    /// Area.
    pub area: Area,
    /// Size letter as written (`X` for a bit, `B`, `W`, `D`).
    pub size: char,
    /// Byte.
    pub byte: u32,
    /// Bit (0 for byte / word / double word).
    pub bit: u8,
}

impl Address {
    /// Parses `%I40.0`, `%IB40`, `%QW2`, `%MD10`, `%I0.0:P` (peripheral suffix ignored); `None` otherwise.
    pub fn parse(t: &str) -> Option<Self> {
        let t = t.trim().trim_start_matches('%');
        let t = t.split(':').next().unwrap_or(t);
        let mut chars = t.chars();
        let area = match chars.next()?.to_ascii_uppercase() {
            'I' | 'E' => Area::I,
            'Q' | 'A' => Area::Q,
            'M' => Area::M,
            _ => return None,
        };
        let rest = chars.as_str();
        let (size, num) = match rest.chars().next()?.to_ascii_uppercase() {
            c @ ('X' | 'B' | 'W' | 'D') => (c, &rest[1..]),
            c if c.is_ascii_digit() => ('X', rest),
            _ => return None,
        };
        let (byte, bit) = match num.split_once('.') {
            Some((b, x)) => (b.parse().ok()?, x.parse::<u8>().ok().filter(|x| *x < 8)?),
            None if size == 'X' => return None,
            None => (num.parse().ok()?, 0),
        };
        Some(Self {
            area,
            size,
            byte,
            bit,
        })
    }

    /// Bits covered: `[start, end)`.
    pub fn bits(&self) -> (u64, u64) {
        let start = u64::from(self.byte) * 8 + u64::from(self.bit);
        let len = match self.size {
            'B' => 8,
            'W' => 16,
            'D' => 32,
            _ => 1,
        };
        (start, start + len)
    }

    /// The same address moved by `bytes`; `None` below 0.
    pub fn shifted(&self, bytes: i64) -> Option<Self> {
        let b = i64::from(self.byte) + bytes;
        (b >= 0).then(|| Self {
            byte: u32::try_from(b).unwrap_or(u32::MAX),
            ..*self
        })
    }

    /// `%I40.0`, `%QW2` (canonical spelling, upper case).
    pub fn text(&self) -> String {
        match self.size {
            'X' => format!("%{}{}.{}", self.area.letter(), self.byte, self.bit),
            s => format!("%{}{}{}", self.area.letter(), s, self.byte),
        }
    }
}

/// A parsed address range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressRange {
    /// Area.
    pub area: Area,
    /// First bit.
    pub start: u64,
    /// After the last bit.
    pub end: u64,
}

impl AddressRange {
    /// Parses `%I40.0..%I47.7` (or a single address).
    pub fn parse(t: &str) -> Result<Self, String> {
        let (lo, hi) = t.split_once("..").unwrap_or((t, t));
        let (a, b) = (
            Address::parse(lo).ok_or_else(|| format!("`{lo}` is not an address like %I40.0 or %QW2"))?,
            Address::parse(hi).ok_or_else(|| format!("`{hi}` is not an address like %I40.0 or %QW2"))?,
        );
        if a.area != b.area {
            return Err(format!("`{t}`: both ends must be in the same area"));
        }
        let (s, _) = a.bits();
        let (_, e) = b.bits();
        if e <= s {
            return Err(format!("`{t}`: the range is empty"));
        }
        Ok(Self {
            area: a.area,
            start: s,
            end: e,
        })
    }

    /// True when `a` overlaps the range.
    pub fn contains(&self, a: &Address) -> bool {
        let (s, e) = a.bits();
        a.area == self.area && s < self.end && e > self.start
    }
}

/// A compiled set of lines.
#[derive(Debug, Clone, Default)]
pub struct Lines {
    specs: Vec<(LineSpec, Vec<AddressRange>)>,
}

impl Lines {
    /// Validates the specs (names unique, address ranges well formed).
    pub fn new(specs: &[LineSpec]) -> Result<Self, String> {
        let mut out = Vec::new();
        for (i, s) in specs.iter().enumerate() {
            if s.name.trim().is_empty() {
                return Err(format!("lines[{i}]: name is empty"));
            }
            if specs[..i].iter().any(|o| o.name.eq_ignore_ascii_case(&s.name)) {
                return Err(format!("lines[{i}]: line `{}` is declared twice", s.name));
            }
            for (k, v) in [
                ("token", &s.token),
                ("block_pattern", &s.block_pattern),
                ("tag_pattern", &s.tag_pattern),
            ] {
                if v.as_deref().is_some_and(|v| v.trim().is_empty()) {
                    return Err(format!("lines[{i}].{k} is empty"));
                }
            }
            let ranges = s
                .address_ranges
                .iter()
                .map(|r| AddressRange::parse(r).map_err(|e| format!("lines[{i}].address_ranges: {e}")))
                .collect::<Result<Vec<_>, _>>()?;
            out.push((s.clone(), ranges));
        }
        Ok(Self { specs: out })
    }

    /// No line declared.
    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }

    fn token(s: &LineSpec) -> &str {
        s.token.as_deref().unwrap_or(&s.name)
    }

    fn unique(hits: impl Iterator<Item = usize>) -> Option<usize> {
        let mut it = hits;
        let first = it.next()?;
        it.next().is_none().then_some(first)
    }

    /// Index of the line a block belongs to (exactly one match), by `block_pattern` or the token.
    pub fn block_line(&self, block: &str) -> Option<usize> {
        Self::unique(
            self.specs
                .iter()
                .enumerate()
                .filter(|(_, (s, _))| match &s.block_pattern {
                    Some(p) => glob_match(p, block),
                    None => has_token(block, Self::token(s)),
                })
                .map(|(i, _)| i),
        )
    }

    /// Index of the line a tag / DB / member name belongs to (exactly one match).
    pub fn name_line(&self, name: &str) -> Option<usize> {
        Self::unique(
            self.specs
                .iter()
                .enumerate()
                .filter(
                    |(_, (s, _))| match s.tag_pattern.as_ref().or(s.block_pattern.as_ref()) {
                        Some(p) => glob_match(p, name),
                        None => has_token(name, Self::token(s)),
                    },
                )
                .map(|(i, _)| i),
        )
    }

    /// Index of the line whose address ranges hold `a` (exactly one match).
    pub fn address_line(&self, a: &Address) -> Option<usize> {
        Self::unique(
            self.specs
                .iter()
                .enumerate()
                .filter(|(_, (_, r))| r.iter().any(|r| r.contains(a)))
                .map(|(i, _)| i),
        )
    }

    /// Line name.
    pub fn name(&self, i: usize) -> &str {
        &self.specs[i].0.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_respect_word_boundaries() {
        assert!(has_token("LineA_Motor", "LineA"));
        assert!(has_token("FC_LineA", "linea"));
        assert!(has_token("FC_LineA_Alarms", "LineA"));
        assert!(!has_token("LineAB_Motor", "LineA"));
        assert!(has_token("L1_Motor", "L1"));
        assert!(has_token("L1Motor", "L1"));
        assert!(!has_token("L10_Motor", "L1"));
        assert!(!has_token("PL1_Motor", "L1"));
        assert!(has_token("fcLineA", "LineA"));
        assert!(!has_token("", "LineA"));
        assert!(!has_token("LineA", ""));
        assert_eq!(replace_token("LineA_x_LineA", "LineA", "@"), "@_x_@");
        assert_eq!(replace_token("LineAB_x", "LineA", "@"), "LineAB_x");
        assert_eq!(replace_token("#lineA_q", "LineA", "@"), "#@_q");
    }

    #[test]
    fn globs() {
        assert!(glob_match("LineA_*", "linea_motor"));
        assert!(glob_match("*_A?_*", "FC_A1_Run"));
        assert!(!glob_match("LineA_*", "LineB_Motor"));
        assert!(glob_match("*", ""));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
    }

    #[test]
    fn addresses_and_ranges() {
        let a = Address::parse("%I40.3").unwrap();
        assert_eq!((a.area, a.byte, a.bit, a.size), (Area::I, 40, 3, 'X'));
        assert_eq!(Address::parse("%QW2").unwrap().bits(), (16, 32));
        assert_eq!(Address::parse("%I0.0:P").unwrap().text(), "%I0.0");
        assert!(Address::parse("%I0").is_none());
        assert!(Address::parse("%DB1.DBX0.0").is_none());
        assert!(Address::parse("#x").is_none());
        let r = AddressRange::parse("%I40.0..%I47.7").unwrap();
        assert!(r.contains(&a));
        assert!(r.contains(&Address::parse("%IW46").unwrap()));
        assert!(!r.contains(&Address::parse("%I48.0").unwrap()));
        assert!(!r.contains(&Address::parse("%Q40.0").unwrap()));
        assert!(AddressRange::parse("%I1.0..%Q2.0").is_err());
        assert!(AddressRange::parse("%I2.0..%I1.0").is_err());
        assert_eq!(a.shifted(2).unwrap().text(), "%I42.3");
        assert!(a.shifted(-41).is_none());
    }

    #[test]
    fn lines_resolve_uniquely() {
        let l = Lines::new(&[
            LineSpec {
                name: "LineA".into(),
                token: None,
                block_pattern: None,
                tag_pattern: None,
                address_ranges: vec!["%I40.0..%I41.7".into()],
            },
            LineSpec {
                name: "LineB".into(),
                token: None,
                block_pattern: Some("LineB_*".into()),
                tag_pattern: None,
                address_ranges: vec![],
            },
        ])
        .unwrap();
        assert_eq!(l.block_line("FC_LineA_Alarms"), Some(0));
        assert_eq!(l.block_line("LineB_Main"), Some(1));
        assert_eq!(l.block_line("FC_Common"), None);
        assert_eq!(l.name_line("LineB_Start"), Some(1));
        assert_eq!(l.address_line(&Address::parse("%I41.1").unwrap()), Some(0));
        assert_eq!(l.address_line(&Address::parse("%I42.1").unwrap()), None);
        // Both lines match: ambiguous.
        assert_eq!(l.name_line("LineB_LineA_x"), None);
        assert!(
            Lines::new(&[LineSpec {
                name: "x".into(),
                token: None,
                block_pattern: None,
                tag_pattern: None,
                address_ranges: vec!["%Z1".into()],
            }])
            .is_err()
        );
    }
}
