//! Minimal SimaticML support of the fake (M4 `tia_code`): a block imported with `blocks.import_xml`
//! from a real SimaticML export (e.g. a LAD golden of `tests/golden/lad`) is stored verbatim and
//! returned unchanged by `blocks.export format=xml`; its interface is read through `tia_ir::xml`.
//!
//! FAKE behaviour, documented for the T2 tests: renaming a tag or block does **not** rewrite stored
//! SimaticML (real TIA keeps symbolic references by object; the MCP layer re-imports patched
//! documents when the export still shows the old name), and the fake compiler reports a global
//! operand or called block that does not exist in the PLC as an error.

use tia_ir::xml::model::{FlgItem, NetworkBody, Operand};
use tia_ir::xml::{BlockKind as IrKind, SimaticDocument};
use tia_protocol::{BlockKind, InterfaceMember, InterfaceSection};

use crate::model::Block;

/// True when `content` looks like a SimaticML document (root `Document`).
pub(crate) fn is_simatic_ml(content: &str) -> bool {
    let t = content.trim_start_matches('\u{feff}');
    t.contains("<Document>") && t.contains("<SW.")
}

/// A fake block holding `content` (kind, name, number, language and interface from the document).
pub(crate) fn block_from_simatic_ml(content: &str) -> Result<Block, String> {
    let doc = SimaticDocument::parse(content).map_err(|e| e.to_string())?;
    let m = doc.model();
    let kind = match m.kind {
        IrKind::Fc => BlockKind::Fc,
        IrKind::Fb => BlockKind::Fb,
        IrKind::Ob => BlockKind::Ob,
        IrKind::GlobalDb => BlockKind::GlobalDB,
        IrKind::InstanceDb => BlockKind::InstanceDB,
        IrKind::ArrayDb => BlockKind::ArrayDB,
        IrKind::Udt | IrKind::Other(_) => {
            return Err(format!("`{}` is not a block document", m.element));
        }
    };
    let name = m.name.clone().ok_or("the document has no block <Name>")?;
    let number = m.number.as_deref().and_then(|n| n.parse().ok()).unwrap_or(0);
    let language = m.programming_language.clone().unwrap_or_else(|| "DB".into());
    let instance_of = m
        .attributes
        .iter()
        .find(|a| a.name == "InstanceOfName")
        .map(|a| a.value.clone());
    let sections = m
        .interface
        .iter()
        .map(|s| InterfaceSection {
            name: s.name.clone(),
            members: s
                .members
                .iter()
                .filter(|x| !x.informative)
                .map(|x| InterfaceMember {
                    name: x.name.clone(),
                    datatype: x.datatype.clone(),
                    start_value: None,
                    comment: None,
                    retain: None,
                })
                .collect(),
        })
        .collect();
    Ok(Block {
        name,
        kind,
        number,
        language,
        sections,
        body: String::new(),
        instance_of,
        start_values: Default::default(),
        sd: None,
        simatic_ml: Some(content.to_owned()),
        sd_res: None,
    })
}

/// Root names of global operands and names of called blocks in a stored SimaticML document.
pub(crate) fn global_names(content: &str) -> Vec<String> {
    let Ok(doc) = SimaticDocument::parse(content) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for n in doc.model().networks {
        let NetworkBody::FlgNet(f) = n.body else { continue };
        for p in f.parts {
            match p {
                FlgItem::Access(a) if a.scope == "GlobalVariable" => {
                    if let Operand::Symbol { components } = &a.operand
                        && let Some(c) = components.first()
                    {
                        out.push(c.name.clone());
                    }
                }
                FlgItem::Call(c) => {
                    if let Some(name) = c.name {
                        out.push(name);
                    }
                    if let Some(i) = c.instance.filter(|i| i.scope == "GlobalVariable")
                        && let Some(first) = i.components.first()
                    {
                        out.push(first.name.clone());
                    }
                }
                _ => {}
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// `content` with the block `<Name>` changed from `old` to `new` (first occurrence).
pub(crate) fn rename_block(content: &str, old: &str, new: &str) -> String {
    let from = format!("<Name>{}</Name>", crate::model::xml_escape(old));
    let to = format!("<Name>{}</Name>", crate::model::xml_escape(new));
    content.replacen(&from, &to, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden(name: &str) -> String {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/golden/lad")
            .join(name);
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn reads_a_real_lad_export() {
        let x = golden("45_fixture_tags.xml");
        assert!(is_simatic_ml(&x));
        let b = block_from_simatic_ml(&x).unwrap();
        assert_eq!(b.name, "T_LAD_45_fixture_tags");
        assert_eq!(b.kind, BlockKind::Fc);
        assert_eq!(b.language, "LAD");
        assert_eq!(global_names(&x), ["MotorOn", "Start", "Stop"]);
        let r = rename_block(&x, "T_LAD_45_fixture_tags", "X");
        assert!(r.contains("<Name>X</Name>") && !r.contains("T_LAD_45_fixture_tags"));
        assert!(!is_simatic_ml("<FakeBlockExport/>"));
    }
}
