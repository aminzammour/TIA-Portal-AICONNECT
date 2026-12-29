//! M6 worker methods (`docs/worker-protocol.md` §6.4): generic object layer writes
//! (`object.set_attributes`, `object.invoke`) and libraries (`lib.*`).
//!
//! Argument values of `object.invoke` / `object.set_attributes` cross as JSON with a small closed
//! set of reference forms (see [`InvokeParams`]); the worker converts them to the .NET parameter
//! types by reflection and refuses anything else with `VALIDATION_FAILED`.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::path::ObjectPath;
use crate::types::{ExportRef, ParameterInfo};

/// `object.describe` params (M6: optional service scope; `{path}` alone is the M1 form).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObjectDescribeParams {
    pub path: ObjectPath,
    /// Describe the service of this type name (from `services`) instead of the object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
}

/// `object.set_attributes` params.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAttributesParams {
    pub path: ObjectPath,
    /// Write the attributes of this service (type name from `object.describe` `services`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Attribute name → JSON value (enums as stable strings / member names, objects as
    /// `{"$path": "<object path>"}`). Applied in name order; all-or-nothing is NOT guaranteed by
    /// Openness: the MCP server snapshots first.
    pub values: BTreeMap<String, Value>,
    #[serde(default)]
    pub dry_run: bool,
}

/// `object.set_attributes` result: the values read back after the write (on `dry_run` the
/// current values).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetAttributesResult {
    pub changed: bool,
    pub values: BTreeMap<String, Value>,
}

/// `object.invoke` params: one public method of the object (or of one of its services or
/// compositions), resolved by .NET reflection — never the dynamic `IEngineeringObject.Invoke`.
///
/// Argument forms: JSON scalars for primitive parameters; a string for an enum (stable string or
/// member name); `{"$path": "<object path>"}` for an engineering object; `{"$file": "<absolute
/// path>"}` for an input `FileInfo` / `DirectoryInfo` (the MCP server checks the allowed roots);
/// `{"$export": "<file name>"}` for an output `FileInfo` (or a fresh `DirectoryInfo` whose files
/// are registered) created in the session export folder (returned in `exports`);
/// `{"$export_ref": "<export id>"}` for an export of this session used as input (`FileInfo` = the
/// file, `DirectoryInfo` = its folder, `String` = its full path); `null`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InvokeParams {
    pub path: ObjectPath,
    /// Invoke on this service of the object (type name from `object.describe` `services`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Invoke on this composition of the object (e.g. `Blocks`, `MasterCopies`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition: Option<String>,
    /// Method name.
    pub method: String,
    /// Positional arguments.
    #[serde(default)]
    pub args: Vec<Value>,
    /// Parameter type names (short names as in `object.describe`) to pick one overload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<Vec<String>>,
    /// Member id the caller resolved before (from a `dry_run`); a different resolution is
    /// `VALIDATION_FAILED` (the policy class was decided for that member).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_member: Option<String>,
    /// Resolve the overload and convert the arguments, do not call.
    #[serde(default)]
    pub dry_run: bool,
}

/// `object.invoke` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InvokeResult {
    /// C# XML-doc id of the resolved method (key of `coverage/<version>.json` and
    /// `policy/method-classes.toml`), e.g. `M:Siemens.Engineering.HW.Device.Delete`.
    pub member_id: String,
    pub method: String,
    pub parameters: Vec<ParameterInfo>,
    pub return_type: String,
    /// False on `dry_run`.
    pub invoked: bool,
    /// Return value as JSON (engineering objects as `{type, name, path?}`; null for void).
    #[serde(default)]
    pub result: Value,
    /// Files written by `$export` arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exports: Vec<ExportRef>,
}

// ---------------------------------------------------------------------------------------------
// lib.*

/// Library kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LibraryKind {
    Project,
    Global,
}

/// An open library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LibraryInfo {
    pub name: String,
    pub kind: LibraryKind,
    /// `Project library` or `Global libraries/<name>`.
    pub path: ObjectPath,
    /// Library file (global libraries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub read_only: bool,
}

/// A global library TIA knows about (system and recently used), not necessarily open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GlobalLibraryEntry {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Shipped with TIA Portal (opened read-only).
    pub system: bool,
    pub open: bool,
}

/// `lib.list` result (libraries sorted by path, available by name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LibListResult {
    pub libraries: Vec<LibraryInfo>,
    pub available: Vec<GlobalLibraryEntry>,
}

/// `lib.open_global` params: exactly one of `file` / `name` (an `available` entry). Always opened
/// read-only (`OpenMode.ReadOnly`); an already open library is returned as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibOpenGlobalParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Params naming one library (`Project library` or `Global libraries/<name>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibraryParams {
    pub library: ObjectPath,
}

/// A version of a library type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LibTypeVersionInfo {
    pub path: ObjectPath,
    /// Version number, e.g. `0.0.1`.
    pub version: String,
    /// `Released`, `InWork`, ... (member name).
    pub state: String,
}

/// A library type with its versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LibTypeInfo {
    pub path: ObjectPath,
    pub name: String,
    /// Public Openness type name, e.g. `CodeBlockLibraryType`.
    #[serde(rename = "type")]
    pub type_name: String,
    pub versions: Vec<LibTypeVersionInfo>,
}

/// `lib.list_types` result (sorted by path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LibTypesResult {
    pub types: Vec<LibTypeInfo>,
    /// Type folders, sorted.
    pub folders: Vec<ObjectPath>,
}

/// A master copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MasterCopyInfo {
    pub path: ObjectPath,
    pub name: String,
}

/// `lib.list_master_copies` result (sorted by path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LibMasterCopiesResult {
    pub master_copies: Vec<MasterCopyInfo>,
    /// Master copy folders, sorted.
    pub folders: Vec<ObjectPath>,
}

/// `lib.create_master_copy` params: a master copy of `source` (block, UDT, tag table, device,
/// ... anything Openness accepts as `IMasterCopySource`) in a master copy folder of the project
/// library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibCreateMasterCopyParams {
    pub source: ObjectPath,
    /// Folder (default `Project library/Master copies`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<ObjectPath>,
    #[serde(default)]
    pub dry_run: bool,
}

/// `lib.instantiate` params: create objects from a master copy or a library type version in a
/// target group (`CreateFrom` of the matching composition).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibInstantiateParams {
    /// Master copy or type version path.
    pub source: ObjectPath,
    /// Block group, PLC data type group or tag table group.
    pub target: ObjectPath,
    #[serde(default)]
    pub dry_run: bool,
}

/// `lib.instantiate` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LibInstantiateResult {
    pub changed: bool,
    /// Created objects, sorted.
    pub created: Vec<ObjectPath>,
}
