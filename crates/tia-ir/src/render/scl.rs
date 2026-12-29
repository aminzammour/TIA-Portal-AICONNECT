//! SimaticML `StructuredText` (SCL network) → SCL text.
//!
//! The SCL network is a token stream in the real V21 exports (a local real project): `Token/@Text`,
//! `Blank/@Num`, `NewLine/@Num`, `LineComment/Text` (`//`), `Comment/Text` (`(* *)`), `Access`
//! (operands; their `Symbol` carries its own `.` tokens and `HasQuotes`), `Access Scope="Call"`
//! with `CallInfo` / `Instruction` and `Parameter` / `NamelessParameter` children holding tokens.

use roxmltree::Node;

use super::access::{Unsupported, access, child, elements, num, symbol};

fn walk(
    n: Node<'_, '_>,
    u: &mut Unsupported,
    out: &mut String,
    calls: &mut Vec<(String, Option<String>, Option<String>)>,
) {
    for c in elements(n) {
        match c.tag_name().name() {
            "Token" => out.push_str(c.attribute("Text").unwrap_or_default()),
            "Blank" => out.push_str(&" ".repeat(num(c))),
            "NewLine" => out.push_str(&"\n".repeat(num(c))),
            "LineComment" => {
                let t: String = elements(c).filter_map(|t| t.text()).collect();
                out.push_str("//");
                out.push_str(&t);
            }
            "Comment" => {
                let t: String = elements(c).filter_map(|t| t.text()).collect();
                out.push_str("(*");
                out.push_str(&t);
                out.push_str("*)");
            }
            "Access" => match c.attribute("Scope") {
                Some("Call") => walk(c, u, out, calls),
                _ => {
                    let t = access(c, u);
                    out.push_str(&t);
                }
            },
            "CallInfo" => {
                let name = c.attribute("Name").unwrap_or_default();
                let bt = c.attribute("BlockType").map(str::to_string);
                match child(c, "Instance") {
                    Some(i) => {
                        let global = i.attribute("Scope") == Some("GlobalVariable");
                        let s = symbol(i, global, u);
                        let s = if global { s } else { format!("#{s}") };
                        out.push_str(&s);
                        calls.push((name.to_string(), bt, Some(s)));
                    }
                    None => {
                        out.push_str(&format!("\"{name}\""));
                        calls.push((name.to_string(), bt, None));
                    }
                }
                walk(c, u, out, calls);
            }
            "Instruction" => {
                let name = c.attribute("Name").unwrap_or_default();
                out.push_str(name);
                calls.push((name.to_string(), None, None));
                walk(c, u, out, calls);
            }
            "Parameter" => {
                out.push_str(c.attribute("Name").unwrap_or_default());
                walk(c, u, out, calls);
            }
            "NamelessParameter" => walk(c, u, out, calls),
            "Instance" | "TemplateValue" | "IntegerAttribute" | "BooleanAttribute" | "StringAttribute"
            | "DateAttribute" => {}
            other => {
                let m = u.mark(format!("StructuredText/{other}"));
                out.push_str(&m);
            }
        }
    }
}

/// A call in an SCL network: callee, block type, instance.
pub(crate) type SclCall = (String, Option<String>, Option<String>);

/// Renders a `StructuredText` network body. Returns the text and the calls.
pub(crate) fn render(st: Node<'_, '_>, u: &mut Unsupported) -> (String, Vec<SclCall>) {
    let mut out = String::new();
    let mut calls = Vec::new();
    walk(st, u, &mut out, &mut calls);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    (out, calls)
}
