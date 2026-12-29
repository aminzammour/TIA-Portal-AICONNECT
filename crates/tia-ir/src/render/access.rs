//! Operand (`Access`) rendering shared by the LAD / FBD, STL and SCL renderers.
//!
//! Shapes come from real V21 exports (`tests/golden/lad`, `tests/golden/ir`, a local real project):
//! `Access/@Scope` + `Symbol/Component` (with `AccessModifier="Array"` and index `Access` children),
//! `Constant/ConstantValue`, `Constant/@Name` (global / local constants), `Address` (absolute
//! operand: `Area`, `Type`, `BitOffset`, `BlockNumber`), `Indirect` (STL register / memory indirect),
//! `Label`. Elements are matched by local name (namespace versions do not matter).

use roxmltree::Node;

/// First element child named `name`.
pub(crate) fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
}

/// Element children named `name`.
pub(crate) fn children<'a, 'i: 'a>(
    n: Node<'a, 'i>,
    name: &'a str,
) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    n.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}

/// Element children.
pub(crate) fn elements<'a, 'i: 'a>(n: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    n.children().filter(Node::is_element)
}

/// Trimmed text of the first child element `name`.
pub(crate) fn child_text(n: Node<'_, '_>, name: &str) -> Option<String> {
    child(n, name)
        .and_then(|c| c.text())
        .map(|t| t.trim().to_string())
}

/// `true` when `s` can be written without double quotes (SCL identifier rules).
pub(crate) fn is_plain_ident(s: &str) -> bool {
    let mut ch = s.chars();
    match ch.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    ch.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `"name"` when it needs quotes, else `name`.
pub(crate) fn quote_if_needed(s: &str) -> String {
    if is_plain_ident(s) {
        s.to_string()
    } else {
        format!("\"{s}\"")
    }
}

/// Collects names of constructs the renderer does not understand (reported as warnings).
#[derive(Debug, Default)]
pub(crate) struct Unsupported {
    pub items: Vec<String>,
}

impl Unsupported {
    /// Records `what` and returns the inline marker `/* unsupported: what */`.
    pub fn mark(&mut self, what: impl Into<String>) -> String {
        let w = what.into();
        let m = format!("/* unsupported: {w} */");
        self.items.push(w);
        m
    }
}

fn has_quotes_attr(c: Node<'_, '_>) -> bool {
    children(c, "BooleanAttribute")
        .any(|b| b.attribute("Name") == Some("HasQuotes") && b.text().map(str::trim) == Some("true"))
}

/// One `Component`: name, array indices, slice access (`.%X3`).
fn component(c: Node<'_, '_>, quote: bool, u: &mut Unsupported) -> String {
    let name = c.attribute("Name").unwrap_or_default();
    let mut s = if quote || has_quotes_attr(c) || !is_plain_ident(name) {
        format!("\"{name}\"")
    } else {
        name.to_string()
    };
    let idx: Vec<String> = children(c, "Access").map(|a| access(a, u)).collect();
    if !idx.is_empty() {
        s.push('[');
        s.push_str(&idx.join(", "));
        s.push(']');
    }
    if let Some(sl) = c.attribute("SliceAccessModifier")
        && sl != "undef"
        && !sl.is_empty()
    {
        let (w, n) = sl.split_at(1);
        s.push_str(&format!(".%{}{n}", w.to_ascii_uppercase()));
    }
    s
}

/// A `Symbol`: components joined with `.`; with `global`, the first component is always quoted.
/// SCL symbols carry their own `Token` separators and are rendered token by token.
pub(crate) fn symbol(sym: Node<'_, '_>, global: bool, u: &mut Unsupported) -> String {
    let has_tokens = children(sym, "Token").next().is_some();
    let mut parts = Vec::new();
    let mut out = String::new();
    let mut first = true;
    for c in elements(sym) {
        match c.tag_name().name() {
            "Component" => {
                let t = component(c, global && first, u);
                first = false;
                if has_tokens {
                    out.push_str(&t);
                } else {
                    parts.push(t);
                }
            }
            "Token" if has_tokens => out.push_str(c.attribute("Text").unwrap_or_default()),
            "Address" => {
                let t = address(c, u);
                if has_tokens {
                    out.push_str(&t);
                } else {
                    parts.push(t);
                }
            }
            "Access" => {
                let t = access(c, u);
                if has_tokens {
                    out.push_str(&t);
                } else {
                    parts.push(t);
                }
            }
            "Blank" if has_tokens => out.push_str(&" ".repeat(num(c))),
            "BooleanAttribute" | "IntegerAttribute" | "StringAttribute" | "DateAttribute" | "Comment"
            | "LineComment" => {}
            other => {
                let m = u.mark(format!("Symbol/{other}"));
                if has_tokens {
                    out.push_str(&m);
                } else {
                    parts.push(m);
                }
            }
        }
    }
    if has_tokens { out } else { parts.join(".") }
}

pub(crate) fn num(n: Node<'_, '_>) -> usize {
    n.attribute("Num").and_then(|v| v.parse().ok()).unwrap_or(1)
}

fn area_letter(area: &str) -> Option<&'static str> {
    Some(match area {
        "Input" => "I",
        "Output" => "Q",
        "Memory" => "M",
        "PeripheryInput" => "I",
        "PeripheryOutput" => "Q",
        "Local" => "L",
        "DB" => "DB",
        "DI" => "DI",
        "Timer" => "T",
        "Counter" => "C",
        "FB" => "FB",
        "FC" => "FC",
        _ => return None,
    })
}

/// Width letter of an absolute operand of type `ty` (`None` = bit access).
fn width_of_type(ty: &str) -> Option<&'static str> {
    let t = ty.to_ascii_lowercase();
    Some(match t.as_str() {
        "bool" => return None,
        "byte" | "sint" | "usint" | "char" => "B",
        "word" | "int" | "uint" | "wchar" | "s5time" | "date" => "W",
        "lword" | "lint" | "ulint" | "lreal" | "ltime" | "ltod" | "ldt" => "L",
        _ => "D",
    })
}

/// Absolute operand (`Address`): `%I0.0`, `%MW10`, `%DB5.DBX2.1`, `%T3`, `%DB10`.
pub(crate) fn address(a: Node<'_, '_>, u: &mut Unsupported) -> String {
    let area = a.attribute("Area").unwrap_or("None");
    let ty = a.attribute("Type").unwrap_or("");
    let bit: u64 = a.attribute("BitOffset").and_then(|v| v.parse().ok()).unwrap_or(0);
    let block = a.attribute("BlockNumber").unwrap_or("");
    let Some(letter) = area_letter(area) else {
        return u.mark(format!("Address Area={area}"));
    };
    let periphery = matches!(area, "PeripheryInput" | "PeripheryOutput");
    let (byte, bitn) = (bit / 8, bit % 8);
    let body = match area {
        "Timer" | "Counter" | "FB" | "FC" => format!("%{letter}{block}"),
        "DB" | "DI" => {
            if ty.is_empty() || ty.eq_ignore_ascii_case("Block_DB") || ty.eq_ignore_ascii_case("Block") {
                format!("%{letter}{block}")
            } else {
                let x = match width_of_type(ty) {
                    None => format!("{letter}X{byte}.{bitn}"),
                    Some(w) => format!("{letter}{w}{byte}"),
                };
                if block.is_empty() {
                    format!("%{x}")
                } else {
                    format!("%{letter}{block}.{x}")
                }
            }
        }
        _ => match width_of_type(ty) {
            None => format!("%{letter}{byte}.{bitn}"),
            Some(w) => format!("%{letter}{w}{byte}"),
        },
    };
    if periphery { format!("{body}:P") } else { body }
}

/// Register / memory indirect operand of STL (`Indirect`).
fn indirect(i: Node<'_, '_>, u: &mut Unsupported) -> String {
    let area = i.attribute("Area").unwrap_or("None");
    let width = i.attribute("Width").unwrap_or("");
    let letter = match area {
        "None" => "",
        other => match area_letter(other) {
            Some(l) => l,
            None => return u.mark(format!("Indirect Area={other}")),
        },
    };
    let w = match width {
        "Bit" => {
            if matches!(area, "DB" | "DI") {
                "X"
            } else {
                ""
            }
        }
        "Byte" => "B",
        "Word" => "W",
        "Double" | "DWord" => "D",
        "Block" | "" => "",
        other => return u.mark(format!("Indirect Width={other}")),
    };
    if let Some(reg) = i.attribute("Register") {
        let bit: u64 = i.attribute("BitOffset").and_then(|v| v.parse().ok()).unwrap_or(0);
        return format!("{letter}{w}[{reg},P#{}.{}]", bit / 8, bit % 8);
    }
    match child(i, "Access") {
        Some(a) => format!("{letter}{w}[{}]", access(a, u)),
        None => u.mark("Indirect without register or operand"),
    }
}

fn constant(a: Node<'_, '_>, scope: &str, u: &mut Unsupported) -> String {
    let Some(c) = child(a, "Constant") else {
        return u.mark(format!("{scope} without Constant"));
    };
    if let Some(v) = child_text(c, "ConstantValue") {
        return v;
    }
    let name = c.attribute("Name").unwrap_or_default();
    match scope {
        "LocalConstant" => format!("#{}", quote_if_needed(name)),
        // A global constant named TRUE / FALSE is the symbolic constant: TIA's SD writes it quoted
        // (real V21 project exports: `Contact( "TRUE" )`, `#x := "TRUE";`).
        "GlobalConstant" => format!("\"{name}\""),
        "AddressConstant" => {
            // `L P##S1` (pointer to a local variable); global names keep their quotes.
            if c.attribute("Scope")
                .is_some_and(|s| s.eq_ignore_ascii_case("local"))
            {
                format!("P##{}", quote_if_needed(name))
            } else {
                format!("P#\"{name}\"")
            }
        }
        _ => format!("\"{name}\""),
    }
}

/// Renders an `Access` (operand) as SD / SCL / STL text.
pub(crate) fn access(a: Node<'_, '_>, u: &mut Unsupported) -> String {
    let scope = a.attribute("Scope").unwrap_or("Undef");
    match scope {
        "LocalVariable" => match child(a, "Symbol") {
            Some(s) => format!("#{}", symbol(s, false, u)),
            None => u.mark("LocalVariable without Symbol"),
        },
        "GlobalVariable" => match (child(a, "Symbol"), child(a, "Address")) {
            (Some(s), _) => symbol(s, true, u),
            (None, Some(ad)) => address(ad, u),
            _ => u.mark("GlobalVariable without Symbol"),
        },
        "LiteralConstant" | "TypedConstant" | "GlobalConstant" | "LocalConstant" | "AddressConstant"
        | "NamedValueConstant" => constant(a, scope, u),
        "Address" => match (child(a, "Address"), child(a, "Indirect")) {
            (Some(ad), _) => address(ad, u),
            (None, Some(i)) => indirect(i, u),
            _ => u.mark("Address access without Address"),
        },
        "Label" => child(a, "Label")
            .and_then(|l| l.attribute("Name"))
            .map(str::to_string)
            .unwrap_or_else(|| u.mark("Label without name")),
        other => u.mark(format!("Access Scope={other}")),
    }
}

/// Trailing `LineComment` of an `Access` or statement, if any (`// text`).
pub(crate) fn line_comment(n: Node<'_, '_>) -> Option<String> {
    let lc = child(n, "LineComment")?;
    let t: String = children(lc, "Text").filter_map(|t| t.text()).collect();
    Some(t)
}
