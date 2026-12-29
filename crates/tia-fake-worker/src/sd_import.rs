//! `blocks.import_sd` support: SIMATIC SD (`.s7dcl`) documents parsed with `tia_ir::sd`.
//!
//! Fake decisions (documented for the contract cases 41-44):
//! - Only `ORGANIZATION_BLOCK`, `FUNCTION_BLOCK` and `FUNCTION` documents are simulated; anything
//!   else (or text `tia_ir::sd::parse` rejects) is `IMPORT_FAILED`.
//! - The block name in the header must equal the `name` param (`VALIDATION_FAILED` otherwise).
//! - The stored SD export is the document normalized by the `tia_ir::sd` canonical printer, with
//!   BOM + CRLF like TIA's export.
//! - Language: the first network's `S7_Language`, else the header `S7_PreferredLanguage`, else LAD.
//! - The fake compiler checks LAD operands: a global `"Name"...` must name a tag, user constant
//!   or block of the PLC; a local `#name...` must be an interface member of the block.

use serde_json::json;
use tia_ir::sd::{
    self, BlockKind as SdKind, Element, NetworkBody, Newline, OperandKind, SdDocument, VarSection,
};
use tia_protocol::{BlockKind, ErrorCode, InterfaceMember, InterfaceSection};

use crate::error::{FakeError, FakeResult};
use crate::model::Block;

fn import_failed(message: impl Into<String>) -> FakeError {
    FakeError::new(ErrorCode::ImportFailed, message)
}

/// Section name of an SD `VAR...` keyword line.
fn section_of(keyword: &str) -> Option<&'static str> {
    let k = keyword.trim().to_ascii_uppercase();
    match k.as_str() {
        "VAR_INPUT" => Some("Input"),
        "VAR_OUTPUT" => Some("Output"),
        "VAR_IN_OUT" => Some("InOut"),
        "VAR_TEMP" => Some("Temp"),
        "VAR CONSTANT" => Some("Constant"),
        _ if k == "VAR" || k.starts_with("VAR ") => Some("Static"),
        _ => None,
    }
}

fn unquote(s: &str) -> &str {
    s.strip_prefix('"').and_then(|r| r.strip_suffix('"')).unwrap_or(s)
}

/// Parse `document` (the `.s7dcl` text of `blocks.import_sd`) into a fake block named `name`.
pub(crate) fn parse_document(name: &str, document: &str) -> FakeResult<Block> {
    let doc = sd::parse(document).map_err(|e| {
        import_failed(format!("the SIMATIC SD document cannot be imported: {e}"))
            .with_details(json!({ "messages": [e.to_string()], "line": e.line }))
    })?;
    let (kind, layout): (BlockKind, &[&str]) = match doc.block.kind {
        SdKind::OrganizationBlock => (BlockKind::Ob, &["Input", "Temp", "Constant"]),
        SdKind::FunctionBlock => (
            BlockKind::Fb,
            &["Input", "Output", "InOut", "Static", "Temp", "Constant"],
        ),
        SdKind::Function => (BlockKind::Fc, &["Input", "Output", "InOut", "Temp", "Constant"]),
        ref other => {
            return Err(import_failed(format!(
                "`{}` documents are not simulated by the fake (only ORGANIZATION_BLOCK, FUNCTION_BLOCK, FUNCTION)",
                other.keyword()
            )));
        }
    };
    if doc.block.name != name {
        return Err(FakeError::validation(format!(
            "the document declares block \"{}\" but name is `{name}`",
            doc.block.name
        ))
        .with_hint("pass the block name of the document header as name")
        .with_details(json!({ "name": name, "document_name": doc.block.name })));
    }
    let mut sections: Vec<InterfaceSection> = layout
        .iter()
        .map(|s| InterfaceSection {
            name: (*s).into(),
            members: Vec::new(),
        })
        .collect();
    for s in &doc.block.sections {
        let VarSection::Vars { keyword, members, .. } = s else {
            continue;
        };
        let Some(sec) = section_of(keyword).and_then(|n| sections.iter_mut().find(|x| x.name == n)) else {
            continue;
        };
        sec.members.extend(members.iter().map(|m| InterfaceMember {
            name: unquote(&m.name).to_owned(),
            datatype: m.ty.clone(),
            start_value: m.init.clone(),
            comment: None,
            retain: None,
        }));
    }
    if let Some(rt) = &doc.block.return_type {
        sections.push(InterfaceSection {
            name: "Return".into(),
            members: vec![InterfaceMember {
                name: "Ret_Val".into(),
                datatype: rt.trim().to_owned(),
                start_value: None,
                comment: None,
                retain: None,
            }],
        });
    }
    let header = doc.header_pragmas.as_ref();
    let number = header
        .and_then(|p| p.get("S7_BlockNumber"))
        .and_then(|n| n.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let language = doc
        .block
        .networks
        .iter()
        .find_map(|n| n.language())
        .or_else(|| header.and_then(|p| p.get("S7_PreferredLanguage")))
        .unwrap_or("LAD")
        .to_ascii_uppercase();
    Ok(Block {
        name: doc.block.name.clone(),
        kind,
        number,
        language,
        sections,
        body: String::new(),
        instance_of: None,
        start_values: Default::default(),
        sd: Some(canonical(&doc)),
        simatic_ml: None,
        sd_res: None,
    })
}

/// Canonical TIA layout with BOM + CRLF (what the real export writes).
fn canonical(doc: &SdDocument) -> String {
    let mut d = doc.clone();
    d.bom = true;
    d.newline = Newline::CrLf;
    d.print_canonical()
}

/// Fake compiler for SD blocks: unknown global or local operands of LAD elements.
/// `known_global(name)` says whether a tag, constant or block of the PLC has that name. Each entry:
/// (message, 1-based network number); TIA reports such errors on `<block>/Network N` (ADR-0030).
pub(crate) fn operand_errors(b: &Block, known_global: &dyn Fn(&str) -> bool) -> Vec<(String, usize)> {
    let Some(text) = &b.sd else {
        return Vec::new();
    };
    let Ok(doc) = sd::parse(text) else {
        return vec![(
            "fake compiler: the stored SIMATIC SD document does not parse".into(),
            1,
        )];
    };
    let locals: Vec<&str> = b
        .sections
        .iter()
        .flat_map(|s| &s.members)
        .map(|m| m.name.as_str())
        .collect();
    let mut out = Vec::new();
    let check = |op: &sd::Operand, out: &mut Vec<String>| {
        let t = op.text.as_str();
        match op.kind() {
            OperandKind::Global => {
                let name = t[1..].split('"').next().unwrap_or("");
                if !known_global(name) {
                    out.push(format!("Tag \"{name}\" not defined."));
                }
            }
            OperandKind::Local => {
                let rest = &t[1..];
                let name = if let Some(q) = rest.strip_prefix('"') {
                    q.split('"').next().unwrap_or("")
                } else {
                    rest.split(['.', '[']).next().unwrap_or("")
                };
                if !locals.iter().any(|l| l.eq_ignore_ascii_case(name)) && !name.eq_ignore_ascii_case(&b.name)
                {
                    out.push(format!("Tag #{name} not defined."));
                }
            }
            _ => {}
        }
    };
    let mut by_network = Vec::new();
    for (i, n) in doc.block.networks.iter().enumerate() {
        let NetworkBody::Lad(rungs) = &n.body else {
            continue;
        };
        for el in rungs.iter().flat_map(|r| &r.elements) {
            if let Element::Call(c) = el {
                c.instance.iter().for_each(|o| check(o, &mut out));
                c.positional.iter().for_each(|o| check(o, &mut out));
                c.args.iter().for_each(|a| check(&a.value, &mut out));
            }
        }
        by_network.extend(out.drain(..).map(|m| (m, i + 1)));
    }
    by_network
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}\nFUNCTION \"T_Lad\" : Void\n    VAR_INPUT\n        In1 : Bool;\n    END_VAR\n\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( #In1 )\n            I_Contact( \"Stop\" )\n            Coil( \"MotorOn\" )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";

    #[test]
    fn parses_fc_and_normalizes_to_bom_crlf() {
        let b = parse_document("T_Lad", DOC).unwrap();
        assert_eq!(b.kind, BlockKind::Fc);
        assert_eq!(b.language, "LAD");
        let sd = b.sd.as_deref().unwrap();
        assert!(sd.starts_with('\u{feff}') && sd.contains("\r\n"));
        assert_eq!(sd.trim_start_matches('\u{feff}').replace("\r\n", "\n"), DOC);
        let input = b.sections.iter().find(|s| s.name == "Input").unwrap();
        assert_eq!(input.members[0].name, "In1");
        assert_eq!(b.sections.last().unwrap().name, "Return");
    }

    #[test]
    fn operand_check_reports_unknown_globals_and_locals() {
        let b = parse_document("T_Lad", DOC).unwrap();
        assert!(operand_errors(&b, &|n| n == "Stop" || n == "MotorOn").is_empty());
        assert_eq!(
            operand_errors(&b, &|n| n == "Stop"),
            vec![("Tag \"MotorOn\" not defined.".to_owned(), 1)]
        );
        let bad = DOC.replace("#In1", "#Nope");
        let b = parse_document("T_Lad", &bad).unwrap();
        assert_eq!(
            operand_errors(&b, &|_| true),
            vec![("Tag #Nope not defined.".to_owned(), 1)]
        );
    }

    #[test]
    fn rejects_wrong_name_other_kinds_and_garbage() {
        assert_eq!(
            parse_document("Other", DOC).err().unwrap().code,
            ErrorCode::ValidationFailed
        );
        let db = "DATA_BLOCK D\n    VAR\n        x : Int;\n    END_VAR\nBEGIN\nEND_DATA_BLOCK\n";
        assert_eq!(
            parse_document("D", db).err().unwrap().code,
            ErrorCode::ImportFailed
        );
        assert_eq!(
            parse_document("x", "hello").err().unwrap().code,
            ErrorCode::ImportFailed
        );
    }
}
