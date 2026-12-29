//! Statement / rung analysis over SCL-like token streams (SCL bodies, SD LAD rungs, SD SCL
//! networks). Produces accesses with read/write classification, calls, normalized instructions,
//! literals and SCL control metrics.
//!
//! Read/write rules:
//! - SCL: assignment target (`x := ...`) = write; everything else = read; call `name => x` = write,
//!   `name := x` = read (refined to read-write later when the callee declares the parameter InOut).
//! - LAD (SD rung elements and SimaticML parts, see [`pin_access`]): contacts read; coils, S/R
//!   coils and RS/SR operands write; edge memory bits and `Inc`/`Dec` operands read-write; box
//!   inputs read, box outputs write.

use crate::lex::{Tok, TokKind};
use crate::model::{
    Access, AccessKind, Arg, CallSite, CallTarget, Component, ControlMetrics, Instr, Literal, Location,
    Operand, Scope, Span,
};

/// What the tokens are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// SCL statements.
    Scl,
    /// SIMATIC SD LAD/FBD rungs (`Contact( #a )`, `#T1.TON( ... )`).
    SdLad,
}

/// Facts extracted from a body.
#[derive(Debug, Clone, Default)]
pub struct BodyFacts {
    /// Accesses.
    pub accesses: Vec<Access>,
    /// Calls.
    pub calls: Vec<CallSite>,
    /// Instructions.
    pub instrs: Vec<Instr>,
    /// Literals.
    pub literals: Vec<Literal>,
    /// Control metrics (SCL).
    pub control: ControlMetrics,
}

const KEYWORDS: &[&str] = &[
    "IF",
    "THEN",
    "ELSIF",
    "ELSE",
    "END_IF",
    "CASE",
    "OF",
    "END_CASE",
    "FOR",
    "TO",
    "BY",
    "DO",
    "END_FOR",
    "WHILE",
    "END_WHILE",
    "REPEAT",
    "UNTIL",
    "END_REPEAT",
    "EXIT",
    "CONTINUE",
    "RETURN",
    "GOTO",
    "AND",
    "OR",
    "XOR",
    "NOT",
    "MOD",
    "REGION",
    "END_REGION",
    "TRUE",
    "FALSE",
    "RUNG",
    "END_RUNG",
    "NETWORK",
    "END_NETWORK",
    "BEGIN",
];

/// True for SCL/SD reserved words handled by the analyzer.
pub fn is_keyword(s: &str) -> bool {
    KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(s))
}

/// Canonical instruction name (SimaticML `Part/@Name` spelling) and negation for an SD element name.
/// The mapping comes from the verified LAD golden pairs (`tests/golden/lad`).
pub fn canonical_instr(name: &str) -> (String, bool) {
    let (n, neg) = match name {
        "I_Contact" => ("Contact", true),
        "I_Coil" => ("Coil", true),
        "S_Coil" => ("SCoil", false),
        "R_Coil" => ("RCoil", false),
        "S_RS" => ("Rs", false),
        "S_SR" => ("Sr", false),
        "P_Contact" => ("PContact", false),
        "N_Contact" => ("NContact", false),
        "P_Coil" => ("PCoil", false),
        "N_Coil" => ("NCoil", false),
        "P_Trig" => ("PBox", false),
        "N_Trig" => ("NBox", false),
        "EQ_Contact" => ("Eq", false),
        "NE_Contact" => ("Ne", false),
        "GT_Contact" => ("Gt", false),
        "GE_Contact" => ("Ge", false),
        "LE_Contact" => ("Le", false),
        "LT_Contact" => ("Lt", false),
        "Calculate" => ("Calc", false),
        "GatherBlock" => ("GATHER_BLK", false),
        "Limit" => ("LIMIT", false),
        other => (other, false),
    };
    (n.to_string(), neg)
}

/// Normalized pin name: lower case without `_` (`COUNT_OUT` and `countOut` both give `countout`).
pub fn norm_pin(p: &str) -> String {
    p.chars()
        .filter(|c| *c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

/// SD parameter names that differ from the SimaticML pin names (golden `42_limit_int`).
pub fn pin_alias(instr: &str, pin: &str) -> String {
    match (instr, pin) {
        ("LIMIT", "min") => "mn".into(),
        ("LIMIT", "max") => "mx".into(),
        _ => pin.to_string(),
    }
}

/// Pin of a positional SD operand.
pub fn positional_pin(instr: &str, idx: usize) -> String {
    match instr {
        "PBox" | "NBox" => "bit".into(),
        _ if idx == 0 => "operand".into(),
        _ => format!("p{idx}"),
    }
}

/// Access kind for an operand wired to `pin` of the canonical LAD instruction `instr`, or `None`
/// when the default (input = read, output = write) applies.
pub fn pin_access(instr: &str, pin: &str) -> Option<AccessKind> {
    match (instr, pin) {
        ("Contact" | "PContact" | "NContact", "operand") => Some(AccessKind::Read),
        ("Coil" | "SCoil" | "RCoil" | "Rs" | "Sr" | "PCoil" | "NCoil", "operand") => Some(AccessKind::Write),
        ("PBox" | "NBox" | "PContact" | "NContact" | "PCoil" | "NCoil", "bit") => Some(AccessKind::ReadWrite),
        ("Inc" | "Dec", "operand") => Some(AccessKind::ReadWrite),
        _ => None,
    }
}

/// Normalized literal text (typed literals and booleans upper case).
pub fn norm_literal(t: &str) -> String {
    let t = t.trim();
    if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false") || t.contains('#') {
        t.to_ascii_uppercase()
    } else {
        t.to_string()
    }
}

/// Analyzer over a token slice.
pub struct Analyzer<'a> {
    src: &'a str,
    toks: &'a [Tok],
    mode: Mode,
    base: Location,
    /// Output.
    pub facts: BodyFacts,
    nesting: u32,
    case_depth: u32,
}

fn span_of(t: &Tok) -> Span {
    Span {
        start: t.start,
        end: t.end,
        line: t.line,
        col: t.col,
    }
}

impl<'a> Analyzer<'a> {
    /// New analyzer; `base` gives file/unit/network of every location.
    pub fn new(src: &'a str, toks: &'a [Tok], mode: Mode, base: Location) -> Self {
        Self {
            src,
            toks,
            mode,
            base,
            facts: BodyFacts::default(),
            nesting: 0,
            case_depth: 0,
        }
    }

    /// Runs over all tokens and returns the facts.
    pub fn run_all(mut self) -> BodyFacts {
        self.facts.control.cyclomatic = 1;
        let n = self.toks.len();
        self.run(0, n);
        self.facts
    }

    fn loc(&self, line: u32) -> Location {
        let mut l = self.base.clone();
        l.line = Some(line);
        l
    }

    fn tok(&self, i: usize) -> Option<&'a Tok> {
        self.toks.get(i)
    }

    fn is_op(&self, i: usize, op: &str) -> bool {
        self.tok(i).is_some_and(|t| t.is_op(self.src, op))
    }

    /// Parses a symbolic path starting at `i`. `allow_bare`: a bare identifier may start it
    /// (DB start values). Returns the operand and the index after it.
    pub fn path(&self, i: usize, end: usize, allow_bare: bool) -> Option<(Operand, usize)> {
        let t = self.tok(i)?;
        let (scope, mut j, first) = match t.kind {
            TokKind::Hash => {
                let n = self
                    .tok(i + 1)
                    .filter(|n| i + 1 < end && matches!(n.kind, TokKind::Ident | TokKind::Quoted))?;
                (Scope::Local, i + 2, n)
            }
            TokKind::Quoted => (Scope::Global, i + 1, t),
            TokKind::Absolute => (Scope::Absolute, i + 1, t),
            TokKind::Ident if allow_bare && !is_keyword(t.text(self.src)) => (Scope::Local, i + 1, t),
            _ => return None,
        };
        let mut comps = vec![Component {
            name: first.ident(self.src).to_string(),
            index: None,
            span: Some(span_of(first)),
        }];
        while j < end {
            if self.is_op(j, "[") {
                let close = self.matching(j, end, "[", "]")?;
                let ix = self.norm_text(j + 1, close);
                if let Some(c) = comps.last_mut() {
                    c.index = Some(ix);
                }
                j = close + 1;
                continue;
            }
            if self.is_op(j, ".")
                && j + 1 < end
                && let Some(n) = self.tok(j + 1)
                && matches!(n.kind, TokKind::Ident | TokKind::Quoted | TokKind::Absolute)
            {
                comps.push(Component {
                    name: n.ident(self.src).to_string(),
                    index: None,
                    span: Some(span_of(n)),
                });
                j += 2;
                continue;
            }
            break;
        }
        Some((
            Operand {
                scope,
                components: comps,
            },
            j,
        ))
    }

    /// Index of the token closing the bracket opened at `open`.
    fn matching(&self, open: usize, end: usize, o: &str, c: &str) -> Option<usize> {
        let mut depth = 0i32;
        for k in open..end {
            if self.is_op(k, o) {
                depth += 1;
            } else if self.is_op(k, c) {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
        }
        None
    }

    /// Whitespace-normalized text of `toks[a..b]` (no comments, canonical locals/globals).
    pub fn norm_text(&self, a: usize, b: usize) -> String {
        let mut pieces: Vec<String> = Vec::new();
        let mut k = a;
        while k < b {
            let t = &self.toks[k];
            let piece = match t.kind {
                TokKind::Hash
                    if k + 1 < b && matches!(self.toks[k + 1].kind, TokKind::Ident | TokKind::Quoted) =>
                {
                    k += 1;
                    crate::lex::local_ref(self.toks[k].ident(self.src))
                }
                TokKind::Quoted => crate::lex::quote_global(t.ident(self.src)),
                TokKind::Number | TokKind::Typed => norm_literal(t.text(self.src)),
                TokKind::Pragma => {
                    k += 1;
                    continue;
                }
                TokKind::Ident
                    if t.text(self.src).eq_ignore_ascii_case("true")
                        || t.text(self.src).eq_ignore_ascii_case("false") =>
                {
                    t.text(self.src).to_ascii_uppercase()
                }
                _ => t.text(self.src).to_string(),
            };
            pieces.push(piece);
            k += 1;
        }
        let mut s = String::new();
        let mut prev: Option<&str> = None;
        for p in &pieces {
            let tight = matches!(p.as_str(), "." | "[" | "]" | "(" | ")" | ",")
                || prev.is_some_and(|q| matches!(q, "." | "[" | "("));
            if prev.is_some() && !tight {
                s.push(' ');
            }
            s.push_str(p);
            prev = Some(p.as_str());
        }
        s
    }

    fn push_access(
        &mut self,
        op: Operand,
        kind: AccessKind,
        line: u32,
        instr: Option<String>,
        pin: Option<String>,
    ) {
        let location = self.loc(line);
        self.facts.accesses.push(Access {
            operand: op,
            kind,
            location,
            instr,
            pin,
        });
    }

    /// Walks `toks[a..b]`.
    pub fn run(&mut self, a: usize, b: usize) {
        let mut i = a;
        while i < b {
            let t = &self.toks[i];
            match t.kind {
                TokKind::Hash | TokKind::Quoted | TokKind::Absolute => {
                    let Some((op, j)) = self.path(i, b, false) else {
                        i += 1;
                        continue;
                    };
                    if j < b && self.is_op(j, "(") {
                        i = self.call_on_path(op, i, j, b);
                    } else if j < b && self.is_op(j, ":=") {
                        let rhs_end = self.stmt_end(j + 1, b);
                        let lhs = op.text();
                        let rhs = self.norm_text(j + 1, rhs_end);
                        // Index expressions inside the target are reads.
                        self.index_reads(i, j);
                        self.push_access(op, AccessKind::Write, t.line, None, None);
                        self.facts.instrs.push(Instr {
                            name: ":=".into(),
                            negated: false,
                            operands: vec![("lhs".into(), lhs), ("rhs".into(), rhs)],
                        });
                        i = j + 1;
                    } else {
                        self.index_reads(i, j);
                        self.push_access(op, AccessKind::Read, t.line, None, None);
                        i = j;
                    }
                }
                TokKind::Ident => {
                    let word = t.text(self.src).to_ascii_uppercase();
                    match word.as_str() {
                        "IF" | "WHILE" | "FOR" | "REPEAT" => {
                            self.facts.control.cyclomatic += 1;
                            self.nesting += 1;
                            self.facts.control.max_nesting = self.facts.control.max_nesting.max(self.nesting);
                        }
                        "ELSIF" => self.facts.control.cyclomatic += 1,
                        "CASE" => {
                            self.nesting += 1;
                            self.case_depth += 1;
                            self.facts.control.max_nesting = self.facts.control.max_nesting.max(self.nesting);
                        }
                        "END_IF" | "END_WHILE" | "END_FOR" | "END_REPEAT" => {
                            self.nesting = self.nesting.saturating_sub(1);
                        }
                        "END_CASE" => {
                            self.nesting = self.nesting.saturating_sub(1);
                            self.case_depth = self.case_depth.saturating_sub(1);
                        }
                        "TRUE" | "FALSE" => {}
                        _ => {}
                    }
                    if (self.mode == Mode::SdLad || !is_keyword(&word)) && i + 1 < b && self.is_op(i + 1, "(")
                    {
                        let name = t.text(self.src).to_string();
                        i = self.call_instruction(&name, i, i + 1, b);
                        continue;
                    }
                    i += 1;
                }
                TokKind::Number | TokKind::Str => {
                    self.facts.literals.push(Literal {
                        text: norm_literal(t.text(self.src)),
                        location: self.loc(t.line),
                    });
                    i += 1;
                }
                TokKind::Typed => {
                    let x = t.text(self.src);
                    if !x.to_ascii_lowercase().starts_with("wire#") {
                        self.facts.literals.push(Literal {
                            text: norm_literal(x),
                            location: self.loc(t.line),
                        });
                    }
                    i += 1;
                }
                TokKind::Op => {
                    let x = t.text(self.src);
                    if x == ";" {
                        self.facts.control.statements += 1;
                    } else if x == ":" && self.case_depth > 0 {
                        self.facts.control.cyclomatic += 1;
                    }
                    i += 1;
                }
                TokKind::Pragma => i += 1,
            }
        }
    }

    /// End of an assignment right-hand side: `;`, or `TO`/`DO`/`THEN` keywords, at depth 0.
    fn stmt_end(&self, a: usize, b: usize) -> usize {
        let mut depth = 0i32;
        for k in a..b {
            let t = &self.toks[k];
            if t.is_op(self.src, "(") || t.is_op(self.src, "[") {
                depth += 1;
            } else if t.is_op(self.src, ")") || t.is_op(self.src, "]") {
                depth -= 1;
            } else if depth <= 0
                && (t.is_op(self.src, ";")
                    || t.is_kw(self.src, "TO")
                    || t.is_kw(self.src, "DO")
                    || t.is_kw(self.src, "THEN")
                    || t.is_kw(self.src, "BY"))
            {
                return k;
            }
        }
        b
    }

    /// Reads inside `[...]` of a path spanning `toks[a..b]`.
    fn index_reads(&mut self, a: usize, b: usize) {
        let mut k = a;
        while k < b {
            if self.is_op(k, "[")
                && let Some(close) = self.matching(k, b, "[", "]")
            {
                self.run(k + 1, close);
                k = close + 1;
                continue;
            }
            k += 1;
        }
    }

    /// `path(...)`: block call, instance call or (SD) `#inst.TON(...)`.
    fn call_on_path(&mut self, op: Operand, start: usize, open: usize, b: usize) -> usize {
        let line = self.toks[start].line;
        let first_span = op.components.first().and_then(|c| c.span);
        let (target, instance, callee_span, instr_name) = match op.scope {
            Scope::Global if op.components.len() == 1 => {
                let name = op.root().to_string();
                (
                    CallTarget::Global { name: name.clone() },
                    None,
                    first_span,
                    format!("call:{name}"),
                )
            }
            // `#inst.TON(...)` and, on a global instance (real V21 lad-loop case 87_ton_global_db),
            // `"Db".T1.TON(...)`: the instruction called on the instance path before it.
            Scope::Local | Scope::Global
                if self.mode == Mode::SdLad
                    && op.components.len() >= 2
                    && op
                        .components
                        .last()
                        .is_some_and(|c| c.index.is_none() && crate::lex::is_plain_ident(&c.name))
                    && self.tok(open - 1).is_some_and(|t| t.kind == TokKind::Ident) =>
            {
                let mut inst = op.clone();
                let last = inst.components.pop().map(|c| c.name).unwrap_or_default();
                let (canon, _) = canonical_instr(&last);
                (
                    CallTarget::Instruction { name: canon.clone() },
                    Some(inst),
                    None,
                    canon,
                )
            }
            _ => {
                let name = format!("call:{}", op.text());
                (CallTarget::Instance, Some(op.clone()), None, name)
            }
        };
        if let Some(inst) = &instance {
            self.index_reads(start, open);
            self.push_access(
                inst.clone(),
                AccessKind::Instance,
                line,
                Some(instr_name.clone()),
                None,
            );
        }
        let is_block = !matches!(target, CallTarget::Instruction { .. });
        self.call_args(
            target,
            instance,
            None,
            callee_span,
            &instr_name,
            false,
            is_block,
            open,
            b,
            line,
        )
    }

    /// `Name(...)`: instruction / system function.
    fn call_instruction(&mut self, name: &str, name_idx: usize, open: usize, b: usize) -> usize {
        let line = self.toks[name_idx].line;
        let (canon, neg) = if self.mode == Mode::SdLad {
            canonical_instr(name)
        } else {
            (name.to_ascii_uppercase(), false)
        };
        self.call_args(
            CallTarget::Instruction { name: canon.clone() },
            None,
            None,
            None,
            &canon,
            neg,
            false,
            open,
            b,
            line,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn call_args(
        &mut self,
        target: CallTarget,
        instance: Option<Operand>,
        block_type: Option<String>,
        callee_span: Option<Span>,
        instr_name: &str,
        negated: bool,
        is_block: bool,
        open: usize,
        b: usize,
        line: u32,
    ) -> usize {
        let close = self.matching(open, b, "(", ")").unwrap_or(b.saturating_sub(1));
        // Split arguments at depth-0 commas.
        let mut ranges = Vec::new();
        let mut depth = 0i32;
        let mut s = open + 1;
        for k in open + 1..close {
            let t = &self.toks[k];
            if t.is_op(self.src, "(") || t.is_op(self.src, "[") {
                depth += 1;
            } else if t.is_op(self.src, ")") || t.is_op(self.src, "]") {
                depth -= 1;
            } else if depth == 0 && t.is_op(self.src, ",") {
                ranges.push((s, k));
                s = k + 1;
            }
        }
        if s < close {
            ranges.push((s, close));
        }
        let mut args = Vec::new();
        let mut operands = Vec::new();
        let mut positional_idx = 0usize;
        for (mut a, e) in ranges {
            while a < e && self.toks[a].kind == TokKind::Pragma {
                a += 1;
            }
            if a >= e {
                continue;
            }
            let named = e - a >= 2
                && self.toks[a].kind == TokKind::Ident
                && (self.is_op(a + 1, ":=") || self.is_op(a + 1, "=>"));
            let (name, name_span, output, va) = if named {
                let nt = &self.toks[a];
                (
                    Some(nt.text(self.src).to_string()),
                    Some(span_of(nt)),
                    self.is_op(a + 1, "=>"),
                    a + 2,
                )
            } else {
                (None, None, false, a)
            };
            let pin = match &name {
                Some(n) => pin_alias(instr_name, &norm_pin(n)),
                None => {
                    let p = positional_pin(instr_name, positional_idx);
                    positional_idx += 1;
                    p
                }
            };
            let value = self.norm_text(va, e);
            let vt = self.tok(va);
            let is_wire = va + 1 == e
                && vt.is_some_and(|t| {
                    t.kind == TokKind::Typed && t.text(self.src).to_ascii_lowercase().starts_with("wire#")
                });
            if is_wire {
                // Power-flow connection: not an operand.
            } else if va == e {
                // Unconnected.
            } else if let Some((op, j)) = self.path(va, e, false)
                && j == e
            {
                let kind = if is_block {
                    if output {
                        AccessKind::Write
                    } else {
                        AccessKind::Read
                    }
                } else {
                    pin_access(instr_name, &pin).unwrap_or(if output {
                        AccessKind::Write
                    } else {
                        AccessKind::Read
                    })
                };
                self.index_reads(va, e);
                operands.push((pin.clone(), op.text()));
                let l = self.toks[va].line;
                self.push_access(op, kind, l, Some(instr_name.to_string()), Some(pin.clone()));
            } else {
                // Literal or expression: its parts are reads (and nested calls).
                operands.push((pin.clone(), value.clone()));
                self.run(va, e);
            }
            args.push(Arg {
                name,
                name_span,
                output,
                value,
            });
        }
        // Instructions with an instance (`#T1.TON`) carry it as a pin; block instance calls are
        // named after the instance (`call:#sub`, `call:IDB`), like the SimaticML reader does.
        if let Some(inst) = instance.as_ref().filter(|_| !is_block) {
            operands.push(("instance".into(), inst.text()));
        }
        operands.sort();
        let location = self.loc(line);
        self.facts.instrs.push(Instr {
            name: instr_name.to_string(),
            negated,
            operands,
        });
        self.facts.calls.push(CallSite {
            target,
            instance,
            block_type,
            args,
            location,
            callee_span,
            pin_spans: Vec::new(),
        });
        close + 1
    }
}

/// Convenience: analyzes `toks` in `mode`.
pub fn analyze(src: &str, toks: &[Tok], mode: Mode, base: Location) -> BodyFacts {
    Analyzer::new(src, toks, mode, base).run_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lex::tokenize;

    fn base() -> Location {
        Location {
            file: "f".into(),
            unit: "B".into(),
            network: Some(1),
            line: None,
            part: None,
        }
    }

    fn facts(src: &str, mode: Mode) -> BodyFacts {
        let lx = tokenize(src);
        analyze(src, &lx.toks, mode, base())
    }

    fn acc(f: &BodyFacts) -> Vec<(String, AccessKind)> {
        f.accesses.iter().map(|a| (a.operand.text(), a.kind)).collect()
    }

    #[test]
    fn scl_assignments_and_control() {
        let f = facts(
            "#Running := #Start AND NOT #Stop;\nIF #Running THEN\n    #state := 1;\nELSE\n    #state := 0;\nEND_IF;",
            Mode::Scl,
        );
        let a = acc(&f);
        assert!(a.contains(&("#Running".into(), AccessKind::Write)));
        assert!(a.contains(&("#Start".into(), AccessKind::Read)));
        assert!(a.contains(&("#Stop".into(), AccessKind::Read)));
        assert!(a.contains(&("#Running".into(), AccessKind::Read)));
        assert_eq!(
            a.iter()
                .filter(|x| x.0 == "#state" && x.1 == AccessKind::Write)
                .count(),
            2
        );
        assert_eq!(f.control.cyclomatic, 2);
        assert_eq!(f.control.max_nesting, 1);
        assert_eq!(f.literals.len(), 2);
    }

    #[test]
    fn scl_calls_by_direction() {
        let f = facts(
            "\"FC_Scale\"(Raw := #r, Factor := 2.0, Scaled => \"DB\".out[#i]);\n#inst(x := 1);",
            Mode::Scl,
        );
        let a = acc(&f);
        assert!(a.contains(&("#r".into(), AccessKind::Read)));
        assert!(a.contains(&("\"DB\".out[#i]".into(), AccessKind::Write)));
        assert!(a.contains(&("#i".into(), AccessKind::Read)));
        assert!(a.contains(&("#inst".into(), AccessKind::Instance)));
        assert_eq!(f.calls.len(), 2);
        assert_eq!(
            f.calls[0].target,
            CallTarget::Global {
                name: "FC_Scale".into()
            }
        );
        assert_eq!(f.calls[1].target, CallTarget::Instance);
    }

    #[test]
    fn sd_rung_rules() {
        let src = "RUNG wire#powerrail\n Contact( #a )\n I_Contact( \"Stop\" )\n S_RS( operand := #mem, s1 := wire#w1 )\n #T1.TON( pt := T#5s, et => #el )\n Inc( #n )\n Coil( #q )\nEND_RUNG";
        let f = facts(src, Mode::SdLad);
        let a = acc(&f);
        assert!(a.contains(&("#a".into(), AccessKind::Read)));
        assert!(a.contains(&("\"Stop\"".into(), AccessKind::Read)));
        assert!(a.contains(&("#mem".into(), AccessKind::Write)));
        assert!(a.contains(&("#T1".into(), AccessKind::Instance)));
        assert!(a.contains(&("#el".into(), AccessKind::Write)));
        assert!(a.contains(&("#n".into(), AccessKind::ReadWrite)));
        assert!(a.contains(&("#q".into(), AccessKind::Write)));
        let names: Vec<_> = f.instrs.iter().map(|i| (i.name.as_str(), i.negated)).collect();
        assert!(names.contains(&("Contact", true)));
        assert!(names.contains(&("Rs", false)));
        assert!(names.contains(&("TON", false)));
        assert_eq!(f.literals[0].text, "T#5S");
    }
}
