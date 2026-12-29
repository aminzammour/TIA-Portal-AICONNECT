//! M2 write operations on the in-memory model (`docs/worker-protocol.md` §6.1).
//!
//! These operations always mutate `self`. The worker runs them on a clone of the open project and
//! commits the clone only when the call succeeded and is not a `dry_run`: a failed or dry-run call
//! can therefore never change `project.hash`, and multi-object calls are all-or-nothing by
//! construction.
//!
//! Fake decisions (mirroring TIA where known, documented for the contract cases):
//! - Block, type and tag names are unique per PLC software, case-insensitively; blocks and PLC data
//!   types share one namespace; tags and user constants share another.
//! - `udt.delete` / `blocks.delete` are allowed while the object is still used (TIA deletes, the
//!   users become inconsistent): `plc.compile` then reports an error on each user, and
//!   `blocks.list` reports `consistent:false`.
//! - Renaming a tag or a block updates the quoted references (`"Name"`) in SCL bodies, member data
//!   types and instance-DB links of the PLC, like TIA's symbolic references.
//! - `overwrite:true` replaces an existing block in place (keeping its group and, when the number
//!   space matches, its number); it never replaces an object of the other namespace kind.
//! - `blocks.import_xml` only understands the fake's own exports (`FakeBlockExport` /
//!   `FakeTypeExport`); anything else is `IMPORT_FAILED`.

use std::collections::BTreeSet;

use serde_json::json;
use tia_protocol::{
    BlockKind, CompileMessage, CompileResult, CompileState, ConstantInfo, CreateConstantParams,
    CreateFromSourceResult, CreateInstanceResult, CreateTagsBulkResult, DeleteTagsBulkResult, ErrorCode,
    ImportSdResult, InterfaceMember, InterfaceSection, ListConstantsResult, NewTag, ObjectPath,
    PathChangedResult, SetStartValuesResult, SetTagParams, Severity, TableChangedResult, TagChangedResult,
    TagUsage, TagUsagesResult, UdtExportFormat, XrefSource,
};

use crate::error::{FakeError, FakeResult};
use crate::model::{
    Block, BlockGroup, FakeProject, Node, PLC_DATA_TYPES, PLC_TAGS, PROGRAM_BLOCKS, RenderedExport, TagTable,
    Udt, file_safe, join, kind_str, path_of, validate_tag_name, xml_escape,
};
use crate::scl_source::{self, SourceError, SourceUnit, UnitKind};

#[path = "model_tags.rs"]
mod tags;

/// Location of a block: group index chain and index in that group.
pub(crate) type BlockLoc = (Vec<usize>, usize);

/// Outcome of `blocks.create_from_source` / `blocks.import_sd` once generation / import succeeded. `RolledBack`: the generated
/// blocks do not compile, the newly created ones were deleted again; the model must still be
/// committed (overwritten objects keep the generated version, as on real TIA) and the error returned.
#[derive(Debug)]
pub enum SourceOutcome<T = CreateFromSourceResult> {
    Generated(T),
    RolledBack(FakeError),
}

impl<T> SourceOutcome<T> {
    pub fn into_result(self) -> FakeResult<T> {
        match self {
            SourceOutcome::Generated(r) => Ok(r),
            SourceOutcome::RolledBack(e) => Err(e),
        }
    }
}

fn validate_object_name(what: &str, name: &str) -> FakeResult<()> {
    if name.is_empty()
        || name.trim() != name
        || name.chars().count() > 128
        || name.chars().any(|c| c.is_control() || c == '"')
    {
        return Err(FakeError::validation(format!("invalid {what} name `{name}`"))
            .with_details(json!({ "name": name })));
    }
    Ok(())
}

fn validate_address(address: &str) -> FakeResult<()> {
    if !address.is_empty() && !address.starts_with('%') {
        return Err(
            FakeError::validation(format!("invalid logical address `{address}`"))
                .with_details(json!({ "address": address })),
        );
    }
    Ok(())
}

fn already_exists(what: &str, path: &ObjectPath) -> FakeError {
    FakeError::new(
        ErrorCode::AlreadyExists,
        format!("{what} `{path}` already exists"),
    )
    .with_details(json!({ "path": path.to_string() }))
}

fn child_not_found(parent: &ObjectPath, name: &str) -> FakeError {
    FakeError::not_found(
        parent
            .join(name)
            .map_or_else(|_| format!("{parent}/{name}"), |p| p.to_string()),
    )
}

/// `COMPILE_FAILED` for a source generation error, shaped like TIA (`Row 000005: ...`).
fn compile_failed(file_name: &str, err: &SourceError) -> FakeError {
    let msg = CompileMessage {
        path: file_name.to_owned(),
        severity: Severity::Error,
        description: err.text(),
        line: Some(u32::try_from(err.row).unwrap_or(u32::MAX)),
    };
    FakeError::new(
        ErrorCode::CompileFailed,
        format!(
            "generating blocks from source \"{file_name}\" failed: {}",
            err.text()
        ),
    )
    .with_details(json!({ "file_name": file_name, "messages": [msg] }))
}

/// Number space of a block kind: OB, FB, FC and DB numbers are independent.
const fn number_space(kind: BlockKind) -> u8 {
    match kind {
        BlockKind::Ob => 0,
        BlockKind::Fb => 1,
        BlockKind::Fc => 2,
        BlockKind::GlobalDB | BlockKind::InstanceDB | BlockKind::ArrayDB => 3,
    }
}

fn kind_from_str(s: &str) -> Option<BlockKind> {
    Some(match s {
        "OB" => BlockKind::Ob,
        "FB" => BlockKind::Fb,
        "FC" => BlockKind::Fc,
        "GlobalDB" => BlockKind::GlobalDB,
        "InstanceDB" => BlockKind::InstanceDB,
        "ArrayDB" => BlockKind::ArrayDB,
        _ => return None,
    })
}

/// Insert keeping the vector sorted by name, so the model (and its hash) does not depend on the
/// order of past operations (delete + re-create restores the identical hash).
pub(crate) fn insert_sorted<T>(v: &mut Vec<T>, item: T, name: impl Fn(&T) -> &String) {
    let pos = v.partition_point(|x| name(x) < name(&item));
    v.insert(pos, item);
}

fn for_each_block_mut(g: &mut BlockGroup, f: &mut impl FnMut(&mut Block)) {
    for b in &mut g.blocks {
        f(b);
    }
    for sub in &mut g.groups {
        for_each_block_mut(sub, f);
    }
}

fn unquote(s: &str) -> Option<&str> {
    s.strip_prefix('"').and_then(|r| r.strip_suffix('"'))
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Value of attribute `key` in one line of the fake export.
fn xml_attr(line: &str, key: &str) -> Option<String> {
    let pat = format!(" {key}=\"");
    let start = line.find(&pat)? + pat.len();
    let len = line[start..].find('"')?;
    Some(xml_unescape(&line[start..start + len]))
}

/// Interface members of `<Member .../>` lines, grouped by `<Section>`.
fn xml_sections(content: &str) -> Vec<InterfaceSection> {
    let mut sections: Vec<InterfaceSection> = Vec::new();
    for line in content.lines().map(str::trim) {
        if line.starts_with("<Section ") {
            sections.push(InterfaceSection {
                name: xml_attr(line, "name").unwrap_or_default(),
                members: Vec::new(),
            });
        } else if line.starts_with("<Member ")
            && let (Some(name), Some(datatype)) = (xml_attr(line, "name"), xml_attr(line, "datatype"))
        {
            let m = InterfaceMember {
                name,
                datatype,
                start_value: xml_attr(line, "startValue"),
                comment: None,
                retain: None,
            };
            match sections.last_mut() {
                Some(s) => s.members.push(m),
                None => sections.push(InterfaceSection {
                    name: "Static".into(),
                    members: vec![m],
                }),
            }
        }
    }
    sections
}

/// What a fake export document contains.
enum FakeDocument {
    Block(Block),
    Type(Udt),
}

fn import_failed(message: impl Into<String>) -> FakeError {
    FakeError::new(ErrorCode::ImportFailed, message)
}

/// Like V21 (field report 2026-12-14, docs/verified-facts.md): TIA exports a `Sub` box made through
/// SIMATIC SD with a `Card` template and refuses that very export on import, before any change.
fn refuse_card_on_sub(content: &str) -> FakeResult<()> {
    match tia_ir::xml::import_fix::drop_part_template(content, "Card", "Sub") {
        Ok((_, n)) if n > 0 => Err(import_failed("Error when calling method 'Import' of type 'Siemens.Engineering.SW.Blocks.PlcBlockComposition'.").with_details(json!({"messages": [
            "Error when calling method 'Import' of type 'Siemens.Engineering.SW.Blocks.PlcBlockComposition'.",
            "Cannot create the 'SW.Blocks.CompileUnit' object with Simatic ML ID 'D'.",
            "Error when calling method 'Create' of type 'Siemens.Engineering.SW.Blocks.CompileUnitComposition'.",
            "The node 'TemplateValue' with the name 'Card' and the type 'cardinality' is invalid at the element 'Sub' with UID '24'."
        ]}))),
        _ => Ok(()),
    }
}

fn parse_fake_document(content: &str) -> FakeResult<FakeDocument> {
    let not_ours = || {
        import_failed(
            "the document is not an export this worker can import (the fake only imports its own \
             FakeBlockExport / FakeTypeExport documents and SimaticML block exports)",
        )
    };
    if crate::simatic_ml::is_simatic_ml(content) {
        return crate::simatic_ml::block_from_simatic_ml(content)
            .map(FakeDocument::Block)
            .map_err(|e| import_failed(format!("the SimaticML document cannot be imported: {e}")));
    }
    if content.contains("<FakeTypeExport generator=\"tia-fake-worker\"") {
        let line = content
            .lines()
            .map(str::trim)
            .find(|l| l.starts_with("<Type "))
            .ok_or_else(not_ours)?;
        let name = xml_attr(line, "name").ok_or_else(not_ours)?;
        let members = xml_sections(content)
            .into_iter()
            .flat_map(|s| s.members)
            .collect();
        return Ok(FakeDocument::Type(Udt { name, members }));
    }
    if !content.contains("<FakeBlockExport generator=\"tia-fake-worker\"") {
        return Err(not_ours());
    }
    let line = content
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("<Block "))
        .ok_or_else(not_ours)?;
    let kind = xml_attr(line, "kind")
        .as_deref()
        .and_then(kind_from_str)
        .ok_or_else(not_ours)?;
    let name = xml_attr(line, "name").ok_or_else(not_ours)?;
    let number = xml_attr(line, "number")
        .and_then(|n| n.parse().ok())
        .ok_or_else(not_ours)?;
    let language = xml_attr(line, "language").ok_or_else(not_ours)?;
    let body = match (content.find("<Body>"), content.find("</Body>")) {
        (Some(a), Some(b)) if a < b => xml_unescape(&content[a + "<Body>".len()..b]),
        _ => return Err(not_ours()),
    };
    Ok(FakeDocument::Block(Block {
        name,
        kind,
        number,
        language,
        sections: xml_sections(content),
        body,
        instance_of: xml_attr(line, "instanceOf"),
        start_values: Default::default(),
        sd: None,
        simatic_ml: None,
        sd_res: None,
    }))
}

/// Interface sections a block generated from source has, by kind (same layout as the sample).
fn block_from_unit(u: &SourceUnit) -> Block {
    let (kind, language, layout): (BlockKind, &str, &[&str]) = match u.kind {
        UnitKind::Fb => (
            BlockKind::Fb,
            "SCL",
            &["Input", "Output", "InOut", "Static", "Temp", "Constant"],
        ),
        UnitKind::Fc => (
            BlockKind::Fc,
            "SCL",
            &["Input", "Output", "InOut", "Temp", "Constant"],
        ),
        UnitKind::Ob => (BlockKind::Ob, "SCL", &["Input", "Temp", "Constant"]),
        UnitKind::Db if u.instance_of.is_some() => (BlockKind::InstanceDB, "DB", &[]),
        UnitKind::Db | UnitKind::Type => (BlockKind::GlobalDB, "DB", &["Static"]),
    };
    let members_of = |sec: &str| -> Vec<InterfaceMember> {
        u.sections
            .iter()
            .filter(|(n, _)| n == sec)
            .flat_map(|(_, ms)| ms)
            .map(|m| InterfaceMember {
                name: m.name.clone(),
                datatype: m.datatype.clone(),
                start_value: m.start_value.clone(),
                comment: None,
                retain: None,
            })
            .collect()
    };
    let mut sections: Vec<InterfaceSection> = layout
        .iter()
        .map(|s| InterfaceSection {
            name: (*s).into(),
            members: members_of(s),
        })
        .collect();
    if let Some(rt) = &u.return_type {
        sections.push(InterfaceSection {
            name: "Return".into(),
            members: vec![InterfaceMember {
                name: "Ret_Val".into(),
                datatype: rt.clone(),
                start_value: None,
                comment: None,
                retain: None,
            }],
        });
    }
    Block {
        name: u.name.clone(),
        kind,
        number: 0,
        language: language.into(),
        sections,
        // TIA keeps the line break after `BEGIN` of an SCL source: the code section starts with an
        // empty line 1 (docs/verified-facts.md, "SCL code section line numbers").
        body: if u.body.is_empty() {
            String::new()
        } else {
            format!("\n{}", u.body)
        },
        instance_of: u.instance_of.as_ref().map(|(fb, _)| fb.clone()),
        start_values: Default::default(),
        sd: None,
        simatic_ml: None,
        sd_res: None,
    }
}

impl FakeProject {
    // ----------------------------------------------------------------------------------------
    // Navigation helpers

    pub(crate) fn group_mut(&mut self, plc: usize, idx: &[usize]) -> &mut BlockGroup {
        let mut g = &mut self.plcs[plc].program;
        for &i in idx {
            g = &mut g.groups[i];
        }
        g
    }

    fn group_path(&self, plc: usize, chain: &[usize]) -> ObjectPath {
        let mut p = path_of(&[&self.plcs[plc].name, PROGRAM_BLOCKS]);
        let mut g = &self.plcs[plc].program;
        for &i in chain {
            g = &g.groups[i];
            p = join(&p, &g.name);
        }
        p
    }

    pub(crate) fn udt_path(&self, plc: usize, name: &str) -> ObjectPath {
        path_of(&[&self.plcs[plc].name, PLC_DATA_TYPES, name])
    }

    fn tables_path(&self, plc: usize) -> ObjectPath {
        path_of(&[&self.plcs[plc].name, PLC_TAGS])
    }

    /// Block of a PLC by name (case-insensitive).
    pub(crate) fn locate_block(&self, plc: usize, name: &str) -> Option<BlockLoc> {
        fn walk(g: &BlockGroup, chain: &mut Vec<usize>, name: &str) -> Option<BlockLoc> {
            if let Some(i) = g.blocks.iter().position(|b| b.name.eq_ignore_ascii_case(name)) {
                return Some((chain.clone(), i));
            }
            for (i, sub) in g.groups.iter().enumerate() {
                chain.push(i);
                if let Some(r) = walk(sub, chain, name) {
                    return Some(r);
                }
                chain.pop();
            }
            None
        }
        walk(&self.plcs[plc].program, &mut Vec::new(), name)
    }

    pub(crate) fn block_path_of(&self, plc: usize, loc: &BlockLoc) -> ObjectPath {
        join(
            &self.group_path(plc, &loc.0),
            &self.group(plc, &loc.0).blocks[loc.1].name,
        )
    }

    pub(crate) fn find_udt(&self, plc: usize, name: &str) -> Option<usize> {
        self.plcs[plc]
            .udts
            .iter()
            .position(|u| u.name.eq_ignore_ascii_case(name))
    }

    /// Group chain of an optional `group` param (a block group of `plc`; the system group if absent).
    pub(crate) fn block_group_chain(&self, plc: usize, group: Option<&ObjectPath>) -> FakeResult<Vec<usize>> {
        match group {
            None => Ok(Vec::new()),
            Some(g) => match self.resolve(g)? {
                Node::BlockGroup { plc: p, group } if p == plc => Ok(group),
                other => Err(FakeError::wrong_kind(
                    g,
                    "a block group of this PLC",
                    self.kind(&other),
                )),
            },
        }
    }

    /// Smallest free number of the kind's number space (`preferred` if free), ignoring `except`.
    fn free_number(
        &self,
        plc: usize,
        kind: BlockKind,
        preferred: Option<u32>,
        except: Option<&BlockLoc>,
    ) -> u32 {
        fn walk(
            g: &BlockGroup,
            chain: &mut Vec<usize>,
            space: u8,
            except: Option<&BlockLoc>,
            used: &mut BTreeSet<u32>,
        ) {
            for (i, b) in g.blocks.iter().enumerate() {
                let me = except.is_some_and(|(c, j)| c == chain && *j == i);
                if !me && number_space(b.kind) == space {
                    used.insert(b.number);
                }
            }
            for (i, sub) in g.groups.iter().enumerate() {
                chain.push(i);
                walk(sub, chain, space, except, used);
                chain.pop();
            }
        }
        let mut used = BTreeSet::new();
        walk(
            &self.plcs[plc].program,
            &mut Vec::new(),
            number_space(kind),
            except,
            &mut used,
        );
        match preferred {
            Some(n) if n > 0 && !used.contains(&n) => n,
            _ => (1..).find(|n| !used.contains(n)).expect("a free number exists"),
        }
    }

    /// Put `b` in place of the block at `existing`, or append it to group `chain` with a free number.
    fn place_block(
        &mut self,
        plc: usize,
        chain: &[usize],
        mut b: Block,
        existing: Option<BlockLoc>,
    ) -> ObjectPath {
        match existing {
            Some(loc) => {
                let old = &self.group(plc, &loc.0).blocks[loc.1];
                let keep = (number_space(old.kind) == number_space(b.kind)).then_some(old.number);
                let preferred = if b.number > 0 { Some(b.number) } else { keep };
                b.number = self.free_number(plc, b.kind, preferred.or(keep), Some(&loc));
                self.group_mut(plc, &loc.0).blocks[loc.1] = b;
                self.block_path_of(plc, &loc)
            }
            None => {
                let preferred = (b.number > 0).then_some(b.number);
                b.number = self.free_number(plc, b.kind, preferred, None);
                let name = b.name.clone();
                insert_sorted(&mut self.group_mut(plc, chain).blocks, b, |x| &x.name);
                join(&self.group_path(plc, chain), &name)
            }
        }
    }

    /// Replace quoted references `"old"` by `"new"` in SCL bodies (and, for blocks, member data
    /// types and instance-DB links) of every block of the PLC.
    fn rename_references(&mut self, plc: usize, old: &str, new: &str, block_refs: bool) {
        let (from, to) = (format!("\"{old}\""), format!("\"{new}\""));
        for_each_block_mut(&mut self.plcs[plc].program, &mut |b| {
            if b.body.contains(&from) {
                b.body = b.body.replace(&from, &to);
            }
            if let Some(sd) = &mut b.sd
                && sd.contains(&from)
            {
                *sd = sd.replace(&from, &to);
            }
            if block_refs {
                if b.instance_of.as_deref() == Some(old) {
                    b.instance_of = Some(new.to_owned());
                }
                for m in b.sections.iter_mut().flat_map(|s| &mut s.members) {
                    if m.datatype == from {
                        m.datatype.clone_from(&to);
                    }
                }
            }
        });
    }

    /// Path of a block or type named `name` in the PLC's shared block/type namespace.
    fn block_or_type_named(&self, plc: usize, name: &str) -> Option<ObjectPath> {
        if let Some(loc) = self.locate_block(plc, name) {
            return Some(self.block_path_of(plc, &loc));
        }
        self.find_udt(plc, name)
            .map(|u| self.udt_path(plc, &self.plcs[plc].udts[u].name))
    }

    /// Path of a tag or constant named `name` anywhere in the PLC (case-insensitive), except `skip`.
    fn tag_or_constant_named(
        &self,
        plc: usize,
        name: &str,
        skip: Option<(usize, &str)>,
    ) -> Option<ObjectPath> {
        let base = self.tables_path(plc);
        for (ti, t) in self.plcs[plc].tag_tables.iter().enumerate() {
            for x in t
                .tags
                .iter()
                .map(|x| &x.name)
                .chain(t.constants.iter().map(|c| &c.name))
            {
                if x.eq_ignore_ascii_case(name) && skip != Some((ti, x.as_str())) {
                    return Some(join(&join(&base, &t.name), x));
                }
            }
        }
        None
    }

    // ----------------------------------------------------------------------------------------
    // tags.* tables

    pub fn create_table(
        &mut self,
        plc: &str,
        name: &str,
        group: Option<&ObjectPath>,
    ) -> FakeResult<TableChangedResult> {
        let pi = self.find_plc(plc)?;
        if let Some(g) = group {
            match self.resolve(g)? {
                Node::TagFolder { plc: p } if p == pi => {}
                other => {
                    return Err(FakeError::wrong_kind(
                        g,
                        "a tag table group of this PLC",
                        self.kind(&other),
                    ));
                }
            }
        }
        validate_object_name("tag table", name)?;
        let base = self.tables_path(pi);
        if let Some(t) = self.plcs[pi]
            .tag_tables
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(name))
        {
            return Err(already_exists("tag table", &join(&base, &t.name)));
        }
        insert_sorted(
            &mut self.plcs[pi].tag_tables,
            TagTable {
                name: name.to_owned(),
                is_default: false,
                tags: Vec::new(),
                constants: Vec::new(),
            },
            |t| &t.name,
        );
        Ok(TableChangedResult {
            changed: true,
            table: join(&base, name),
        })
    }

    pub fn rename_table(&mut self, table: &ObjectPath, new_name: &str) -> FakeResult<TableChangedResult> {
        let (pi, ti) = self.resolve_table(table)?;
        validate_object_name("tag table", new_name)?;
        let base = self.tables_path(pi);
        if self.plcs[pi].tag_tables[ti].name == new_name {
            return Ok(TableChangedResult {
                changed: false,
                table: table.clone(),
            });
        }
        if let Some(t) = self.plcs[pi]
            .tag_tables
            .iter()
            .enumerate()
            .find(|(i, t)| *i != ti && t.name.eq_ignore_ascii_case(new_name))
            .map(|(_, t)| t)
        {
            return Err(already_exists("tag table", &join(&base, &t.name)));
        }
        let tables = &mut self.plcs[pi].tag_tables;
        new_name.clone_into(&mut tables[ti].name);
        tables.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(TableChangedResult {
            changed: true,
            table: join(&base, new_name),
        })
    }

    pub fn delete_table(&mut self, table: &ObjectPath) -> FakeResult<bool> {
        let (pi, ti) = self.resolve_table(table)?;
        if self.plcs[pi].tag_tables[ti].is_default {
            return Err(
                FakeError::validation(format!("the default tag table `{table}` cannot be deleted"))
                    .with_details(json!({ "path": table.to_string() })),
            );
        }
        self.plcs[pi].tag_tables.remove(ti);
        Ok(true)
    }

    // ----------------------------------------------------------------------------------------
    // tags.* tags

    fn tag_index(&self, table: &ObjectPath, name: &str) -> FakeResult<(usize, usize, usize)> {
        let (pi, ti) = self.resolve_table(table)?;
        let idx = self.plcs[pi].tag_tables[ti]
            .tags
            .iter()
            .position(|x| x.name == name)
            .ok_or_else(|| child_not_found(table, name))?;
        Ok((pi, ti, idx))
    }

    pub fn set_tag(&mut self, p: &SetTagParams) -> FakeResult<TagChangedResult> {
        let (pi, ti, idx) = self.tag_index(&p.table, &p.name)?;
        let current = self.plcs[pi].tag_tables[ti].tags[idx].clone();
        let mut tag = current.clone();
        if let Some(d) = &p.datatype {
            if d.trim().is_empty() {
                return Err(FakeError::validation("datatype must not be empty"));
            }
            tag.datatype.clone_from(d);
        }
        if let Some(a) = &p.address {
            validate_address(a)?;
            tag.address.clone_from(a);
        }
        if let Some(c) = &p.comment {
            tag.comment = (!c.is_empty()).then(|| c.clone());
        }
        for (field, value) in [
            (&mut tag.retain, p.retain),
            (&mut tag.accessible, p.accessible),
            (&mut tag.visible, p.visible),
            (&mut tag.writable, p.writable),
        ] {
            if value.is_some() {
                *field = value;
            }
        }
        let changed = tag != current;
        if changed {
            self.plcs[pi].tag_tables[ti].tags[idx] = tag.clone();
        }
        Ok(TagChangedResult { changed, tag })
    }

    pub fn rename_tag(
        &mut self,
        table: &ObjectPath,
        name: &str,
        new_name: &str,
    ) -> FakeResult<TagChangedResult> {
        let (pi, ti, idx) = self.tag_index(table, name)?;
        validate_tag_name(new_name)?;
        if name == new_name {
            return Ok(TagChangedResult {
                changed: false,
                tag: self.plcs[pi].tag_tables[ti].tags[idx].clone(),
            });
        }
        if let Some(path) = self.tag_or_constant_named(pi, new_name, Some((ti, name))) {
            return Err(already_exists("tag", &path));
        }
        let tags = &mut self.plcs[pi].tag_tables[ti].tags;
        new_name.clone_into(&mut tags[idx].name);
        let tag = tags[idx].clone();
        tags.sort_by(|a, b| a.name.cmp(&b.name));
        self.rename_references(pi, name, new_name, false);
        Ok(TagChangedResult { changed: true, tag })
    }

    pub fn create_tags_bulk(
        &mut self,
        table: &ObjectPath,
        tags: &[NewTag],
    ) -> FakeResult<CreateTagsBulkResult> {
        self.resolve_table(table)?;
        let mut scratch = self.clone();
        let (mut created, mut errors) = (Vec::new(), Vec::new());
        for t in tags {
            let made = Self::bulk_new_tag(t).and_then(|info| scratch.create_tag(table, info, false));
            match made {
                Ok(_) => created.push(t.name.clone()),
                Err(e) => errors.push(tia_protocol::BulkItemError {
                    name: t.name.clone(),
                    code: e.code,
                    message: e.message,
                }),
            }
        }
        if !errors.is_empty() {
            return Ok(CreateTagsBulkResult {
                changed: false,
                created: Vec::new(),
                errors,
            });
        }
        *self = scratch;
        Ok(CreateTagsBulkResult {
            changed: !created.is_empty(),
            created,
            errors,
        })
    }

    /// All-or-nothing: the worker discards this clone when any name is missing.
    pub fn delete_tags_bulk(
        &mut self,
        table: &ObjectPath,
        names: &[String],
    ) -> FakeResult<DeleteTagsBulkResult> {
        for n in names {
            self.delete_tag(table, n, false)?;
        }
        Ok(DeleteTagsBulkResult {
            changed: !names.is_empty(),
            deleted: names.to_vec(),
        })
    }

    // ----------------------------------------------------------------------------------------
    // tags.* constants

    pub fn list_constants(&self, table: &ObjectPath) -> FakeResult<ListConstantsResult> {
        let (pi, ti) = self.resolve_table(table)?;
        let mut constants = self.plcs[pi].tag_tables[ti].constants.clone();
        constants.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(ListConstantsResult { constants })
    }

    pub fn create_constant(&mut self, p: &CreateConstantParams) -> FakeResult<bool> {
        let (pi, ti) = self.resolve_table(&p.table)?;
        validate_tag_name(&p.name)?;
        if p.datatype.trim().is_empty() {
            return Err(FakeError::validation("datatype must not be empty"));
        }
        if p.value.trim().is_empty() {
            return Err(FakeError::validation("value must not be empty"));
        }
        if let Some(path) = self.tag_or_constant_named(pi, &p.name, None) {
            return Err(already_exists("tag or constant", &path));
        }
        let constants = &mut self.plcs[pi].tag_tables[ti].constants;
        let pos = constants.partition_point(|c| c.name < p.name);
        constants.insert(
            pos,
            ConstantInfo {
                name: p.name.clone(),
                datatype: p.datatype.clone(),
                value: p.value.clone(),
                comment: p.comment.clone(),
            },
        );
        Ok(true)
    }

    pub fn delete_constant(&mut self, table: &ObjectPath, name: &str) -> FakeResult<bool> {
        let (pi, ti) = self.resolve_table(table)?;
        let constants = &mut self.plcs[pi].tag_tables[ti].constants;
        let pos = constants
            .iter()
            .position(|c| c.name == name)
            .ok_or_else(|| child_not_found(table, name))?;
        constants.remove(pos);
        Ok(true)
    }

    // ----------------------------------------------------------------------------------------
    // xref.tag_usages

    /// Blocks whose SCL body mentions the tag as `"Name"` (the fake's cross-reference).
    pub fn tag_usages(&self, table: &ObjectPath, name: &str) -> FakeResult<TagUsagesResult> {
        let (pi, _, _) = self.tag_index(table, name)?;
        let needle = format!("\"{name}\"");
        let base = path_of(&[&self.plcs[pi].name, PROGRAM_BLOCKS]);
        let usages = self
            .blocks_below(pi, &[], &base)
            .into_iter()
            .filter(|(_, b)| b.body.contains(&needle) || b.sd.as_ref().is_some_and(|s| s.contains(&needle)))
            .map(|(path, _)| TagUsage { path, location: None })
            .collect();
        Ok(TagUsagesResult {
            usages,
            source: XrefSource::OpennessXref,
        })
    }

    // ----------------------------------------------------------------------------------------
    // blocks.create_from_source / blocks.import_xml

    /// [`Self::generate_from_source`] with the outcome as a plain result (the model keeps the
    /// rolled-back state either way).
    pub fn create_from_source(
        &mut self,
        plc: &str,
        group: Option<&ObjectPath>,
        file_name: &str,
        source_text: &str,
        overwrite: bool,
    ) -> FakeResult<CreateFromSourceResult> {
        self.generate_from_source(plc, group, file_name, source_text, overwrite)
            .and_then(SourceOutcome::into_result)
    }

    /// Generation errors (`Row NNNNNN: ...`) leave the model untouched; generated blocks that do
    /// not compile are deleted again if new (see [`SourceOutcome`]).
    pub fn generate_from_source(
        &mut self,
        plc: &str,
        group: Option<&ObjectPath>,
        file_name: &str,
        source_text: &str,
        overwrite: bool,
    ) -> FakeResult<SourceOutcome> {
        let pi = self.find_plc(plc)?;
        let chain = self.block_group_chain(pi, group)?;
        let ext = file_name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        if file_name.contains(['/', '\\']) || !["scl", "db", "udt"].contains(&ext.as_str()) {
            return Err(FakeError::validation(format!(
                "invalid source file name `{file_name}` (expected <name>.scl, .db or .udt)"
            ))
            .with_details(json!({ "file_name": file_name })));
        }
        let before = self.clone();
        let units = scl_source::parse(source_text).map_err(|e| compile_failed(file_name, &e))?;
        let mut seen = BTreeSet::new();
        for u in &units {
            if !seen.insert(u.name.to_ascii_lowercase()) {
                return Err(compile_failed(
                    file_name,
                    &SourceError {
                        row: u.row,
                        message: format!("\"{}\" is defined more than once", u.name),
                    },
                ));
            }
        }
        // Name conflicts: same namespace kind needs `overwrite`; the other kind is never replaced.
        for u in &units {
            let (same, other) = if u.kind == UnitKind::Type {
                (
                    self.find_udt(pi, &u.name)
                        .map(|i| self.udt_path(pi, &self.plcs[pi].udts[i].name)),
                    self.locate_block(pi, &u.name).map(|l| self.block_path_of(pi, &l)),
                )
            } else {
                (
                    self.locate_block(pi, &u.name).map(|l| self.block_path_of(pi, &l)),
                    self.find_udt(pi, &u.name)
                        .map(|i| self.udt_path(pi, &self.plcs[pi].udts[i].name)),
                )
            };
            if let Some(path) = other {
                return Err(already_exists("an object of another kind", &path));
            }
            if let (Some(path), false) = (same, overwrite) {
                return Err(already_exists("object", &path).with_hint("pass overwrite:true to replace it"));
            }
        }
        // References: member data types and instance-DB FBs must exist (project or this source).
        let mut types: BTreeSet<String> = self.plcs[pi].udts.iter().map(|u| u.name.clone()).collect();
        let mut fbs: BTreeSet<String> = self
            .blocks_below(pi, &[], &path_of(&[plc, PROGRAM_BLOCKS]))
            .into_iter()
            .filter(|(_, b)| b.kind == BlockKind::Fb)
            .map(|(_, b)| b.name.clone())
            .collect();
        for u in &units {
            match u.kind {
                UnitKind::Type => types.insert(u.name.clone()),
                UnitKind::Fb => fbs.insert(u.name.clone()),
                _ => false,
            };
        }
        for u in &units {
            for (t, row) in &u.type_refs {
                if !types.contains(t) && !fbs.contains(t) {
                    return Err(compile_failed(
                        file_name,
                        &SourceError {
                            row: *row,
                            message: format!("Data type \"{t}\" is not defined"),
                        },
                    ));
                }
            }
            if let Some((fb, row)) = &u.instance_of
                && !fbs.contains(fb)
            {
                return Err(compile_failed(
                    file_name,
                    &SourceError {
                        row: *row,
                        message: format!("Block \"{fb}\" is not defined or is not a function block"),
                    },
                ));
            }
        }
        // Objects this call creates (not overwrites): deleted again if the compile fails.
        let new_names: BTreeSet<&str> = units
            .iter()
            .filter(|u| {
                if u.kind == UnitKind::Type {
                    self.find_udt(pi, &u.name).is_none()
                } else {
                    self.locate_block(pi, &u.name).is_none()
                }
            })
            .map(|u| u.name.as_str())
            .collect();
        // Apply: types first, then blocks.
        let mut generated = Vec::new();
        for u in units.iter().filter(|u| u.kind == UnitKind::Type) {
            let members = u
                .sections
                .iter()
                .flat_map(|(_, ms)| ms)
                .map(|m| InterfaceMember {
                    name: m.name.clone(),
                    datatype: m.datatype.clone(),
                    start_value: m.start_value.clone(),
                    comment: None,
                    retain: None,
                })
                .collect();
            let udt = Udt {
                name: u.name.clone(),
                members,
            };
            match self.find_udt(pi, &u.name) {
                Some(i) => self.plcs[pi].udts[i] = udt,
                None => insert_sorted(&mut self.plcs[pi].udts, udt, |x| &x.name),
            }
            generated.push(self.udt_path(pi, &u.name));
        }
        for u in units.iter().filter(|u| u.kind != UnitKind::Type) {
            let existing = self.locate_block(pi, &u.name);
            generated.push(self.place_block(pi, &chain, block_from_unit(u), existing));
        }
        generated.sort_by_cached_key(ToString::to_string);
        let changed = *self != before;
        // Compile the generated blocks (like the real worker; types have no fake compile errors).
        let mut messages = Vec::new();
        for u in units.iter().filter(|u| u.kind != UnitKind::Type) {
            let Some(loc) = self.locate_block(pi, &u.name) else {
                continue;
            };
            let path = self.block_path_of(pi, &loc);
            for (description, line) in self.block_errors(pi, &self.group(pi, &loc.0).blocks[loc.1]) {
                messages.push(CompileMessage {
                    path: path.to_string(),
                    severity: Severity::Error,
                    description,
                    line,
                });
            }
        }
        let errors = u32::try_from(messages.len()).unwrap_or(u32::MAX);
        let compile = CompileResult {
            state: if errors > 0 {
                CompileState::Error
            } else {
                CompileState::Success
            },
            errors,
            warnings: 0,
            messages,
            listing: None,
        };
        if errors == 0 {
            return Ok(SourceOutcome::Generated(CreateFromSourceResult {
                changed,
                generated,
                compile: Some(compile),
            }));
        }
        // Atomic for new objects: delete what this call created (blocks first, then types);
        // overwritten objects keep the generated version (the MCP snapshot covers them).
        let (mut rolled_back, mut kept) = (Vec::new(), Vec::new());
        for u in units
            .iter()
            .filter(|u| u.kind != UnitKind::Type)
            .chain(units.iter().filter(|u| u.kind == UnitKind::Type))
        {
            let path = if u.kind == UnitKind::Type {
                self.udt_path(pi, &u.name)
            } else {
                match self.locate_block(pi, &u.name) {
                    Some(loc) => self.block_path_of(pi, &loc),
                    None => continue,
                }
            };
            if !new_names.contains(u.name.as_str()) {
                kept.push(path);
                continue;
            }
            if u.kind == UnitKind::Type {
                self.delete_udt(&path)?;
            } else {
                self.delete_block(&path)?;
            }
            rolled_back.push(path);
        }
        rolled_back.sort_by_cached_key(ToString::to_string);
        kept.sort_by_cached_key(ToString::to_string);
        let first = compile
            .messages
            .first()
            .map(|m| m.description.clone())
            .unwrap_or_default();
        let mut details = json!({
            "file_name": file_name,
            "messages": compile.messages,
            "rolled_back": rolled_back.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "kept": kept.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "not_rolled_back": [],
        });
        if !kept.is_empty() {
            details["note"] = json!(
                "blocks/types that existed before were overwritten and keep the generated version; restore them from the snapshot"
            );
        }
        Ok(SourceOutcome::RolledBack(
            FakeError::new(
                ErrorCode::CompileFailed,
                format!("blocks generated from `{file_name}` do not compile ({errors} error(s)): {first}"),
            )
            .with_hint(
                "fix the source and retry; newly generated blocks were deleted again (details.rolled_back)",
            )
            .with_details(details),
        ))
    }

    /// `blocks.import_sd`: parse the SD document (see `crate::sd_import`), place the block, compile
    /// it; a new block that does not compile is deleted again (same atomic policy as
    /// [`Self::generate_from_source`]).
    /// Keeps the `.s7res` given with an SD import next to the block's document (empty: none).
    pub fn set_sd_resources(&mut self, plc: &str, name: &str, resources: Option<&str>) {
        let Ok(pi) = self.find_plc(plc) else { return };
        if let Some(loc) = self.locate_block(pi, name) {
            self.group_mut(pi, &loc.0).blocks[loc.1].sd_res =
                resources.filter(|r| !r.trim().is_empty()).map(str::to_owned);
        }
    }

    pub fn import_sd(
        &mut self,
        plc: &str,
        group: Option<&ObjectPath>,
        name: &str,
        document: &str,
        overwrite: bool,
    ) -> FakeResult<SourceOutcome<ImportSdResult>> {
        let pi = self.find_plc(plc)?;
        let chain = self.block_group_chain(pi, group)?;
        validate_object_name("block", name)?;
        let block = crate::sd_import::parse_document(name, document)?;
        if let Some(i) = self.find_udt(pi, name) {
            return Err(already_exists(
                "an object of another kind",
                &self.udt_path(pi, &self.plcs[pi].udts[i].name),
            ));
        }
        let existing = self.locate_block(pi, name);
        if let Some(l) = &existing
            && !overwrite
        {
            return Err(already_exists("block", &self.block_path_of(pi, l))
                .with_hint("pass overwrite:true to replace it"));
        }
        let is_new = existing.is_none();
        let before = self.clone();
        let path = self.place_block(pi, &chain, block, existing);
        let changed = *self != before;
        let loc = self
            .locate_block(pi, name)
            .ok_or_else(|| FakeError::not_found(path.to_string()))?;
        let blk = &self.group(pi, &loc.0).blocks[loc.1];
        let messages: Vec<CompileMessage> = self
            .block_errors(pi, blk)
            .into_iter()
            .map(|(description, line)| CompileMessage {
                path: self.message_path(pi, blk, &path.to_string(), &description),
                severity: Severity::Error,
                description,
                line,
            })
            .collect();
        let errors = u32::try_from(messages.len()).unwrap_or(u32::MAX);
        if errors == 0 {
            return Ok(SourceOutcome::Generated(ImportSdResult {
                changed,
                imported: vec![path],
                compile: Some(CompileResult {
                    state: CompileState::Success,
                    errors: 0,
                    warnings: 0,
                    messages,
                    listing: None,
                }),
                messages: Vec::new(),
            }));
        }
        let (rolled_back, kept) = if is_new {
            self.delete_block(&path)?;
            (vec![path.to_string()], Vec::new())
        } else {
            (Vec::new(), vec![path.to_string()])
        };
        let first = messages[0].description.clone();
        let mut details = json!({
            "name": name,
            "messages": messages,
            "rolled_back": rolled_back,
            "kept": kept,
            "not_rolled_back": [],
        });
        if !is_new {
            details["note"] = json!(
                "the block existed before and was overwritten; it keeps the imported version: restore it from the snapshot"
            );
        }
        Ok(SourceOutcome::RolledBack(
            FakeError::new(
                ErrorCode::CompileFailed,
                format!(
                    "the block imported from `{name}.s7dcl` does not compile ({errors} error(s)): {first}"
                ),
            )
            .with_hint(
                "fix the document and retry; a newly imported block was deleted again (details.rolled_back)",
            )
            .with_details(details),
        ))
    }

    /// Import one of the fake's own export documents.
    pub fn import_fake_xml(
        &mut self,
        plc: &str,
        group: Option<&ObjectPath>,
        content: &str,
        overwrite: bool,
    ) -> FakeResult<(bool, Vec<ObjectPath>)> {
        refuse_card_on_sub(content)?;
        let pi = self.find_plc(plc)?;
        let chain = self.block_group_chain(pi, group)?;
        let doc = parse_fake_document(content)?;
        let before = self.clone();
        let path = match doc {
            FakeDocument::Type(udt) => {
                validate_object_name("PLC data type", &udt.name).map_err(|e| import_failed(e.message))?;
                if let Some(l) = self.locate_block(pi, &udt.name) {
                    return Err(already_exists(
                        "an object of another kind",
                        &self.block_path_of(pi, &l),
                    ));
                }
                match self.find_udt(pi, &udt.name) {
                    Some(i) if !overwrite => {
                        return Err(already_exists(
                            "PLC data type",
                            &self.udt_path(pi, &self.plcs[pi].udts[i].name),
                        )
                        .with_hint("pass overwrite:true to replace it"));
                    }
                    Some(i) => self.plcs[pi].udts[i] = udt.clone(),
                    None => insert_sorted(&mut self.plcs[pi].udts, udt.clone(), |x| &x.name),
                }
                self.udt_path(pi, &udt.name)
            }
            FakeDocument::Block(mut b) => {
                validate_object_name("block", &b.name).map_err(|e| import_failed(e.message))?;
                if let Some(i) = self.find_udt(pi, &b.name) {
                    return Err(already_exists(
                        "an object of another kind",
                        &self.udt_path(pi, &self.plcs[pi].udts[i].name),
                    ));
                }
                let existing = self.locate_block(pi, &b.name);
                if let (Some(l), false) = (&existing, overwrite) {
                    return Err(already_exists("block", &self.block_path_of(pi, l))
                        .with_hint("pass overwrite:true to replace it"));
                }
                if b.kind == BlockKind::InstanceDB {
                    let fb_name = b.instance_of.clone().unwrap_or_default();
                    let fb = self
                        .find_block_by_name(pi, &fb_name)
                        .filter(|x| x.kind == BlockKind::Fb)
                        .ok_or_else(|| {
                            import_failed(format!(
                                "instance DB `{}` refers to FB \"{fb_name}\" which does not exist",
                                b.name
                            ))
                        })?;
                    // The export carries the FB interface; keep only values that differ from it.
                    for m in b.sections.iter().flat_map(|s| &s.members) {
                        let declared = fb
                            .sections
                            .iter()
                            .flat_map(|s| &s.members)
                            .find(|x| x.name == m.name)
                            .and_then(|x| x.start_value.clone());
                        if let Some(v) = &m.start_value
                            && declared.as_ref() != Some(v)
                        {
                            b.start_values.insert(m.name.clone(), v.clone());
                        }
                    }
                    b.sections = Vec::new();
                }
                let simatic = b
                    .simatic_ml
                    .is_some()
                    .then(|| format!("{}/{}", self.plcs[pi].name, b.name));
                let path = self.place_block(pi, &chain, b, existing);
                let changed = *self != before;
                if let Some(k) = simatic {
                    // Like real TIA: an imported block is inconsistent until compiled.
                    self.uncompiled.insert(k);
                }
                return Ok((changed, vec![path]));
            }
        };
        Ok((*self != before, vec![path]))
    }

    // ----------------------------------------------------------------------------------------
    // blocks.delete / blocks.rename

    fn resolve_block_loc(&self, path: &ObjectPath) -> FakeResult<(usize, BlockLoc)> {
        match self.resolve(path)? {
            Node::Block { plc, group, block } => Ok((plc, (group, block))),
            other => Err(FakeError::wrong_kind(path, "a block", self.kind(&other))),
        }
    }

    pub fn delete_block(&mut self, path: &ObjectPath) -> FakeResult<bool> {
        let (pi, (chain, idx)) = self.resolve_block_loc(path)?;
        self.group_mut(pi, &chain).blocks.remove(idx);
        Ok(true)
    }

    pub fn rename_block(&mut self, path: &ObjectPath, new_name: &str) -> FakeResult<PathChangedResult> {
        let (pi, loc) = self.resolve_block_loc(path)?;
        validate_object_name("block", new_name)?;
        let old = self.group(pi, &loc.0).blocks[loc.1].name.clone();
        if old == new_name {
            return Ok(PathChangedResult {
                changed: false,
                path: path.clone(),
            });
        }
        if let Some(other) = self.block_or_type_named(pi, new_name)
            && &other != path
        {
            return Err(already_exists("object", &other));
        }
        let blocks = &mut self.group_mut(pi, &loc.0).blocks;
        new_name.clone_into(&mut blocks[loc.1].name);
        if let Some(doc) = &mut blocks[loc.1].simatic_ml {
            *doc = crate::simatic_ml::rename_block(doc, &old, new_name);
        }
        blocks.sort_by(|a, b| a.name.cmp(&b.name));
        self.rename_references(pi, &old, new_name, true);
        Ok(PathChangedResult {
            changed: true,
            path: join(&self.group_path(pi, &loc.0), new_name),
        })
    }

    // ----------------------------------------------------------------------------------------
    // udt.export / udt.delete

    fn resolve_udt(&self, path: &ObjectPath) -> FakeResult<(usize, usize)> {
        match self.resolve(path)? {
            Node::Udt { plc, udt } => Ok((plc, udt)),
            other => Err(FakeError::wrong_kind(path, "a PLC data type", self.kind(&other))),
        }
    }

    pub fn render_udt_export(
        &self,
        path: &ObjectPath,
        format: UdtExportFormat,
    ) -> FakeResult<RenderedExport> {
        let (pi, ui) = self.resolve_udt(path)?;
        let u = &self.plcs[pi].udts[ui];
        let stem = file_safe(&path.segments().join("_"));
        Ok(match format {
            UdtExportFormat::Xml => {
                let mut x = String::new();
                x.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
                x.push_str("<!-- FAKE EXPORT generated by tia-fake-worker. This is NOT SimaticML. -->\n");
                x.push_str(&format!(
                    "<FakeTypeExport generator=\"tia-fake-worker\" fake=\"true\" plc=\"{}\">\n",
                    xml_escape(&self.plcs[pi].name)
                ));
                x.push_str(&format!("  <Type name=\"{}\">\n", xml_escape(&u.name)));
                for m in &u.members {
                    x.push_str(&format!(
                        "    <Member name=\"{}\" datatype=\"{}\"",
                        xml_escape(&m.name),
                        xml_escape(&m.datatype)
                    ));
                    if let Some(sv) = &m.start_value {
                        x.push_str(&format!(" startValue=\"{}\"", xml_escape(sv)));
                    }
                    x.push_str("/>\n");
                }
                x.push_str("  </Type>\n</FakeTypeExport>\n");
                RenderedExport {
                    file_name: format!("{stem}.xml"),
                    media_type: "application/xml",
                    content: x,
                }
            }
            UdtExportFormat::SclSource => {
                let mut s = format!(
                    "TYPE \"{}\"\n// FAKE SOURCE generated by tia-fake-worker\n",
                    u.name
                );
                s.push_str("   STRUCT\n");
                for m in &u.members {
                    match &m.start_value {
                        Some(v) => s.push_str(&format!("      {} : {} := {};\n", m.name, m.datatype, v)),
                        None => s.push_str(&format!("      {} : {};\n", m.name, m.datatype)),
                    }
                }
                s.push_str("   END_STRUCT;\n\nEND_TYPE\n");
                RenderedExport {
                    file_name: format!("{stem}.udt"),
                    media_type: "text/x-scl",
                    content: s,
                }
            }
        })
    }

    /// Delete a PLC data type. Allowed while still used (like TIA): users become inconsistent.
    pub fn delete_udt(&mut self, path: &ObjectPath) -> FakeResult<bool> {
        let (pi, ui) = self.resolve_udt(path)?;
        self.plcs[pi].udts.remove(ui);
        Ok(true)
    }

    // ----------------------------------------------------------------------------------------
    // db.*

    pub fn create_instance(
        &mut self,
        plc: &str,
        group: Option<&ObjectPath>,
        name: &str,
        fb: &ObjectPath,
    ) -> FakeResult<CreateInstanceResult> {
        let pi = self.find_plc(plc)?;
        let chain = self.block_group_chain(pi, group)?;
        let (fpi, fb_block) = self.resolve_block(fb)?;
        if fpi != pi {
            return Err(FakeError::validation(format!(
                "`{fb}` does not belong to PLC `{plc}`"
            )));
        }
        if fb_block.kind != BlockKind::Fb {
            return Err(FakeError::wrong_kind(
                fb,
                "a function block (FB)",
                kind_str(fb_block.kind),
            ));
        }
        let fb_name = fb_block.name.clone();
        validate_object_name("block", name)?;
        if let Some(other) = self.block_or_type_named(pi, name) {
            return Err(already_exists("object", &other));
        }
        let db = Block {
            name: name.to_owned(),
            kind: BlockKind::InstanceDB,
            number: 0,
            language: "DB".into(),
            sections: Vec::new(),
            body: String::new(),
            instance_of: Some(fb_name),
            start_values: Default::default(),
            sd: None,
            simatic_ml: None,
            sd_res: None,
        };
        let path = self.place_block(pi, &chain, db, None);
        // Compiled right away, like the real worker (a new block is inconsistent until compiled).
        let compile = Some(self.compile(&path, false)?);
        Ok(CreateInstanceResult {
            changed: true,
            path,
            compile,
        })
    }

    pub fn set_start_values(
        &mut self,
        path: &ObjectPath,
        values: &std::collections::BTreeMap<String, String>,
    ) -> FakeResult<SetStartValuesResult> {
        let (pi, (chain, idx)) = self.resolve_block_loc(path)?;
        let b = self.group(pi, &chain).blocks[idx].clone();
        let members: Vec<InterfaceMember> = match b.kind {
            BlockKind::GlobalDB => b
                .sections
                .iter()
                .filter(|s| !matches!(s.name.as_str(), "Temp" | "Constant" | "Return"))
                .flat_map(|s| s.members.clone())
                .collect(),
            BlockKind::InstanceDB => self
                .find_block_by_name(pi, b.instance_of.as_deref().unwrap_or_default())
                .map(|fb| {
                    fb.sections
                        .iter()
                        .filter(|s| matches!(s.name.as_str(), "Input" | "Output" | "InOut" | "Static"))
                        .flat_map(|s| s.members.clone())
                        .collect()
                })
                .unwrap_or_default(),
            other => {
                return Err(FakeError::wrong_kind(
                    path,
                    "a global or instance data block",
                    kind_str(other),
                ));
            }
        };
        let missing = |member: &str| {
            FakeError::new(
                ErrorCode::NotFound,
                format!("member `{member}` not found in `{path}`"),
            )
            .with_details(json!({ "path": path.to_string(), "member": member }))
        };
        for (key, value) in values {
            if value.trim().is_empty() {
                return Err(FakeError::validation(format!(
                    "start value of `{key}` must not be empty"
                )));
            }
            let segs: Vec<&str> = key.split('.').collect();
            if segs.iter().any(|s| s.is_empty()) {
                return Err(FakeError::validation(format!("invalid member path `{key}`")));
            }
            let mut datatype = members
                .iter()
                .find(|m| m.name == segs[0])
                .ok_or_else(|| missing(key))?
                .datatype
                .clone();
            for seg in &segs[1..] {
                let udt = unquote(&datatype)
                    .and_then(|t| self.plcs[pi].udts.iter().find(|u| u.name == t))
                    .ok_or_else(|| missing(key))?;
                datatype = udt
                    .members
                    .iter()
                    .find(|m| m.name == *seg)
                    .ok_or_else(|| missing(key))?
                    .datatype
                    .clone();
            }
            if unquote(&datatype).is_some() {
                return Err(FakeError::validation(format!(
                    "`{key}` is a structured member ({datatype}); set the start values of its elements"
                )));
            }
        }
        let before = self.group(pi, &chain).blocks[idx].clone();
        let block = &mut self.group_mut(pi, &chain).blocks[idx];
        for (key, value) in values {
            let top = (block.kind == BlockKind::GlobalDB && !key.contains('.'))
                .then(|| {
                    block
                        .sections
                        .iter_mut()
                        .flat_map(|s| &mut s.members)
                        .find(|m| &m.name == key)
                })
                .flatten();
            match top {
                Some(m) => m.start_value = Some(value.clone()),
                None => {
                    block.start_values.insert(key.clone(), value.clone());
                }
            }
        }
        let changed = *block != before;
        // Compiled after a change, like the real worker (a changed DB is inconsistent until compiled).
        let compile = if changed {
            Some(self.compile(path, false)?)
        } else {
            None
        };
        Ok(SetStartValuesResult {
            changed,
            applied: values.keys().cloned().collect(),
            compile,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::COMPILE_ERROR_MARKER;
    use tia_protocol::{CompileState, ExportFormat};

    fn p(s: &str) -> ObjectPath {
        ObjectPath::parse(s).unwrap()
    }

    const TABLE: &str = "PLC_1/PLC tags/Default tag table";
    const FB: &str = "PLC_1/Program blocks/Motors/FB_Motor";

    fn fixture(name: &str) -> String {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/scl");
        std::fs::read_to_string(root.join(name)).unwrap()
    }

    #[test]
    fn regenerating_fixture_sources_changes_nothing() {
        let mut m = FakeProject::sample();
        let h0 = m.hash();
        for (file, group) in [
            ("FB_Motor.scl", Some(p("PLC_1/Program blocks/Motors"))),
            ("FC_Scale.scl", None),
            ("DB_Global.scl", None),
            ("UDT_Motor.scl", None),
            ("DB_Motor1.scl", Some(p("PLC_1/Program blocks/Motors"))),
        ] {
            let e = m
                .create_from_source("PLC_1", group.as_ref(), file, &fixture(file), false)
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::AlreadyExists, "{file}");
            let r = m
                .create_from_source("PLC_1", group.as_ref(), file, &fixture(file), true)
                .unwrap();
            assert!(
                !r.changed,
                "{file}: regenerating the fixture source must be a no-op"
            );
        }
        assert_eq!(m.hash(), h0);
    }

    #[test]
    fn create_from_source_new_fc_and_errors() {
        let mut m = FakeProject::sample();
        let src = "FUNCTION \"T_FC\" : Void\nVERSION : 0.1\n   VAR_INPUT\n      a : Int;\n   END_VAR\n\nBEGIN\n\t\"MotorOn\" := \"Start\";\nEND_FUNCTION\n";
        let r = m
            .create_from_source("PLC_1", None, "T_FC.scl", src, false)
            .unwrap();
        assert_eq!(r.generated, [p("PLC_1/Program blocks/T_FC")]);
        let fcs: Vec<u32> = m
            .blocks_list("PLC_1", None, None, None)
            .unwrap()
            .blocks
            .into_iter()
            .filter(|b| b.kind == BlockKind::Fc)
            .map(|b| b.number)
            .collect();
        assert_eq!(fcs, [1, 2]);
        assert_eq!(
            m.compile(&p("PLC_1"), false).unwrap().state,
            CompileState::Success
        );
        let u = m.tag_usages(&p(TABLE), "Start").unwrap();
        assert_eq!(u.usages[0].path, p("PLC_1/Program blocks/T_FC"));
        // Errors leave nothing behind: generation errors touch nothing, compile errors after
        // generation delete the new blocks again (real TIA generates a body that does not compile).
        let h = m.hash();
        let bad = format!("FUNCTION \"T_FC2\" : Void\nBEGIN\n  x := {COMPILE_ERROR_MARKER};\nEND_FUNCTION\n");
        let e = m
            .create_from_source("PLC_1", None, "T_FC2.scl", &bad, false)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::CompileFailed);
        let d = e.details.unwrap();
        assert_eq!(d["rolled_back"], json!(["PLC_1/Program blocks/T_FC2"]));
        assert_eq!(d["messages"][0]["path"], "PLC_1/Program blocks/T_FC2");
        assert_eq!(m.hash(), h);
        // Overwritten blocks keep the generated version (the MCP snapshot covers them).
        let bad_t_fc =
            format!("FUNCTION \"T_FC\" : Void\nBEGIN\n  x := {COMPILE_ERROR_MARKER};\nEND_FUNCTION\n");
        let e = m
            .create_from_source("PLC_1", None, "T_FC.scl", &bad_t_fc, true)
            .unwrap_err();
        let d = e.details.unwrap();
        assert_eq!(d["rolled_back"], json!([]));
        assert_eq!(d["kept"], json!(["PLC_1/Program blocks/T_FC"]));
        assert_ne!(m.hash(), h);
        m.create_from_source("PLC_1", None, "T_FC.scl", src, true)
            .unwrap();
        assert_eq!(m.hash(), h);
        let counter = "DATA_BLOCK \"T_DB_C\"\nVERSION : 0.1\nNON_RETAIN\n   VAR\n      Counter : Int;\n   END_VAR\nBEGIN\nEND_DATA_BLOCK\n";
        let e = m
            .create_from_source("PLC_1", None, "T_DB_C.db", counter, false)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::CompileFailed);
        assert!(e.message.contains("Row 000005: Syntax error"), "{}", e.message);
        assert_eq!(e.details.unwrap()["messages"][0]["line"], 5);
        let e = m
            .create_from_source(
                "PLC_1",
                None,
                "T_DB.db",
                "DATA_BLOCK \"T_DB\"\n\"NoSuchFB\"\nBEGIN\nEND_DATA_BLOCK\n",
                false,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::CompileFailed);
        let e = m
            .create_from_source("PLC_1", None, "x.txt", src, true)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
        let e = m
            .create_from_source(
                "PLC_1",
                None,
                "U.udt",
                "TYPE \"FC_Scale\"\n STRUCT\n a : Int;\n END_STRUCT;\nEND_TYPE\n",
                true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::AlreadyExists, "never replaces another kind");
        assert_eq!(m.hash(), h);
    }

    #[test]
    fn tables_tags_constants() {
        let mut m = FakeProject::sample();
        let t = m
            .create_table("PLC_1", "T_Table", Some(&p("PLC_1/PLC tags")))
            .unwrap();
        assert_eq!(t.table, p("PLC_1/PLC tags/T_Table"));
        assert_eq!(
            m.create_table("PLC_1", "t_table", None).unwrap_err().code,
            ErrorCode::AlreadyExists
        );
        let r = m.rename_table(&t.table, "T_Table2").unwrap();
        assert!(r.changed);
        assert!(!m.rename_table(&r.table, "T_Table2").unwrap().changed);
        assert_eq!(
            m.delete_table(&p(TABLE)).unwrap_err().code,
            ErrorCode::ValidationFailed
        );
        assert!(m.delete_table(&r.table).unwrap());

        let set = |name: &str| SetTagParams {
            table: p(TABLE),
            name: name.into(),
            datatype: None,
            address: None,
            comment: Some("c".into()),
            retain: Some(true),
            accessible: None,
            visible: None,
            writable: None,
            comments: None,
            dry_run: false,
        };
        let r = m.set_tag(&set("Start")).unwrap();
        assert!(r.changed);
        assert_eq!(r.tag.retain, Some(true));
        assert!(
            !m.set_tag(&set("Start")).unwrap().changed,
            "same values: no change"
        );
        assert_eq!(m.set_tag(&set("Nope")).unwrap_err().code, ErrorCode::NotFound);

        m.create_from_source(
            "PLC_1",
            None,
            "T_FC.scl",
            "FUNCTION \"T_FC\" : Void\nBEGIN\n\"MotorOn\" := \"Start\";\nEND_FUNCTION\n",
            false,
        )
        .unwrap();
        assert_eq!(
            m.rename_tag(&p(TABLE), "Start", "stop").unwrap_err().code,
            ErrorCode::AlreadyExists
        );
        m.rename_tag(&p(TABLE), "Start", "T_Start").unwrap();
        let fc = m.resolve_block(&p("PLC_1/Program blocks/T_FC")).unwrap().1;
        assert!(fc.body.contains("\"T_Start\""), "references follow the rename");

        let c = CreateConstantParams {
            table: p(TABLE),
            name: "T_MAX".into(),
            datatype: "Int".into(),
            value: "10".into(),
            comment: None,
            dry_run: false,
        };
        assert!(m.create_constant(&c).unwrap());
        assert_eq!(m.create_constant(&c).unwrap_err().code, ErrorCode::AlreadyExists);
        assert_eq!(m.list_constants(&p(TABLE)).unwrap().constants[0].value, "10");
        assert!(m.delete_constant(&p(TABLE), "T_MAX").unwrap());
        assert_eq!(
            m.delete_constant(&p(TABLE), "T_MAX").unwrap_err().code,
            ErrorCode::NotFound
        );
    }

    #[test]
    fn bulk_is_all_or_nothing() {
        let mut m = FakeProject::sample();
        let h0 = m.hash();
        let tags = vec![
            NewTag {
                name: "T_A".into(),
                datatype: "Int".into(),
                address: Some("%MW300".into()),
                comment: None,
                ..NewTag::default()
            },
            NewTag {
                name: "Start".into(),
                datatype: "Bool".into(),
                address: None,
                comment: None,
                ..NewTag::default()
            },
        ];
        let r = m.create_tags_bulk(&p(TABLE), &tags).unwrap();
        assert!(!r.changed && r.created.is_empty());
        assert_eq!(r.errors[0].name, "Start");
        assert_eq!(r.errors[0].code, ErrorCode::AlreadyExists);
        assert_eq!(m.hash(), h0);
        let r = m.create_tags_bulk(&p(TABLE), &tags[..1]).unwrap();
        assert_eq!(r.created, ["T_A"]);
        assert_ne!(m.hash(), h0);
    }

    #[test]
    fn blocks_udts_dbs() {
        let mut m = FakeProject::sample();
        // Instance DB of an FB; not of an FC.
        let r = m.create_instance("PLC_1", None, "T_DB_Motor2", &p(FB)).unwrap();
        assert_eq!(r.path, p("PLC_1/Program blocks/T_DB_Motor2"));
        assert_eq!(
            m.create_instance("PLC_1", None, "T_X", &p("PLC_1/Program blocks/FC_Scale"))
                .unwrap_err()
                .code,
            ErrorCode::ValidationFailed
        );
        assert_eq!(
            m.create_instance("PLC_1", None, "db_global", &p(FB))
                .unwrap_err()
                .code,
            ErrorCode::AlreadyExists
        );
        // Start values.
        let vals = [("Start".to_owned(), "TRUE".to_owned())].into();
        let s = m.set_start_values(&r.path, &vals).unwrap();
        assert!(s.changed);
        assert!(!m.set_start_values(&r.path, &vals).unwrap().changed);
        let itf = m.block_interface(&r.path).unwrap();
        assert_eq!(itf.sections[0].members[0].start_value.as_deref(), Some("TRUE"));
        let bad = [("Nope".to_owned(), "1".to_owned())].into();
        assert_eq!(
            m.set_start_values(&r.path, &bad).unwrap_err().code,
            ErrorCode::NotFound
        );
        let g = [("Cycles".to_owned(), "5".to_owned())].into();
        m.set_start_values(&p("PLC_1/Program blocks/DB_Global"), &g)
            .unwrap();
        // Rename the FB: the instance DBs follow.
        let rn = m.rename_block(&p(FB), "T_FB_Motor").unwrap();
        assert_eq!(rn.path, p("PLC_1/Program blocks/Motors/T_FB_Motor"));
        assert_eq!(
            m.compile(&p("PLC_1"), false).unwrap().state,
            CompileState::Success
        );
        // Delete it: its instance DBs become inconsistent.
        m.delete_block(&rn.path).unwrap();
        let c = m.compile(&p("PLC_1"), false).unwrap();
        assert_eq!(c.errors, 2);
        // UDT export (both formats) and delete.
        let udt = p("PLC_1/PLC data types/UDT_Motor");
        let x = m.render_udt_export(&udt, UdtExportFormat::Xml).unwrap();
        let s = m.render_udt_export(&udt, UdtExportFormat::SclSource).unwrap();
        assert!(s.content.starts_with("TYPE \"UDT_Motor\""));
        let h = m.hash();
        m.delete_udt(&udt).unwrap();
        assert_ne!(m.hash(), h);
        let (changed, paths) = m.import_fake_xml("PLC_1", None, &x.content, false).unwrap();
        assert!(changed);
        assert_eq!(paths, std::slice::from_ref(&udt));
        assert_eq!(m.hash(), h, "export → delete → import restores the UDT");
    }

    #[test]
    fn import_sd_new_overwrite_rollback_and_references() {
        let doc = |name: &str, coil: &str| {
            tia_ir::sd::LadBuilder::function(name, "Void")
                .network()
                .rung()
                .contact("\"Start\"")
                .i_contact("\"Stop\"")
                .coil(&format!("\"{coil}\""))
                .to_text()
        };
        let mut m = FakeProject::sample();
        let r = m
            .import_sd("PLC_1", None, "T_Lad", &doc("T_Lad", "MotorOn"), false)
            .unwrap()
            .into_result()
            .unwrap();
        assert_eq!(r.imported, [p("PLC_1/Program blocks/T_Lad")]);
        assert_eq!(r.compile.unwrap().state, CompileState::Success);
        let sd = m
            .render_export(&p("PLC_1/Program blocks/T_Lad"), ExportFormat::SimaticSd)
            .unwrap();
        assert_eq!(sd.content, doc("T_Lad", "MotorOn"));
        let u = m.tag_usages(&p(TABLE), "MotorOn").unwrap();
        assert!(u.usages.iter().any(|x| x.path == p("PLC_1/Program blocks/T_Lad")));
        // Existing name: ALREADY_EXISTS without overwrite; with overwrite a failing compile keeps it.
        let e = m
            .import_sd("PLC_1", None, "T_Lad", &doc("T_Lad", "MotorOn"), false)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::AlreadyExists);
        let e = m
            .import_sd("PLC_1", None, "T_Lad", &doc("T_Lad", "Nope"), true)
            .unwrap()
            .into_result()
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::CompileFailed);
        assert_eq!(
            e.details.as_ref().unwrap()["kept"][0],
            "PLC_1/Program blocks/T_Lad"
        );
        // New block with an unknown tag: rolled back.
        let h = m.hash();
        let e = m
            .import_sd("PLC_1", None, "T_Lad2", &doc("T_Lad2", "Nope"), false)
            .unwrap()
            .into_result()
            .unwrap_err();
        assert_eq!(
            e.details.as_ref().unwrap()["rolled_back"][0],
            "PLC_1/Program blocks/T_Lad2"
        );
        assert_eq!(m.hash(), h);
        // Renaming a tag follows into the SD text.
        m.import_sd("PLC_1", None, "T_Lad", &doc("T_Lad", "MotorOn"), true)
            .unwrap()
            .into_result()
            .unwrap();
        m.rename_tag(&p(TABLE), "MotorOn", "T_Motor").unwrap();
        let sd = m
            .render_export(&p("PLC_1/Program blocks/T_Lad"), ExportFormat::SimaticSd)
            .unwrap();
        assert!(sd.content.contains("Coil( \"T_Motor\" )"));
        assert_eq!(
            m.compile(&p("PLC_1"), false).unwrap().state,
            CompileState::Success
        );
    }

    #[test]
    fn import_xml_round_trip_and_failures() {
        let mut m = FakeProject::sample();
        let h0 = m.hash();
        let fb = p(FB);
        let x = m.render_export(&fb, ExportFormat::Xml).unwrap();
        let e = m.import_fake_xml("PLC_1", None, &x.content, false).unwrap_err();
        assert_eq!(e.code, ErrorCode::AlreadyExists);
        let (changed, _) = m.import_fake_xml("PLC_1", None, &x.content, true).unwrap();
        assert!(!changed, "re-importing an unchanged export is a no-op");
        m.delete_block(&fb).unwrap();
        let (_, paths) = m
            .import_fake_xml(
                "PLC_1",
                Some(&p("PLC_1/Program blocks/Motors")),
                &x.content,
                false,
            )
            .unwrap();
        assert_eq!(paths, [fb]);
        assert_eq!(m.hash(), h0);
        let e = m
            .import_fake_xml("PLC_1", None, "<Document><SW.Blocks.FB/></Document>", false)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ImportFailed);
        // Instance DB export → import keeps its start values.
        let idb = p("PLC_1/Program blocks/Motors/DB_Motor1");
        m.set_start_values(&idb, &[("Stop".to_owned(), "TRUE".to_owned())].into())
            .unwrap();
        let h1 = m.hash();
        let x = m.render_export(&idb, ExportFormat::Xml).unwrap();
        m.delete_block(&idb).unwrap();
        m.import_fake_xml(
            "PLC_1",
            Some(&p("PLC_1/Program blocks/Motors")),
            &x.content,
            false,
        )
        .unwrap();
        assert_eq!(m.hash(), h1);
    }
}
