//! DB members in `tia_code(action=find_references)` (ADR-0025): `"DB".member`, `DB.member`,
//! `"DB"."a b".c` and `DB.arr[1].x` resolve to the member symbol. A global DB's member is its own
//! (`member:block:DB/a`); an instance DB's member is its FB's (`member:block:FB/a`) and the result
//! is narrowed to the accesses through that DB (the FB's own `#a` and other instances are left out);
//! a DB typed by a PLC data type maps to the UDT's member. Reads and writes come from the analysis
//! (`kind`: read / write / read_write).

use tia_analysis::{Analysis, OwnerKind, Reference, Symbol};

/// Hint for `tia_tags(action=find_usages)` with a dotted name: DB members are no PLC tags.
pub(crate) fn usages_hint(name: &str) -> Option<String> {
    let (db, path) = split_member(name)?;
    Some(format!(
        "`{name}` looks like a DB member (DB `{db}`, member `{path}`), not a PLC tag: use \
         tia_code(action=find_references, plc=<plc>, symbol=\"\\\"{db}\\\".{path}\") (reads and writes)"
    ))
}

/// Adds [`usages_hint`] to an error of `find_usages` for a dotted name.
pub(crate) fn with_usages_hint(e: crate::respond::ToolError, name: &str) -> crate::respond::ToolError {
    match (usages_hint(name), e.hint.clone()) {
        (Some(h), Some(old)) => e.with_hint(format!("{h}; {old}")),
        (Some(h), None) => e.with_hint(h),
        (None, _) => e,
    }
}

/// Splits `"DB".a."b c"[1].d` / `DB.a` into the DB name and the member path (`a.b c.d`); `None`
/// when there is no `.` outside quotes.
pub(crate) fn split_member(s: &str) -> Option<(String, String)> {
    let s = s.trim();
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '"' if depth == 0 => quoted = !quoted,
            '[' if !quoted => depth += 1,
            ']' if !quoted => depth = depth.saturating_sub(1),
            '.' if !quoted && depth == 0 => parts.push(std::mem::take(&mut cur)),
            _ if depth > 0 => {}
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    if parts.len() < 2 || parts.iter().any(|p| p.trim().is_empty()) {
        return None;
    }
    let db = parts.remove(0).trim().to_owned();
    Some((db, parts.iter().map(|p| p.trim()).collect::<Vec<_>>().join(".")))
}

/// Text of an operand without quotes, lower case (for the "through this DB" filter).
fn plain(s: &str) -> String {
    s.replace('"', "").to_lowercase()
}

/// The member path with the declared spelling of each name (case-insensitive match through the
/// declared members and their children); unknown parts are kept as written.
fn declared_path(members: &[tia_analysis::Member], path: &str) -> String {
    let mut cur = members;
    let mut out: Vec<String> = Vec::new();
    for part in path.split('.') {
        let found = cur
            .iter()
            .find(|m| m.name == part)
            .or_else(|| cur.iter().find(|m| m.name.eq_ignore_ascii_case(part)));
        match found {
            Some(m) => {
                out.push(m.name.clone());
                cur = &m.children;
            }
            None => {
                out.push(part.to_owned());
                cur = &[];
            }
        }
    }
    out.join(".")
}

/// A DB member query: the member symbol and, for instance DBs, the DB the result is narrowed to.
pub(crate) struct MemberQuery {
    pub symbol: Symbol,
    pub via_db: Option<String>,
}

/// Resolves `s` as a DB member when it is `DB.member` and `DB` is a data block of the set.
pub(crate) fn resolve(a: &Analysis<'_>, s: &str) -> Option<MemberQuery> {
    let (db, path) = split_member(s)?;
    let p = a.project();
    let d = p.block(&db)?;
    match d.db_type.as_deref() {
        Some(t) if p.block(t).is_some() => Some(MemberQuery {
            symbol: Symbol::Member {
                owner_kind: OwnerKind::Block,
                owner: p.block(t)?.name.clone(),
                path: declared_path(&p.block(t)?.members, &path),
            },
            via_db: Some(d.name.clone()),
        }),
        Some(t) if p.udt(t).is_some() => Some(MemberQuery {
            symbol: Symbol::Member {
                owner_kind: OwnerKind::Udt,
                owner: p.udt(t)?.name.clone(),
                path: declared_path(&p.udt(t)?.members, &path),
            },
            via_db: Some(d.name.clone()),
        }),
        _ => Some(MemberQuery {
            symbol: Symbol::Member {
                owner_kind: OwnerKind::Block,
                owner: d.name.clone(),
                path: declared_path(&d.members, &path),
            },
            via_db: None,
        }),
    }
}

/// References of `q`: for instance / UDT-typed DBs only the accesses through that DB, plus the
/// declaration in the FB / UDT.
pub(crate) fn references(a: &Analysis<'_>, q: &MemberQuery) -> Vec<Reference> {
    let all = a.find_references(&q.symbol);
    let Some(db) = &q.via_db else { return all };
    let prefix = format!("{}.", plain(db));
    all.into_iter()
        .filter(|r| matches!(r.kind, tia_analysis::RefKind::Declaration) || plain(&r.text).contains(&prefix))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_quoted_and_plain_forms() {
        assert_eq!(
            split_member("\"DB_Global\".Cycles"),
            Some(("DB_Global".into(), "Cycles".into()))
        );
        assert_eq!(
            split_member("DB_Global.Cycles"),
            Some(("DB_Global".into(), "Cycles".into()))
        );
        assert_eq!(
            split_member("\"My DB\".\"a b\".arr[1].x"),
            Some(("My DB".into(), "a b.arr.x".into()))
        );
        assert_eq!(split_member("\"Start\""), None);
        assert_eq!(split_member("\"a.b\""), None);
        assert_eq!(split_member("DB."), None);
    }

    fn read(rel: &str) -> String {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(rel),
        )
        .unwrap()
    }

    const MAIN: &str = "ORGANIZATION_BLOCK \"Main\"
{ S7_Optimized_Access := 'TRUE' }
VERSION : 0.1
   VAR_TEMP
      r : Bool;
   END_VAR

BEGIN
\t\"DB_Global\".Cycles := \"DB_Global\".Cycles + 1;
\t#r := \"DB_Motor1\".Running;
END_ORGANIZATION_BLOCK
";

    /// The fixture project (SCL sources of tests/fixtures/scl) with a `Main` that reads and writes
    /// `"DB_Global".Cycles` and reads `"DB_Motor1".Running` (instance DB of FB_Motor).
    fn project() -> tia_analysis::Project {
        let mut files: Vec<(String, String)> =
            ["UDT_Motor", "FB_Motor", "DB_Motor1", "FC_Scale", "DB_Global"]
                .iter()
                .map(|n| (format!("{n}.scl"), read(&format!("tests/fixtures/scl/{n}.scl"))))
                .collect();
        files.push(("Main.scl".into(), MAIN.into()));
        tia_analysis::Loader::new().load_files(&files)
    }

    #[test]
    fn global_and_instance_db_members_with_read_and_write() {
        use tia_analysis::RefKind;
        let p = project();
        let a = Analysis::new(&p);
        for q in ["\"DB_Global\".Cycles", "DB_Global.Cycles", "db_global.cycles"] {
            let m = resolve(&a, q).unwrap();
            assert_eq!(m.symbol.id(), "member:block:DB_Global/Cycles", "{q}");
            let kinds: Vec<_> = references(&a, &m).iter().map(|r| r.kind).collect();
            assert!(
                kinds.contains(&RefKind::Read) || kinds.contains(&RefKind::ReadWrite),
                "{q}: {kinds:?}"
            );
            assert!(
                kinds.contains(&RefKind::Write) || kinds.contains(&RefKind::ReadWrite),
                "{q}: {kinds:?}"
            );
        }
        let m = resolve(&a, "\"DB_Motor1\".Running").unwrap();
        assert_eq!(m.symbol.id(), "member:block:FB_Motor/Running");
        assert_eq!(m.via_db.as_deref(), Some("DB_Motor1"));
        let refs = references(&a, &m);
        let reads: Vec<_> = refs.iter().filter(|r| r.kind == RefKind::Read).collect();
        assert_eq!(reads.len(), 1, "{refs:?}");
        assert_eq!(reads[0].location.unit, "Main");
        // FB_Motor's own `#Running` accesses are not accesses through DB_Motor1.
        assert!(
            refs.iter()
                .all(|r| r.location.unit != "FB_Motor" || r.kind == RefKind::Declaration),
            "{refs:?}"
        );
        assert!(resolve(&a, "\"Start\"").is_none());
        assert!(resolve(&a, "NoSuchDb.x").is_none());
    }
}
