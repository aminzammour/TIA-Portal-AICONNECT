//! Native TIA Portal cross-references (`xref.references`, ADR-0028, `docs/worker-protocol.md` §6.8).
//!
//! The worker asks the Openness `CrossReferenceService` of one object (block, PLC data type or PLC tag)
//! and returns TIA's answer nearly as is: one item per reference location, flattened over the source
//! object and its descendants (`SourceObject.Children`, e.g. DB members), with TIA's texts untouched
//! and the two enums (`Location.Access`, `Location.ReferenceType`) as stable snake_case strings
//! (unknown members as `other:<Name>`). Interpreting the items (read / write / call / instance,
//! networks, used-by vs uses) is done by tia-mcp, never by the worker.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::path::ObjectPath;

/// Default and maximum number of items of one `xref.references` answer (then `truncated: true`).
pub const XREF_MAX_ITEMS: u32 = 5000;

/// Kind of the object whose cross-references are asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum XrefTargetKind {
    /// A program block (OB, FB, FC, global / instance / array DB), found by name in every block group.
    Block,
    /// A PLC data type, found by name in every type group.
    Udt,
    /// A PLC tag, found by name in `table` or, without it, in every tag table.
    Tag,
}

/// `xref.references` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct XrefParams {
    /// PLC software name.
    pub plc: String,
    pub kind: XrefTargetKind,
    /// Block / PLC data type / tag name (as in TIA Portal; matched exactly, then case-insensitively).
    pub name: String,
    /// Tags only: the tag table (full path); absent = every tag table of the PLC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<ObjectPath>,
    /// Member path inside the object (`a.b.c`, array indexes ignored): only the source object of that
    /// member and its descendants are reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    /// How many levels of `SourceObject.Children` below the start object are reported (0 = the start
    /// object only). Absent: all levels for data blocks, PLC data types and tags (DB members), none for
    /// code blocks without `member` (OB / FB / FC: their children are interface members used inside the
    /// block itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// Items at most (1..=[`XREF_MAX_ITEMS`], default [`XREF_MAX_ITEMS`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<u32>,
}

impl XrefParams {
    /// The effective item bound.
    pub fn effective_max(&self) -> u32 {
        self.max_items.unwrap_or(XREF_MAX_ITEMS).clamp(1, XREF_MAX_ITEMS)
    }
}

/// The source object TIA reported for the request (`SourceObject` texts).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct XrefObject {
    /// `SourceObject.Name`.
    pub name: String,
    /// `SourceObject.TypeName`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// `SourceObject.Address`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// `SourceObject.Path` (TIA's text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tia_path: Option<String>,
    /// `SourceObject.Device`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// One reference location (`SourceObject` → `ReferenceObject` → `Location`). A reference without
/// locations yields one item without the location fields.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct XrefItem {
    /// Names of the source objects below the start object down to this one, joined with `.`
    /// (`SourceObject.Name` of each level); absent for the start object itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    /// `SourceObject.Address` of that source object (members only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_address: Option<String>,
    /// Stable path of the referencing object when `ReferenceObject.UnderlyingObject` maps to one
    /// (block, PLC data type, tag table, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<ObjectPath>,
    /// `ReferenceObject.Name`.
    pub name: String,
    /// `ReferenceObject.TypeName`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// `ReferenceObject.Path` (TIA's text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tia_path: Option<String>,
    /// `ReferenceObject.Address`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_address: Option<String>,
    /// `ReferenceObject.Device`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// `Location.ReferenceLocation` (TIA's text, e.g. network / line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// `Location.Name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_name: Option<String>,
    /// `Location.Access` as a stable string (`read`, `write`, `read_write`, `call`, `instance_db`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    /// `Location.ReferenceType` as a stable string (`used_by`, `uses`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_type: Option<String>,
    /// `Location.ReferencedAsName`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referenced_as: Option<String>,
    /// `Location.Address`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// `Location.TypeName`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_type: Option<String>,
}

/// `xref.references` result. Items are sorted by (member, object / name, location, access).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct XrefResult {
    /// `openness_xref`, or `unavailable` when the object offers no `CrossReferenceService` (no items;
    /// the empty list then says nothing).
    pub source: crate::types::XrefSource,
    /// Stable path of the object that was asked (block / PLC data type / tag table + tag).
    pub path: ObjectPath,
    /// The start source object (the object, or the member of `member`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<XrefObject>,
    /// Kind of the block when the object is a block (from its Openness type).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_kind: Option<crate::types::BlockKind>,
    /// Instance DBs: the FB they are the instance of (`InstanceDB.InstanceOfName`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_of: Option<String>,
    pub items: Vec<XrefItem>,
    /// Items TIA reported (before the bound).
    pub total: u32,
    #[serde(default)]
    pub truncated: bool,
    /// `member` was given and no source object matched it: the first part that did not match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmatched_member: Option<String>,
    /// With `unmatched_member`: names of the source objects available at that level (at most 50).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available: Vec<String>,
}
