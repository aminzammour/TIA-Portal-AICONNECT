//! Names instead of full paths (field report): a `group` parameter may be the full path
//! (`PLC_1/Program blocks/-- FC -- UNIT1`), a path below the PLC's system folder
//! (`Program blocks/Motors/Sub` or `Motors/Sub`) or a group name alone when it is unique in the
//! PLC; `tia_tags(action=find_usages)` with `plc` + `name` finds the tag table holding the tag.
//! Ambiguous names fail with `VALIDATION_FAILED` and the candidates. Full paths pass unchanged
//! without any worker call.

use tia_protocol::methods::rpc;
use tia_protocol::{ErrorCode, ListTagsParams, ObjectPath, PlcParams, TreeParams};
use tia_supervisor::WorkerConnection;

use crate::core::{Core, rpc_call};
use crate::respond::ToolError;
use crate::tools::{BlocksArgs, DbArgs, HwArgs, TagsArgs, ToolCall, UdtArgs};

/// System folders of a PLC software, below which groups live.
pub(crate) const PROGRAM_BLOCKS: &str = "Program blocks";
pub(crate) const PLC_TAGS: &str = "PLC tags";
pub(crate) const PLC_DATA_TYPES: &str = "PLC data types";

/// Depth of the group search below a system folder.
const GROUP_SEARCH_DEPTH: u32 = 16;
/// Candidates named in an ambiguity error.
const MAX_CANDIDATES: usize = 20;
/// Pages of `project.tree` / `tags.list_tags` read at most while searching.
const MAX_PAGES: usize = 50;

/// How a `group` argument relates to the PLC, before any worker call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GroupRef {
    /// Already a full path of this PLC (first segment = the PLC name): used as is.
    Full,
    /// Starts with the system folder: the full path is the PLC name + it.
    BelowPlc(ObjectPath),
    /// A group name or a path below the system folder without it: searched in the PLC.
    Search,
}

/// Classify `group` for PLC `plc` and system folder `folder`.
pub(crate) fn classify_group(plc: &str, folder: &str, group: &ObjectPath) -> GroupRef {
    let segs = group.segments();
    if segs.first().map(String::as_str) == Some(plc) {
        return GroupRef::Full;
    }
    if segs.first().map(String::as_str) == Some(folder) {
        let full = std::iter::once(plc.to_owned()).chain(segs.iter().cloned());
        if let Ok(p) = ObjectPath::from_segments(full) {
            return GroupRef::BelowPlc(p);
        }
    }
    GroupRef::Search
}

/// Group nodes (kind `...Group`) below `folder` whose path ends with the segments of `group`:
/// exact names first; only when none matches exactly, a case-insensitive match.
pub(crate) fn match_groups(nodes: &[(ObjectPath, String)], group: &ObjectPath) -> Vec<ObjectPath> {
    let want = group.segments();
    let ends_with = |p: &ObjectPath, eq: &dyn Fn(&str, &str) -> bool| {
        let s = p.segments();
        s.len() > want.len() && s[s.len() - want.len()..].iter().zip(want).all(|(a, b)| eq(a, b))
    };
    let groups = || nodes.iter().filter(|(_, kind)| kind.contains("Group"));
    let exact: Vec<ObjectPath> = groups()
        .filter(|(p, _)| ends_with(p, &|a, b| a == b))
        .map(|(p, _)| p.clone())
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    groups()
        .filter(|(p, _)| ends_with(p, &|a, b| a.to_lowercase() == b.to_lowercase()))
        .map(|(p, _)| p.clone())
        .collect()
}

fn candidates_text(c: &[impl std::fmt::Display]) -> String {
    let shown: Vec<String> = c.iter().take(MAX_CANDIDATES).map(|p| format!("`{p}`")).collect();
    let more = c.len().saturating_sub(MAX_CANDIDATES);
    if more > 0 {
        format!("{} and {more} more", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

impl Core {
    /// Replace short `group` / missing `table` arguments of `call` by full paths (see module doc).
    pub(crate) async fn resolve_names(
        &self,
        w: &dyn WorkerConnection,
        call: &mut ToolCall,
    ) -> Result<(), ToolError> {
        let (plc, folder, group) = match call {
            // Field report: tia_hw(list, device="PLC_1") named the PLC software; hardware lives on the
            // device that holds it (`Devices/<device>`).
            ToolCall::Hw(
                HwArgs::List { device: Some(p) }
                | HwArgs::Describe { path: p }
                | HwArgs::ListAddresses { path: p, .. },
            ) => {
                if let Some(d) = plc_device(w, p).await {
                    *p = d;
                }
                return Ok(());
            }
            ToolCall::Tags(TagsArgs::FindUsages { table, plc, name }) => {
                if table.is_none() {
                    let Some(p) = plc.as_deref() else {
                        return Err(ToolError::validation(
                            "find_usages needs the tag table (`table`) or the PLC software name (`plc`)",
                        )
                        .with_hint(
                            "e.g. {\"action\":\"find_usages\",\"plc\":\"PLC_1\",\"name\":\"Start\"}",
                        ));
                    };
                    let (t, actual) = find_tag_table(w, p, name)
                        .await
                        .map_err(|e| crate::code_members::with_usages_hint(e, name))?;
                    *table = Some(t);
                    *name = actual;
                }
                return Ok(());
            }
            ToolCall::Blocks(
                BlocksArgs::List { plc, group, .. }
                | BlocksArgs::ImportSd { plc, group, .. }
                | BlocksArgs::LadCheckTia { plc, group, .. }
                | BlocksArgs::ImportXml { plc, group, .. }
                | BlocksArgs::CreateFromSource { plc, group, .. },
            )
            | ToolCall::Db(
                DbArgs::CreateGlobal { plc, group, .. }
                | DbArgs::CreateInstance { plc, group, .. }
                | DbArgs::Import { plc, group, .. },
            ) => (plc.clone(), PROGRAM_BLOCKS, group),
            ToolCall::Udt(UdtArgs::Create { plc, group, .. } | UdtArgs::Import { plc, group, .. }) => {
                (plc.clone(), PLC_DATA_TYPES, group)
            }
            ToolCall::Tags(
                TagsArgs::CreateTable { plc, group, .. } | TagsArgs::ImportTable { plc, group, .. },
            ) => (plc.clone(), PLC_TAGS, group),
            _ => return Ok(()),
        };
        let Some(g) = group.as_ref() else {
            return Ok(());
        };
        match classify_group(&plc, folder, g) {
            GroupRef::Full => {}
            GroupRef::BelowPlc(p) => *group = Some(p),
            GroupRef::Search => *group = Some(find_group(w, &plc, folder, g).await?),
        }
        Ok(())
    }
}

/// Search `group` (a name or a relative path) among the groups below `<plc>/<folder>`.
async fn find_group(
    w: &dyn WorkerConnection,
    plc: &str,
    folder: &str,
    group: &ObjectPath,
) -> Result<ObjectPath, ToolError> {
    let root = ObjectPath::from_segments([plc, folder]).map_err(|e| ToolError::validation(e.to_string()))?;
    let mut nodes = Vec::new();
    let mut cursor = None;
    for _ in 0..MAX_PAGES {
        let r = rpc_call::<rpc::ProjectTree>(
            w,
            &TreeParams {
                root: Some(root.clone()),
                depth: Some(GROUP_SEARCH_DEPTH),
                cursor: cursor.take(),
                limit: Some(tia_protocol::page::MAX_LIMIT),
            },
        )
        .await?;
        nodes.extend(r.nodes.into_iter().map(|n| (n.path, n.kind)));
        match r.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    let found = match_groups(&nodes, group);
    match found.len() {
        1 => Ok(found.into_iter().next().expect("one")),
        0 => Err(ToolError::new(
            ErrorCode::NotFound,
            format!("no group `{group}` below `{root}` (searched by name and by path below {folder})"),
        )
        .with_hint(format!(
            "give the full path, or list the groups: tia_project(action=tree, root=\"{root}\", depth=4)"
        ))),
        _ => Err(ToolError::validation(format!(
            "group `{group}` is ambiguous in `{plc}`: {} groups match: {}",
            found.len(),
            candidates_text(&found)
        ))
        .with_hint("give one of the candidates as group (full path)")),
    }
}

/// `Some(device path)` when `p` is the name of a PLC software (one segment, no `Devices/` prefix):
/// the device that holds it. Anything else stays as given (the worker reports a wrong kind).
async fn plc_device(w: &dyn WorkerConnection, p: &ObjectPath) -> Option<ObjectPath> {
    let segs = p.segments();
    if segs.len() != 1 {
        return None;
    }
    // Best effort: without the list the path goes on unchanged and the worker names the kind.
    let Ok(r) = rpc_call::<rpc::ProjectListPlcSoftware>(w, &tia_protocol::EmptyParams {}).await else {
        return None;
    };
    r.plcs
        .into_iter()
        .find(|s| s.name == segs[0] && s.device_path != *p)
        .map(|s| s.device_path)
}

/// The tag table of `plc` that holds tag `name` (exact name; case-insensitive only when no table
/// has the exact name). Returns the table path and the tag name as TIA spells it.
async fn find_tag_table(
    w: &dyn WorkerConnection,
    plc: &str,
    name: &str,
) -> Result<(ObjectPath, String), ToolError> {
    let tables = rpc_call::<rpc::TagsListTables>(w, &PlcParams { plc: plc.to_owned() })
        .await?
        .tables;
    let mut exact = Vec::new();
    let mut folded = Vec::new();
    for t in tables.iter().filter(|t| t.tag_count > 0) {
        let mut cursor = None;
        for _ in 0..MAX_PAGES {
            let r = rpc_call::<rpc::TagsListTags>(
                w,
                &ListTagsParams {
                    table: t.path.clone(),
                    cursor: cursor.take(),
                    limit: Some(tia_protocol::page::MAX_LIMIT),
                },
            )
            .await?;
            for tag in &r.tags {
                if tag.name == name {
                    exact.push((t.path.clone(), tag.name.clone()));
                } else if tag.name.to_lowercase() == name.to_lowercase() {
                    folded.push((t.path.clone(), tag.name.clone()));
                }
            }
            match r.next_cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
    }
    let found = if exact.is_empty() { folded } else { exact };
    match found.len() {
        1 => Ok(found.into_iter().next().expect("one")),
        0 => Err(ToolError::new(
            ErrorCode::NotFound,
            format!(
                "no tag `{name}` in any of the {} tag tables of `{plc}`",
                tables.len()
            ),
        )
        .with_hint(format!(
            "list the tag tables: tia_tags(action=list_tables, plc=\"{plc}\")"
        ))),
        _ => {
            let paths: Vec<&ObjectPath> = found.iter().map(|(p, _)| p).collect();
            Err(ToolError::validation(format!(
                "tag `{name}` is in {} tag tables of `{plc}`: {}",
                found.len(),
                candidates_text(&paths)
            ))
            .with_hint("give the tag table as `table`"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> ObjectPath {
        ObjectPath::parse(s).unwrap()
    }

    #[test]
    fn classify_full_relative_and_names() {
        assert_eq!(
            classify_group("PLC_1", PROGRAM_BLOCKS, &p("PLC_1/Program blocks/-- FC -- UNIT1")),
            GroupRef::Full
        );
        assert_eq!(
            classify_group("PLC_1", PROGRAM_BLOCKS, &p("Program blocks/Motors")),
            GroupRef::BelowPlc(p("PLC_1/Program blocks/Motors"))
        );
        assert_eq!(
            classify_group("PLC_1", PLC_TAGS, &p("PLC tags/G")),
            GroupRef::BelowPlc(p("PLC_1/PLC tags/G"))
        );
        assert_eq!(
            classify_group("PLC_1", PROGRAM_BLOCKS, &p("-- FC -- UNIT1")),
            GroupRef::Search
        );
        assert_eq!(
            classify_group("PLC_1", PROGRAM_BLOCKS, &p("Motors/Sub")),
            GroupRef::Search
        );
        // The folder of another kind is not a prefix here.
        assert_eq!(
            classify_group("PLC_1", PROGRAM_BLOCKS, &p("PLC tags/G")),
            GroupRef::Search
        );
    }

    fn nodes() -> Vec<(ObjectPath, String)> {
        [
            ("PLC_1/Program blocks/-- FC -- UNIT1", "PlcBlockUserGroup"),
            ("PLC_1/Program blocks/-- FC -- UNIT1/FC_1", "PlcBlock"),
            ("PLC_1/Program blocks/Motors", "PlcBlockUserGroup"),
            ("PLC_1/Program blocks/Motors/Sub", "PlcBlockUserGroup"),
            ("PLC_1/Program blocks/Pumps/Sub", "PlcBlockUserGroup"),
            ("PLC_1/Program blocks/Pumps/Motors", "PlcBlock"),
        ]
        .into_iter()
        .map(|(a, b)| (p(a), b.to_owned()))
        .collect()
    }

    #[test]
    fn unique_name_relative_path_ambiguity_and_case() {
        let n = nodes();
        assert_eq!(
            match_groups(&n, &p("-- FC -- UNIT1")),
            vec![p("PLC_1/Program blocks/-- FC -- UNIT1")]
        );
        // A block with the same name is not a group.
        assert_eq!(
            match_groups(&n, &p("Motors")),
            vec![p("PLC_1/Program blocks/Motors")]
        );
        // Ambiguous name: both candidates.
        assert_eq!(match_groups(&n, &p("Sub")).len(), 2);
        // A relative path disambiguates.
        assert_eq!(
            match_groups(&n, &p("Pumps/Sub")),
            vec![p("PLC_1/Program blocks/Pumps/Sub")]
        );
        // Case-insensitive only as a fallback.
        assert_eq!(
            match_groups(&n, &p("motors")),
            vec![p("PLC_1/Program blocks/Motors")]
        );
        assert!(match_groups(&n, &p("Nope")).is_empty());
        // The system folder itself never matches (the path must be longer than the name).
        assert!(match_groups(&n, &p("PLC_1/Program blocks/Motors")).is_empty());
    }

    #[test]
    fn candidates_are_bounded() {
        let many: Vec<String> = (0..25).map(|i| format!("g{i}")).collect();
        let t = candidates_text(&many);
        assert!(t.ends_with("and 5 more"), "{t}");
    }
}
