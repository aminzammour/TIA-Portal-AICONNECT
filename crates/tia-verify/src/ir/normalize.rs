//! Comparison of an edited SimaticML document (our IR's output) with TIA's re-export of the
//! imported block, modulo the normalisation TIA applies on import/export.
//!
//! Both documents are reduced to a layout-free tree ([`N`]: element name, attributes sorted by
//! name with unescaped values, text, element children; whitespace-only text between elements,
//! XML comments, PIs, the declaration and the BOM are dropped). Then the [`RULES`] are applied
//! to BOTH sides, in order: each rule is a canonicalisation for one thing TIA is known to change
//! (learned from real re-exports; evidence in `docs/verified-facts.md`). A rule never removes
//! information that an edit op controls, except the ones that say so.
//!
//! [`compare`] also runs an ablation: a rule is reported as *needed* for a case when the
//! documents are equal with all rules and differ without that rule. The ledger of needed rules
//! per case is the evidence for the rule.

use std::collections::BTreeMap;

use tia_ir::xml::tree::{Element, XmlDocument};

/// A layout-free element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct N {
    pub name: String,
    /// Sorted by name; values unescaped.
    pub attrs: Vec<(String, String)>,
    /// Text content (empty for elements with element children and whitespace-only text).
    pub text: String,
    pub children: Vec<N>,
}

impl N {
    pub fn from_element(e: &Element) -> N {
        let mut attrs: Vec<(String, String)> = e.attrs.iter().map(|a| (a.name.clone(), a.value())).collect();
        attrs.sort();
        let children: Vec<N> = e.elements().map(N::from_element).collect();
        let t = e.text();
        let text = if !children.is_empty() && t.trim().is_empty() {
            String::new()
        } else {
            t
        };
        N {
            name: e.name.clone(),
            attrs,
            text,
            children,
        }
    }

    /// Parses a document (BOM / CRLF tolerated).
    pub fn parse_document(s: &str) -> Result<N, String> {
        let s = s.trim_start_matches('\u{feff}');
        XmlDocument::parse(s)
            .map(|d| N::from_element(&d.root))
            .map_err(|e| e.to_string())
    }

    pub fn attr(&self, k: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    pub fn set_attr(&mut self, k: &str, v: &str) {
        match self.attrs.iter_mut().find(|(n, _)| n == k) {
            Some(a) => a.1 = v.to_owned(),
            None => {
                self.attrs.push((k.to_owned(), v.to_owned()));
                self.attrs.sort();
            }
        }
    }

    pub fn remove_attr(&mut self, k: &str) {
        self.attrs.retain(|(n, _)| n != k);
    }

    pub fn child(&self, name: &str) -> Option<&N> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn child_mut(&mut self, name: &str) -> Option<&mut N> {
        self.children.iter_mut().find(|c| c.name == name)
    }

    pub fn walk(&self, f: &mut dyn FnMut(&N)) {
        f(self);
        for c in &self.children {
            c.walk(f);
        }
    }

    pub fn walk_mut(&mut self, f: &mut dyn FnMut(&mut N)) {
        f(self);
        for c in &mut self.children {
            c.walk_mut(f);
        }
    }

    /// Compact one-line rendering (keys for sorting, diff messages).
    pub fn render(&self) -> String {
        let mut s = format!("<{}", self.name);
        for (k, v) in &self.attrs {
            s.push_str(&format!(" {k}=\"{v}\""));
        }
        if self.children.is_empty() && self.text.is_empty() {
            s.push_str("/>");
            return s;
        }
        s.push('>');
        s.push_str(&self.text);
        for c in &self.children {
            s.push_str(&c.render());
        }
        s.push_str(&format!("</{}>", self.name));
        s
    }
}

/// One normalisation rule.
pub struct Rule {
    pub id: &'static str,
    pub description: &'static str,
    apply: fn(&mut N),
}

impl std::fmt::Debug for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id)
    }
}

/// The rules, in application order.
pub const RULES: &[Rule] = &[
    Rule {
        id: "object-ids",
        description: "document object `ID`s (hex) are renumbered in document order",
        apply: renumber_object_ids,
    },
    Rule {
        id: "flgnet-uids",
        description: "`UId`s inside a `FlgNet` are renumbered (parts in document order from 21, then wires and \
                      their open connectors); `NameCon`/`IdentCon` references follow",
        apply: renumber_flgnet_uids,
    },
    Rule {
        id: "member-default-accessibility",
        description: "a top-level interface member of the Input, Output, InOut, Static or Return section without \
                      `Accessibility` gets `Accessibility=\"Public\"` (TIA fills the default; Temp/Constant members \
                      stay without it)",
        apply: default_accessibility,
    },
];

/// Applies every rule whose id is not in `skip`.
pub fn normalize(n: &mut N, skip: &[&str]) {
    for r in RULES {
        if !skip.contains(&r.id) {
            (r.apply)(n);
        }
    }
}

fn renumber_object_ids(n: &mut N) {
    let mut next = 0u64;
    n.walk_mut(&mut |x| {
        if x.attr("ID").is_some() {
            x.set_attr("ID", &format!("{next:X}"));
            next += 1;
        }
    });
}

fn default_accessibility(n: &mut N) {
    n.walk_mut(&mut |x| {
        if x.name == "Section"
            && matches!(
                x.attr("Name"),
                Some("Input" | "Output" | "InOut" | "Static" | "Return")
            )
        {
            for m in x.children.iter_mut().filter(|m| m.name == "Member") {
                if m.attr("Accessibility").is_none() {
                    m.set_attr("Accessibility", "Public");
                }
            }
        }
    });
}

fn for_each_flgnet(n: &mut N, f: &mut dyn FnMut(&mut N)) {
    if n.name == "FlgNet" {
        f(n);
        return;
    }
    for c in &mut n.children {
        for_each_flgnet(c, f);
    }
}

fn renumber_flgnet_uids(n: &mut N) {
    for_each_flgnet(n, &mut |fl| {
        let mut next = 21u64;
        let mut map: BTreeMap<String, String> = BTreeMap::new();
        if let Some(parts) = fl.child_mut("Parts") {
            parts.walk_mut(&mut |x| {
                if x.name != "Parts"
                    && let Some(u) = x.attr("UId").map(str::to_owned)
                {
                    let new = next.to_string();
                    next += 1;
                    map.insert(u, new.clone());
                    x.set_attr("UId", &new);
                }
            });
        }
        if let Some(ws) = fl.child_mut("Wires") {
            for w in &mut ws.children {
                w.set_attr("UId", &next.to_string());
                next += 1;
                for e in &mut w.children {
                    match e.name.as_str() {
                        "NameCon" | "IdentCon" => {
                            if let Some(new) = e.attr("UId").and_then(|u| map.get(u)).cloned() {
                                e.set_attr("UId", &new);
                            }
                        }
                        _ => {
                            if e.attr("UId").is_some() {
                                e.set_attr("UId", &next.to_string());
                                next += 1;
                            }
                        }
                    }
                }
            }
        }
    });
}

/// Structural differences `a` → `b` (at most `limit`).
pub fn diff(a: &N, b: &N, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    diff_at(a, b, &format!("/{}", label(a)), &mut out, limit);
    out
}

fn label(n: &N) -> String {
    match n.attr("Name").or(n.attr("CompositionName")) {
        Some(v) => format!("{}[{v}]", n.name),
        None => n.name.clone(),
    }
}

fn diff_at(a: &N, b: &N, path: &str, out: &mut Vec<String>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    if a.name != b.name {
        out.push(format!("{path}: element <{}> vs <{}>", a.name, b.name));
        return;
    }
    if a.attrs != b.attrs {
        let ka: BTreeMap<&str, &str> = a.attrs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let kb: BTreeMap<&str, &str> = b.attrs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        for (k, v) in &ka {
            match kb.get(k) {
                None => out.push(format!("{path}/@{k}: \"{v}\" missing in the re-export")),
                Some(w) if w != v => out.push(format!("{path}/@{k}: \"{v}\" vs \"{w}\"")),
                _ => {}
            }
        }
        for (k, w) in &kb {
            if !ka.contains_key(k) {
                out.push(format!("{path}/@{k}: added by TIA: \"{w}\""));
            }
        }
    }
    if a.text != b.text {
        out.push(format!("{path}: text \"{}\" vs \"{}\"", a.text, b.text));
    }
    if a.children.len() != b.children.len() {
        let names = |n: &N| n.children.iter().map(label).collect::<Vec<_>>().join(", ");
        out.push(format!(
            "{path}: {} child element(s) [{}] vs {} [{}]",
            a.children.len(),
            names(a),
            b.children.len(),
            names(b)
        ));
        // Align by label where possible so the inner differences stay readable.
        let mut used = vec![false; b.children.len()];
        for ca in &a.children {
            let la = label(ca);
            if let Some(k) = (0..b.children.len()).find(|&k| !used[k] && label(&b.children[k]) == la) {
                used[k] = true;
                diff_at(ca, &b.children[k], &format!("{path}/{la}"), out, limit);
            }
        }
        return;
    }
    for (i, (ca, cb)) in a.children.iter().zip(&b.children).enumerate() {
        let l = label(ca);
        let same_label = a.children.iter().filter(|c| label(c) == l).count() > 1;
        let p = if same_label {
            format!("{path}/{l}#{i}")
        } else {
            format!("{path}/{l}")
        };
        diff_at(ca, cb, &p, out, limit);
    }
}

/// Result of comparing intent and re-export.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Comparison {
    pub equal: bool,
    /// Differences after all rules (empty when equal).
    pub diffs: Vec<String>,
    /// Rules without which the documents would differ.
    pub rules_needed: Vec<String>,
    /// Differences before any rule (count), for the record.
    pub raw_diff_count: usize,
}

pub const MAX_DIFFS: usize = 50;

fn normalized(n: &N, skip: &[&str]) -> N {
    let mut c = n.clone();
    normalize(&mut c, skip);
    c
}

/// Compares two parsed documents (see the module docs).
pub fn compare(intent: &N, reexport: &N) -> Comparison {
    let all: Vec<&str> = RULES.iter().map(|r| r.id).collect();
    let raw = diff(intent, reexport, 10_000).len();
    let (a, b) = (normalized(intent, &[]), normalized(reexport, &[]));
    if a != b {
        return Comparison {
            equal: false,
            diffs: diff(&a, &b, MAX_DIFFS),
            rules_needed: Vec::new(),
            raw_diff_count: raw,
        };
    }
    let rules_needed = all
        .iter()
        .filter(|id| normalized(intent, &[**id]) != normalized(reexport, &[**id]))
        .map(|s| (*s).to_owned())
        .collect();
    Comparison {
        equal: true,
        diffs: Vec::new(),
        rules_needed,
        raw_diff_count: raw,
    }
}

/// Text form: parses both (`Err` = a parse error message).
pub fn compare_text(intent: &str, reexport: &str) -> Result<Comparison, String> {
    let a = N::parse_document(intent).map_err(|e| format!("intent: {e}"))?;
    let b = N::parse_document(reexport).map_err(|e| format!("re-export: {e}"))?;
    Ok(compare(&a, &b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET: &str = r#"<Document><SW.Blocks.FC ID="0"><AttributeList><AutoNumber>true</AutoNumber><Number>2</Number></AttributeList>
<ObjectList><SW.Blocks.CompileUnit ID="3"><AttributeList><NetworkSource><FlgNet>
<Parts>
  <Access Scope="LocalVariable" UId="21"><Symbol><Component Name="a" /></Symbol></Access>
  <Access Scope="LocalVariable" UId="22"><Symbol><Component Name="q" /></Symbol></Access>
  <Part Name="Contact" UId="23" />
  <Part Name="Coil" UId="24" />
</Parts>
<Wires>
  <Wire UId="25"><Powerrail /><NameCon UId="23" Name="in" /></Wire>
  <Wire UId="26"><IdentCon UId="21" /><NameCon UId="23" Name="operand" /></Wire>
  <Wire UId="27"><NameCon UId="23" Name="out" /><NameCon UId="24" Name="in" /></Wire>
  <Wire UId="28"><IdentCon UId="22" /><NameCon UId="24" Name="operand" /></Wire>
</Wires></FlgNet></NetworkSource></AttributeList></SW.Blocks.CompileUnit></ObjectList></SW.Blocks.FC></Document>"#;

    #[test]
    fn identical_documents_need_no_rule() {
        let c = compare_text(NET, NET).unwrap();
        assert!(c.equal);
        assert!(c.rules_needed.is_empty());
        assert_eq!(c.raw_diff_count, 0);
    }

    #[test]
    fn layout_quotes_and_bom_are_ignored() {
        let other = format!(
            "\u{feff}<?xml version=\"1.0\"?>\r\n{}",
            NET.replace("\n", "\r\n    ")
        );
        assert!(compare_text(NET, &other).unwrap().equal);
    }

    #[test]
    fn renumbered_flgnet_is_equal_and_the_rule_is_reported() {
        // Same graph and order, other UIds (as our ops allocate them: max + 1 from 1).
        let other = NET
            .replace(r#"UId="21""#, r#"UId="1""#)
            .replace(r#"UId="22""#, r#"UId="2""#)
            .replace(r#"UId="23""#, r#"UId="3""#)
            .replace(r#"UId="24""#, r#"UId="5""#);
        let c = compare_text(NET, &other).unwrap();
        assert!(c.equal, "{:?}", c.diffs);
        assert_eq!(c.rules_needed, vec!["flgnet-uids"]);
        // Another order of the parts is NOT normalised (TIA keeps our order).
        let reordered = NET.replace(
            r#"<Part Name="Contact" UId="23" />
  <Part Name="Coil" UId="24" />"#,
            r#"<Part Name="Coil" UId="24" />
  <Part Name="Contact" UId="23" />"#,
        );
        assert!(!compare_text(NET, &reordered).unwrap().equal);
    }

    #[test]
    fn real_differences_are_reported_with_paths() {
        let other = NET.replace(r#"Component Name="q""#, r#"Component Name="r""#);
        let c = compare_text(NET, &other).unwrap();
        assert!(!c.equal);
        assert!(
            c.diffs
                .iter()
                .any(|d| d.contains("@Name") && d.contains("\"q\" vs \"r\"")),
            "{:?}",
            c.diffs
        );
        // A rewired pin is a difference even though UIds are renumbered.
        let rewired = NET.replace(
            r#"<NameCon UId="23" Name="out" /><NameCon UId="24" Name="in" />"#,
            r#"<NameCon UId="23" Name="out" /><NameCon UId="24" Name="en" />"#,
        );
        assert!(!compare_text(NET, &rewired).unwrap().equal);
    }

    #[test]
    fn default_accessibility_only_outside_temp_and_constant() {
        let doc = |acc: &str| {
            format!(
                r#"<Document><SW.Blocks.FC><AttributeList><Interface><Sections>
<Section Name="Input"><Member Name="a" Datatype="Bool"{acc} /></Section>
<Section Name="Temp"><Member Name="t" Datatype="Bool" /></Section>
</Sections></Interface></AttributeList></SW.Blocks.FC></Document>"#
            )
        };
        let c = compare_text(&doc(""), &doc(r#" Accessibility="Public""#)).unwrap();
        assert!(c.equal);
        assert_eq!(c.rules_needed, vec!["member-default-accessibility"]);
        assert!(
            !compare_text(&doc(""), &doc(r#" Accessibility="Private""#))
                .unwrap()
                .equal
        );
        let temp = doc("").replace(
            r#"Name="t" Datatype="Bool""#,
            r#"Name="t" Datatype="Bool" Accessibility="Public""#,
        );
        assert!(
            !compare_text(&doc(""), &temp).unwrap().equal,
            "Temp members get no default"
        );
    }

    #[test]
    fn object_ids_are_renumbered_but_the_block_number_counts() {
        let other = NET.replace(r#"ID="3""#, r#"ID="7""#);
        let c = compare_text(NET, &other).unwrap();
        assert!(c.equal);
        assert_eq!(c.rules_needed, vec!["object-ids"]);
        let renumbered = NET.replace("<Number>2</Number>", "<Number>5</Number>");
        assert!(!compare_text(NET, &renumbered).unwrap().equal);
    }
}
