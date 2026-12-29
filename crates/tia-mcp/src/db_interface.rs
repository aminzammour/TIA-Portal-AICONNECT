//! `tia_db(action=read_interface)`: the complete interface tree of a DB (field report: the worker's
//! `blocks.get_interface` returns the first level only).
//!
//! Design: the tree is built in Rust from the block's SimaticML export, parsed by the lossless IR
//! (`tia_ir::xml`), not by the worker. The worker already exported SimaticML to read the first level
//! (Worker.V21 `SimaticMlInterface`); one `blocks.export` call gives everything TIA writes for the
//! interface: nested `Struct` members, the members of PLC data types and multi-instances (TIA puts
//! them below the member as `Sections/Section`), array `Subelement` start values, comments, retain,
//! accessibility and the HMI / OPC UA attributes. The worker stays thin (Openness call only) and the
//! parsing is unit-tested without TIA on real exports (tests/golden). A document that is not
//! SimaticML (the fake worker's text exports) falls back to the worker's first level, flagged
//! `complete: false`.

use serde_json::{Map, Value, json};
use tia_ir::xml::SimaticDocument;
use tia_ir::xml::model::{BlockModel, LangText, Member, Section};
use tia_protocol::methods::rpc;
use tia_protocol::{ErrorCode, ExportFormat, ObjectPath, PathParams};
use tia_supervisor::WorkerConnection;

use crate::core::{Core, rpc_call, to_value};
use crate::respond::{ToolError, ToolOutput, ToolResult};

/// Default / maximum levels of nested members.
pub(crate) const DEFAULT_DEPTH: u32 = 8;
pub(crate) const MAX_DEPTH: u32 = 32;
/// Default / maximum members in one result.
pub(crate) const DEFAULT_MAX_MEMBERS: u32 = 1000;
pub(crate) const MAX_MEMBERS: u32 = 10_000;
/// Array element start values (`Subelement`) listed per member.
const MAX_ELEMENTS: usize = 256;
/// Paths listed in `omitted_at`.
const MAX_OMITTED_PATHS: usize = 20;

/// Limits of one tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeOpts {
    pub depth: u32,
    pub max_members: usize,
    /// Dotted member path of the subtree to return.
    pub member: Option<String>,
}

impl TreeOpts {
    pub(crate) fn new(
        depth: Option<u32>,
        max_members: Option<u32>,
        member: Option<String>,
    ) -> Result<Self, ToolError> {
        let depth = depth.unwrap_or(DEFAULT_DEPTH);
        if !(1..=MAX_DEPTH).contains(&depth) {
            return Err(ToolError::validation(format!("depth must be 1..={MAX_DEPTH}")));
        }
        let max = max_members.unwrap_or(DEFAULT_MAX_MEMBERS);
        if !(1..=MAX_MEMBERS).contains(&max) {
            return Err(ToolError::validation(format!(
                "max_members must be 1..={MAX_MEMBERS}"
            )));
        }
        let member = member.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty());
        Ok(TreeOpts {
            depth,
            max_members: max as usize,
            member,
        })
    }
}

#[derive(Default)]
struct Budget {
    left: usize,
    returned: usize,
    truncated: bool,
    omitted_at: Vec<String>,
    omitted_paths_more: usize,
}

impl Budget {
    fn omit(&mut self, path: &str) {
        self.truncated = true;
        if self.omitted_at.len() < MAX_OMITTED_PATHS {
            self.omitted_at.push(path.to_owned());
        } else {
            self.omitted_paths_more += 1;
        }
    }
}

/// Nested members of `m`: struct members, or the members of the sections TIA writes below a PLC data
/// type / multi-instance member. `None` when there are no nested sections with a real name.
fn children(m: &Member) -> (Vec<&Member>, Vec<&Section>) {
    let named: Vec<&Section> = m.sections.iter().filter(|s| s.name != "None").collect();
    if !named.is_empty() {
        return (m.members.iter().collect(), named);
    }
    let mut v: Vec<&Member> = m.members.iter().collect();
    v.extend(m.sections.iter().flat_map(|s| s.members.iter()));
    (v, Vec::new())
}

fn count(m: &Member) -> usize {
    let (kids, secs) = children(m);
    1 + kids.iter().map(|k| count(k)).sum::<usize>()
        + secs
            .iter()
            .flat_map(|s| s.members.iter())
            .map(count)
            .sum::<usize>()
}

/// `"Name"` -> `Name` (a PLC data type or FB reference).
fn quoted(t: &str) -> Option<&str> {
    let t = t.trim();
    (t.len() >= 2 && t.starts_with('"') && t.ends_with('"')).then(|| &t[1..t.len() - 1])
}

/// `Array[0..3, 1..2] of "T"` -> (`["0..3", "1..2"]`, `"T"`).
pub(crate) fn parse_array(datatype: &str) -> Option<(Vec<String>, String)> {
    let t = datatype.trim();
    if !t.to_ascii_lowercase().starts_with("array[") {
        return None;
    }
    let close = t.find(']')?;
    let bounds = t[6..close]
        .split(',')
        .map(|b| b.trim().to_owned())
        .filter(|b| !b.is_empty())
        .collect();
    let rest = t[close + 1..].trim_start();
    let elem = rest
        .strip_prefix("of ")
        .or_else(|| rest.strip_prefix("OF "))
        .unwrap_or(rest)
        .trim()
        .to_owned();
    Some((bounds, elem))
}

fn texts(c: &[LangText]) -> (Option<String>, Option<Map<String, Value>>) {
    let non_empty: Vec<&LangText> = c.iter().filter(|t| !t.text.is_empty()).collect();
    let first = non_empty.first().map(|t| t.text.clone());
    let all = (non_empty.len() > 1).then(|| {
        non_empty
            .iter()
            .map(|t| (t.culture.clone(), json!(t.text)))
            .collect()
    });
    (first, all)
}

fn as_bool(v: &str) -> Value {
    match v.trim() {
        "true" => json!(true),
        "false" => json!(false),
        other => json!(other),
    }
}

/// One member as JSON (without children).
fn member_fields(m: &Member, path: &str) -> Map<String, Value> {
    let mut o = Map::new();
    o.insert("name".into(), json!(m.name));
    o.insert("path".into(), json!(path));
    o.insert("datatype".into(), json!(m.datatype));
    if let Some((bounds, elem)) = parse_array(&m.datatype) {
        o.insert("array".into(), json!({"bounds": bounds, "element_type": elem}));
        if let Some(u) = quoted(&elem) {
            o.insert("udt".into(), json!(u));
        }
    } else if let Some(u) = quoted(&m.datatype) {
        o.insert("udt".into(), json!(u));
    }
    if let Some(sv) = &m.start_value {
        o.insert("start_value".into(), json!(sv.value));
        if let Some(c) = &sv.constant_name {
            o.insert("start_value_constant".into(), json!(c));
        }
    }
    let (comment, comments) = texts(&m.comment);
    if let Some(c) = comment {
        o.insert("comment".into(), json!(c));
    }
    if let Some(all) = comments {
        o.insert("comments".into(), Value::Object(all));
    }
    match m.remanence.as_deref() {
        Some("Retain") => {
            o.insert("retain".into(), json!(true));
        }
        Some("NonRetain") => {
            o.insert("retain".into(), json!(false));
        }
        Some(other) => {
            o.insert("remanence".into(), json!(other));
        }
        None => {}
    }
    if let Some(a) = &m.accessibility {
        o.insert("accessibility".into(), json!(a));
    }
    if let Some(v) = &m.version {
        o.insert("version".into(), json!(v));
    }
    if m.informative {
        o.insert("informative".into(), json!(true));
    }
    let mut other = Map::new();
    for a in &m.attributes {
        let key = match a.name.as_str() {
            "ExternalAccessible" => "accessible_from_hmi",
            "ExternalVisible" => "visible_in_hmi",
            "ExternalWritable" => "writable_from_hmi",
            "SetPoint" => "setpoint",
            _ => {
                other.insert(a.name.clone(), as_bool(&a.value));
                continue;
            }
        };
        o.insert(key.into(), as_bool(&a.value));
    }
    if !other.is_empty() {
        o.insert("attributes".into(), Value::Object(other));
    }
    if !m.other_attrs.is_empty() {
        let x: Map<String, Value> = m
            .other_attrs
            .iter()
            .map(|a| (a.name.clone(), json!(a.value)))
            .collect();
        o.insert("xml_attributes".into(), Value::Object(x));
    }
    if !m.subelements.is_empty() {
        let elems: Vec<Value> = m
            .subelements
            .iter()
            .take(MAX_ELEMENTS)
            .map(|s| {
                let mut e = Map::new();
                e.insert("index".into(), json!(s.path.clone().unwrap_or_default()));
                if let Some(sv) = &s.start_value {
                    e.insert("start_value".into(), json!(sv.value));
                    if let Some(c) = &sv.constant_name {
                        e.insert("start_value_constant".into(), json!(c));
                    }
                }
                if let (Some(c), _) = texts(&s.comment) {
                    e.insert("comment".into(), json!(c));
                }
                Value::Object(e)
            })
            .collect();
        o.insert("elements".into(), json!(elems));
        if m.subelements.len() > MAX_ELEMENTS {
            o.insert(
                "elements_omitted".into(),
                json!(m.subelements.len() - MAX_ELEMENTS),
            );
        }
    }
    o
}

fn members_json(
    ms: &[&Member],
    prefix: &str,
    level: u32,
    opts: &TreeOpts,
    b: &mut Budget,
) -> (Vec<Value>, usize) {
    let mut out = Vec::new();
    let mut omitted = 0;
    for m in ms {
        if b.left == 0 {
            omitted += 1;
            continue;
        }
        let path = if prefix.is_empty() {
            m.name.clone()
        } else {
            format!("{prefix}.{}", m.name)
        };
        out.push(node(m, &path, level, opts, b));
    }
    (out, omitted)
}

fn node(m: &Member, path: &str, level: u32, opts: &TreeOpts, b: &mut Budget) -> Value {
    b.left -= 1;
    b.returned += 1;
    let mut o = member_fields(m, path);
    let (kids, secs) = children(m);
    let n_children = kids.len() + secs.iter().map(|s| s.members.len()).sum::<usize>();
    if n_children == 0 {
        if quoted(&m.datatype).is_some()
            || parse_array(&m.datatype).is_some_and(|(_, e)| quoted(&e).is_some())
        {
            // TIA writes the members of a PLC data type below the member; none here.
            o.insert("expanded".into(), json!(false));
        }
        return Value::Object(o);
    }
    if level >= opts.depth {
        o.insert("members_omitted".into(), json!(n_children));
        b.omit(path);
        return Value::Object(o);
    }
    let (members, mut omitted) = members_json(&kids, path, level + 1, opts, b);
    if !members.is_empty() || secs.is_empty() {
        o.insert("members".into(), json!(members));
    }
    if !secs.is_empty() {
        let mut sv = Vec::new();
        for s in &secs {
            let refs: Vec<&Member> = s.members.iter().collect();
            let (ms, om) = members_json(&refs, path, level + 1, opts, b);
            omitted += om;
            sv.push(json!({"name": s.name, "members": ms}));
        }
        o.insert("sections".into(), json!(sv));
    }
    if omitted > 0 {
        o.insert("members_omitted".into(), json!(omitted));
        b.omit(path);
    }
    Value::Object(o)
}

/// Find the member at dotted `path` (top-level names in any section).
fn find_member<'a>(model: &'a BlockModel, path: &str) -> Result<&'a Member, ToolError> {
    let mut segs = path.split('.');
    let first = segs.next().unwrap_or_default();
    let top: Vec<&Member> = model.interface.iter().flat_map(|s| s.members.iter()).collect();
    let mut cur = *top.iter().find(|m| m.name == first).ok_or_else(|| {
        let names: Vec<&str> = top
            .iter()
            .take(MAX_OMITTED_PATHS)
            .map(|m| m.name.as_str())
            .collect();
        ToolError::new(
            ErrorCode::NotFound,
            format!("no member `{first}` in the interface"),
        )
        .with_hint(format!("top-level members: {}", names.join(", ")))
    })?;
    let mut so_far = first.to_owned();
    for seg in segs {
        let (kids, secs) = children(cur);
        let all: Vec<&Member> = kids
            .into_iter()
            .chain(secs.iter().flat_map(|s| s.members.iter()))
            .collect();
        cur = all.iter().find(|m| m.name == seg).copied().ok_or_else(|| {
            let names: Vec<&str> = all
                .iter()
                .take(MAX_OMITTED_PATHS)
                .map(|m| m.name.as_str())
                .collect();
            ToolError::new(ErrorCode::NotFound, format!("no member `{seg}` below `{so_far}`")).with_hint(
                if names.is_empty() {
                    format!("`{so_far}` has no nested members")
                } else {
                    format!("members of `{so_far}`: {}", names.join(", "))
                },
            )
        })?;
        so_far = format!("{so_far}.{seg}");
    }
    Ok(cur)
}

/// The interface tree of `model` within `opts`.
pub(crate) fn interface_tree(model: &BlockModel, opts: &TreeOpts) -> Result<Value, ToolError> {
    let mut b = Budget {
        left: opts.max_members,
        ..Budget::default()
    };
    let mut out = Map::new();
    out.insert("source".into(), json!("simaticml"));
    out.insert("complete".into(), json!(true));
    if let Some(n) = &model.name {
        out.insert("name".into(), json!(n));
    }
    if let Some(n) = &model.number {
        out.insert("number".into(), json!(n));
    }
    out.insert(
        "block_type".into(),
        json!(model.element.rsplit('.').next().unwrap_or(&model.element)),
    );
    for a in &model.attributes {
        if matches!(a.name.as_str(), "InstanceOfName" | "MemoryLayout") {
            out.insert(
                if a.name == "InstanceOfName" {
                    "instance_of"
                } else {
                    "memory_layout"
                }
                .into(),
                json!(a.value),
            );
        }
    }
    let total;
    if let Some(path) = &opts.member {
        let m = find_member(model, path)?;
        total = count(m);
        let v = node(m, path, 1, opts, &mut b);
        out.insert("member".into(), v);
    } else {
        total = model
            .interface
            .iter()
            .flat_map(|s| s.members.iter())
            .map(count)
            .sum();
        let mut sections = Vec::new();
        for s in &model.interface {
            let refs: Vec<&Member> = s.members.iter().collect();
            let (ms, omitted) = members_json(&refs, "", 1, opts, &mut b);
            let mut so = Map::new();
            so.insert("name".into(), json!(s.name));
            so.insert("members".into(), json!(ms));
            if omitted > 0 {
                so.insert("members_omitted".into(), json!(omitted));
                b.omit(&s.name);
            }
            sections.push(Value::Object(so));
        }
        out.insert("sections".into(), json!(sections));
    }
    out.insert("member_count".into(), json!(total));
    out.insert("returned".into(), json!(b.returned));
    out.insert("depth".into(), json!(opts.depth));
    out.insert("max_members".into(), json!(opts.max_members));
    out.insert("truncated".into(), json!(b.truncated));
    if b.truncated {
        out.insert("omitted_at".into(), json!(b.omitted_at));
        if b.omitted_paths_more > 0 {
            out.insert("omitted_at_more".into(), json!(b.omitted_paths_more));
        }
    }
    Ok(Value::Object(out))
}

impl Core {
    /// `tia_db(action=read_interface)`: export SimaticML, build the tree; the worker's first level
    /// when the export is not SimaticML.
    pub(crate) async fn db_read_interface(
        &self,
        w: &dyn WorkerConnection,
        path: ObjectPath,
        member: Option<String>,
        depth: Option<u32>,
        max_members: Option<u32>,
    ) -> ToolResult {
        let opts = TreeOpts::new(depth, max_members, member)?;
        let (xml, _) = self.export_text(w, &path, ExportFormat::Xml).await?;
        let doc = match SimaticDocument::parse(&xml) {
            Ok(d) => d,
            Err(e) => {
                let r = rpc_call::<rpc::BlocksGetInterface>(w, &PathParams { path: path.clone() }).await?;
                let mut v = to_value(&r);
                v["path"] = json!(path);
                v["source"] = json!("openness_interface");
                v["complete"] = json!(false);
                return Ok(ToolOutput::new(v).warn(
                    "INTERFACE_FIRST_LEVEL",
                    format!(
                        "the export is not SimaticML ({}): only the first level of the interface, from the worker",
                        e.message
                    ),
                ));
            }
        };
        let model = doc.model();
        let mut v = interface_tree(&model, &opts)?;
        v["path"] = json!(path);
        // Instance DBs: the FB they belong to (SimaticML `InstanceOfName`, ADR-0025).
        if let Some(a) = model
            .attributes
            .iter()
            .find(|a| a.name == "InstanceOfName" && !a.value.is_empty())
        {
            v["instance_of"] = json!(a.value);
        }
        let truncated = v["truncated"].as_bool().unwrap_or(false);
        let mut out = ToolOutput::new(v);
        if truncated {
            out = out.hint(
                "read an omitted subtree with member=\"<path>\" (see omitted_at), or raise depth / max_members",
            );
        }
        Ok(out.hint(
            "a member without start_value starts with its data type's default (for PLC data type members: the type's \
             default)",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden(name: &str) -> BlockModel {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/golden")
            .join(name);
        let text = std::fs::read_to_string(&p).unwrap();
        SimaticDocument::parse(&text).unwrap().model()
    }

    fn opts() -> TreeOpts {
        TreeOpts::new(None, None, None).unwrap()
    }

    /// A real V21 export (tests/golden/project/DB_Plant.xml): the members of the PLC data type
    /// member come from its nested section, start values and HMI flags are read.
    #[test]
    fn real_db_with_udt_member() {
        let m = golden("project/DB_Plant.xml");
        let t = interface_tree(&m, &opts()).unwrap();
        assert_eq!(t["block_type"], "GlobalDB");
        assert_eq!(t["member_count"], 4);
        assert_eq!(t["truncated"], false);
        let s = &t["sections"][0];
        assert_eq!(s["name"], "Static");
        let valve = &s["members"][0];
        assert_eq!(valve["name"], "Valve");
        assert_eq!(valve["udt"], "UDT_Valve");
        assert_eq!(valve["retain"], false);
        assert_eq!(valve["accessible_from_hmi"], true);
        assert_eq!(valve["setpoint"], true);
        assert_eq!(valve["members"][0]["name"], "Position");
        assert_eq!(valve["members"][0]["path"], "Valve.Position");
        assert_eq!(valve["members"][1]["datatype"], "Bool");
        let count = &s["members"][1];
        assert_eq!(count["start_value"], "3");
        assert_eq!(count["setpoint"], false);
    }

    /// The real V21 export written by t3-data (tests/golden/views/DB_Tree.xml, run
    /// 20261209-104252-fld4c6): retain + comment, nested Struct, Bool start value `TRUE` as TIA
    /// writes it, array element start values, the members of a PLC data type member.
    #[test]
    fn real_db_with_nested_struct_array_and_udt() {
        let m = golden("views/DB_Tree.xml");
        let t = interface_tree(&m, &opts()).unwrap();
        assert_eq!(t["member_count"], 10, "{t}");
        assert_eq!(t["truncated"], false);
        let ms = &t["sections"][0]["members"];
        assert_eq!(ms[0]["name"], "Kept");
        assert_eq!(ms[0]["retain"], true);
        assert_eq!(ms[0]["comment"], "kept value");
        assert_eq!(ms[0]["start_value"], "4");
        assert_eq!(ms[1]["comment"], "outer struct");
        assert_eq!(ms[1]["retain"], false);
        assert_eq!(ms[1]["members"][1]["members"][0]["path"], "S.Inner.B");
        assert_eq!(ms[1]["members"][1]["members"][0]["start_value"], "TRUE");
        assert_eq!(ms[2]["array"]["bounds"], json!(["0..2"]));
        assert_eq!(ms[2]["elements"][1], json!({"index": "1", "start_value": "7"}));
        assert_eq!(ms[3]["udt"], "T3D_Udt");
        let udt: Vec<&str> = ms[3]["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["path"].as_str().unwrap())
            .collect();
        assert_eq!(udt, ["U.A", "U.B", "U.C"]);
    }

    /// A real export with Struct and Array members (tests/golden/ir/09_add_members.xml).
    #[test]
    fn real_export_with_struct_and_array_members() {
        let m = golden("ir/09_add_members.xml");
        let t = interface_tree(&m, &opts()).unwrap();
        let all = t.to_string();
        assert!(t["member_count"].as_u64().unwrap() >= 1, "{all}");
        // Every member carries its dotted path; nested members appear below their parent.
        fn walk(v: &Value, depth: usize, max: &mut usize) {
            if let Some(ms) = v.get("members").and_then(Value::as_array) {
                for m in ms {
                    assert!(m["path"].is_string());
                    *max = (*max).max(depth);
                    walk(m, depth + 1, max);
                }
            }
        }
        let mut max = 0;
        for s in t["sections"].as_array().unwrap() {
            walk(s, 1, &mut max);
        }
        if all.contains("\"Struct\"") {
            assert!(max >= 2, "a Struct member has nested members: {all}");
        }
    }

    const NESTED: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Document>
  <Engineering version="V21" />
  <SW.Blocks.GlobalDB ID="0">
    <AttributeList>
      <Interface><Sections xmlns="http://www.siemens.com/automation/Openness/SW/Interface/v5">
        <Section Name="Static">
          <Member Name="S" Datatype="Struct" Remanence="Retain" Accessibility="Public">
            <Comment><MultiLanguageText Lang="en-US">outer</MultiLanguageText></Comment>
            <Member Name="A" Datatype="Int"><StartValue>5</StartValue></Member>
            <Member Name="Inner" Datatype="Struct">
              <Member Name="B" Datatype="Bool"><StartValue>true</StartValue></Member>
            </Member>
          </Member>
          <Member Name="Arr" Datatype="Array[0..2] of Int">
            <Subelement Path="1"><StartValue>7</StartValue></Subelement>
          </Member>
          <Member Name="X" Datatype="Real"><StartValue ConstantName="C_X">1.5</StartValue></Member>
        </Section>
      </Sections></Interface>
      <Name>DB_T</Name>
      <Number>3</Number>
    </AttributeList>
  </SW.Blocks.GlobalDB>
</Document>"#;

    fn nested() -> BlockModel {
        SimaticDocument::parse(NESTED).unwrap().model()
    }

    #[test]
    fn nested_struct_array_comment_constant() {
        let t = interface_tree(&nested(), &opts()).unwrap();
        assert_eq!(t["member_count"], 6);
        assert_eq!(t["returned"], 6);
        let s = &t["sections"][0]["members"][0];
        assert_eq!(s["comment"], "outer");
        assert_eq!(s["retain"], true);
        assert_eq!(s["members"][0]["start_value"], "5");
        assert_eq!(s["members"][1]["members"][0]["path"], "S.Inner.B");
        assert_eq!(s["members"][1]["members"][0]["start_value"], "true");
        let arr = &t["sections"][0]["members"][1];
        assert_eq!(arr["array"]["bounds"], json!(["0..2"]));
        assert_eq!(arr["array"]["element_type"], "Int");
        assert_eq!(arr["elements"][0], json!({"index": "1", "start_value": "7"}));
        let x = &t["sections"][0]["members"][2];
        assert_eq!(x["start_value_constant"], "C_X");
    }

    #[test]
    fn depth_and_member_limits_truncate() {
        let t = interface_tree(&nested(), &TreeOpts::new(Some(1), None, None).unwrap()).unwrap();
        assert_eq!(t["truncated"], true);
        let s = &t["sections"][0]["members"][0];
        assert_eq!(s["members_omitted"], 2);
        assert!(s.get("members").is_none());
        assert_eq!(t["omitted_at"], json!(["S"]));
        let t = interface_tree(&nested(), &TreeOpts::new(None, Some(2), None).unwrap()).unwrap();
        assert_eq!(t["returned"], 2);
        assert_eq!(t["truncated"], true);
        assert!(TreeOpts::new(Some(0), None, None).is_err());
        assert!(TreeOpts::new(None, Some(MAX_MEMBERS + 1), None).is_err());
    }

    #[test]
    fn subtree_by_member_path() {
        let t = interface_tree(
            &nested(),
            &TreeOpts::new(None, None, Some("S.Inner".into())).unwrap(),
        )
        .unwrap();
        assert_eq!(t["member"]["path"], "S.Inner");
        assert_eq!(t["member"]["members"][0]["name"], "B");
        assert_eq!(t["member_count"], 2);
        assert!(t.get("sections").is_none());
        let e = interface_tree(
            &nested(),
            &TreeOpts::new(None, None, Some("S.Nope".into())).unwrap(),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound);
        assert!(e.hint.unwrap().contains("Inner"));
    }

    #[test]
    fn array_datatypes() {
        assert_eq!(
            parse_array("Array[0..3, 1..2] of \"UDT_X\""),
            Some((vec!["0..3".into(), "1..2".into()], "\"UDT_X\"".into()))
        );
        assert_eq!(parse_array("Int"), None);
    }
}
