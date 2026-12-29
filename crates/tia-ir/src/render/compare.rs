//! Structural comparison of two rendered blocks "apart from names" (`tia_code compare_blocks`,
//! ADR-0025).
//!
//! Each network is reduced to a token skeleton: structure tokens (instructions, pins, rung shape,
//! wires after `sd::normalize`, STL mnemonics, SCL keywords and punctuation), name tokens (operands:
//! `#local...`, `"Global"...`, instances, called blocks) and literal tokens (constants). Two
//! networks are structurally equal when their structure and literal tokens are equal and their name
//! tokens can be mapped one to one, consistently over the whole block (`a` → `b`, and back).
//!
//! Absolute addresses (`%I40.0`) are literal tokens. [`compare_blocks_with`] adds name and literal
//! normalization (twin blocks of two machine lines: line token → placeholder, declared address / number
//! offsets) and pairs networks by structure when their counts differ; [`compare_texts`] compares two
//! sources (SCL / DB) line by line with the same tokens (ADR-0014 amendment 2026-12-15 b).

use std::collections::BTreeMap;

use super::{NetFormat, RenderedBlock};
use crate::sd::{self, Element, NetworkBody, NormalizeOptions, OperandKind, SdBlock, SdDocument};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Sym(String),
    Name(String),
    Lit(String),
}

/// One difference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareDiff {
    /// Network number in `a` (1-based); 0 for block level.
    pub network: usize,
    /// `structure`, `literal`, `name_conflict`, `name` (with `ignore_names = false`),
    /// `network_count`, `language`.
    pub kind: &'static str,
    pub a: String,
    pub b: String,
}

/// A name of `a` and the name of `b` it corresponds to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameMap {
    pub a: String,
    pub b: String,
    /// Occurrences.
    pub count: usize,
}

/// Result of [`compare_blocks`].
#[derive(Debug, Clone, Default)]
pub struct CompareResult {
    /// Same structure, same literals, names mappable one to one (or equal with
    /// `ignore_names = false`).
    pub equal: bool,
    pub networks_a: usize,
    pub networks_b: usize,
    /// Per network pair: equal or not.
    pub per_network: Vec<(usize, bool)>,
    pub mapping: Vec<NameMap>,
    pub differences: Vec<CompareDiff>,
}

fn operand_toks(text: &str, out: &mut Vec<Tok>) {
    let t = text.trim();
    if t.is_empty() {
        out.push(Tok::Sym("<open>".into()));
        return;
    }
    if let Some(rest) = t.strip_prefix("NOT ") {
        out.push(Tok::Sym("NOT".into()));
        return operand_toks(rest, out);
    }
    match sd::Operand::new(t).kind() {
        OperandKind::Global | OperandKind::Local => out.push(Tok::Name(canon_name(t))),
        OperandKind::Literal => out.push(Tok::Lit(t.to_ascii_lowercase())),
        OperandKind::Wire | OperandKind::Empty => out.push(Tok::Sym(t.to_ascii_lowercase())),
        OperandKind::Expr => scan_text(t, out),
    }
}

/// `#"a"` and `#a` are the same name; quoted plain components are unquoted.
fn canon_name(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    let mut chars = t.chars().peekable();
    let mut prev_sep = true;
    while let Some(c) = chars.next() {
        if c == '"' && !s.is_empty() && prev_sep {
            let mut inner = String::new();
            for d in chars.by_ref() {
                if d == '"' {
                    break;
                }
                inner.push(d);
            }
            if super::access::is_plain_ident(&inner) {
                s.push_str(&inner);
            } else {
                s.push('"');
                s.push_str(&inner);
                s.push('"');
            }
            prev_sep = false;
            continue;
        }
        prev_sep = matches!(c, '#' | '.');
        s.push(c);
    }
    s
}

/// Tokens of free text (STL operands, SCL code, expressions): names (`#a.b[1]`, `"DB".x`), numbers
/// and typed literals, everything else as structure (keywords lower-cased).
fn scan_text(t: &str, out: &mut Vec<Tok>) {
    let b: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '/' && b.get(i + 1) == Some(&'/') {
            break; // line comment
        }
        if c == '#' || c == '"' {
            let start = i;
            // name: #ident or "quoted", then .ident / ."quoted" / [..] selectors
            if c == '#' {
                i += 1;
            }
            loop {
                if i < b.len() && b[i] == '"' {
                    i += 1;
                    while i < b.len() && b[i] != '"' {
                        i += 1;
                    }
                    i += 1;
                } else {
                    while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                        i += 1;
                    }
                }
                if i < b.len() && b[i] == '[' {
                    let mut depth = 0;
                    while i < b.len() {
                        if b[i] == '[' {
                            depth += 1;
                        } else if b[i] == ']' {
                            depth -= 1;
                            if depth == 0 {
                                i += 1;
                                break;
                            }
                        }
                        i += 1;
                    }
                }
                if i + 1 < b.len()
                    && b[i] == '.'
                    && (b[i + 1].is_alphabetic() || b[i + 1] == '"' || b[i + 1] == '_' || b[i + 1] == '%')
                {
                    i += 1;
                    continue;
                }
                break;
            }
            let name: String = b[start..i.min(b.len())].iter().collect();
            out.push(Tok::Name(canon_name(&name)));
            continue;
        }
        // Absolute address (`%I40.0`, `%QW2`, `%I0.0:P`): a constant, compared as a literal.
        if c == '%' && b.get(i + 1).is_some_and(|d| d.is_ascii_alphabetic()) {
            let start = i;
            i += 1;
            while i < b.len() && (b[i].is_alphanumeric() || matches!(b[i], '.' | ':')) {
                i += 1;
            }
            out.push(Tok::Lit(
                b[start..i].iter().collect::<String>().to_ascii_lowercase(),
            ));
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_alphanumeric() || matches!(b[i], '.' | '#' | '_' | ':' | '-' | '+'))
            {
                if matches!(b[i], '-' | '+') && !matches!(b[i - 1], 'e' | 'E' | '#') {
                    break;
                }
                i += 1;
            }
            out.push(Tok::Lit(
                b[start..i].iter().collect::<String>().to_ascii_lowercase(),
            ));
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                i += 1;
            }
            // Typed literal: T#5s, INT#3, P#1.0
            if i < b.len() && b[i] == '#' && i + 1 < b.len() && b[i + 1] != '#' {
                i += 1;
                while i < b.len() && (b[i].is_alphanumeric() || matches!(b[i], '.' | '_' | ':' | '-' | '+')) {
                    i += 1;
                }
                out.push(Tok::Lit(
                    b[start..i].iter().collect::<String>().to_ascii_lowercase(),
                ));
            } else {
                out.push(Tok::Sym(
                    b[start..i].iter().collect::<String>().to_ascii_lowercase(),
                ));
            }
            continue;
        }
        if c == '\'' {
            let start = i;
            i += 1;
            while i < b.len() && b[i] != '\'' {
                i += 1;
            }
            i += 1;
            out.push(Tok::Lit(b[start..i.min(b.len())].iter().collect()));
            continue;
        }
        out.push(Tok::Sym(c.to_string()));
        i += 1;
    }
}

fn lad_toks(rungs: &[sd::Rung], out: &mut Vec<Tok>) {
    for r in rungs {
        out.push(Tok::Sym(format!("RUNG {}", r.start)));
        for e in &r.elements {
            match e {
                Element::Wire(w) => out.push(Tok::Sym(w.to_string())),
                Element::Raw(t) => out.push(Tok::Sym(format!("raw:{t}"))),
                Element::Call(c) => {
                    if let Some(p) = &c.pragma {
                        let mut entries: Vec<String> = p
                            .entries
                            .iter()
                            .map(|e| format!("{}={}", e.key, e.value.to_ascii_lowercase()))
                            .collect();
                        entries.sort();
                        out.push(Tok::Sym(format!("{{{}}}", entries.join(";"))));
                    }
                    match &c.instance {
                        Some(i) => {
                            out.push(Tok::Name(canon_name(&i.text)));
                            out.push(Tok::Sym(format!(".{}(", c.name.to_ascii_lowercase())));
                        }
                        None if c.name.starts_with('"') => {
                            out.push(Tok::Name(canon_name(&c.name)));
                            out.push(Tok::Sym("(".into()));
                        }
                        None => out.push(Tok::Sym(format!("{}(", c.name.to_ascii_lowercase()))),
                    }
                    for p in &c.positional {
                        operand_toks(&p.text, out);
                    }
                    for a in &c.args {
                        out.push(Tok::Sym(format!("{}{}", a.name.to_ascii_lowercase(), a.dir.op())));
                        operand_toks(&a.value.text, out);
                    }
                    out.push(Tok::Sym(")".into()));
                }
            }
        }
        out.push(Tok::Sym(format!(
            "END_RUNG {}",
            r.end.as_ref().map(ToString::to_string).unwrap_or_default()
        )));
    }
}

fn stl_toks(text: &str, out: &mut Vec<Tok>) {
    for line in text.lines() {
        let l = line.split("//").next().unwrap_or("").trim();
        if l.is_empty() {
            continue;
        }
        // Labels are structure (jump targets keep their positions).
        let (label, rest) = match l.split_once(": ") {
            Some((lb, r)) if !lb.contains(' ') && !lb.starts_with('#') && !lb.starts_with('"') => {
                (Some(lb), r)
            }
            _ => (None, l),
        };
        if let Some(lb) = label {
            out.push(Tok::Sym(format!("label:{}", lb.to_ascii_lowercase())));
        }
        let (m, op) = match rest.split_once(' ') {
            Some((m, op)) => (m, op.trim()),
            None => (rest, ""),
        };
        out.push(Tok::Sym(m.to_ascii_uppercase()));
        if !op.is_empty() {
            if matches!(
                m.to_ascii_uppercase().as_str(),
                "JU" | "JC"
                    | "JCN"
                    | "JNB"
                    | "JCB"
                    | "JBI"
                    | "JNBI"
                    | "JO"
                    | "JOS"
                    | "JZ"
                    | "JN"
                    | "JP"
                    | "JM"
                    | "JPZ"
                    | "JMZ"
                    | "JUN"
                    | "LOOP"
                    | "JL"
            ) {
                out.push(Tok::Sym(format!("label:{}", op.to_ascii_lowercase())));
            } else {
                scan_text(op, out);
            }
        }
    }
}

fn skeleton(doc: &SdDocument, r: &RenderedBlock, i: usize) -> Vec<Tok> {
    let mut out = Vec::new();
    let n = &doc.block.networks[i];
    match (&n.body, r.networks[i].format) {
        (NetworkBody::Lad(rungs), _) => lad_toks(rungs, &mut out),
        (NetworkBody::Raw(t), NetFormat::Stl) => stl_toks(t, &mut out),
        (NetworkBody::Raw(t), _) => scan_text(t, &mut out),
    }
    out
}

const MAX_DIFFS: usize = 200;

/// A name of `a` or `b` as compared (after [`CompareOptions::name_a`] / `name_b`).
pub type NameFn<'f> = &'f (dyn Fn(&str) -> String + Sync);
/// Two literals (lower case, absolute addresses included) count as equal.
pub type LiteralFn<'f> = &'f (dyn Fn(&str, &str) -> bool + Sync);

/// Options of [`compare_blocks_with`] / [`compare_texts`].
#[derive(Clone, Copy)]
pub struct CompareOptions<'f> {
    /// Names may differ when they map one to one (`a` → `b`) over the whole block; `false`: names
    /// (after normalization) must be equal.
    pub ignore_names: bool,
    /// Applied to every name of `a` before comparing (twin blocks: a line token → a placeholder).
    pub name_a: Option<NameFn<'f>>,
    /// Applied to every name of `b` before comparing.
    pub name_b: Option<NameFn<'f>>,
    /// Literals that differ as text but count as equal (twin blocks: a declared address / number offset).
    pub literals_equal: Option<LiteralFn<'f>>,
    /// When the network counts differ, pair networks by structure (longest common subsequence) and report
    /// the rest as `network_only_in_a` / `network_only_in_b`, instead of pairing them by number.
    pub align: bool,
}

impl Default for CompareOptions<'_> {
    fn default() -> Self {
        Self {
            ignore_names: true,
            name_a: None,
            name_b: None,
            literals_equal: None,
            align: false,
        }
    }
}

/// One network (or one source line) as compared: tokens and their display text.
struct Unit {
    number: usize,
    language: String,
    toks: Vec<Tok>,
    shown: Vec<String>,
}

impl Unit {
    fn new(number: usize, language: &str, toks: Vec<Tok>, rename: Option<NameFn<'_>>) -> Self {
        let shown = toks
            .iter()
            .map(|t| match t {
                Tok::Sym(s) | Tok::Name(s) | Tok::Lit(s) => s.clone(),
            })
            .collect();
        let toks = match rename {
            Some(f) => toks
                .into_iter()
                .map(|t| match t {
                    Tok::Name(n) => Tok::Name(f(&n)),
                    t => t,
                })
                .collect(),
            None => toks,
        };
        Self {
            number,
            language: language.to_string(),
            toks,
            shown,
        }
    }

    /// Structure only (names and literals as kinds): what alignment pairs on.
    fn signature(&self) -> String {
        let mut s = self.language.to_ascii_lowercase();
        for t in &self.toks {
            s.push('\u{1f}');
            match t {
                Tok::Sym(x) => s.push_str(x),
                Tok::Name(_) => s.push_str("<n>"),
                Tok::Lit(_) => s.push_str("<l>"),
            }
        }
        s
    }
}

fn show(u: &Unit, at: usize) -> String {
    let from = at.saturating_sub(3);
    let to = (at + 4).min(u.shown.len());
    u.shown[from..to].join(" ")
}

/// Pairs of indexes (`a`, `b`) plus the unpaired ones, by the longest common subsequence of the
/// signatures; unpaired runs of equal length between two anchors are paired in order.
fn align(a: &[Unit], b: &[Unit]) -> (Vec<(usize, usize)>, Vec<usize>, Vec<usize>) {
    let (sa, sb): (Vec<String>, Vec<String>) = (
        a.iter().map(Unit::signature).collect(),
        b.iter().map(Unit::signature).collect(),
    );
    // Equal head and tail first: twins differ in few places, so the quadratic table stays small.
    let mut head = 0;
    while head < sa.len() && head < sb.len() && sa[head] == sb[head] {
        head += 1;
    }
    let mut tail = 0;
    while tail < sa.len() - head
        && tail < sb.len() - head
        && sa[sa.len() - 1 - tail] == sb[sb.len() - 1 - tail]
    {
        tail += 1;
    }
    let (sa, sb) = (&sa[head..sa.len() - tail], &sb[head..sb.len() - tail]);
    let (n, m) = (sa.len(), sb.len());
    // Quadratic table over the middle part (at most MAX_SOURCE_LINES per side).
    let mut t = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i][j] = if sa[i] == sb[j] {
                t[i + 1][j + 1] + 1
            } else {
                t[i + 1][j].max(t[i][j + 1])
            };
        }
    }
    let mut anchors = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if sa[i] == sb[j] {
            anchors.push((i, j));
            i += 1;
            j += 1;
        } else if t[i + 1][j] >= t[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    anchors.push((n, m));
    let (mut pairs, mut only_a, mut only_b) = (Vec::new(), Vec::new(), Vec::new());
    let (mut pi, mut pj) = (0, 0);
    for (ai, bj) in anchors {
        let (ga, gb) = (ai - pi, bj - pj);
        if ga == gb {
            pairs.extend((0..ga).map(|k| (pi + k, pj + k)));
        } else {
            only_a.extend(pi..ai);
            only_b.extend(pj..bj);
        }
        if ai < n && bj < m {
            pairs.push((ai, bj));
        }
        (pi, pj) = (ai + 1, bj + 1);
    }
    let shift = |v: Vec<usize>| v.into_iter().map(|x| x + head).collect::<Vec<_>>();
    let mut pairs: Vec<(usize, usize)> = pairs.into_iter().map(|(x, y)| (x + head, y + head)).collect();
    pairs.extend((0..head).map(|k| (k, k)));
    pairs.extend((0..tail).map(|k| (a.len() - 1 - k, b.len() - 1 - k)));
    pairs.sort_unstable();
    (pairs, shift(only_a), shift(only_b))
}

#[derive(Default)]
struct Names {
    fwd: BTreeMap<String, (String, usize)>,
    back: BTreeMap<String, String>,
}

fn push_diff(res: &mut CompareResult, network: usize, kind: &'static str, a: String, b: String) {
    if res.differences.len() < MAX_DIFFS {
        res.differences.push(CompareDiff { network, kind, a, b });
    }
}

/// Compares one pair of units; `true` when equal.
fn compare_unit(
    ua: &Unit,
    ub: &Unit,
    opts: &CompareOptions<'_>,
    names: &mut Names,
    res: &mut CompareResult,
) -> bool {
    let num = ua.number;
    if !ua.language.eq_ignore_ascii_case(&ub.language) {
        push_diff(res, num, "language", ua.language.clone(), ub.language.clone());
        return false;
    }
    let mut ok = true;
    let (ta, tb) = (&ua.toks, &ub.toks);
    for k in 0..ta.len().max(tb.len()) {
        match (ta.get(k), tb.get(k)) {
            (Some(Tok::Name(x)), Some(Tok::Name(y))) => {
                let (xl, yl) = (x.to_lowercase(), y.to_lowercase());
                if !opts.ignore_names {
                    if xl != yl {
                        ok = false;
                        push_diff(res, num, "name", ua.shown[k].clone(), ub.shown[k].clone());
                    }
                    continue;
                }
                match names.fwd.get_mut(&xl) {
                    Some((m, c)) if m.to_lowercase() == yl => *c += 1,
                    Some((m, _)) => {
                        ok = false;
                        let m = m.clone();
                        push_diff(
                            res,
                            num,
                            "name_conflict",
                            x.clone(),
                            format!("{y} (earlier mapped to {m})"),
                        );
                    }
                    None => {
                        if let Some(prev) = names.back.get(&yl) {
                            ok = false;
                            let prev = prev.clone();
                            push_diff(res, num, "name_conflict", format!("{x} (and {prev})"), y.clone());
                        } else {
                            names.fwd.insert(xl, (y.clone(), 1));
                            names.back.insert(yl, x.clone());
                        }
                    }
                }
            }
            (Some(Tok::Lit(x)), Some(Tok::Lit(y))) => {
                if x != y && !opts.literals_equal.is_some_and(|f| f(x, y)) {
                    ok = false;
                    push_diff(res, num, "literal", x.clone(), y.clone());
                }
            }
            (Some(Tok::Sym(x)), Some(Tok::Sym(y))) if x == y => {}
            (x, y) => {
                ok = false;
                push_diff(
                    res,
                    num,
                    "structure",
                    if x.is_some() { show(ua, k) } else { "(end)".into() },
                    if y.is_some() { show(ub, k) } else { "(end)".into() },
                );
                break;
            }
        }
    }
    ok
}

fn compare_units(ua: &[Unit], ub: &[Unit], opts: &CompareOptions<'_>, res: &mut CompareResult) {
    let mut names = Names::default();
    if ua.len() != ub.len() {
        push_diff(
            res,
            0,
            "network_count",
            ua.len().to_string(),
            ub.len().to_string(),
        );
    }
    if opts.align && ua.len() != ub.len() {
        let (pairs, only_a, only_b) = align(ua, ub);
        let mut per: Vec<(usize, bool)> = only_a.iter().map(|&i| (ua[i].number, false)).collect();
        for &i in &only_a {
            push_diff(
                res,
                ua[i].number,
                "network_only_in_a",
                show(&ua[i], 3),
                String::new(),
            );
        }
        for &j in &only_b {
            push_diff(
                res,
                0,
                "network_only_in_b",
                String::new(),
                format!("network {}: {}", ub[j].number, show(&ub[j], 3)),
            );
        }
        for (i, j) in pairs {
            let ok = compare_unit(&ua[i], &ub[j], opts, &mut names, res);
            per.push((ua[i].number, ok));
        }
        per.sort_unstable();
        res.per_network = per;
        // Block level (count, networks only in b) first, then by network of a.
        res.differences.sort_by_key(|d| d.network);
    } else {
        for (x, y) in ua.iter().zip(ub) {
            let ok = compare_unit(x, y, opts, &mut names, res);
            res.per_network.push((x.number, ok));
        }
    }
    // Names of `a` keyed in lower case; report them as written in `a`.
    let originals: BTreeMap<String, String> = names
        .back
        .values()
        .map(|v| (v.to_lowercase(), v.clone()))
        .collect();
    res.mapping = names
        .fwd
        .into_iter()
        .map(|(k, (b, count))| NameMap {
            a: originals.get(&k).cloned().unwrap_or(k),
            b,
            count,
        })
        .collect();
    res.equal = res.differences.is_empty();
}

fn block_units(r: &RenderedBlock, rename: Option<NameFn<'_>>) -> Vec<Unit> {
    let opts = NormalizeOptions {
        ignore_network_titles: true,
        ignore_comments: true,
        case_sensitive: false,
    };
    let mut d = r.sd.clone();
    d.block = SdBlock {
        sections: Vec::new(),
        ..d.block
    };
    let d = sd::normalize(&d, opts);
    (0..r.networks.len().min(d.block.networks.len()))
        .map(|i| Unit::new(i + 1, &r.networks[i].language, skeleton(&d, r, i), rename))
        .collect()
}

/// Compares `a` and `b` network by network (by number).
pub fn compare_blocks(a: &RenderedBlock, b: &RenderedBlock, ignore_names: bool) -> CompareResult {
    compare_blocks_with(
        a,
        b,
        &CompareOptions {
            ignore_names,
            ..CompareOptions::default()
        },
    )
}

/// [`compare_blocks`] with name / literal normalization and optional network alignment.
pub fn compare_blocks_with(a: &RenderedBlock, b: &RenderedBlock, opts: &CompareOptions<'_>) -> CompareResult {
    let mut res = CompareResult {
        networks_a: a.networks.len(),
        networks_b: b.networks.len(),
        ..CompareResult::default()
    };
    let (ua, ub) = (block_units(a, opts.name_a), block_units(b, opts.name_b));
    compare_units(&ua, &ub, opts, &mut res);
    res
}

/// Lines of a source text that carry no logic (header metadata, comments).
fn skipped_line(l: &str) -> bool {
    let u = l.trim_start().to_ascii_uppercase();
    u.is_empty()
        || u.starts_with("//")
        || u.starts_with("(*")
        || u.starts_with("/*")
        || u.starts_with('*')
        || ["TITLE", "AUTHOR", "FAMILY", "NAME", "VERSION"]
            .iter()
            .any(|k| u.starts_with(k) && u[k.len()..].trim_start().starts_with([':', '=']))
}

/// Source lines compared at most per side (longer sources are compared up to here, `truncated`).
pub const MAX_SOURCE_LINES: usize = 4000;

/// Compares two source texts (SCL / DB sources TIA generated) line by line with the tokens of
/// [`compare_blocks`]; lines without logic (title, author, version, comments) are skipped, lines are
/// paired by structure (`align` is implied). In the result a "network" is a source line of `a`
/// (1-based), `networks_a` / `networks_b` count the compared lines.
pub fn compare_texts(a: &str, b: &str, opts: &CompareOptions<'_>) -> CompareResult {
    let units = |t: &str, rename: Option<NameFn<'_>>| -> Vec<Unit> {
        t.lines()
            .enumerate()
            .filter(|(_, l)| !skipped_line(l))
            .take(MAX_SOURCE_LINES)
            .map(|(i, l)| {
                let mut toks = Vec::new();
                scan_text(l, &mut toks);
                Unit::new(i + 1, "source", toks, rename)
            })
            .collect()
    };
    let (ua, ub) = (units(a, opts.name_a), units(b, opts.name_b));
    let mut res = CompareResult {
        networks_a: ua.len(),
        networks_b: ub.len(),
        ..CompareResult::default()
    };
    let o = CompareOptions { align: true, ..*opts };
    compare_units(&ua, &ub, &o, &mut res);
    // Line counts differ in sources for many harmless reasons; the paired lines tell the story.
    res.differences.retain(|d| d.kind != "network_count");
    res.equal = res.differences.is_empty();
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_splits_names_literals_and_structure() {
        let mut t = Vec::new();
        scan_text("#a.b[#i] := \"DB\".x + 5 AND T#5s; // c", &mut t);
        assert_eq!(
            t,
            vec![
                Tok::Name("#a.b[#i]".into()),
                Tok::Sym(":".into()),
                Tok::Sym("=".into()),
                Tok::Name("\"DB\".x".into()),
                Tok::Sym("+".into()),
                Tok::Lit("5".into()),
                Tok::Sym("and".into()),
                Tok::Lit("t#5s".into()),
                Tok::Sym(";".into()),
            ]
        );
    }

    #[test]
    fn quoted_plain_components_are_unquoted() {
        assert_eq!(canon_name("#\"a1\""), "#a1");
        assert_eq!(canon_name("\"DB\".\"x\""), "\"DB\".x");
        assert_eq!(canon_name("\"My DB\".\"a b\""), "\"My DB\".\"a b\"");
    }
}
