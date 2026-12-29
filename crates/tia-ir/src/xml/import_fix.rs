//! Import-side fixes for SimaticML that TIA exports but refuses to import again.
//!
//! Field report 2026-12-14 (V21): a LAD `Sub` box created through SIMATIC SD is exported with
//! `<TemplateValue Name="Card" Type="Cardinality">2</TemplateValue>` (also in our golden
//! `tests/golden/lad/36_sub_int.xml`), and `PlcBlockComposition.Import` of that very export fails:
//! "The node 'TemplateValue' with the name 'Card' and the type 'cardinality' is invalid at the
//! element 'Sub' with UID '24'". These fixes are applied only to the text sent to an import, never
//! to the parsed IR (which stays lossless).

use super::tree::{Element, Node, XmlDocument};

/// A template TIA refused on import: `(template name, part name)` from its message
/// "The node 'TemplateValue' with the name '<template>' and the type '<kind>' is invalid at the
/// element '<part>' with UID '<n>'".
pub fn rejected_template(message: &str) -> Option<(String, String)> {
    let rest = message.split("The node 'TemplateValue' with the name '").nth(1)?;
    let (template, rest) = rest.split_once('\'')?;
    let rest = rest.split("is invalid at the element '").nth(1)?;
    let (part, _) = rest.split_once('\'')?;
    (!template.is_empty() && !part.is_empty()).then(|| (template.to_owned(), part.to_owned()))
}

fn collect(e: &Element, path: &mut Vec<usize>, template: &str, part: &str, out: &mut Vec<Vec<usize>>) {
    let mut k = 0;
    for n in &e.children {
        if let Node::Element(c) = n {
            path.push(k);
            if c.local_name() == "TemplateValue"
                && e.local_name() == "Part"
                && e.attr("Name").as_deref() == Some(part)
                && c.attr("Name").as_deref() == Some(template)
            {
                out.push(path.clone());
            } else {
                collect(c, path, template, part, out);
            }
            path.pop();
            k += 1;
        }
    }
}

/// Removes every `<TemplateValue Name="{template}">` of every `<Part Name="{part}">` from the
/// SimaticML `text`. Returns the new text and the number of templates removed (0: unchanged).
pub fn drop_part_template(text: &str, template: &str, part: &str) -> Result<(String, usize), String> {
    let mut doc = XmlDocument::parse(text).map_err(|e| e.to_string())?;
    let mut paths = Vec::new();
    collect(&doc.root, &mut Vec::new(), template, part, &mut paths);
    // Later siblings first, so that earlier paths stay valid.
    for p in paths.iter().rev() {
        doc.remove_at(p);
    }
    Ok((doc.write(), paths.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Document>
  <FlgNet>
    <Parts>
      <Part Name="Sub" UId="26" DisabledENO="true">
        <TemplateValue Name="Card" Type="Cardinality">2</TemplateValue>
        <TemplateValue Name="SrcType" Type="Type">Real</TemplateValue>
      </Part>
      <Part Name="Add" UId="27">
        <TemplateValue Name="Card" Type="Cardinality">2</TemplateValue>
        <TemplateValue Name="SrcType" Type="Type">Real</TemplateValue>
      </Part>
      <Part Name="Sub" UId="28">
        <TemplateValue Name="Card" Type="Cardinality">2</TemplateValue>
        <TemplateValue Name="SrcType" Type="Type">Int</TemplateValue>
      </Part>
    </Parts>
  </FlgNet>
</Document>
"#;

    #[test]
    fn parses_tia_message() {
        let m = "Cannot create the 'SW.Blocks.CompileUnit' object ... The node 'TemplateValue' with the name \
                 'Card' and the type 'cardinality' is invalid at the element 'Sub' with UID '24'.";
        assert_eq!(rejected_template(m), Some(("Card".into(), "Sub".into())));
        assert_eq!(rejected_template("Error when calling method 'Import'"), None);
    }

    #[test]
    fn drops_only_that_template_of_that_part() {
        let (out, n) = drop_part_template(DOC, "Card", "Sub").unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            out.matches("Name=\"Card\"").count(),
            1,
            "Add keeps its Card:\n{out}"
        );
        assert_eq!(out.matches("Name=\"SrcType\"").count(), 3);
        assert!(out.contains(
            "<Part Name=\"Sub\" UId=\"26\" DisabledENO=\"true\">\n        <TemplateValue Name=\"SrcType\""
        ));
        let (same, n) = drop_part_template(&out, "Card", "Sub").unwrap();
        assert_eq!((same.as_str(), n), (out.as_str(), 0));
    }
}
