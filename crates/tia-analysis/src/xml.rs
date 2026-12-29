//! SimaticML reader (roxmltree), limited to what analysis needs. Element shapes follow the real
//! V21 exports in `tests/golden/lad` (block header, `Interface/Sections`, `SW.Blocks.CompileUnit`,
//! `FlgNet` parts and wires, `MultilingualText` titles/comments). Elements are matched by local
//! name, so namespace versions do not matter.
//!
//! Not verified against real exports yet **[VERIFY]**: `SW.Types.*` documents (read generically:
//! `AttributeList/Name` + `Interface/Sections`), and non-`FlgNet` network sources (StructuredText,
//! STL, GRAPH): their `Access` / `CallInfo` elements are collected with access kind `unknown` and the
//! network is flagged `unverified`.

use std::collections::HashMap;

use roxmltree::{Document, Node};

use crate::body::{norm_literal, norm_pin, pin_access};
use crate::model::{
    Access, AccessKind, Arg, Block, BlockKind, CallSite, CallTarget, Component, Instr, Literal, Location,
    Member, Network, Operand, Scope, SourceDoc, SourceFormat, Span, Udt, Unit,
};

/// A SimaticML document.
pub struct XmlDoc<'a>(pub &'a str);

impl SourceDoc for XmlDoc<'_> {
    fn format(&self) -> SourceFormat {
        SourceFormat::Xml
    }
    fn units(&self, file: &str) -> Result<Vec<Unit>, String> {
        parse_xml(self.0, file)
    }
}

fn el<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
}

fn els<'a, 'i: 'a>(n: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    n.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}

fn text(n: Option<Node<'_, '_>>) -> Option<String> {
    n.and_then(|x| x.text()).map(|t| t.trim().to_string())
}

struct Ctx<'a, 'i> {
    doc: &'a Document<'i>,
    file: &'a str,
}

impl Ctx<'_, '_> {
    fn span(&self, r: std::ops::Range<usize>) -> Span {
        let p = self.doc.text_pos_at(r.start);
        Span {
            start: r.start,
            end: r.end,
            line: p.row,
            col: p.col,
        }
    }
    fn line(&self, n: Node<'_, '_>) -> u32 {
        self.doc.text_pos_at(n.range().start).row
    }
    fn attr_span(&self, n: Node<'_, '_>, name: &str) -> Option<Span> {
        n.attribute_node(name).map(|a| self.span(a.range_value()))
    }
}

/// First non-empty `Text` of a `MultilingualText` with `CompositionName` = `comp` among `list`'s children.
fn ml_text(list: Option<Node<'_, '_>>, comp: &str) -> Option<String> {
    let list = list?;
    let mt = els(list, "MultilingualText").find(|m| m.attribute("CompositionName") == Some(comp))?;
    mt.descendants()
        .filter(|d| d.is_element() && d.tag_name().name() == "Text")
        .filter_map(|d| d.text().map(|t| t.trim().to_string()))
        .find(|t| !t.is_empty())
}

/// Parses a SimaticML document.
pub fn parse_xml(src: &str, file: &str) -> Result<Vec<Unit>, String> {
    let doc = Document::parse(src).map_err(|e| format!("XML: {e}"))?;
    let ctx = Ctx { doc: &doc, file };
    let root = doc.root_element();
    let mut units = Vec::new();
    for top in root.children().filter(|c| c.is_element()) {
        let tag = top.tag_name().name();
        if let Some(k) = tag.strip_prefix("SW.Blocks.") {
            let kind = match k {
                "OB" => BlockKind::Ob,
                "FB" => BlockKind::Fb,
                "FC" => BlockKind::Fc,
                "GlobalDB" => BlockKind::GlobalDb,
                "InstanceDB" => BlockKind::InstanceDb,
                "ArrayDB" => BlockKind::ArrayDb,
                _ => continue,
            };
            units.push(Unit::Block(block(&ctx, top, kind)?));
        } else if tag.starts_with("SW.Types.") {
            let attrs = el(top, "AttributeList");
            let name_el = attrs.and_then(|a| el(a, "Name"));
            let name = text(name_el).ok_or("type without AttributeList/Name")?;
            let members = attrs
                .and_then(|a| el(a, "Interface"))
                .map(|i| interface(&ctx, i))
                .unwrap_or_default();
            units.push(Unit::Udt(Udt {
                name,
                file: file.into(),
                format: SourceFormat::Xml,
                members,
                name_span: name_el.and_then(|n| n.first_child()).map(|t| ctx.span(t.range())),
                comment: ml_text(el(top, "ObjectList"), "Comment"),
                line: Some(ctx.line(top)),
            }));
        }
    }
    if units.is_empty() {
        return Err("no SW.Blocks.* or SW.Types.* element under Document".into());
    }
    Ok(units)
}

fn interface(ctx: &Ctx<'_, '_>, iface: Node<'_, '_>) -> Vec<Member> {
    let mut out = Vec::new();
    if let Some(secs) = el(iface, "Sections") {
        for s in els(secs, "Section") {
            let sec = s.attribute("Name").unwrap_or("None");
            out.extend(members(ctx, s, sec));
        }
    }
    out
}

fn members(ctx: &Ctx<'_, '_>, parent: Node<'_, '_>, section: &str) -> Vec<Member> {
    let mut out = Vec::new();
    for m in els(parent, "Member") {
        let mut children = members(ctx, m, "None");
        if let Some(secs) = el(m, "Sections") {
            for s in els(secs, "Section") {
                children.extend(members(ctx, s, s.attribute("Name").unwrap_or("None")));
            }
        }
        let comment = el(m, "Comment").and_then(|c| {
            c.descendants()
                .filter_map(|d| d.text())
                .map(str::trim)
                .find(|t| !t.is_empty())
                .map(str::to_string)
        });
        out.push(Member {
            name: m.attribute("Name").unwrap_or_default().to_string(),
            datatype: m.attribute("Datatype").unwrap_or_default().to_string(),
            section: section.to_string(),
            init: text(el(m, "StartValue")),
            comment,
            children,
            name_span: ctx.attr_span(m, "Name"),
            type_span: ctx.attr_span(m, "Datatype"),
            line: Some(ctx.line(m)),
        });
    }
    out
}

fn block(ctx: &Ctx<'_, '_>, top: Node<'_, '_>, kind: BlockKind) -> Result<Block, String> {
    let attrs = el(top, "AttributeList").ok_or("block without AttributeList")?;
    let name_el = el(attrs, "Name");
    let name = text(name_el).ok_or("block without AttributeList/Name")?;
    let objects = el(top, "ObjectList");
    let mut b = Block {
        name: name.clone(),
        kind,
        language: text(el(attrs, "ProgrammingLanguage")).unwrap_or_else(|| "DB".into()),
        number: text(el(attrs, "Number")).and_then(|n| n.parse().ok()),
        file: ctx.file.into(),
        format: SourceFormat::Xml,
        title: ml_text(objects, "Title"),
        comment: ml_text(objects, "Comment"),
        members: el(attrs, "Interface")
            .map(|i| interface(ctx, i))
            .unwrap_or_default(),
        return_type: None,
        networks: Vec::new(),
        db_type: None,
        db_type_span: None,
        name_span: name_el.and_then(|n| n.first_child()).map(|t| ctx.span(t.range())),
        inits: Vec::new(),
        line: Some(ctx.line(top)),
    };
    if let Some(pos) = b.members.iter().position(|m| m.section == "Return") {
        let r = b.members.remove(pos);
        b.return_type = Some(r.datatype);
    }
    if let Some(objs) = objects {
        let mut idx = 0u32;
        for cu in els(objs, "SW.Blocks.CompileUnit") {
            idx += 1;
            b.networks.push(network(ctx, cu, &name, idx));
        }
    }
    Ok(b)
}

#[derive(Debug, Clone)]
enum PartInfo {
    Sym(Operand),
    Lit(String),
    Part {
        name: String,
        negated: bool,
        instance: Option<Operand>,
    },
    Call {
        name: String,
        block_type: Option<String>,
        instance: Option<Operand>,
        params: Vec<(String, String, Option<Span>)>,
    },
}

/// Reads `Component` children of `n` (a `Symbol` or an `Instance`). Index accesses are returned
/// as additional reads.
fn components(ctx: &Ctx<'_, '_>, n: Node<'_, '_>, index_reads: &mut Vec<Operand>) -> Vec<Component> {
    let mut out = Vec::new();
    for c in els(n, "Component") {
        let mut idx = Vec::new();
        for a in els(c, "Access") {
            match access(ctx, a, index_reads) {
                Some(PartInfo::Sym(op)) => {
                    idx.push(op.text());
                    index_reads.push(op);
                }
                Some(PartInfo::Lit(l)) => idx.push(l),
                _ => {}
            }
        }
        out.push(Component {
            name: c.attribute("Name").unwrap_or_default().to_string(),
            index: (!idx.is_empty()).then(|| idx.join(",")),
            span: ctx.attr_span(c, "Name"),
        });
    }
    out
}

fn scope_of(s: Option<&str>) -> Option<Scope> {
    match s? {
        "LocalVariable" => Some(Scope::Local),
        "GlobalVariable" => Some(Scope::Global),
        _ => None,
    }
}

fn access(ctx: &Ctx<'_, '_>, a: Node<'_, '_>, index_reads: &mut Vec<Operand>) -> Option<PartInfo> {
    let scope = a.attribute("Scope");
    if let Some(sc) = scope_of(scope) {
        let sym = el(a, "Symbol")?;
        let comps = components(ctx, sym, index_reads);
        return (!comps.is_empty()).then_some(PartInfo::Sym(Operand {
            scope: sc,
            components: comps,
        }));
    }
    if matches!(scope, Some("LiteralConstant" | "TypedConstant")) {
        let v = a
            .descendants()
            .find(|d| d.is_element() && d.tag_name().name() == "ConstantValue")
            .and_then(|d| d.text())
            .unwrap_or_default();
        return Some(PartInfo::Lit(norm_literal(v)));
    }
    None
}

fn instance(ctx: &Ctx<'_, '_>, parent: Node<'_, '_>, reads: &mut Vec<Operand>) -> Option<Operand> {
    let i = el(parent, "Instance")?;
    let sc = scope_of(i.attribute("Scope"))?;
    let comps = components(ctx, i, reads);
    (!comps.is_empty()).then_some(Operand {
        scope: sc,
        components: comps,
    })
}

fn network(ctx: &Ctx<'_, '_>, cu: Node<'_, '_>, unit: &str, idx: u32) -> Network {
    let attrs = el(cu, "AttributeList");
    let language = text(attrs.and_then(|a| el(a, "ProgrammingLanguage"))).unwrap_or_default();
    let objects = el(cu, "ObjectList");
    let mut net = Network {
        index: idx,
        language,
        title: ml_text(objects, "Title"),
        comment: ml_text(objects, "Comment"),
        line: Some(ctx.line(cu)),
        instrs: Vec::new(),
        accesses: Vec::new(),
        calls: Vec::new(),
        literals: Vec::new(),
        control: None,
        unverified: false,
    };
    let base = Location {
        file: ctx.file.into(),
        unit: unit.into(),
        network: Some(idx),
        line: None,
        part: None,
    };
    let Some(src) = attrs.and_then(|a| el(a, "NetworkSource")) else {
        return net;
    };
    let Some(body) = src.children().find(|c| c.is_element()) else {
        return net;
    };
    if body.tag_name().name() == "FlgNet" {
        flgnet(ctx, body, &base, &mut net);
    } else {
        generic(ctx, body, &base, &mut net);
    }
    net
}

fn loc(base: &Location, line: u32, uid: Option<&str>) -> Location {
    let mut l = base.clone();
    l.line = Some(line);
    l.part = uid.map(str::to_string);
    l
}

fn flgnet(ctx: &Ctx<'_, '_>, flg: Node<'_, '_>, base: &Location, net: &mut Network) {
    let mut parts: HashMap<String, (PartInfo, u32)> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    if let Some(ps) = el(flg, "Parts") {
        for p in ps.children().filter(|c| c.is_element()) {
            let Some(uid) = p.attribute("UId").map(str::to_string) else {
                continue;
            };
            let line = ctx.line(p);
            let mut reads = Vec::new();
            let info = match p.tag_name().name() {
                "Access" => access(ctx, p, &mut reads),
                "Part" => Some(PartInfo::Part {
                    name: p.attribute("Name").unwrap_or_default().to_string(),
                    negated: els(p, "Negated").next().is_some(),
                    instance: instance(ctx, p, &mut reads),
                }),
                "Call" => el(p, "CallInfo").map(|ci| PartInfo::Call {
                    name: ci.attribute("Name").unwrap_or_default().to_string(),
                    block_type: ci.attribute("BlockType").map(str::to_string),
                    instance: instance(ctx, ci, &mut reads),
                    params: els(ci, "Parameter")
                        .map(|pa| {
                            (
                                pa.attribute("Name").unwrap_or_default().to_string(),
                                pa.attribute("Section").unwrap_or_default().to_string(),
                                ctx.attr_span(pa, "Name"),
                            )
                        })
                        .collect(),
                }),
                _ => None,
            };
            for r in reads {
                net.accesses.push(Access {
                    operand: r,
                    kind: AccessKind::Read,
                    location: loc(base, line, Some(&uid)),
                    instr: None,
                    pin: None,
                });
            }
            if let Some(info) = info {
                if let PartInfo::Lit(l) = &info {
                    net.literals.push(Literal {
                        text: l.clone(),
                        location: loc(base, line, Some(&uid)),
                    });
                }
                order.push(uid.clone());
                parts.insert(uid, (info, line));
            }
        }
    }
    // Connections: (target part uid) -> [(pin, value text, pin span)].
    let mut wired: HashMap<String, Vec<(String, String, Option<Span>)>> = HashMap::new();
    if let Some(ws) = el(flg, "Wires") {
        for w in els(ws, "Wire") {
            let ends: Vec<Node<'_, '_>> = w.children().filter(|c| c.is_element()).collect();
            for (ii, ic) in ends
                .iter()
                .enumerate()
                .filter(|(_, c)| c.tag_name().name() == "IdentCon")
            {
                let Some(auid) = ic.attribute("UId") else { continue };
                let Some((ainfo, aline)) = parts.get(auid).cloned() else {
                    continue;
                };
                for (ni, nc) in ends
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.tag_name().name() == "NameCon")
                {
                    let (Some(puid), Some(pin)) = (nc.attribute("UId"), nc.attribute("Name")) else {
                        continue;
                    };
                    let into_pin = ii < ni;
                    let Some((pinfo, _)) = parts.get(puid) else {
                        continue;
                    };
                    let npin = norm_pin(pin);
                    let (instr, kind) = match pinfo {
                        PartInfo::Part { name, .. } => (
                            name.clone(),
                            pin_access(name, &npin).unwrap_or(if into_pin {
                                AccessKind::Read
                            } else {
                                AccessKind::Write
                            }),
                        ),
                        PartInfo::Call { name, params, .. } => {
                            let sec = params.iter().find(|p| p.0 == pin).map(|p| p.1.as_str());
                            let k = match sec {
                                Some("Input") => AccessKind::Read,
                                Some("Output") => AccessKind::Write,
                                Some("InOut") => AccessKind::ReadWrite,
                                _ if into_pin => AccessKind::Read,
                                _ => AccessKind::Write,
                            };
                            (format!("call:{name}"), k)
                        }
                        _ => continue,
                    };
                    let value = match &ainfo {
                        PartInfo::Sym(op) => {
                            net.accesses.push(Access {
                                operand: op.clone(),
                                kind,
                                location: loc(base, aline, Some(auid)),
                                instr: Some(instr.clone()),
                                pin: Some(npin.clone()),
                            });
                            op.text()
                        }
                        PartInfo::Lit(l) => l.clone(),
                        _ => continue,
                    };
                    wired.entry(puid.to_string()).or_default().push((
                        pin.to_string(),
                        value,
                        ctx.attr_span(*nc, "Name"),
                    ));
                }
            }
            // Pin spans of calls without an operand (power flow) are still parameter references.
            for nc in ends.iter().filter(|c| c.tag_name().name() == "NameCon") {
                if let (Some(puid), Some(pin)) = (nc.attribute("UId"), nc.attribute("Name"))
                    && matches!(parts.get(puid), Some((PartInfo::Call { .. }, _)))
                    && !ends.iter().any(|c| c.tag_name().name() == "IdentCon")
                {
                    wired.entry(puid.to_string()).or_default().push((
                        pin.to_string(),
                        String::new(),
                        ctx.attr_span(*nc, "Name"),
                    ));
                }
            }
        }
    }
    for uid in &order {
        let Some((info, line)) = parts.get(uid) else {
            continue;
        };
        let conns = wired.get(uid).cloned().unwrap_or_default();
        let mut operands: Vec<(String, String)> = conns
            .iter()
            .filter(|c| !c.1.is_empty())
            .map(|(p, v, _)| (norm_pin(p), v.clone()))
            .collect();
        match info {
            PartInfo::Part {
                name,
                negated,
                instance,
            } => {
                if name == "O" {
                    continue;
                }
                if let Some(inst) = instance {
                    operands.push(("instance".into(), inst.text()));
                    net.accesses.push(Access {
                        operand: inst.clone(),
                        kind: AccessKind::Instance,
                        location: loc(base, *line, Some(uid)),
                        instr: Some(name.clone()),
                        pin: None,
                    });
                    net.calls.push(CallSite {
                        target: CallTarget::Instruction { name: name.clone() },
                        instance: Some(inst.clone()),
                        block_type: None,
                        args: conns
                            .iter()
                            .map(|(p, v, _)| Arg {
                                name: Some(p.clone()),
                                name_span: None,
                                output: false,
                                value: v.clone(),
                            })
                            .collect(),
                        location: loc(base, *line, Some(uid)),
                        callee_span: None,
                        pin_spans: Vec::new(),
                    });
                }
                operands.sort();
                net.instrs.push(Instr {
                    name: name.clone(),
                    negated: *negated,
                    operands,
                });
            }
            PartInfo::Call {
                name,
                block_type,
                instance,
                params,
            } => {
                // Same naming as the SCL/SD reader: instance calls are named after the instance
                // (`call:IDB`, `call:#sub`), FC calls after the FC. A global instance is recorded as
                // a use of the instance DB by the index (as for `"IDB"(...)` in SCL/SD).
                let iname = match instance {
                    Some(i) if i.scope == Scope::Global && i.components.len() == 1 => {
                        format!("call:{}", i.root())
                    }
                    Some(i) => format!("call:{}", i.text()),
                    None => format!("call:{name}"),
                };
                if let Some(inst) = instance
                    .as_ref()
                    .filter(|i| !(i.scope == Scope::Global && i.components.len() == 1))
                {
                    net.accesses.push(Access {
                        operand: inst.clone(),
                        kind: AccessKind::Instance,
                        location: loc(base, *line, Some(uid)),
                        instr: Some(iname.clone()),
                        pin: None,
                    });
                }
                operands.sort();
                net.instrs.push(Instr {
                    name: iname,
                    negated: false,
                    operands,
                });
                let args = params
                    .iter()
                    .map(|(p, sec, sp)| Arg {
                        name: Some(p.clone()),
                        name_span: *sp,
                        output: sec == "Output",
                        value: conns
                            .iter()
                            .find(|c| &c.0 == p)
                            .map(|c| c.1.clone())
                            .unwrap_or_default(),
                    })
                    .collect();
                let callee_span = parts_callinfo_span(ctx, flg, uid);
                net.calls.push(CallSite {
                    target: CallTarget::Block { name: name.clone() },
                    instance: instance.clone(),
                    block_type: block_type.clone(),
                    args,
                    location: loc(base, *line, Some(uid)),
                    callee_span,
                    pin_spans: conns
                        .iter()
                        .filter_map(|(p, _, s)| s.map(|s| (p.clone(), s)))
                        .collect(),
                });
            }
            _ => {}
        }
    }
}

fn parts_callinfo_span(ctx: &Ctx<'_, '_>, flg: Node<'_, '_>, uid: &str) -> Option<Span> {
    let ps = el(flg, "Parts")?;
    let call = els(ps, "Call").find(|c| c.attribute("UId") == Some(uid))?;
    ctx.attr_span(el(call, "CallInfo")?, "Name")
}

/// Unverified network formats: every symbolic `Access` is an `unknown` use, every `CallInfo` a call.
fn generic(ctx: &Ctx<'_, '_>, body: Node<'_, '_>, base: &Location, net: &mut Network) {
    net.unverified = true;
    for d in body.descendants().filter(|d| d.is_element()) {
        match d.tag_name().name() {
            "Access" if d.parent().is_none_or(|p| p.tag_name().name() != "Component") => {
                let mut reads = Vec::new();
                if let Some(PartInfo::Sym(op)) = access(ctx, d, &mut reads) {
                    net.accesses.push(Access {
                        operand: op,
                        kind: AccessKind::Unknown,
                        location: loc(base, ctx.line(d), d.attribute("UId")),
                        instr: None,
                        pin: None,
                    });
                }
            }
            "CallInfo" => {
                let mut reads = Vec::new();
                let name = d.attribute("Name").unwrap_or_default().to_string();
                net.instrs.push(Instr {
                    name: format!("call:{name}"),
                    negated: false,
                    operands: Vec::new(),
                });
                net.calls.push(CallSite {
                    target: CallTarget::Block { name },
                    instance: instance(ctx, d, &mut reads),
                    block_type: d.attribute("BlockType").map(str::to_string),
                    args: Vec::new(),
                    location: loc(base, ctx.line(d), d.attribute("UId")),
                    callee_span: ctx.attr_span(d, "Name"),
                    pin_spans: Vec::new(),
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/../../tests/golden/lad/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn block_of(name: &str) -> Block {
        let src = golden(name);
        match parse_xml(&src, name).unwrap().remove(0) {
            Unit::Block(b) => b,
            _ => panic!(),
        }
    }

    #[test]
    fn contact_coil() {
        let b = block_of("01_contact_coil.xml");
        assert_eq!(b.name, "T_LAD_01_contact_coil");
        assert_eq!(b.kind, BlockKind::Fc);
        assert_eq!(b.number, Some(2));
        assert_eq!(b.language, "LAD");
        assert_eq!(b.return_type.as_deref(), Some("Void"));
        assert_eq!(b.members.len(), 2);
        let n = &b.networks[0];
        let acc: Vec<_> = n.accesses.iter().map(|a| (a.operand.text(), a.kind)).collect();
        assert_eq!(
            acc,
            vec![
                ("#a".to_string(), AccessKind::Read),
                ("#q".to_string(), AccessKind::Write)
            ]
        );
        let src = golden("01_contact_coil.xml");
        let s = b.name_span.unwrap();
        assert_eq!(&src[s.start..s.end], "T_LAD_01_contact_coil");
    }

    #[test]
    fn call_with_instance_db() {
        let b = block_of("51_idb_call.xml");
        let c = &b.networks[0].calls[0];
        assert_eq!(
            c.target,
            CallTarget::Block {
                name: "T_LADSUB_51".into()
            }
        );
        assert_eq!(c.instance.as_ref().unwrap().text(), "\"T_LADIDB_51\"");
        let acc: Vec<_> = b.networks[0]
            .accesses
            .iter()
            .map(|a| (a.operand.text(), a.kind))
            .collect();
        assert!(acc.contains(&("#q1".into(), AccessKind::Write)));
        assert!(acc.contains(&("#a1".into(), AccessKind::Read)));
        assert!(!acc.iter().any(|a| a.1 == AccessKind::Instance));
        assert_eq!(b.networks[0].instrs[0].name, "call:T_LADIDB_51");
    }

    #[test]
    fn titles_and_db_paths() {
        let b = block_of("68_titles_comments.xml");
        assert_eq!(b.networks[0].title.as_deref(), Some("Start condition"));
        let b = block_of("65_contact_db.xml");
        let t: Vec<_> = b.networks[0].accesses.iter().map(|a| a.operand.text()).collect();
        assert!(t.contains(&"\"T_LADDB_65\".a.b".to_string()));
        assert!(t.contains(&"\"T_LADDB_65\".arr[3]".to_string()));
    }
}
