//! `xref.references` (ADR-0028): the fake's stand-in for TIA's `CrossReferenceService`.
//!
//! The fake renders the PLC's blocks as the export set would hold them (SimaticML / SIMATIC SD of
//! imported blocks, SCL source of SCL blocks and DBs) and asks `tia-analysis` who references the
//! object; every reference becomes one item in the shape the real worker reports. Location texts,
//! the type use of a PLC data type (`declaration` / `type_instance`, "Data type"), the empty member list
//! of code blocks, the instance DB item (`instance_db` / `type_instance`) and the `used_by` direction follow a real
//! V21 run (docs/verified-facts.md, ADR-0028). Not simulated: declarations, the `uses` items of the
//! object itself, and the accesses an FB makes to its own static members, which TIA also lists under
//! each instance DB member.

use serde_json::json;
use tia_analysis::{Analysis, Loader, OwnerKind, RefKind, Reference, Symbol};
use tia_protocol::{
    BlockKind, ExportFormat, InterfaceMember, ObjectPath, XrefItem, XrefObject, XrefParams, XrefResult,
    XrefSource, XrefTargetKind,
};

use crate::error::{FakeError, FakeResult};
use crate::model::{FakeProject, PLC_DATA_TYPES, PLC_TAGS, PROGRAM_BLOCKS, join, kind_str, path_of};

/// What the request resolved to.
struct Target {
    path: ObjectPath,
    object: XrefObject,
    /// (member path or None for the object itself, symbol, narrowing DB of an instance DB member).
    symbols: Vec<(Option<String>, Symbol, Option<String>)>,
    unmatched: Option<(String, Vec<String>)>,
    block_kind: Option<BlockKind>,
    instance_of: Option<String>,
    /// The members of a DB are listed as their own symbols.
    members_listed: bool,
}

fn find_exact_or_ci<'a, T>(items: &'a [T], name: &str, key: impl Fn(&T) -> &str) -> Option<&'a T> {
    items
        .iter()
        .find(|x| key(x) == name)
        .or_else(|| items.iter().find(|x| key(x).eq_ignore_ascii_case(name)))
}

/// Matches `member` (first part only: the fake has flat members) against `members`.
fn match_member(members: &[InterfaceMember], member: &str) -> Result<String, (String, Vec<String>)> {
    let first = member.split('.').next().unwrap_or("").trim();
    let first = first.split('[').next().unwrap_or("").trim().trim_matches('"');
    match find_exact_or_ci(members, first, |m| m.name.as_str()) {
        Some(m) => {
            let rest: Vec<&str> = member.split('.').skip(1).collect();
            Ok(std::iter::once(m.name.as_str())
                .chain(rest)
                .collect::<Vec<_>>()
                .join("."))
        }
        None => Err((
            first.to_owned(),
            members.iter().take(50).map(|m| m.name.clone()).collect(),
        )),
    }
}

fn access_of(kind: RefKind) -> Option<&'static str> {
    Some(match kind {
        RefKind::Read => "read",
        RefKind::Write => "write",
        RefKind::ReadWrite => "read_write",
        RefKind::Call => "call",
        RefKind::Instance | RefKind::InstanceOf => "instance_db",
        RefKind::TypeUse => "declaration",
        RefKind::Unknown => "unknown",
        RefKind::Declaration | RefKind::DeclarationCopy | RefKind::Init | RefKind::Parameter => return None,
    })
}

fn plain(s: &str) -> String {
    s.replace('"', "").to_lowercase()
}

impl FakeProject {
    /// `xref.references`.
    pub fn xref_references(&self, p: &XrefParams) -> FakeResult<XrefResult> {
        let pi = self.find_plc(&p.plc)?;
        let plc = self.plcs[pi].name.clone();
        let base = path_of(&[&plc, PROGRAM_BLOCKS]);
        let blocks = self.blocks_below(pi, &[], &base);

        // The PLC as the export set would hold it.
        let mut files: Vec<(String, String)> = Vec::new();
        for (path, b) in &blocks {
            let stem = path.segments().join("_");
            if let Some(x) = &b.simatic_ml {
                files.push((format!("{stem}.xml"), x.clone()));
            } else if let Some(sd) = &b.sd {
                files.push((format!("{stem}.s7dcl"), sd.clone()));
            } else if (b.language == "SCL"
                || !matches!(b.kind, BlockKind::Ob | BlockKind::Fb | BlockKind::Fc))
                && let Ok(r) = self.render_export(path, ExportFormat::SclSource)
            {
                files.push((format!("{stem}.scl"), r.content));
            }
        }
        // PLC data types as SCL sources, so a member typed by a UDT counts as a use of that type.
        for u in &self.plcs[pi].udts {
            let path = path_of(&[plc.as_str(), PLC_DATA_TYPES, &u.name]);
            if let Ok(r) = self.render_udt_export(&path, tia_protocol::UdtExportFormat::SclSource) {
                files.push((format!("types_{}.scl", u.name), r.content));
            }
        }
        for t in &self.plcs[pi].tag_tables {
            files.push((
                format!("{}.tags.json", t.name),
                json!({ "name": t.name, "tags": t.tags }).to_string(),
            ));
        }
        let project = Loader::new().load_files(&files);
        let a = Analysis::new(&project);

        let target = self.xref_target(pi, &plc, p)?;
        let unit_path = |unit: &str| -> Option<ObjectPath> {
            blocks
                .iter()
                .find(|(_, b)| b.name == unit)
                .map(|(path, _)| path.clone())
        };
        let unit_kind = |unit: &str| -> Option<String> {
            blocks
                .iter()
                .find(|(_, b)| b.name == unit)
                .map(|(_, b)| kind_str(b.kind).to_owned())
        };
        let unit_graphical = |unit: &str| -> bool {
            blocks
                .iter()
                .find(|(_, b)| b.name == unit)
                .is_some_and(|(_, b)| matches!(b.language.as_str(), "LAD" | "FBD" | "F_LAD" | "F_FBD"))
        };
        let depth_ok = |m: &Option<String>| match (p.depth, m) {
            (Some(0), Some(_)) => p.member.is_some(),
            _ => true,
        };
        let mut items: Vec<XrefItem> = Vec::new();
        for (member, sym, via_db) in &target.symbols {
            if !depth_ok(member) {
                continue;
            }
            let refs: Vec<Reference> = a.find_references(sym);
            for r in refs {
                let Some(access) = access_of(r.kind) else { continue };
                // A DB as a whole: its member accesses are reported per member below.
                if target.members_listed
                    && member.is_none()
                    && matches!(access, "read" | "write" | "read_write")
                {
                    continue;
                }
                if let Some(db) = via_db
                    && !plain(&r.text).contains(&format!("{}.", plain(db)))
                {
                    continue;
                }
                // TIA's texts as seen on V21 (run 20261210-055713-xref): "@<block> ▶ NW<n>" in LAD / FBD,
                // "@<block> ▶ Program code" in SCL, "@<instance DB> ▶ Type" for the DB naming its FB.
                let unit = &r.location.unit;
                let instance = access == "instance_db";
                let type_use = r.kind == RefKind::TypeUse;
                // A member typed by a PLC data type: `@"<block>".<member> ▶ Data type` (V21).
                let at = if type_use {
                    let m = r.text.split(':').next().unwrap_or("").trim();
                    format!("@\"{unit}\".{m} \u{25b6} Data type")
                } else if instance {
                    format!("@{unit} \u{25b6} Type")
                } else {
                    match (unit_graphical(unit), r.location.network) {
                        (true, Some(n)) => format!("@{unit} \u{25b6} NW{n}"),
                        _ => format!("@{unit} \u{25b6} Program code"),
                    }
                };
                items.push(XrefItem {
                    member: member.clone(),
                    object: unit_path(unit),
                    name: unit.clone(),
                    type_name: unit_kind(unit),
                    location: Some(at),
                    access: Some(access.to_owned()),
                    reference_type: Some(
                        if instance || type_use {
                            "type_instance"
                        } else {
                            "used_by"
                        }
                        .into(),
                    ),
                    ..XrefItem::default()
                });
            }
        }
        items.sort_by(|x, y| {
            (&x.member, &x.name, &x.location, &x.access).cmp(&(&y.member, &y.name, &y.location, &y.access))
        });
        let total = items.len() as u32;
        let max = p.effective_max() as usize;
        let truncated = items.len() > max;
        items.truncate(max);
        let (unmatched_member, available) = match target.unmatched {
            Some((m, av)) => (Some(m), av),
            None => (None, Vec::new()),
        };
        Ok(XrefResult {
            source: XrefSource::OpennessXref,
            path: target.path,
            object: Some(target.object),
            block_kind: target.block_kind,
            instance_of: target.instance_of,
            items: if unmatched_member.is_some() {
                Vec::new()
            } else {
                items
            },
            total: if unmatched_member.is_some() { 0 } else { total },
            truncated: unmatched_member.is_none() && truncated,
            unmatched_member,
            available,
        })
    }

    fn xref_target(&self, pi: usize, plc: &str, p: &XrefParams) -> FakeResult<Target> {
        match p.kind {
            XrefTargetKind::Block => {
                let base = path_of(&[plc, PROGRAM_BLOCKS]);
                let blocks = self.blocks_below(pi, &[], &base);
                let (path, b) = blocks
                    .iter()
                    .find(|(_, b)| b.name == p.name)
                    .or_else(|| blocks.iter().find(|(_, b)| b.name.eq_ignore_ascii_case(&p.name)))
                    .ok_or_else(|| FakeError::not_found(join(&base, &p.name)))?;
                let object = XrefObject {
                    name: b.name.clone(),
                    type_name: Some(kind_str(b.kind).to_owned()),
                    ..XrefObject::default()
                };
                let is_db = matches!(
                    b.kind,
                    BlockKind::GlobalDB | BlockKind::InstanceDB | BlockKind::ArrayDB
                );
                let members: Vec<InterfaceMember> = self
                    .block_interface(path)?
                    .sections
                    .into_iter()
                    .filter(|s| !matches!(s.name.as_str(), "Temp" | "Constant" | "Return"))
                    .flat_map(|s| s.members)
                    .collect();
                // An instance DB's members are its FB's, narrowed to the accesses through the DB.
                let (owner, via) = match (&b.instance_of, b.kind) {
                    (Some(fb), BlockKind::InstanceDB) => (fb.clone(), Some(b.name.clone())),
                    _ => (b.name.clone(), None),
                };
                let member_sym = |m: &str| Symbol::Member {
                    owner_kind: OwnerKind::Block,
                    owner: owner.clone(),
                    path: m.to_owned(),
                };
                let mut symbols = Vec::new();
                let mut unmatched = None;
                if let Some(m) = &p.member {
                    // TIA lists no interface members under an OB / FB / FC (V21, run 20261210-062000-xref2):
                    // a member of a code block is never matched natively.
                    if !is_db {
                        unmatched = Some((m.clone(), Vec::new()));
                    } else {
                        match match_member(&members, m) {
                            Ok(m) => symbols.push((Some(m.clone()), member_sym(&m), via.clone())),
                            Err(u) => unmatched = Some(u),
                        }
                    }
                } else {
                    symbols.push((None, Symbol::Block { name: b.name.clone() }, None));
                    if is_db {
                        for m in &members {
                            symbols.push((Some(m.name.clone()), member_sym(&m.name), via.clone()));
                        }
                    }
                }
                Ok(Target {
                    path: path.clone(),
                    object,
                    symbols,
                    unmatched,
                    members_listed: is_db && p.member.is_none(),
                    block_kind: Some(b.kind),
                    instance_of: b.instance_of.clone(),
                })
            }
            XrefTargetKind::Udt => {
                let udts = &self.plcs[pi].udts;
                let u = find_exact_or_ci(udts, &p.name, |u| u.name.as_str())
                    .ok_or_else(|| FakeError::not_found(path_of(&[plc, PLC_DATA_TYPES, &p.name])))?;
                let mut symbols = Vec::new();
                let mut unmatched = None;
                match &p.member {
                    Some(m) => match match_member(&u.members, m) {
                        Ok(m) => symbols.push((
                            Some(m.clone()),
                            Symbol::Member {
                                owner_kind: OwnerKind::Udt,
                                owner: u.name.clone(),
                                path: m,
                            },
                            None,
                        )),
                        Err(x) => unmatched = Some(x),
                    },
                    None => symbols.push((None, Symbol::Udt { name: u.name.clone() }, None)),
                }
                Ok(Target {
                    path: path_of(&[plc, PLC_DATA_TYPES, &u.name]),
                    object: XrefObject {
                        name: u.name.clone(),
                        type_name: Some("PLC data type".into()),
                        ..XrefObject::default()
                    },
                    symbols,
                    unmatched,
                    members_listed: false,
                    block_kind: None,
                    instance_of: None,
                })
            }
            XrefTargetKind::Tag => {
                let tables = &self.plcs[pi].tag_tables;
                let found = tables.iter().find_map(|t| {
                    let in_table = p
                        .table
                        .as_ref()
                        .is_none_or(|tp| tp.segments().last().map(String::as_str) == Some(t.name.as_str()));
                    if !in_table {
                        return None;
                    }
                    find_exact_or_ci(&t.tags, &p.name, |x| x.name.as_str()).map(|tag| (t, tag))
                });
                let (t, tag) = found.ok_or_else(|| {
                    FakeError::not_found(match &p.table {
                        Some(tp) => format!("{tp}/{}", p.name),
                        None => format!("{plc}/{PLC_TAGS}/*/{}", p.name),
                    })
                })?;
                Ok(Target {
                    path: path_of(&[plc, PLC_TAGS, &t.name, &tag.name]),
                    object: XrefObject {
                        name: tag.name.clone(),
                        type_name: Some(tag.datatype.clone()),
                        address: Some(tag.address.clone()),
                        ..XrefObject::default()
                    },
                    symbols: vec![(
                        None,
                        Symbol::Tag {
                            name: tag.name.clone(),
                        },
                        None,
                    )],
                    unmatched: None,
                    members_listed: false,
                    block_kind: None,
                    instance_of: None,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An SCL FC that calls FB_Motor through DB_Motor1, calls FC_Scale, writes and reads
    /// "DB_Global".Cycles, reads "DB_Motor1".Running and the tag Start.
    pub(crate) const USER_FC: &str = "FUNCTION \"T_XrefUser\" : Void\n{ S7_Optimized_Access := 'TRUE' }\n\
VERSION : 0.1\n   VAR_TEMP\n      r : Bool;\n      s : Real;\n   END_VAR\n\nBEGIN\n\
\t\"DB_Motor1\"(Start := \"Start\", Stop := FALSE);\n\
\t\"DB_Global\".Cycles := \"DB_Global\".Cycles + 1;\n\
\t#r := \"DB_Motor1\".Running;\n\
\t\"FC_Scale\"(Raw := 1.0, Factor := 2.0, Scaled => #s);\n\
END_FUNCTION\n";

    fn project() -> FakeProject {
        let mut m = FakeProject::sample();
        m.create_from_source("PLC_1", None, "T_XrefUser.scl", USER_FC, false)
            .unwrap();
        m
    }

    fn params(kind: XrefTargetKind, name: &str, member: Option<&str>) -> XrefParams {
        XrefParams {
            plc: "PLC_1".into(),
            kind,
            name: name.into(),
            table: None,
            member: member.map(str::to_owned),
            depth: None,
            max_items: None,
        }
    }

    fn summary(r: &XrefResult) -> Vec<(Option<String>, String, Option<String>)> {
        r.items
            .iter()
            .map(|i| (i.member.clone(), i.name.clone(), i.access.clone()))
            .collect()
    }

    #[test]
    fn callers_of_a_block_and_instance_db() {
        let m = project();
        let r = m
            .xref_references(&params(XrefTargetKind::Block, "FC_Scale", None))
            .unwrap();
        assert_eq!(r.path.to_string(), "PLC_1/Program blocks/FC_Scale");
        assert_eq!(r.source, XrefSource::OpennessXref);
        assert_eq!(summary(&r), [(None, "T_XrefUser".into(), Some("call".into()))]);
        assert_eq!(
            r.items[0].object.as_ref().unwrap().to_string(),
            "PLC_1/Program blocks/T_XrefUser"
        );
        let r = m
            .xref_references(&params(XrefTargetKind::Block, "fb_motor", None))
            .unwrap();
        assert!(summary(&r).iter().any(|(_, n, _)| n == "T_XrefUser"), "{r:?}");
    }

    #[test]
    fn db_members_with_access_and_unmatched_member() {
        let m = project();
        let r = m
            .xref_references(&params(XrefTargetKind::Block, "DB_Global", Some("cycles")))
            .unwrap();
        let s = summary(&r);
        assert!(!s.is_empty());
        assert!(
            s.iter()
                .all(|(m, n, _)| m.as_deref() == Some("Cycles") && n == "T_XrefUser")
        );
        assert!(
            s.iter()
                .any(|(_, _, a)| matches!(a.as_deref(), Some("write" | "read_write"))),
            "{s:?}"
        );
        // Instance DB member: the FB's member, only through this DB.
        let r = m
            .xref_references(&params(XrefTargetKind::Block, "DB_Motor1", Some("Running")))
            .unwrap();
        assert_eq!(
            summary(&r),
            [(Some("Running".into()), "T_XrefUser".into(), Some("read".into()))]
        );
        // The whole DB: object-level and member items.
        let r = m
            .xref_references(&params(XrefTargetKind::Block, "DB_Global", None))
            .unwrap();
        assert!(
            r.items.iter().all(|i| i.member.as_deref() == Some("Cycles")),
            "{r:?}"
        );
        let r = m
            .xref_references(&params(XrefTargetKind::Block, "DB_Global", Some("Nope")))
            .unwrap();
        assert_eq!(r.unmatched_member.as_deref(), Some("Nope"));
        assert_eq!(r.available, ["Cycles"]);
        assert!(r.items.is_empty());
    }

    #[test]
    fn tags_udts_not_found_and_bound() {
        let m = project();
        let r = m
            .xref_references(&params(XrefTargetKind::Tag, "Start", None))
            .unwrap();
        assert_eq!(r.path.to_string(), "PLC_1/PLC tags/Default tag table/Start");
        assert_eq!(summary(&r), [(None, "T_XrefUser".into(), Some("read".into()))]);
        let r = m
            .xref_references(&params(XrefTargetKind::Udt, "UDT_Motor", None))
            .unwrap();
        assert_eq!(r.path.to_string(), "PLC_1/PLC data types/UDT_Motor");
        let e = m
            .xref_references(&params(XrefTargetKind::Block, "Nope", None))
            .unwrap_err();
        assert_eq!(e.code, tia_protocol::ErrorCode::NotFound);
        let mut p = params(XrefTargetKind::Block, "DB_Global", Some("Cycles"));
        p.max_items = Some(1);
        let r = m.xref_references(&p).unwrap();
        assert_eq!(r.items.len(), 1);
        assert!(r.truncated && r.total >= 2, "{r:?}");
    }
}
