//! SimaticML `StatementList` (STL / AWL) → STL text, international (English) mnemonics.
//!
//! Structure from real V21 exports (`tests/golden/ir/16_stl_network_survives.xml` and a local real
//! project): `StlStatement` = optional `LineComment`, optional `LabelDeclaration/Label/@Name`,
//! `StlToken/@Text` (a name of the `STL_TE` enumeration in `SW.PlcBlocks.STL_v5.xsd`, e.g. `A`,
//! `Assign`, `A_BRACK`, `JCN`, `CALL`, `EMPTY_LINE`, `COMMENT`), optional `Access` (operand, for `CALL`
//! an `Access Scope="Call"` holding `CallInfo` or `Instruction` with `Parameter`s) whose own
//! `LineComment` is the comment at the end of the line. The mnemonic of each token is the STEP 7
//! international mnemonic; the mapping table is ours (not taken from a Siemens text).

use roxmltree::Node;

use super::access::{Unsupported, access, child, children, elements, line_comment, symbol};

/// Token name → mnemonic, for tokens whose name is not already the mnemonic.
const MNEMONICS: &[(&str, &str)] = &[
    ("Assign", "="),
    ("Rise", "FP"),
    ("Fall", "FN"),
    ("Extend", "SE"),
    ("Free", "FR"),
    ("OffDelay", "SF"),
    ("Retentive", "SS"),
    ("OnDelay", "SD"),
    ("Pulse", "SP"),
    ("OPEN_DB", "OPN"),
    ("OPEN_DI", "OPN"),
    ("LT_I", "<I"),
    ("LT_R", "<R"),
    ("LT_D", "<D"),
    ("LE_I", "<=I"),
    ("LE_R", "<=R"),
    ("LE_D", "<=D"),
    ("EQ_I", "==I"),
    ("EQ_R", "==R"),
    ("EQ_D", "==D"),
    ("GE_I", ">=I"),
    ("GE_R", ">=R"),
    ("GE_D", ">=D"),
    ("GT_I", ">I"),
    ("GT_R", ">R"),
    ("GT_D", ">D"),
    ("NE_I", "<>I"),
    ("NE_R", "<>R"),
    ("NE_D", "<>D"),
    ("ADD", "+"),
    ("SRSD", "SSD"),
    ("SRSW", "SSI"),
    ("ADDAR1", "+AR1"),
    ("ADDAR2", "+AR2"),
    ("A_BRACK", "A("),
    ("AN_BRACK", "AN("),
    ("O_BRACK", "O("),
    ("ON_BRACK", "ON("),
    ("X_BRACK", "X("),
    ("XN_BRACK", "XN("),
    ("INV_I", "INVI"),
    ("NEG_I", "NEGI"),
    ("INV_D", "INVD"),
    ("NEG_D", "NEGD"),
    ("NEG_R", "NEGR"),
    ("ABS_R", "ABS"),
    ("RND_M", "RND-"),
    ("RND_P", "RND+"),
    ("TAR1_ACCU1", "TAR1"),
    ("TAR2_ACCU1", "TAR2"),
    ("ADD_I", "+I"),
    ("SUB_I", "-I"),
    ("MUL_I", "*I"),
    ("DIV_I", "/I"),
    ("ADD_D", "+D"),
    ("SUB_D", "-D"),
    ("MUL_D", "*D"),
    ("DIV_D", "/D"),
    ("MOD_D", "MOD"),
    ("L_DBLG", "L DBLG"),
    ("L_DILG", "L DILG"),
    ("L_DBNO", "L DBNO"),
    ("L_DINO", "L DINO"),
    ("ADD_R", "+R"),
    ("SUB_R", "-R"),
    ("MUL_R", "*R"),
    ("DIV_R", "/R"),
    ("CAC", "TAK"),
    ("NEG", "NOT"),
    ("BRACKET", ")"),
    ("NOP_0", "NOP 0"),
    ("NOP_1", "NOP 1"),
    ("MCR_BRACK", "MCR("),
    ("BRACK_MCR", ")MCR"),
    ("LAR1_ACCU1", "LAR1"),
    ("LAR1_AR2", "LAR1 AR2"),
    ("LAR2_ACCU1", "LAR2"),
    ("TAR1_AR2", "TAR1 AR2"),
];

/// Token names that are their own mnemonic (from the `STL_TE` enumeration).
const SAME: &[&str] = &[
    "A", "AN", "O", "ON", "X", "XN", "S", "R", "L", "T", "LAR1", "LAR2", "TAR1", "TAR2", "LC", "CD", "CU",
    "CALL", "CC", "UC", "JU", "JC", "JO", "JZ", "JP", "JM", "JN", "JCN", "JCB", "JNB", "JBI", "JNBI", "JOS",
    "JUN", "JMZ", "JPZ", "LOOP", "JL", "SLD", "SLW", "SRD", "SRW", "RLD", "RRD", "BLD", "INC", "DEC", "AW",
    "OW", "XW", "AD", "OD", "XD", "SQRT", "SQR", "LN", "EXP", "SIN", "ASIN", "COS", "ACOS", "TAN", "ATAN",
    "RLDA", "RRDA", "BTI", "ITB", "BTD", "DTB", "DTR", "RND", "TRUNC", "ITD", "CAW", "CAD", "LEAVE", "PUSH",
    "POP", "SET", "CLR", "BEC", "SAVE", "MCRA", "MCRD", "ENT", "CAR", "CDB", "BE", "BEU",
];

/// Mnemonic of a token, or `None` when the token name is unknown.
pub(crate) fn mnemonic(token: &str) -> Option<&str> {
    if let Some((_, m)) = MNEMONICS.iter().find(|(t, _)| *t == token) {
        return Some(m);
    }
    SAME.iter().find(|t| **t == token).copied()
}

/// A call in an STL network: callee, block type, instance, instance kind.
pub(crate) type StlCall = (String, Option<String>, Option<String>, Option<String>);

/// One rendered network: text and the calls it makes (callee, block type, instance).
pub(crate) struct StlRender {
    pub text: String,
    pub calls: Vec<StlCall>,
}

fn param_lines(owner: Node<'_, '_>, u: &mut Unsupported, out: &mut String) {
    for p in children(owner, "Parameter") {
        let name = p.attribute("Name").unwrap_or_default();
        let Some(a) = child(p, "Access") else { continue };
        let op = if p.attribute("Section") == Some("Output") {
            "=>"
        } else {
            ":="
        };
        out.push_str(&format!("      {name} {op} {}\n", access(a, u)));
    }
}

/// Renders a `StatementList`.
pub(crate) fn render(sl: Node<'_, '_>, u: &mut Unsupported) -> StlRender {
    let mut out = String::new();
    let mut calls = Vec::new();
    for st in children(sl, "StlStatement") {
        let label = child(st, "LabelDeclaration")
            .and_then(|l| child(l, "Label"))
            .and_then(|l| l.attribute("Name"));
        let lead_comment = line_comment(st);
        let token = child(st, "StlToken").and_then(|t| t.attribute("Text"));
        let acc = child(st, "Access");
        let mut line = String::new();
        if let Some(l) = label {
            line.push_str(&format!("{l}: "));
        }
        match token {
            None | Some("EMPTY_LINE") => {
                out.push_str(line.trim_end());
                out.push('\n');
                continue;
            }
            Some("COMMENT") => {
                out.push_str(&line);
                out.push_str(&format!("//{}\n", lead_comment.unwrap_or_default()));
                continue;
            }
            Some("CALL") => {
                line.push_str("CALL ");
                let target = acc.and_then(|a| child(a, "CallInfo").or_else(|| child(a, "Instruction")));
                match target {
                    Some(t) if t.tag_name().name() == "CallInfo" => {
                        let name = t.attribute("Name").unwrap_or_default();
                        let bt = t.attribute("BlockType").map(str::to_string);
                        let inst = child(t, "Instance").map(|i| {
                            let global = i.attribute("Scope") == Some("GlobalVariable");
                            let s = symbol(i, global, u);
                            if global { s } else { format!("#{s}") }
                        });
                        match &inst {
                            Some(i) if i.starts_with('#') => line.push_str(i),
                            Some(i) => line.push_str(&format!("\"{name}\", {i}")),
                            None => line.push_str(&format!("\"{name}\"")),
                        }
                        let kind = child(t, "Instance").and_then(|i| i.attribute("Scope")).map(|s| {
                            if s == "GlobalVariable" {
                                "single"
                            } else {
                                "multi_or_parameter"
                            }
                            .to_string()
                        });
                        calls.push((name.to_string(), bt, inst, kind));
                        out.push_str(&line);
                        out.push('\n');
                        param_lines(t, u, &mut out);
                        continue;
                    }
                    Some(t) => {
                        let name = t.attribute("Name").unwrap_or_default();
                        line.push_str(name);
                        let tv: Vec<String> = children(t, "TemplateValue")
                            .map(|x| {
                                format!(
                                    "{} := {}",
                                    x.attribute("Name").unwrap_or_default(),
                                    x.text().unwrap_or_default().trim()
                                )
                            })
                            .collect();
                        if !tv.is_empty() {
                            line.push_str(&format!(" // templates: {}", tv.join(", ")));
                        }
                        calls.push((name.to_string(), None, None, None));
                        out.push_str(&line);
                        out.push('\n');
                        param_lines(t, u, &mut out);
                        continue;
                    }
                    None => match acc {
                        // `CALL #x` / `CALL "FC"` written as a plain operand.
                        Some(a) => line.push_str(&access(a, u)),
                        None => line.push_str(&u.mark("CALL without target")),
                    },
                }
            }
            Some(t) => match mnemonic(t) {
                Some(m) => {
                    line.push_str(m);
                    if let Some(a) = acc {
                        line.push(' ');
                        line.push_str(&access(a, u));
                    }
                }
                None => {
                    line.push_str(&u.mark(format!("STL token {t}")));
                    if let Some(a) = acc {
                        line.push(' ');
                        line.push_str(&access(a, u));
                    }
                }
            },
        }
        let trailing = acc.and_then(line_comment).or(lead_comment);
        if let Some(c) = trailing {
            line.push_str(&format!(" //{c}"));
        }
        for e in elements(st) {
            if !matches!(
                e.tag_name().name(),
                "StlToken" | "Access" | "LineComment" | "LabelDeclaration" | "Comment"
            ) {
                line.push_str(&format!(
                    " {}",
                    u.mark(format!("StlStatement/{}", e.tag_name().name()))
                ));
            }
        }
        out.push_str(&line);
        out.push('\n');
    }
    StlRender { text: out, calls }
}
