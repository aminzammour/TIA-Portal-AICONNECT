//! Minimal parser of SCL external sources for `blocks.create_from_source`.
//!
//! It understands only what the fake needs to know which blocks / types a source defines and their
//! interfaces: `FUNCTION_BLOCK`, `FUNCTION "x" : T`, `ORGANIZATION_BLOCK`, `DATA_BLOCK` and `TYPE`
//! units with `VAR_*` / `STRUCT` sections, an optional instance-DB FB reference and a body between
//! `BEGIN` and the matching `END_*`. It is not an SCL compiler: errors it reports are the
//! structural ones (missing / mismatched `END_*`, missing `BEGIN`, bad member lines, text outside a
//! unit) plus the reserved DB member name `Counter`. A body is not checked here: real TIA generates
//! a block whose body does not compile (`#ERROR`), the compile after generation reports it. Error
//! messages carry the row like real TIA
//! (`Row 000005: Syntax error ...`, see docs/verified-facts.md, T3 section).

/// Member name real TIA refuses in an SCL `DATA_BLOCK` source with a row-numbered generation
/// error (`Row 000005: Syntax error: The specified value "Counter" is invalid`, verified at T3,
/// docs/verified-facts.md). The fake's row is the member's own line.
const RESERVED_DB_MEMBER: &str = "Counter";

/// What a unit generates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Fb,
    Fc,
    Ob,
    Db,
    Type,
}

impl UnitKind {
    const fn end_keyword(self) -> &'static str {
        match self {
            UnitKind::Fb => "END_FUNCTION_BLOCK",
            UnitKind::Fc => "END_FUNCTION",
            UnitKind::Ob => "END_ORGANIZATION_BLOCK",
            UnitKind::Db => "END_DATA_BLOCK",
            UnitKind::Type => "END_TYPE",
        }
    }
}

/// Header keywords, longest first (`FUNCTION_BLOCK` before `FUNCTION`).
const HEADERS: &[(&str, UnitKind)] = &[
    ("FUNCTION_BLOCK", UnitKind::Fb),
    ("ORGANIZATION_BLOCK", UnitKind::Ob),
    ("DATA_BLOCK", UnitKind::Db),
    ("FUNCTION", UnitKind::Fc),
    ("TYPE", UnitKind::Type),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMember {
    pub name: String,
    pub datatype: String,
    pub start_value: Option<String>,
}

/// One block or type defined by a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceUnit {
    pub kind: UnitKind,
    pub name: String,
    /// Row of the header line (1-based).
    pub row: usize,
    /// `FUNCTION "x" : <type>`.
    pub return_type: Option<String>,
    /// Interface sections in source order: (`Input`/`Output`/`InOut`/`Static`/`Temp`/`Constant`, members).
    pub sections: Vec<(String, Vec<SourceMember>)>,
    /// Instance DB: the FB name and its row.
    pub instance_of: Option<(String, usize)>,
    /// Body lines between `BEGIN` and `END_*` (one leading tab removed per line).
    pub body: String,
    /// Quoted data types used by members (`"UDT_X"`), with their rows.
    pub type_refs: Vec<(String, usize)>,
}

/// A generation error at a source row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    pub row: usize,
    pub message: String,
}

impl SourceError {
    fn at(row: usize, message: impl Into<String>) -> Self {
        SourceError {
            row,
            message: message.into(),
        }
    }

    /// TIA-shaped text: `Row 000005: <message>`.
    pub fn text(&self) -> String {
        format!("Row {:06}: {}", self.row, self.message)
    }
}

/// Text of a quoted name at the start of `s`: `"abc" rest` → (`abc`, ` rest`).
fn quoted(s: &str) -> Option<(&str, &str)> {
    let rest = s.strip_prefix('"')?;
    let end = rest.find('"')?;
    let name = &rest[..end];
    (!name.is_empty()).then_some((name, &rest[end + 1..]))
}

fn strip_line_comment(s: &str) -> &str {
    match s.find("//") {
        Some(i) => &s[..i],
        None => s,
    }
}

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Section keyword → interface section name.
fn section_of(line: &str, kind: UnitKind) -> Option<&'static str> {
    let upper = line.trim_end_matches(';').trim().to_ascii_uppercase();
    let first = upper.split_whitespace().collect::<Vec<_>>();
    match first.as_slice() {
        ["VAR_INPUT", ..] => Some("Input"),
        ["VAR_OUTPUT", ..] => Some("Output"),
        ["VAR_IN_OUT", ..] => Some("InOut"),
        ["VAR_TEMP", ..] => Some("Temp"),
        ["VAR", "CONSTANT", ..] => Some("Constant"),
        ["VAR", ..] => Some(if kind == UnitKind::Fc { "Temp" } else { "Static" }),
        ["STRUCT"] => Some("Static"),
        _ => None,
    }
}

fn parse_member(line: &str, row: usize) -> Result<SourceMember, SourceError> {
    let l = line.trim().trim_end_matches(';').trim();
    // `name { attr := 'x' } : Type := value`
    let (name_part, rest) = match l.find(':') {
        Some(i) if !l[i..].starts_with(":=") => (&l[..i], &l[i + 1..]),
        _ => {
            return Err(SourceError::at(
                row,
                format!("Syntax error: `:` expected in declaration `{l}`"),
            ));
        }
    };
    let name = match name_part.find('{') {
        Some(i) => name_part[..i].trim(),
        None => name_part.trim(),
    };
    if !is_identifier(name) {
        return Err(SourceError::at(
            row,
            format!("Syntax error: invalid identifier `{name}`"),
        ));
    }
    let (datatype, start_value) = match rest.find(":=") {
        Some(i) => (rest[..i].trim(), Some(rest[i + 2..].trim().to_owned())),
        None => (rest.trim(), None),
    };
    if datatype.is_empty() || start_value.as_deref() == Some("") {
        return Err(SourceError::at(
            row,
            format!("Syntax error: incomplete declaration `{l}`"),
        ));
    }
    Ok(SourceMember {
        name: name.to_owned(),
        datatype: datatype.to_owned(),
        start_value,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Header,
    /// Inside a section; `nested` counts open member `Struct`s.
    Section {
        name: &'static str,
        is_struct: bool,
        nested: usize,
    },
    Body,
}

/// Parse a whole source into its units.
pub fn parse(text: &str) -> Result<Vec<SourceUnit>, SourceError> {
    let mut units = Vec::new();
    let mut cur: Option<(SourceUnit, Phase, bool)> = None; // (unit, phase, saw BEGIN)
    let mut body_lines: Vec<String> = Vec::new();
    let mut last_row = 0;
    for (i, raw) in text.lines().enumerate() {
        let row = i + 1;
        last_row = row;
        let line = strip_line_comment(raw).trim();
        let Some((unit, phase, begun)) = cur.as_mut() else {
            if line.is_empty() {
                continue;
            }
            if let Some(&(kw, kind)) = HEADERS.iter().find(|(kw, _)| {
                line.strip_prefix(kw)
                    .is_some_and(|r| r.starts_with(char::is_whitespace))
            }) {
                let rest = line[kw.len()..].trim_start();
                let Some((name, after)) = quoted(rest) else {
                    return Err(SourceError::at(
                        row,
                        format!("Syntax error: quoted name expected after {kw}"),
                    ));
                };
                let return_type = if kind == UnitKind::Fc {
                    let rt = after.trim().strip_prefix(':').map(str::trim).unwrap_or("");
                    if rt.is_empty() {
                        return Err(SourceError::at(
                            row,
                            "Syntax error: return type expected after FUNCTION name",
                        ));
                    }
                    Some(rt.to_owned())
                } else {
                    None
                };
                cur = Some((
                    SourceUnit {
                        kind,
                        name: name.to_owned(),
                        row,
                        return_type,
                        sections: Vec::new(),
                        instance_of: None,
                        body: String::new(),
                        type_refs: Vec::new(),
                    },
                    Phase::Header,
                    false,
                ));
                body_lines.clear();
                continue;
            }
            return Err(SourceError::at(
                row,
                format!(
                    "Syntax error: `{}` outside of a block or type definition",
                    line.split_whitespace().next().unwrap_or(line)
                ),
            ));
        };
        let upper = line.to_ascii_uppercase();
        let end_kw = unit.kind.end_keyword();
        match phase {
            Phase::Body => {
                if upper.trim_end_matches(';') == end_kw {
                    let mut body = body_lines.join("\n");
                    if !body.trim().is_empty() {
                        body.push('\n');
                    } else {
                        body.clear();
                    }
                    unit.body = body;
                    units.push(cur.take().expect("unit open").0);
                    continue;
                }
                if is_foreign_end(&upper, end_kw) || is_header(line) {
                    return Err(SourceError::at(row, format!("Syntax error: {end_kw} expected")));
                }
                body_lines.push(raw.strip_prefix('\t').unwrap_or(raw).trim_end().to_owned());
            }
            Phase::Section {
                name,
                is_struct,
                nested,
            } => {
                if line.is_empty() || line.starts_with('{') {
                    continue;
                }
                let closes = if *is_struct || *nested > 0 {
                    upper.trim_end_matches(';').trim() == "END_STRUCT"
                } else {
                    upper.trim_end_matches(';').trim() == "END_VAR"
                };
                if closes {
                    if *nested > 0 {
                        *nested -= 1;
                    } else {
                        *phase = Phase::Header;
                    }
                    continue;
                }
                if upper.starts_with("END_") || is_header(line) {
                    return Err(SourceError::at(
                        row,
                        format!(
                            "Syntax error: {} expected",
                            if *is_struct { "END_STRUCT" } else { "END_VAR" }
                        ),
                    ));
                }
                let m = parse_member(line, row)?;
                if unit.kind == UnitKind::Db && m.name.eq_ignore_ascii_case(RESERVED_DB_MEMBER) {
                    return Err(SourceError::at(
                        row,
                        format!("Syntax error: The specified value \"{}\" is invalid", m.name),
                    ));
                }
                if m.datatype.eq_ignore_ascii_case("Struct") {
                    if *nested == 0 {
                        unit_section(unit, name).push(m);
                    }
                    *nested += 1;
                    continue;
                }
                if *nested > 0 {
                    continue;
                }
                if let Some((t, _)) = quoted(&m.datatype) {
                    unit.type_refs.push((t.to_owned(), row));
                }
                unit_section(unit, name).push(m);
            }
            Phase::Header => {
                if line.is_empty() || line.starts_with('{') {
                    continue;
                }
                if upper == "BEGIN" {
                    if unit.kind == UnitKind::Type {
                        return Err(SourceError::at(row, "Syntax error: BEGIN is not allowed in TYPE"));
                    }
                    *phase = Phase::Body;
                    *begun = true;
                    continue;
                }
                if upper.trim_end_matches(';') == end_kw {
                    if matches!(unit.kind, UnitKind::Fb | UnitKind::Fc | UnitKind::Ob) && !*begun {
                        return Err(SourceError::at(row, "Syntax error: BEGIN expected"));
                    }
                    units.push(cur.take().expect("unit open").0);
                    continue;
                }
                if upper.starts_with("VERSION")
                    || upper.starts_with("TITLE")
                    || upper.starts_with("AUTHOR")
                    || upper.starts_with("FAMILY")
                    || upper.starts_with("NAME")
                    || upper == "NON_RETAIN"
                    || upper == "RETAIN"
                {
                    continue;
                }
                if let Some(sec) = section_of(line, unit.kind) {
                    let is_struct = upper.trim_end_matches(';').trim() == "STRUCT";
                    unit_section(unit, sec);
                    *phase = Phase::Section {
                        name: sec,
                        is_struct,
                        nested: 0,
                    };
                    continue;
                }
                if unit.kind == UnitKind::Db
                    && unit.instance_of.is_none()
                    && let Some((fb, rest)) = quoted(line)
                    && rest.trim().is_empty()
                {
                    unit.instance_of = Some((fb.to_owned(), row));
                    continue;
                }
                return Err(SourceError::at(
                    row,
                    format!(
                        "Syntax error: unexpected `{}`",
                        line.split_whitespace().next().unwrap_or(line)
                    ),
                ));
            }
        }
    }
    if let Some((unit, _, _)) = cur {
        return Err(SourceError::at(
            last_row.max(1),
            format!(
                "Syntax error: {} expected (unit \"{}\" is not closed)",
                unit.kind.end_keyword(),
                unit.name
            ),
        ));
    }
    if units.is_empty() {
        return Err(SourceError::at(
            1,
            "Syntax error: the source defines no block or type",
        ));
    }
    Ok(units)
}

fn unit_section<'a>(unit: &'a mut SourceUnit, name: &str) -> &'a mut Vec<SourceMember> {
    let pos = match unit.sections.iter().position(|(n, _)| n == name) {
        Some(p) => p,
        None => {
            unit.sections.push((name.to_owned(), Vec::new()));
            unit.sections.len() - 1
        }
    };
    &mut unit.sections[pos].1
}

fn is_header(line: &str) -> bool {
    HEADERS.iter().any(|(kw, _)| {
        line.strip_prefix(kw)
            .is_some_and(|r| r.trim_start().starts_with('"'))
    })
}

/// An `END_<unit>` keyword of another unit kind.
fn is_foreign_end(upper: &str, own: &str) -> bool {
    let t = upper.trim_end_matches(';').trim();
    t != own
        && [
            "END_FUNCTION_BLOCK",
            "END_FUNCTION",
            "END_ORGANIZATION_BLOCK",
            "END_DATA_BLOCK",
            "END_TYPE",
        ]
        .contains(&t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/scl");
        std::fs::read_to_string(root.join(name)).unwrap()
    }

    #[test]
    fn parses_every_fixture_source() {
        let fb = parse(&fixture("FB_Motor.scl")).unwrap();
        assert_eq!(fb.len(), 1);
        assert_eq!(fb[0].kind, UnitKind::Fb);
        assert_eq!(fb[0].name, "FB_Motor");
        let names: Vec<&str> = fb[0].sections.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Input", "Output", "Static"]);
        assert!(
            fb[0]
                .body
                .starts_with("#Running := #Start AND NOT #Stop;\nIF #Running THEN\n")
        );
        let fc = parse(&fixture("FC_Scale.scl")).unwrap();
        assert_eq!(fc[0].return_type.as_deref(), Some("Void"));
        let db = parse(&fixture("DB_Motor1.scl")).unwrap();
        assert_eq!(db[0].instance_of.as_ref().unwrap().0, "FB_Motor");
        let g = parse(&fixture("DB_Global.scl")).unwrap();
        assert_eq!(g[0].sections[0].1[0].start_value.as_deref(), Some("0"));
        let t = parse(&fixture("UDT_Motor.scl")).unwrap();
        assert_eq!(t[0].kind, UnitKind::Type);
        assert_eq!(t[0].sections[0].1.len(), 2);
    }

    #[test]
    fn errors_carry_tia_shaped_rows() {
        // Real TIA generates a body that does not compile; only the compile reports it.
        assert!(parse("FUNCTION \"F\" : Void\nBEGIN\n  x := #ERROR;\nEND_FUNCTION\n").is_ok());
        let e = parse("DATA_BLOCK \"D\"\nVERSION : 0.1\n   VAR\n      Counter : Int;\n   END_VAR\nBEGIN\nEND_DATA_BLOCK\n")
            .unwrap_err();
        assert_eq!(e.row, 4);
        assert!(e.text().starts_with("Row 000004: Syntax error"));
        assert!(e.message.contains("\"Counter\""));
        let e = parse("FUNCTION \"F\" : Void\nBEGIN\n  x := 1;\n").unwrap_err();
        assert!(e.message.contains("END_FUNCTION expected"));
        let e = parse("FUNCTION_BLOCK \"F\"\nBEGIN\nEND_FUNCTION\n").unwrap_err();
        assert_eq!(e.row, 3);
        let e = parse("FUNCTION \"F\" : Void\nEND_FUNCTION\n").unwrap_err();
        assert!(e.message.contains("BEGIN expected"));
        let e = parse("END_FUNCTION\n").unwrap_err();
        assert_eq!(e.row, 1);
        assert!(parse("").is_err());
        assert!(parse("FUNCTION \"F\"\nBEGIN\nEND_FUNCTION\n").is_err());
        let e = parse("FUNCTION_BLOCK \"F\"\nVAR_INPUT\n  a Bool;\nEND_VAR\nBEGIN\nEND_FUNCTION_BLOCK\n")
            .unwrap_err();
        assert_eq!(e.row, 3);
    }

    #[test]
    fn several_units_nested_structs_and_type_refs() {
        let src = "TYPE \"T_U\"\nVERSION : 0.1\n   STRUCT\n      a : Int;\n      s : Struct\n         x : Bool;\n      END_STRUCT;\n   END_STRUCT;\nEND_TYPE\n\nFUNCTION_BLOCK \"T_FB\"\n   VAR\n      u : \"T_U\";\n   END_VAR\nBEGIN\nEND_FUNCTION_BLOCK\n";
        let u = parse(src).unwrap();
        assert_eq!(u.len(), 2);
        assert_eq!(u[0].sections[0].1.len(), 2);
        assert_eq!(u[1].type_refs, [("T_U".to_owned(), 13)]);
        assert_eq!(u[1].body, "");
    }
}
