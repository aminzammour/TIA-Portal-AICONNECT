//! `tia_code(action=find_references)` through TIA Portal's own cross-references (ADR-0028):
//! worker method `xref.references` (Openness `CrossReferenceService`) instead of the export set, so a
//! question about one block, DB member, PLC data type or tag needs no export of the whole program.
//!
//! The worker reports TIA's answer nearly as is; this module maps it: the symbol forms of
//! `find_references` to worker queries, `Location.Access` to the reference kinds of the export analysis
//! (read / write / read_write / call / instance / declaration / type_use / other), TIA's location text
//! to a network number when it names one. When TIA gives nothing usable (no cross-reference service,
//! a member TIA does not list, a worker without the method, a name that is no block / tag / type) the
//! caller falls back to the export set (`source=auto`) or fails (`source=tia`).

use std::time::Instant;

use serde_json::{Map, Value, json};
use tia_analysis::{OwnerKind, Symbol};
use tia_protocol::methods::rpc;
use tia_protocol::{
    BlockKind, CapabilityStatus, ErrorCode, Page, XrefItem, XrefParams, XrefResult, XrefSource,
    XrefTargetKind,
};
use tia_supervisor::WorkerConnection;

use crate::core::rpc_call;
use crate::respond::{ToolError, ToolOutput};

/// Capability key of `xref.references`.
pub(crate) const CAPABILITY: &str = "xref.references";

/// One worker query for a symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NativeQuery {
    pub kind: XrefTargetKind,
    pub name: String,
    pub member: Option<String>,
}

impl NativeQuery {
    fn new(kind: XrefTargetKind, name: &str, member: Option<&str>) -> Self {
        Self {
            kind,
            name: name.trim().trim_matches('"').to_owned(),
            member: member.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty()),
        }
    }

    /// The symbol id of the answer (`find_references` vocabulary), with TIA's spelling of the name.
    fn symbol_id(&self, name: &str) -> String {
        match (self.kind, &self.member) {
            (XrefTargetKind::Tag, _) => format!("tag:{name}"),
            (XrefTargetKind::Block, None) => format!("block:{name}"),
            (XrefTargetKind::Udt, None) => format!("udt:{name}"),
            (XrefTargetKind::Block, Some(m)) => format!("member:block:{name}/{m}"),
            (XrefTargetKind::Udt, Some(m)) => format!("member:udt:{name}/{m}"),
        }
    }
}

/// The worker queries for `symbol`, in the order to try (a plain name: tag, then block, then PLC
/// data type, as the export analysis). `None`: a form TIA's cross-references cannot answer.
pub(crate) fn queries(symbol: &str) -> Option<Vec<NativeQuery>> {
    let s = symbol.trim();
    if s.is_empty() || s.starts_with('#') {
        return None;
    }
    if let Some(sym) = Symbol::parse(s) {
        return Some(vec![match &sym {
            Symbol::Tag { name } => NativeQuery::new(XrefTargetKind::Tag, name, None),
            Symbol::Block { name } => NativeQuery::new(XrefTargetKind::Block, name, None),
            Symbol::Udt { name } => NativeQuery::new(XrefTargetKind::Udt, name, None),
            Symbol::Member {
                owner_kind,
                owner,
                path,
            } => NativeQuery::new(
                match owner_kind {
                    OwnerKind::Block => XrefTargetKind::Block,
                    OwnerKind::Udt => XrefTargetKind::Udt,
                },
                owner,
                Some(path),
            ),
        }]);
    }
    if let Some((db, path)) = crate::code_members::split_member(s) {
        return Some(vec![NativeQuery::new(XrefTargetKind::Block, &db, Some(&path))]);
    }
    if s.contains(['.', '[', '/', ':']) {
        return None;
    }
    Some(
        [XrefTargetKind::Tag, XrefTargetKind::Block, XrefTargetKind::Udt]
            .into_iter()
            .map(|k| NativeQuery::new(k, s, None))
            .collect(),
    )
}

/// Reference kind of one item, in the vocabulary of the export analysis (`RefKind`), from the stable
/// `Location.Access` string. `type_use`: a declaration elsewhere of an object typed by the PLC data
/// type asked for.
pub(crate) fn kind_of(access: Option<&str>, target: XrefTargetKind, member: bool) -> &'static str {
    match access.unwrap_or("") {
        "read" | "read_and_symbol" => "read",
        "write" | "write_and_symbol" => "write",
        "read_write" | "read_write_and_symbol" => "read_write",
        "call" | "call_conditional" | "call_unconditional" => "call",
        "instance_db"
        | "instance_and_symbol"
        | "multi_instance"
        | "multi_instance_and_symbol"
        | "parameter_instance"
        | "parameter_instance_and_symbol" => "instance",
        "declaration" | "definition" | "interface" if target == XrefTargetKind::Udt && !member => "type_use",
        "declaration" | "definition" | "interface" => "declaration",
        _ => "other",
    }
}

/// The network number of TIA's location text, when it names one (`NW<n>`, `NW <n>`, `Network <n>`,
/// as a whole word). Never guessed from other numbers.
pub(crate) fn network_of(location: &str) -> Option<u32> {
    let words: Vec<&str> = location
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '@' | '/' | '\u{25b6}'))
        .filter(|w| !w.is_empty())
        .collect();
    for (i, w) in words.iter().enumerate() {
        let lower = w.to_ascii_lowercase();
        for prefix in ["nw", "network"] {
            if let Some(rest) = lower.strip_prefix(prefix) {
                let rest = rest.trim_start_matches(['.', ':', '#']);
                if !rest.is_empty() {
                    if let Ok(n) = rest.parse() {
                        return Some(n);
                    }
                } else if let Some(n) = words.get(i + 1).and_then(|x| {
                    x.trim_start_matches('#')
                        .trim_end_matches([':', '.'])
                        .parse()
                        .ok()
                }) {
                    return Some(n);
                }
            }
        }
    }
    None
}

/// One reference of the answer.
fn reference(it: &XrefItem, target: XrefTargetKind, member_asked: bool) -> Value {
    let kind = kind_of(it.access.as_deref(), target, member_asked || it.member.is_some());
    let mut loc = Map::new();
    loc.insert("unit".into(), json!(it.name));
    if let Some(p) = &it.object {
        loc.insert("path".into(), json!(p));
    }
    if let Some(n) = it.location.as_deref().and_then(network_of) {
        loc.insert("network".into(), json!(n));
    }
    if let Some(l) = &it.location {
        loc.insert("tia".into(), json!(l));
    }
    let mut o = Map::new();
    o.insert("kind".into(), json!(kind));
    o.insert("location".into(), Value::Object(loc));
    for (k, v) in [
        ("member", &it.member),
        ("access", &it.access),
        ("reference_type", &it.reference_type),
        ("type_name", &it.type_name),
        ("address", &it.address),
        ("referenced_as", &it.referenced_as),
    ] {
        if let Some(v) = v {
            o.insert(k.into(), json!(v));
        }
    }
    Value::Object(o)
}

/// Why an item is left out of the answer, if it is: TIA's "uses" direction (what the object itself
/// uses), the object's own declaration, and a code block's interface members (its children) unless a
/// member was asked for.
fn skip_reason(it: &XrefItem, r: &XrefResult, member_asked: bool) -> Option<&'static str> {
    if it.reference_type.as_deref() == Some("uses") {
        return Some("uses");
    }
    let is_code_block = matches!(r.block_kind, Some(BlockKind::Ob | BlockKind::Fb | BlockKind::Fc));
    if is_code_block && !member_asked && it.member.is_some() {
        return Some("code_block_members");
    }
    let own = it.object.as_ref() == Some(&r.path)
        || (it.object.is_none()
            && r.object.as_ref().is_some_and(|o| o.name == it.name)
            && it.member.is_none());
    (own && matches!(
        it.access.as_deref(),
        Some("declaration" | "definition" | "interface")
    ))
    .then_some("own_declaration")
}

/// What the native path produced.
pub(crate) enum Native {
    /// The answer (paged).
    Done(ToolOutput),
    /// TIA's cross-references cannot answer this: why (the caller falls back or fails).
    Fallback(String),
}

fn supported(w: &dyn WorkerConnection) -> bool {
    w.hello()
        .and_then(|h| h.capabilities.get(CAPABILITY).map(|c| c.status))
        == Some(CapabilityStatus::Supported)
}

/// `find_references` through `xref.references`.
pub(crate) async fn find_references(
    w: &dyn WorkerConnection,
    plc: &str,
    symbol: &str,
    cursor: Option<String>,
    limit: Option<u32>,
) -> Result<Native, ToolError> {
    let Some(qs) = queries(symbol) else {
        return Ok(Native::Fallback(format!(
            "`{symbol}` is no block, DB member, PLC data type or tag name TIA's cross-references answer for"
        )));
    };
    if !supported(w) {
        return Ok(Native::Fallback(
            "the worker does not offer TIA's cross-references (xref.references)".into(),
        ));
    }
    let explicit = qs.len() == 1;
    let started = Instant::now();
    let mut found: Option<(NativeQuery, XrefResult)> = None;
    for q in qs {
        let p = XrefParams {
            plc: plc.to_owned(),
            kind: q.kind,
            name: q.name.clone(),
            table: None,
            member: q.member.clone(),
            depth: None,
            max_items: None,
        };
        match rpc_call::<rpc::XrefReferences>(w, &p).await {
            Ok(r) => {
                found = Some((q, r));
                break;
            }
            Err(e) if e.code == ErrorCode::NotFound => continue,
            Err(e) => {
                return Err(
                    e.with_hint("tia_code(action=find_references, source=export) uses the export set")
                );
            }
        }
    }
    let Some((q, r)) = found else {
        if explicit {
            // `block:X`, `tag:X`, `"DB".m`, ...: TIA has no such object, an export would not find it either.
            return Err(ToolError::new(
                ErrorCode::NotFound,
                format!("TIA Portal has no object `{symbol}` in PLC `{plc}`"),
            )
            .with_hint(
                "tia_blocks(action=list), tia_tags(action=list_tags) or tia_udt(action=list) show the names",
            ));
        }
        return Ok(Native::Fallback(format!(
            "TIA Portal has no block, tag or PLC data type `{symbol}` in PLC `{plc}`"
        )));
    };
    if r.source == XrefSource::Unavailable {
        return Ok(Native::Fallback(format!(
            "TIA Portal offers no cross-references for `{}`",
            r.path
        )));
    }
    if let Some(m) = &r.unmatched_member {
        let mut why = format!("TIA's cross-references of `{}` list no member `{m}`", r.path);
        if !r.available.is_empty() {
            why.push_str(&format!(" (members: {})", r.available.join(", ")));
        }
        return Ok(Native::Fallback(why));
    }
    let worker_ms = started.elapsed().as_millis() as u64;
    let member_asked = q.member.is_some();
    let mut refs: Vec<Value> = Vec::new();
    let mut skipped: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for it in &r.items {
        match skip_reason(it, &r, member_asked) {
            Some(why) => *skipped.entry(why).or_default() += 1,
            None => refs.push(reference(it, q.kind, member_asked)),
        }
    }
    // TIA's spelling: the object's name is the last segment of its path; the member as TIA lists it.
    let name = r.path.segments().last().map_or(q.name.as_str(), String::as_str);
    let member = r
        .items
        .iter()
        .filter_map(|i| i.member.as_deref())
        .find(|m| q.member.as_deref().is_some_and(|qm| m.eq_ignore_ascii_case(qm)))
        .map(str::to_owned)
        .or_else(|| q.member.clone());
    let mut extra = Map::new();
    // ADR-0025 vocabulary: an instance DB member is its FB's member, narrowed to this DB (`through_db`).
    let symbol = match (&member, r.block_kind, &r.instance_of) {
        (Some(m), Some(BlockKind::InstanceDB), Some(fb)) => {
            extra.insert("through_db".into(), json!(name));
            format!("member:block:{fb}/{m}")
        }
        _ => NativeQuery { member, ..q.clone() }.symbol_id(name),
    };
    extra.insert("symbol".into(), json!(symbol));
    extra.insert("source".into(), json!("tia_xref"));
    extra.insert("object".into(), json!(r.path));
    if let Some(k) = r.block_kind {
        extra.insert("block_kind".into(), json!(k));
    }
    extra.insert("tia_items".into(), json!(r.total));
    if !skipped.is_empty() {
        extra.insert("skipped".into(), json!(skipped));
    }
    extra.insert("worker_ms".into(), json!(worker_ms));
    let p = Page {
        cursor: cursor.clone(),
        limit,
    };
    let (slice, next) = p.slice(&refs).map_err(|e| {
        ToolError::validation(e.to_string()).with_hint("pass the next_cursor of the previous page unchanged")
    })?;
    extra.insert("references".into(), Value::Array(slice.to_vec()));
    extra.insert("total".into(), json!(refs.len()));
    let more = next.is_some();
    if let Some(n) = next {
        extra.insert("next_cursor".into(), json!(n));
    }
    let mut out = ToolOutput::new(Value::Object(extra));
    if r.truncated {
        out = out.warn(
            "XREF_TRUNCATED",
            format!(
                "TIA reported {} cross-reference locations; the first {} are shown",
                r.total,
                r.items.len()
            ),
        );
        out.truncated = true;
    }
    if more {
        out = out.hint("more results: repeat the call with cursor=<next_cursor>");
    }
    Ok(Native::Done(out.hint(
        "source=export gives the operand text and line of each reference (needs the export set)",
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tia_protocol::ObjectPath;

    #[test]
    fn symbol_forms_to_queries() {
        let q = |s: &str| {
            queries(s).map(|v| {
                v.into_iter()
                    .map(|q| (q.kind, q.name, q.member))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            q("block:FB_Motor"),
            Some(vec![(XrefTargetKind::Block, "FB_Motor".into(), None)])
        );
        assert_eq!(
            q("tag:Start"),
            Some(vec![(XrefTargetKind::Tag, "Start".into(), None)])
        );
        assert_eq!(
            q("udt:UDT_Motor"),
            Some(vec![(XrefTargetKind::Udt, "UDT_Motor".into(), None)])
        );
        assert_eq!(
            q("member:block:DB_Global/Cycles"),
            Some(vec![(
                XrefTargetKind::Block,
                "DB_Global".into(),
                Some("Cycles".into())
            )])
        );
        assert_eq!(
            q("member:udt:UDT_Motor/speed"),
            Some(vec![(
                XrefTargetKind::Udt,
                "UDT_Motor".into(),
                Some("speed".into())
            )])
        );
        assert_eq!(
            q("\"DB_Global\".Cycles"),
            Some(vec![(
                XrefTargetKind::Block,
                "DB_Global".into(),
                Some("Cycles".into())
            )])
        );
        assert_eq!(
            q("\"My DB\".\"a b\".arr[3].x"),
            Some(vec![(
                XrefTargetKind::Block,
                "My DB".into(),
                Some("a b.arr.x".into())
            )])
        );
        let plain = q("\"Start\"").unwrap();
        assert_eq!(
            plain.iter().map(|x| x.0).collect::<Vec<_>>(),
            [XrefTargetKind::Tag, XrefTargetKind::Block, XrefTargetKind::Udt]
        );
        assert_eq!(plain[0].1, "Start");
        assert_eq!(q("#local"), None);
        assert_eq!(q(""), None);
    }

    #[test]
    fn access_to_kind() {
        use XrefTargetKind::*;
        assert_eq!(kind_of(Some("read"), Tag, false), "read");
        assert_eq!(kind_of(Some("read_and_symbol"), Tag, false), "read");
        assert_eq!(kind_of(Some("write"), Block, true), "write");
        assert_eq!(kind_of(Some("read_write"), Block, true), "read_write");
        assert_eq!(kind_of(Some("call"), Block, false), "call");
        assert_eq!(kind_of(Some("call_conditional"), Block, false), "call");
        assert_eq!(kind_of(Some("instance_db"), Block, false), "instance");
        assert_eq!(kind_of(Some("multi_instance"), Block, false), "instance");
        assert_eq!(kind_of(Some("declaration"), Udt, false), "type_use");
        assert_eq!(kind_of(Some("declaration"), Udt, true), "declaration");
        assert_eq!(kind_of(Some("declaration"), Block, false), "declaration");
        assert_eq!(kind_of(Some("monitor"), Tag, false), "other");
        assert_eq!(kind_of(None, Tag, false), "other");
    }

    #[test]
    fn network_numbers_only_when_named() {
        assert_eq!(network_of("NW1"), Some(1));
        assert_eq!(network_of("NW 12"), Some(12));
        assert_eq!(network_of("Main NW3"), Some(3));
        assert_eq!(network_of("@Main \u{25b6} NW2 (Motor)"), Some(2));
        assert_eq!(network_of("Network 4"), Some(4));
        assert_eq!(network_of("nw.5"), Some(5));
        assert_eq!(network_of("Main"), None);
        assert_eq!(network_of("Line 12"), None);
        assert_eq!(network_of("NWX"), None);
        assert_eq!(network_of(""), None);
    }

    fn item(member: Option<&str>, object: &str, access: &str, rt: Option<&str>) -> XrefItem {
        XrefItem {
            member: member.map(Into::into),
            object: Some(ObjectPath::parse(object).unwrap()),
            name: object.rsplit('/').next().unwrap().into(),
            access: Some(access.into()),
            reference_type: rt.map(Into::into),
            location: Some("NW1".into()),
            ..XrefItem::default()
        }
    }

    #[test]
    fn keeps_used_by_and_drops_own_declaration_uses_and_code_block_members() {
        let mut r = XrefResult {
            source: XrefSource::OpennessXref,
            path: ObjectPath::parse("PLC_1/Program blocks/FB_Motor").unwrap(),
            object: None,
            block_kind: Some(BlockKind::Fb),
            instance_of: None,
            items: Vec::new(),
            total: 0,
            truncated: false,
            unmatched_member: None,
            available: Vec::new(),
        };
        let caller = item(None, "PLC_1/Program blocks/Main", "call", Some("used_by"));
        let uses = item(None, "PLC_1/Program blocks/FC_Scale", "call", Some("uses"));
        let own = item(None, "PLC_1/Program blocks/FB_Motor", "declaration", None);
        let inner = item(
            Some("Start"),
            "PLC_1/Program blocks/FB_Motor",
            "read",
            Some("used_by"),
        );
        let keep = |it: &XrefItem, r: &XrefResult, m: bool| skip_reason(it, r, m).is_none();
        assert!(keep(&caller, &r, false));
        assert!(!keep(&uses, &r, false));
        assert!(!keep(&own, &r, false));
        assert_eq!(skip_reason(&own, &r, false), Some("own_declaration"));
        assert!(!keep(&inner, &r, false));
        assert!(keep(&inner, &r, true));
        r.block_kind = Some(BlockKind::GlobalDB);
        assert!(keep(&inner, &r, false));
        let v = reference(&caller, XrefTargetKind::Block, false);
        assert_eq!(v["kind"], "call");
        assert_eq!(v["location"]["unit"], "Main");
        assert_eq!(v["location"]["path"], "PLC_1/Program blocks/Main");
        assert_eq!(v["location"]["network"], 1);
        assert_eq!(v["location"]["tia"], "NW1");
    }
}
