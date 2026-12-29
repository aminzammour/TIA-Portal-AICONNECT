//! PLC tag tables as SimaticML documents (`Document/SW.Tags.PlcTagTable`, the format of
//! `PlcTagTable.Export` / `PlcTagTableComposition.Import`) and the conflict report of a tag import
//! or bulk create (docs/worker-protocol.md §6.9).
//!
//! The element shapes follow a real V21 export (`tests/golden/project/GP_Tags.xml`): tags are
//! `SW.Tags.PlcTag` (`CompositionName="Tags"`) with `AttributeList/{Name, DataTypeName,
//! LogicalAddress, ExternalAccessible, ExternalVisible, ExternalWritable}` and a `MultilingualText`
//! `Comment` whose `MultilingualTextItem`s carry `Culture` and `Text`; user constants are
//! `SW.Tags.PlcUserConstant` with `Name`, `DataTypeName`, `Value`. The reader only extracts what
//! the conflict report needs; an import always sends the original file to TIA (nothing is
//! re-written, so unknown elements survive).
//!
//! Address arithmetic (areas `I`/`Q`/`M`, also the German mnemonics `E`/`A`; widths from the
//! address letter `B`/`W`/`D`/`L` or a bit address, widened by the data type size where known) is
//! used only for **warnings**: TIA accepts overlapping tag addresses (`%MW0` and `%M0.0` is a
//! common deliberate overlap), so overlaps never block a write.

use std::collections::BTreeMap;

use roxmltree::{Document, Node};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One tag of a tag table document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TableTag {
    pub name: String,
    pub datatype: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Comment per culture (non-empty texts only).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub comments: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writable: Option<bool>,
}

/// One user constant of a tag table document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TableConstant {
    pub name: String,
    pub datatype: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub comments: BTreeMap<String, String>,
}

/// A tag table read from SimaticML.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagTableDoc {
    pub name: String,
    pub tags: Vec<TableTag>,
    pub constants: Vec<TableConstant>,
}

const TABLE_ELEMENT: &str = "SW.Tags.PlcTagTable";
const TAG_ELEMENT: &str = "SW.Tags.PlcTag";
const CONSTANT_ELEMENT: &str = "SW.Tags.PlcUserConstant";

fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
}

fn attr_text(n: Node<'_, '_>, name: &str) -> Option<String> {
    child(n, "AttributeList")
        .and_then(|a| child(a, name))
        .map(|e| e.text().unwrap_or("").to_owned())
}

fn attr_bool(n: Node<'_, '_>, name: &str) -> Option<bool> {
    attr_text(n, name).and_then(|t| match t.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    })
}

fn objects<'a, 'i>(n: Node<'a, 'i>, element: &'a str) -> impl Iterator<Item = Node<'a, 'i>> {
    child(n, "ObjectList")
        .into_iter()
        .flat_map(|o| o.children())
        .filter(move |c| c.is_element() && c.tag_name().name() == element)
}

fn comments(n: Node<'_, '_>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for ml in objects(n, "MultilingualText").filter(|m| m.attribute("CompositionName") == Some("Comment")) {
        for item in objects(ml, "MultilingualTextItem") {
            let culture = attr_text(item, "Culture").unwrap_or_default();
            let text = attr_text(item, "Text").unwrap_or_default();
            if !culture.is_empty() && !text.is_empty() {
                out.insert(culture, text);
            }
        }
    }
    out
}

/// Reads the (first) tag table of a SimaticML document. Errors name what is missing.
pub fn parse_tag_table_xml(text: &str) -> Result<TagTableDoc, String> {
    let text = text.trim_start_matches('\u{feff}');
    let doc = Document::parse(text).map_err(|e| format!("not an XML document: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "Document" {
        return Err(format!(
            "root element is <{}>, expected <Document> (a SimaticML tag table export)",
            root.tag_name().name()
        ));
    }
    let tables: Vec<Node<'_, '_>> = root
        .children()
        .filter(|c| c.is_element() && c.tag_name().name() == TABLE_ELEMENT)
        .collect();
    let table = match tables.as_slice() {
        [t] => *t,
        [] => {
            return Err(format!(
                "the document has no <{TABLE_ELEMENT}> (it is not a tag table export)"
            ));
        }
        _ => {
            return Err(format!(
                "the document has {} tag tables; import one per call",
                tables.len()
            ));
        }
    };
    let name = attr_text(table, "Name")
        .filter(|n| !n.trim().is_empty())
        .ok_or_else(|| format!("<{TABLE_ELEMENT}> has no AttributeList/Name"))?;
    let tags = objects(table, TAG_ELEMENT)
        .map(|t| TableTag {
            name: attr_text(t, "Name").unwrap_or_default(),
            datatype: attr_text(t, "DataTypeName").unwrap_or_default(),
            address: attr_text(t, "LogicalAddress").filter(|a| !a.is_empty()),
            comments: comments(t),
            accessible: attr_bool(t, "ExternalAccessible"),
            visible: attr_bool(t, "ExternalVisible"),
            writable: attr_bool(t, "ExternalWritable"),
        })
        .collect();
    let constants = objects(table, CONSTANT_ELEMENT)
        .map(|c| TableConstant {
            name: attr_text(c, "Name").unwrap_or_default(),
            datatype: attr_text(c, "DataTypeName").unwrap_or_default(),
            value: attr_text(c, "Value").unwrap_or_default(),
            comments: comments(c),
        })
        .collect();
    Ok(TagTableDoc {
        name,
        tags,
        constants,
    })
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            _ => o.push(c),
        }
    }
    o
}

/// Writes a tag table in the shape of a real V21 export (used by the fake worker's
/// `tags.export_table`). `cultures` are the comment items written for every object (TIA writes
/// one item per project language, empty texts as `<Text />`).
pub fn write_tag_table_xml(doc: &TagTableDoc, cultures: &[&str]) -> String {
    let mut id = 0u32;
    let mut next = || {
        let s = format!("{id:X}");
        id += 1;
        s
    };
    let mut o = String::new();
    o.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<Document>\n  <Engineering version=\"V21\" />\n");
    o.push_str(&format!("  <{TABLE_ELEMENT} ID=\"{}\">\n", next()));
    o.push_str(&format!(
        "    <AttributeList>\n      <Name>{}</Name>\n    </AttributeList>\n    <ObjectList>\n",
        esc(&doc.name)
    ));
    let comment = |o: &mut String, next: &mut dyn FnMut() -> String, texts: &BTreeMap<String, String>| {
        o.push_str("        <ObjectList>\n");
        o.push_str(&format!(
            "          <MultilingualText ID=\"{}\" CompositionName=\"Comment\">\n            <ObjectList>\n",
            next()
        ));
        for c in cultures {
            let text = texts.get(*c).map(String::as_str).unwrap_or("");
            let text = if text.is_empty() {
                "<Text />".to_owned()
            } else {
                format!("<Text>{}</Text>", esc(text))
            };
            o.push_str(&format!(
                "              <MultilingualTextItem ID=\"{}\" CompositionName=\"Items\">\n                <AttributeList>\n                  <Culture>{c}</Culture>\n                  {text}\n                </AttributeList>\n              </MultilingualTextItem>\n",
                next()
            ));
        }
        o.push_str("            </ObjectList>\n          </MultilingualText>\n        </ObjectList>\n");
    };
    for t in &doc.tags {
        o.push_str(&format!(
            "      <{TAG_ELEMENT} ID=\"{}\" CompositionName=\"Tags\">\n        <AttributeList>\n",
            next()
        ));
        o.push_str(&format!(
            "          <DataTypeName>{}</DataTypeName>\n",
            esc(&t.datatype)
        ));
        for (k, v) in [
            ("ExternalAccessible", t.accessible),
            ("ExternalVisible", t.visible),
            ("ExternalWritable", t.writable),
        ] {
            o.push_str(&format!("          <{k}>{}</{k}>\n", v.unwrap_or(true)));
        }
        o.push_str(&format!(
            "          <LogicalAddress>{}</LogicalAddress>\n",
            esc(t.address.as_deref().unwrap_or(""))
        ));
        o.push_str(&format!(
            "          <Name>{}</Name>\n        </AttributeList>\n",
            esc(&t.name)
        ));
        comment(&mut o, &mut next, &t.comments);
        o.push_str(&format!("      </{TAG_ELEMENT}>\n"));
    }
    for c in &doc.constants {
        o.push_str(&format!(
            "      <{CONSTANT_ELEMENT} ID=\"{}\" CompositionName=\"UserConstants\">\n        <AttributeList>\n",
            next()
        ));
        o.push_str(&format!(
            "          <DataTypeName>{}</DataTypeName>\n          <Name>{}</Name>\n          <Value>{}</Value>\n        </AttributeList>\n",
            esc(&c.datatype),
            esc(&c.name),
            esc(&c.value)
        ));
        comment(&mut o, &mut next, &c.comments);
        o.push_str(&format!("      </{CONSTANT_ELEMENT}>\n"));
    }
    o.push_str(&format!("    </ObjectList>\n  </{TABLE_ELEMENT}>\n</Document>\n"));
    o
}

// ---------------------------------------------------------------------------------------------
// Addresses

/// Memory area of a logical address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Area {
    Input,
    Output,
    Memory,
}

/// Bit range `[start, start + bits)` of a logical address in its area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddrRange {
    pub area: Area,
    pub start_bit: u64,
    pub bits: u64,
}

impl AddrRange {
    pub fn overlaps(&self, o: &AddrRange) -> bool {
        self.area == o.area
            && self.start_bit < o.start_bit + o.bits
            && o.start_bit < self.start_bit + self.bits
    }
}

/// Size in bits of an elementary data type, when known.
pub fn datatype_bits(datatype: &str) -> Option<u64> {
    let t = datatype.trim().to_ascii_lowercase();
    Some(match t.as_str() {
        "bool" => 1,
        "byte" | "sint" | "usint" | "char" => 8,
        "word" | "int" | "uint" | "wchar" | "s5time" | "date" => 16,
        "dword" | "dint" | "udint" | "real" | "time" | "time_of_day" | "tod" => 32,
        "lword" | "lint" | "ulint" | "lreal" | "ltime" | "ltime_of_day" | "ltod" | "ldt"
        | "date_and_time" | "dt" => 64,
        _ => return None,
    })
}

/// Parses `%I0.0`, `%IB1`, `%QW4`, `%MD10`, `%ML8` (also `E`/`A`, without `%`, case-insensitive).
/// The width is the address letter's (a bit address: 1), widened to the data type size if larger.
/// None for anything else (peripheral, DB or symbolic addresses): such tags are not compared.
pub fn parse_logical_address(address: &str, datatype: &str) -> Option<AddrRange> {
    let s = address.trim();
    let s = s.strip_prefix('%').unwrap_or(s).to_ascii_uppercase();
    let mut chars = s.chars();
    let area = match chars.next()? {
        'I' | 'E' => Area::Input,
        'Q' | 'A' => Area::Output,
        'M' => Area::Memory,
        _ => return None,
    };
    let rest: &str = chars.as_str();
    let (letter_bits, num) = match rest.chars().next()? {
        'B' => (8, &rest[1..]),
        'W' => (16, &rest[1..]),
        'D' => (32, &rest[1..]),
        'L' => (64, &rest[1..]),
        'X' => (1, &rest[1..]),
        c if c.is_ascii_digit() => (1, rest),
        _ => return None,
    };
    let (byte, bit) = match num.split_once('.') {
        Some((b, x)) if letter_bits == 1 => (b.parse::<u64>().ok()?, x.parse::<u64>().ok()?),
        None if letter_bits > 1 => (num.parse::<u64>().ok()?, 0),
        _ => return None,
    };
    if bit > 7 {
        return None;
    }
    let bits = datatype_bits(datatype).map_or(letter_bits, |b| b.max(letter_bits));
    Some(AddrRange {
        area,
        start_bit: byte * 8 + bit,
        bits,
    })
}

// ---------------------------------------------------------------------------------------------
// Conflict report

/// A tag as the conflict check sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRef {
    /// Where it lives (tag table path), for messages.
    pub table: String,
    pub name: String,
    pub datatype: String,
    pub address: Option<String>,
}

/// Kind of a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// The same name twice in the request (error).
    DuplicateName,
    /// A tag or constant of that name exists in another table of the PLC (error: names are unique per PLC).
    NameExists,
    /// The same address range as another tag (warning).
    DuplicateAddress,
    /// An address range that overlaps another tag's (warning).
    AddressOverlap,
}

/// One conflict of a planned tag write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagConflict {
    pub kind: ConflictKind,
    /// `error` (nothing is written) or `warning`.
    pub severity: String,
    /// The new tag.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// The other tag: `<table path>/<name>` (existing) or the name (in the request).
    pub other: String,
    pub message: String,
}

impl TagConflict {
    pub fn is_error(&self) -> bool {
        self.severity == "error"
    }
}

/// Conflicts of `new` tags against each other and against `existing` tags of the PLC (names
/// case-insensitive as TIA). `replaced_table`: the table an import replaces (its tags are not
/// compared). Sorted by name, then kind, then other.
pub fn tag_conflicts(new: &[TagRef], existing: &[TagRef], replaced_table: Option<&str>) -> Vec<TagConflict> {
    let existing: Vec<&TagRef> = existing
        .iter()
        .filter(|e| replaced_table.is_none_or(|t| e.table != t))
        .collect();
    let mut out = Vec::new();
    let mut seen: BTreeMap<String, &TagRef> = BTreeMap::new();
    for t in new {
        let key = t.name.to_lowercase();
        if let Some(first) = seen.get(&key) {
            out.push(TagConflict {
                kind: ConflictKind::DuplicateName,
                severity: "error".into(),
                name: t.name.clone(),
                address: None,
                other: first.name.clone(),
                message: format!("`{}` appears more than once in the request", t.name),
            });
            continue;
        }
        seen.insert(key.clone(), t);
        if let Some(e) = existing.iter().find(|e| e.name.to_lowercase() == key) {
            out.push(TagConflict {
                kind: ConflictKind::NameExists,
                severity: "error".into(),
                name: t.name.clone(),
                address: None,
                other: format!("{}/{}", e.table, e.name),
                message: format!(
                    "a tag or constant `{}` already exists in `{}` (names are unique per PLC)",
                    e.name, e.table
                ),
            });
        }
    }
    // Addresses: each new tag against existing tags and the new tags before it.
    let ranged = |t: &TagRef| {
        t.address
            .as_deref()
            .and_then(|a| parse_logical_address(a, &t.datatype))
    };
    for (i, t) in new.iter().enumerate() {
        let Some(r) = ranged(t) else { continue };
        let earlier = new[..i].iter().map(|o| (o, o.name.clone()));
        let olds = existing.iter().map(|o| (*o, format!("{}/{}", o.table, o.name)));
        for (o, label) in earlier.chain(olds) {
            if o.name.eq_ignore_ascii_case(&t.name) {
                continue;
            }
            let Some(or) = ranged(o) else { continue };
            if !r.overlaps(&or) {
                continue;
            }
            let same = r == or;
            out.push(TagConflict {
                kind: if same {
                    ConflictKind::DuplicateAddress
                } else {
                    ConflictKind::AddressOverlap
                },
                severity: "warning".into(),
                name: t.name.clone(),
                address: t.address.clone(),
                other: label,
                message: format!(
                    "`{}` ({}) {} `{}` ({})",
                    t.name,
                    t.address.as_deref().unwrap_or(""),
                    if same {
                        "has the same address as"
                    } else {
                        "overlaps"
                    },
                    o.name,
                    o.address.as_deref().unwrap_or("")
                ),
            });
        }
    }
    out.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then((a.kind as u8).cmp(&(b.kind as u8)))
            .then(a.other.cmp(&b.other))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN: &str = include_str!("../../../tests/golden/project/GP_Tags.xml");

    #[test]
    fn reads_the_real_export() {
        let t = parse_tag_table_xml(GOLDEN).unwrap();
        assert_eq!(t.name, "GP_Tags");
        let names: Vec<&str> = t.tags.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["GP_Start", "GP_Stop", "GP_Ok"]);
        assert_eq!(t.tags[0].datatype, "Bool");
        assert_eq!(t.tags[0].address.as_deref(), Some("%I0.0"));
        assert_eq!(t.tags[2].address.as_deref(), Some("%M10.0"));
        assert_eq!(t.tags[0].accessible, Some(true));
        assert!(t.tags[0].comments.is_empty(), "empty <Text /> is no comment");
        assert_eq!(t.constants.len(), 1);
        assert_eq!(t.constants[0].name, "GP_MaxSpeed");
        assert_eq!(t.constants[0].value, "1500");
    }

    #[test]
    fn a_leading_bom_is_accepted() {
        // PlcTagTable.Export writes UTF-8 with a BOM; read_to_string keeps it.
        let t = parse_tag_table_xml(&format!("\u{feff}{GOLDEN}")).unwrap();
        assert_eq!(t.name, "GP_Tags");
    }

    #[test]
    fn write_then_read_round_trips() {
        let mut doc = parse_tag_table_xml(GOLDEN).unwrap();
        doc.tags[1]
            .comments
            .insert("en-US".into(), "Stop <button> & \"lamp\"".into());
        doc.tags[1].comments.insert("de-DE".into(), "Halt".into());
        let xml = write_tag_table_xml(&doc, &["de-DE", "en-US"]);
        assert_eq!(parse_tag_table_xml(&xml).unwrap(), doc);
    }

    #[test]
    fn rejects_other_documents() {
        assert!(
            parse_tag_table_xml("<x/>")
                .unwrap_err()
                .contains("expected <Document>")
        );
        let block = "<Document><SW.Blocks.FC ID=\"0\"/></Document>";
        assert!(
            parse_tag_table_xml(block)
                .unwrap_err()
                .contains("no <SW.Tags.PlcTagTable>")
        );
        assert!(parse_tag_table_xml("not xml").is_err());
    }

    #[test]
    fn addresses() {
        let r = |a: &str, t: &str| parse_logical_address(a, t);
        assert_eq!(
            r("%I0.0", "Bool"),
            Some(AddrRange {
                area: Area::Input,
                start_bit: 0,
                bits: 1
            })
        );
        assert_eq!(r("%MW10", "Int").unwrap().start_bit, 80);
        assert_eq!(r("%MW10", "Int").unwrap().bits, 16);
        assert_eq!(r("%QD4", "Real").unwrap().area, Area::Output);
        assert_eq!(r("%E1.7", "Bool").unwrap().start_bit, 15);
        assert_eq!(r("%MB0", "LReal").unwrap().bits, 64, "widened by the data type");
        assert_eq!(
            r("%MD0", "Struct_X").unwrap().bits,
            32,
            "unknown type: the letter"
        );
        for bad in ["%I0.8", "%DB1.DBX0.0", "Motor", "%IW1.0", "%M0", ""] {
            assert!(r(bad, "Bool").is_none(), "{bad}");
        }
        assert!(r("%MW0", "Int").unwrap().overlaps(&r("%M1.7", "Bool").unwrap()));
        assert!(!r("%MW0", "Int").unwrap().overlaps(&r("%M2.0", "Bool").unwrap()));
        assert!(!r("%IW0", "Int").unwrap().overlaps(&r("%QW0", "Int").unwrap()));
    }

    fn tr(table: &str, name: &str, dt: &str, a: Option<&str>) -> TagRef {
        TagRef {
            table: table.into(),
            name: name.into(),
            datatype: dt.into(),
            address: a.map(str::to_owned),
        }
    }

    #[test]
    fn conflicts_report_names_as_errors_and_addresses_as_warnings() {
        let existing = [
            tr("P/PLC tags/A", "Start", "Bool", Some("%I0.0")),
            tr("P/PLC tags/A", "Word", "Word", Some("%MW10")),
            tr("P/PLC tags/B", "Old", "Bool", Some("%Q0.0")),
        ];
        let new = [
            tr("", "start", "Bool", Some("%I1.0")),
            tr("", "N1", "Bool", Some("%M11.0")),
            tr("", "N2", "Bool", Some("%I0.0")),
            tr("", "N2", "Bool", None),
            tr("", "N3", "Bool", Some("%Q0.0")),
        ];
        let c = tag_conflicts(&new, &existing, None);
        let brief: Vec<(&str, ConflictKind, &str)> = c
            .iter()
            .map(|x| (x.name.as_str(), x.kind, x.other.as_str()))
            .collect();
        assert_eq!(
            brief,
            [
                ("N1", ConflictKind::AddressOverlap, "P/PLC tags/A/Word"),
                ("N2", ConflictKind::DuplicateName, "N2"),
                ("N2", ConflictKind::DuplicateAddress, "P/PLC tags/A/Start"),
                ("N3", ConflictKind::DuplicateAddress, "P/PLC tags/B/Old"),
                ("start", ConflictKind::NameExists, "P/PLC tags/A/Start"),
            ]
        );
        assert!(c.iter().filter(|x| x.is_error()).count() == 2);
        // An import that replaces table B does not conflict with B's tags.
        let c = tag_conflicts(&new[4..], &existing, Some("P/PLC tags/B"));
        assert!(c.is_empty(), "{c:?}");
    }
}
