//! Tool input types: one enum per tool, `action` as the serde tag. `schemars` turns each enum
//! into a JSON Schema `oneOf` with one branch per action (`action` as `const`).

use std::sync::Arc;

use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tia_protocol::{
    AmlImportMode, HwAttributeValue, HwScope, HwView, ObjectPath, OnlineTarget, SimCommunicationInterface,
    SimTagWrite,
};

use crate::catalog::{self, TOOLS, ToolSpec};
use crate::sd_write::{NetworkTextArg, PatchOp, TextArg};

/// `tia_server`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServerArgs {
    /// Server version, permission mode, data dir and worker state.
    Info {},
    /// Run the environment doctor and return its report.
    Doctor {},
    /// TIA Portal Openness installations from the registry.
    ListInstallations {},
    /// Mode, allowed roots and the worker capability matrix (starts the worker).
    GetCapabilities {},
    /// The action catalog.
    ListActions {
        /// Only the actions of this tool.
        #[serde(default)]
        tool: Option<String>,
    },
    /// Short self test against the connected worker.
    Selftest {},
    /// Issue a one-time confirmation token for a class-D action (mode online only).
    IssueToken {
        /// Tool of the intended call, e.g. `tia_plcsim`.
        tool: String,
        /// The exact arguments of the intended call (with its `action`; a `token` field is ignored).
        arguments: serde_json::Map<String, Value>,
    },
}

/// `tia_session`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionArgs {
    /// Start TIA Portal and connect.
    Launch {
        /// Show the TIA Portal user interface (default true: ADR-0027). false = headless, only on explicit
        /// request (tests, less memory): a headless TIA Portal cannot outlive the server, so when the server
        /// stops with unsaved changes they are LOST.
        #[serde(default = "default_true")]
        ui: bool,
    },
    /// Attach to a running TIA Portal process.
    Attach {
        /// Process id (see list_running); omitted = the first process with an open project, else any.
        #[serde(default)]
        pid: Option<u32>,
        /// Seconds to wait for one attach attempt (default 60, 1..=600).
        #[serde(default)]
        timeout_s: Option<u32>,
    },
    /// Running TIA Portal processes.
    ListRunning {},
    /// Create a new project `<dir>/<name>`.
    CreateProject {
        /// Absolute directory inside an allowed root.
        dir: String,
        /// Project name.
        name: String,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Retrieve a project archive (.zapNN) into a new directory and open it.
    RetrieveArchive {
        /// Absolute path of the archive (.zapNN) inside an allowed root; never modified.
        archive: String,
        /// Absolute target directory inside an allowed root; must not exist or be empty.
        target_dir: String,
        /// Upgrade an archive of an older TIA Portal version (required for those).
        #[serde(default)]
        upgrade: bool,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Open a project file.
    OpenProject {
        /// Absolute path of the project file (.apNN) inside an allowed root.
        path: String,
    },
    /// Save the open project.
    Save {
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Close the open project. Edit strategy direct: with unsaved changes it needs save or discard.
    CloseProject {
        /// Save the project first (needs mode edit or online).
        #[serde(default)]
        save: bool,
        /// Close without saving: unsaved changes are lost.
        #[serde(default)]
        discard: bool,
    },
    /// Disconnect from TIA Portal (closes a TIA Portal this server launched). Edit strategy
    /// direct: a launched TIA Portal whose project has unsaved changes needs save or discard.
    Disconnect {
        /// Save the open project first (needs mode edit or online).
        #[serde(default)]
        save: bool,
        /// Close without saving: unsaved changes are lost.
        #[serde(default)]
        discard: bool,
    },
    /// Temporary backups of this session (edit strategy direct): taken before large operations.
    ListBackups {},
    /// Restore a temporary backup of the open project (class X): close the project, replace its
    /// folder with the backup, reopen it. Changes made after the backup are lost.
    RestoreBackup {
        /// Backup id (see list_backups / the backup_id of a write result); default: the newest
        /// backup of the open project.
        #[serde(default)]
        backup_id: Option<String>,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
    },
    /// Session status: connection, open project, unsaved changes and transactions (edit strategy
    /// direct), the working copy and snapshots (edit strategy copy) and the worker state. A worker
    /// whose process died is replaced; a busy one (a call still running in TIA Portal) is kept.
    Status {
        /// Replace the worker (e.g. one stuck past the watchdog). Closes a TIA Portal the server
        /// launched; with a project that may be unsaved this also needs `confirm`.
        #[serde(default)]
        restart: bool,
        /// Accept losing unsaved changes of a TIA Portal the server launched when restarting.
        #[serde(default)]
        confirm: bool,
    },
    /// Edit strategy copy only (`--edit-strategy copy`): restore an automatic snapshot of the open
    /// working copy (class X). Direct (default): Edit > Undo in TIA Portal, or restore_backup.
    Rollback {
        /// Snapshot id (see status / the snapshot_id of a write result); default: the newest.
        #[serde(default)]
        snapshot_id: Option<String>,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
    },
    /// Edit strategy copy only: replace the original project by the working copy (class X). Without
    /// confirm: the diff only. Direct (default) writes the open project: save instead.
    Promote {
        /// Without it the call only returns the diff summary; with it the original is replaced
        /// (a backup `<project>-backup-<timestamp>` is kept next to it).
        #[serde(default)]
        confirm: bool,
    },
    /// Edit strategy copy only: close and delete the working copy and reopen the original (class X).
    /// Direct (default): close_project with discard=true drops unsaved changes.
    Discard {
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
    },
    /// Open an object in the editor of the TIA Portal user interface (session with UI only). There is
    /// no action to close an editor: Openness offers no API for it (close it in TIA Portal).
    ShowInEditor {
        /// Block, tag table, PLC data type, watch / force table or device (or any object below one: its
        /// nearest showable ancestor is opened). Omitted: the hardware editor of the project in `view`.
        #[serde(default)]
        path: Option<ObjectPath>,
        /// Hardware editor view for a device or the project: device, network or topology.
        #[serde(default)]
        view: Option<HwView>,
        /// Bring the TIA Portal window to the front afterwards (default true). Windows may refuse it:
        /// the result says `focused` true or false.
        #[serde(default)]
        focus: Option<bool>,
    },
    /// Open in the TIA Portal editor the objects this session changed (newest first).
    ShowChanges {
        /// Only these objects (default: the objects changed by this session's writes, newest first).
        #[serde(default)]
        paths: Option<Vec<ObjectPath>>,
        /// At most this many editors (default and maximum 10).
        #[serde(default)]
        limit: Option<u32>,
        /// Bring the TIA Portal window to the front after the last editor (default true).
        #[serde(default)]
        focus: Option<bool>,
    },
}

/// `tia_project`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectArgs {
    /// Project tree.
    Tree {
        /// Start path (default: the whole project).
        #[serde(default)]
        root: Option<ObjectPath>,
        /// Depth below root (default 2).
        #[serde(default)]
        depth: Option<u32>,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Open project with content hash.
    Describe {},
    /// Devices of the project.
    ListDevices {
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// PLC software containers.
    ListPlcSoftware {
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
}

/// `tia_blocks`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlocksArgs {
    /// Blocks of a PLC.
    List {
        /// PLC software name.
        plc: String,
        /// Only this block group: full path (`PLC_1/Program blocks/Motors`), path below Program blocks
        /// (`Motors/Sub`) or the group name alone when it is unique in the PLC (ambiguous: VALIDATION_FAILED
        /// with the candidates).
        #[serde(default)]
        group: Option<ObjectPath>,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Interface of a block.
    GetInterface {
        /// Block path.
        path: ObjectPath,
    },
    /// Export as SimaticML XML.
    ExportXml {
        /// Block path.
        path: ObjectPath,
    },
    /// Export as SCL source.
    ExportSource {
        /// Block path.
        path: ObjectPath,
    },
    /// Export as SIMATIC SD.
    ExportSimaticSd {
        /// Block path.
        path: ObjectPath,
    },
    /// Compile a PLC software or block.
    Compile {
        /// PLC software name or block path.
        path: ObjectPath,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
        /// Messages to list: `error` (errors only), `warning` (errors and warnings), `all` (default). Every
        /// message is still counted in `listing.total`.
        #[serde(default)]
        severity: Option<tia_protocol::CompileSeverityFilter>,
        /// Most messages listed, 1..=1000 (default 1000); when that is not enough, errors come first, then
        /// warnings, then info, and `listing.truncated` is true.
        #[serde(default)]
        max_messages: Option<u32>,
    },
    /// Import a block from a SIMATIC SD document (.s7dcl text): the write path for LAD code.
    ImportSd {
        /// PLC software name.
        plc: String,
        /// Target block group (default: Program blocks): full path, path below Program blocks or a group
        /// name unique in the PLC.
        #[serde(default)]
        group: Option<ObjectPath>,
        /// Block name; must equal the name in the document header.
        name: String,
        /// The .s7dcl text (check it first with action=lad_check); or pass file.
        #[serde(default)]
        document: String,
        /// A .s7dcl file inside the allowed roots instead of document.
        #[serde(default)]
        file: Option<String>,
        /// Optional .s7res text (multilingual comments/titles); network_texts / block_title write it for you.
        #[serde(default)]
        resources: Option<String>,
        /// A .s7res file inside the allowed roots instead of resources.
        #[serde(default)]
        resources_file: Option<String>,
        /// Block title: plain text (project editing language, or culture) or {"en-US": "...", ...}.
        #[serde(default)]
        block_title: Option<TextArg>,
        /// Block comment, like block_title.
        #[serde(default)]
        block_comment: Option<TextArg>,
        /// Network titles / comments: [{network: 1, title: "...", comment: "..."}] (ids and .s7res generated).
        #[serde(default)]
        network_texts: Vec<NetworkTextArg>,
        /// Language of plain texts (default: the project editing language).
        #[serde(default)]
        culture: Option<String>,
        /// Replace an existing block of the same name.
        #[serde(default)]
        overwrite: bool,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Check a SIMATIC SD document locally (no TIA call): syntax, semantic rules per network with
    /// their evidence, fallbacks.
    LadCheck {
        /// The .s7dcl text; or pass file.
        #[serde(default)]
        document: String,
        /// A .s7dcl file inside the allowed roots instead of document.
        #[serde(default)]
        file: Option<String>,
        /// PLC software name: also check global operands against its newest export set (tia_code).
        #[serde(default)]
        plc: Option<String>,
    },
    /// Let TIA import and compile a temporary copy of an SD document (renamed), report errors per
    /// network, delete the copy; the block named in the document is not touched.
    LadCheckTia {
        /// PLC software name.
        plc: String,
        /// Block group of the temporary copy (default: Program blocks).
        #[serde(default)]
        group: Option<ObjectPath>,
        /// The .s7dcl text; or pass file.
        #[serde(default)]
        document: String,
        /// A .s7dcl file inside the allowed roots instead of document.
        #[serde(default)]
        file: Option<String>,
        /// Optional .s7res text.
        #[serde(default)]
        resources: Option<String>,
        /// A .s7res file inside the allowed roots instead of resources.
        #[serde(default)]
        resources_file: Option<String>,
    },
    /// Replace, insert or delete networks of an existing block through its SIMATIC SD export:
    /// export, splice, (dry_run stops here), import with overwrite, compile; a failure re-imports
    /// the original.
    PatchNetwork {
        /// Block path.
        path: ObjectPath,
        /// 1-based network number (or network_title).
        #[serde(default)]
        network: Option<u32>,
        /// Find the network by its title (any language) instead of network.
        #[serde(default)]
        network_title: Option<String>,
        /// replace (default), insert_before, insert_after, delete.
        #[serde(default)]
        op: PatchOp,
        /// New network(s): [{ pragma }] NETWORK ... END_NETWORK, or the RUNG ... END_RUNG lines of one
        /// LAD network; or pass file.
        #[serde(default)]
        text: String,
        /// A file inside the allowed roots instead of text.
        #[serde(default)]
        file: Option<String>,
        /// Title of the (first) new network; replacing keeps the old title / comment unless given.
        #[serde(default)]
        title: Option<TextArg>,
        /// Comment of the (first) new network.
        #[serde(default)]
        comment: Option<TextArg>,
        /// Language of plain texts (default: the project editing language).
        #[serde(default)]
        culture: Option<String>,
        /// Validate only: the patched network(s) and the check, no import.
        #[serde(default)]
        dry_run: bool,
    },
    /// The SIMATIC SD / LAD writing guide with verified examples (local; also resource tia://docs/sd-lad).
    SdReference {
        /// Topic id (structure, rungs, contacts_coils, compare, timers, counters, ...); none: the index.
        #[serde(default)]
        topic: Option<String>,
        /// Instruction name (TON, Move, Calculate, ...): the topics that show it.
        #[serde(default)]
        instruction: Option<String>,
    },
    /// Import a block from a SimaticML XML document (e.g. a real export), then compile it.
    ImportXml {
        /// PLC software name.
        plc: String,
        /// Target block group (default: Program blocks): full path, path below Program blocks or a group
        /// name unique in the PLC.
        #[serde(default)]
        group: Option<ObjectPath>,
        /// The SimaticML text (at most 4 MiB); or pass export_id.
        #[serde(default)]
        document: Option<String>,
        /// An export of this session (e.g. from export_xml) instead of document.
        #[serde(default)]
        export_id: Option<String>,
        /// A SimaticML file inside the allowed roots instead of document.
        #[serde(default)]
        file: Option<String>,
        /// Replace an existing block of the same name.
        #[serde(default)]
        overwrite: bool,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Generate blocks (and types) from SCL / DB external source text (ASCII), compiled right away;
    /// a source whose blocks do not compile leaves no new block behind (COMPILE_FAILED).
    CreateFromSource {
        /// PLC software name.
        plc: String,
        /// Source file name with extension .scl, .db, .udt or .awl, e.g. `FB_Pump.scl`.
        file_name: String,
        /// The source text; or pass source_file.
        #[serde(default)]
        source: String,
        /// A source file inside the allowed roots instead of source.
        #[serde(default)]
        source_file: Option<String>,
        /// Target block group (default: Program blocks): full path, path below Program blocks or a group
        /// name unique in the PLC.
        #[serde(default)]
        group: Option<ObjectPath>,
        /// Replace existing blocks of the same name.
        #[serde(default)]
        overwrite: bool,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Delete a block (class X).
    Delete {
        /// Block path.
        path: ObjectPath,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
}

/// How `tia_code` gets its export set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CacheMode {
    /// Reuse the cached export set when the project hash is unchanged (one hash call); while the
    /// worker is busy (e.g. a compile runs) reuse the newest set without asking (warning
    /// CACHE_NOT_REVALIDATED), so analysis never waits for the Openness thread. A set checked less
    /// than TIA_MCP_REVALIDATE_S ago (default 30 s, 0 = always check) is reused without a hash call
    /// when no call that may change the project ran since; cursor pages stay on their set.
    #[default]
    Auto,
    /// Export again.
    Refresh,
    /// Use the newest cached set without any worker call (NOT_FOUND if there is none).
    Reuse,
}

/// Where `tia_code(action=find_references)` gets its references (ADR-0028).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefSource {
    /// TIA Portal's own cross-references when the symbol is a block, DB member, PLC data type (member)
    /// or tag and the worker offers them (no export); otherwise the export set.
    #[default]
    Auto,
    /// TIA Portal's cross-references only (fails instead of exporting).
    Tia,
    /// The export set (also gives the operand text, line and SimaticML part of each reference).
    Export,
}

/// Files written by `tia_code(action=render_many)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RenderLayout {
    /// One text file per block plus `index.json`.
    #[default]
    Files,
    /// One combined text file (all blocks, separated by header lines) plus `index.json`.
    Combined,
    /// Both.
    Both,
}

/// `tia_code`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CodeArgs {
    /// Export (or reuse) the PLC's export set and parse it: counts, load diagnostics, symbol table.
    Parse {
        /// PLC software name.
        plc: String,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Structured digest of a block for LLMs (schema tia-analysis/explain/v1).
    Explain {
        /// PLC software name.
        plc: String,
        /// Block name.
        block: String,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
    },
    /// Lint findings (rules from policy/lint-rules.toml or the inline TOML in `rules`), each with its
    /// category (`logic` / `style`). For an audit use profile=bugs: logic rules only.
    Lint {
        /// PLC software name.
        plc: String,
        /// Inline rule file (TOML, `version = 1`) replacing the default rules.
        #[serde(default)]
        rules: Option<String>,
        /// Which rules are reported: all (default), bugs (logic rules: multiple-writers, constant-condition,
        /// instance-reuse, set-without-reset, write-to-input, temp-read-before-write, duplicate-network,
        /// foreign-line) or style (naming, comment-coverage, network-size, magic-number, unused-local,
        /// complexity).
        #[serde(default)]
        profile: tia_analysis::LintProfile,
        /// Machine lines for rule foreign-line (replace `foreign_line.lines` of the rules):
        /// `[{name, token?, block_pattern?, tag_pattern?, address_ranges?}]`. A block of one line that reads
        /// or writes a tag / DB / member / block / address of another line is reported with block, network
        /// and operand. A name belongs to a line when its token occurs at a word boundary (case-insensitive;
        /// `name` is the token when neither token nor block_pattern is given) or its glob (`*`, `?`)
        /// matches; names of no line or of several lines are not checked.
        #[serde(default)]
        lines: Option<Vec<tia_analysis::LineSpec>>,
        /// Only findings in this block.
        #[serde(default)]
        block: Option<String>,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Every reference to a symbol (`tag:X`, `block:X`, `udt:X`, `member:block:B/a.b`, `"DB".a.b`, or a
    /// plain name): TIA Portal's own cross-references when possible (no export), else the export set.
    FindReferences {
        /// PLC software name.
        plc: String,
        /// Symbol id, `"DB".member` / `DB.member`, or plain name (tag, then block, then UDT).
        symbol: String,
        /// Reference source (default auto: TIA's cross-references, the export set as fallback).
        #[serde(default)]
        source: RefSource,
        /// Export set policy (default auto; only when the export set is used).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Call graph: nodes (paged) with depth, the edges of the page's callers, roots, cycles.
    CallGraph {
        /// PLC software name.
        plc: String,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Readers and writers per global operand (paged), or what one block reads and writes.
    ReadWriteMap {
        /// PLC software name.
        plc: String,
        /// Only this block (its reads and writes).
        #[serde(default)]
        block: Option<String>,
        /// Only operands whose text contains this (case-insensitive).
        #[serde(default)]
        operand: Option<String>,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Unused blocks, tags, instance DBs, UDTs and blocks unreachable from OBs.
    Unused {
        /// PLC software name.
        plc: String,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Duplicate networks (exact and structural).
    Duplicates {
        /// PLC software name.
        plc: String,
        /// Minimum instructions per network (default 2).
        #[serde(default)]
        min_instructions: Option<u32>,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Complexity metrics per code block.
    Metrics {
        /// PLC software name.
        plc: String,
        /// Only this block.
        #[serde(default)]
        block: Option<String>,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Semantic diff of two export sets: each side is `current` (the open project), a snapshot id
    /// taken by a tia_code write, an export set id (`set-...`) or an absolute export folder.
    Diff {
        /// PLC software name (for `current`).
        plc: String,
        /// Old side.
        a: String,
        /// New side.
        b: String,
        /// Opaque cursor over the changed blocks.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Readable text of a block rendered by tia-mcp from its SimaticML (ADR-0025): LAD networks in
    /// SIMATIC SD rung syntax, STL as STL text, SCL as SCL, FBD as a box list; resolved titles and
    /// comments, calls with instances; paginated by network. SCL blocks / DBs: their source text.
    Render {
        /// PLC software name.
        plc: String,
        /// Block name (looked up in the export set).
        #[serde(default)]
        block: Option<String>,
        /// Block path instead of `block`: exports that one block as SimaticML (no export set).
        #[serde(default)]
        path: Option<ObjectPath>,
        /// Only this network (1-based).
        #[serde(default)]
        network: Option<u32>,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Networks per page (default 25; source lines for SCL / DB, default 400).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Structural comparison of two blocks network by network; with `ignore_names` (default true)
    /// operand / instance / callee names may differ when they map one to one (`a` → `b`) over the
    /// whole block; literals and instructions must be equal.
    CompareBlocks {
        /// PLC software name.
        plc: String,
        /// First block name.
        a: String,
        /// Second block name.
        b: String,
        /// Compare apart from names (default true).
        #[serde(default)]
        ignore_names: Option<bool>,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
    },
    /// Twin blocks of identical machine lines: pairs every block whose name holds a line token with the
    /// block named with the twin's token (`line_map` {"LineA": "LineB"}: `FC_LineA_Alarms` ↔
    /// `FC_LineB_Alarms`), replaces each side's line token in every name by one placeholder, applies the
    /// declared address / number offsets, and compares strictly: only real differences are reported per
    /// pair and network (a twin that names the other line's tag is one). LAD / FBD / STL blocks are
    /// compared rendered (networks paired by structure when counts differ), SCL blocks and DBs as source
    /// line by line. Paged over the differing pairs.
    CompareTwins {
        /// PLC software name.
        plc: String,
        /// Line token of the reference blocks → line token of their twins (word boundary, case-insensitive),
        /// e.g. {"LineA": "LineB"}; several entries compare several pairs of lines in one call.
        line_map: std::collections::BTreeMap<String, String>,
        /// Only reference blocks whose name matches this glob (`*`, `?`, case-insensitive).
        #[serde(default)]
        pattern: Option<String>,
        /// Byte offset of the twin's absolute addresses per area (I, Q, M), e.g. {"I": 2, "Q": 2}: `%I40.1`
        /// in a block equals `%I42.1` in its twin.
        #[serde(default)]
        address_offsets: Option<std::collections::BTreeMap<String, i64>>,
        /// Integer literals of the twin may be larger by exactly this (e.g. 2000: 40012 ↔ 42012); equal
        /// literals are always equal.
        #[serde(default)]
        literal_offset: Option<i64>,
        /// Also list the equal pairs (default false: only differing or failed pairs).
        #[serde(default)]
        include_equal: bool,
        /// Differences listed per pair (default 20, max 200); `differences_total` counts all.
        #[serde(default)]
        max_differences: Option<u32>,
        /// Also write the whole result (every pair, up to 200 differences each) to a JSON file in the data
        /// dir (`report.file_path`).
        #[serde(default)]
        report_file: bool,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Pairs per page (default 50, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Readable text of many blocks at once, written to files in the data dir (read-only for agents):
    /// LAD / FBD / STL rendered from SimaticML as in action=render, SCL blocks and DBs as their source.
    /// Selection: `blocks`, `pattern`, `folder` (all given filters apply; none = every block of the set).
    /// Returns the folder, `index.json` (block → file, networks, unsupported constructs) and counts;
    /// the file list is paged. The same request writes the same folder again (replaced).
    RenderMany {
        /// PLC software name.
        plc: String,
        /// These blocks (names).
        #[serde(default)]
        blocks: Option<Vec<String>>,
        /// Blocks whose name matches this glob (`*`, `?`, case-insensitive).
        #[serde(default)]
        pattern: Option<String>,
        /// Blocks in this block group and its subgroups (`LineA` or `Program blocks/LineA/Alarms`).
        #[serde(default)]
        folder: Option<String>,
        /// Only code blocks (OB, FB, FC); default false (DBs too).
        #[serde(default)]
        code_only: bool,
        /// files (one per block, default), combined (one file) or both; `index.json` always.
        #[serde(default)]
        layout: RenderLayout,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
        /// Opaque cursor over the file list.
        #[serde(default)]
        cursor: Option<String>,
        /// Files listed per page (default 100, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Apply typed edit ops to a SimaticML block (LAD/FBD/DB): validate, import (overwrite) into the
    /// open project (edit strategy direct, the default; the working copy with `--edit-strategy copy`),
    /// compile; rolled back on any failure.
    Patch {
        /// Block path, e.g. `PLC_1/Program blocks/FC_Lad`.
        path: ObjectPath,
        /// Edit ops, applied all or nothing.
        ops: Vec<tia_ir::xml::EditOp>,
        /// Validate and return the diff only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Plan a project-wide rename (tag, block, member): text edits, worker operations, unreachable
    /// references; returns a plan_id for action=apply. Changes nothing.
    RefactorRenameSymbol {
        /// PLC software name.
        plc: String,
        /// Symbol id or plain name.
        symbol: String,
        /// New name.
        new_name: String,
        /// Export set policy (default auto).
        #[serde(default)]
        cache: CacheMode,
    },
    /// Execute a rename plan of this session: PLAN_STALE if the project changed, a temporary backup
    /// (edit strategy direct) or a snapshot (copy) first, rename the declaration, re-import every referencing block, compile (0 errors), else roll back.
    Apply {
        /// Plan id from refactor_rename_symbol.
        plan_id: String,
        /// Needed when the plan is not complete (unreachable references inside the export set).
        #[serde(default)]
        confirm: bool,
    },
}

/// `tia_tags`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TagsArgs {
    /// Tag tables of a PLC.
    ListTables {
        /// PLC software name.
        plc: String,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Tags of a table.
    ListTags {
        /// Tag table path.
        table: ObjectPath,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Where a tag is used (cross-references). Give the tag table, or only the PLC: the server then
    /// finds the table holding the tag (several tables with that name: VALIDATION_FAILED with the candidates).
    FindUsages {
        /// Tag table path (e.g. `PLC_1/PLC tags/Default tag table`); or omit it and give `plc`.
        #[serde(default)]
        table: Option<ObjectPath>,
        /// PLC software name: search the tag in every tag table of this PLC (when `table` is omitted).
        #[serde(default)]
        plc: Option<String>,
        /// Tag name.
        name: String,
    },
    /// Create a tag.
    CreateTag {
        /// Tag table path.
        table: ObjectPath,
        /// Tag name.
        name: String,
        /// Data type, e.g. `Bool`.
        datatype: String,
        /// Logical address, e.g. `%M0.0`.
        #[serde(default)]
        address: Option<String>,
        /// Comment.
        #[serde(default)]
        comment: Option<String>,
        /// Validate only; the project hash stays unchanged.
        #[serde(default)]
        dry_run: bool,
    },
    /// Create several tags in one table, all or nothing, in one call (one TIA undo step). Conflicts
    /// (duplicate names in the request or in the PLC: errors; duplicate / overlapping addresses:
    /// warnings) are reported before anything is written.
    CreateTagsBulk {
        /// Tag table path.
        table: ObjectPath,
        /// The tags (1..=1000): `{name, datatype, address?, comment?, comments?: {culture: text},
        /// accessible?, visible?, writable?}`.
        tags: Vec<tia_protocol::NewTag>,
        /// Validate and report conflicts only; the project stays unchanged.
        #[serde(default)]
        dry_run: bool,
    },
    /// Change an existing tag in place: only the given fields change (no delete / re-create).
    SetTag {
        /// Tag table path.
        table: ObjectPath,
        /// Tag name.
        name: String,
        /// New data type, e.g. `Int`.
        #[serde(default)]
        datatype: Option<String>,
        /// New logical address, e.g. `%MW10` (`""` removes it where TIA allows).
        #[serde(default)]
        address: Option<String>,
        /// Comment in the project editing language (`""` clears it).
        #[serde(default)]
        comment: Option<String>,
        /// Comments in further project languages: `{"de-DE": "...", "it-IT": "..."}` (cultures of project
        /// languages; another culture ⇒ VALIDATION_FAILED).
        #[serde(default)]
        comments: Option<std::collections::BTreeMap<String, String>>,
        /// Accessible from HMI / OPC UA / Web API (ExternalAccessible).
        #[serde(default)]
        accessible: Option<bool>,
        /// Visible in HMI engineering (ExternalVisible).
        #[serde(default)]
        visible: Option<bool>,
        /// Writable from HMI / OPC UA / Web API (ExternalWritable).
        #[serde(default)]
        writable: Option<bool>,
        /// Retentive: not exposed by Openness for PLC tags (always UNSUPPORTED_BY_API).
        #[serde(default)]
        retain: Option<bool>,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Change several tags of one table in place, all or nothing, in one call (one TIA undo step).
    SetTagsBulk {
        /// Tag table path.
        table: ObjectPath,
        /// `[{name, datatype?, address?, comment?, comments?, accessible?, visible?, writable?}]` (1..=1000).
        tags: Vec<tia_protocol::TagUpdate>,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Rename a tag (TIA keeps the symbolic references of blocks).
    RenameTag {
        /// Tag table path.
        table: ObjectPath,
        /// Current name.
        name: String,
        /// New name.
        new_name: String,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Export a tag table as SimaticML XML (the file format TIA imports; export reference).
    ExportTable {
        /// Tag table path.
        table: ObjectPath,
    },
    /// Import a tag table from SimaticML XML (one `SW.Tags.PlcTagTable`): document text, an export of this
    /// session or a file inside the allowed roots. Conflicts with the PLC's other tags are reported first
    /// (names: errors, addresses: warnings).
    ImportTable {
        /// PLC software name.
        plc: String,
        /// Tag table group (default: PLC tags): full path, path below PLC tags or a group name unique in
        /// the PLC.
        #[serde(default)]
        group: Option<ObjectPath>,
        /// The SimaticML text.
        #[serde(default)]
        document: Option<String>,
        /// An export of this session (e.g. from action=export_table).
        #[serde(default)]
        export_id: Option<String>,
        /// A `.xml` file inside the allowed roots.
        #[serde(default)]
        file: Option<String>,
        /// Replace a tag table of the same name (class X in edit strategy direct: needs confirm:true).
        #[serde(default)]
        overwrite: bool,
        /// Validate and report conflicts only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Delete a tag (class X).
    DeleteTag {
        /// Tag table path.
        table: ObjectPath,
        /// Tag name.
        name: String,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
        /// Delete even if the tag is referenced (or references are unknown); needs confirm too.
        #[serde(default)]
        force: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Delete several tags of one table, all or nothing (class X).
    DeleteTagsBulk {
        /// Tag table path.
        table: ObjectPath,
        /// Tag names (1..=1000).
        names: Vec<String>,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
        /// Delete even if tags are referenced (or references are unknown); needs confirm too.
        #[serde(default)]
        force: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Create a tag table.
    CreateTable {
        /// PLC software name.
        plc: String,
        /// Table name.
        name: String,
        /// Tag table group (default: PLC tags): full path, path below PLC tags or a group name unique in
        /// the PLC.
        #[serde(default)]
        group: Option<ObjectPath>,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// User constants of a tag table.
    ListConstants {
        /// Tag table path.
        table: ObjectPath,
    },
    /// Create a user constant (modify one with tia_object set_attributes on `<table>/<constant>`).
    CreateConstant {
        /// Tag table path.
        table: ObjectPath,
        /// Constant name.
        name: String,
        /// Data type, e.g. `Int`.
        datatype: String,
        /// Value as literal text, e.g. `100`.
        value: String,
        /// Comment.
        #[serde(default)]
        comment: Option<String>,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Delete a user constant (class X).
    DeleteConstant {
        /// Tag table path.
        table: ObjectPath,
        /// Constant name.
        name: String,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
}

/// `tia_udt`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum UdtArgs {
    /// PLC data types of a PLC.
    List {
        /// PLC software name.
        plc: String,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Create (or with overwrite:true modify) PLC data types from SCL source text
    /// (`TYPE "Name" ... END_TYPE`, ASCII), compiled right away.
    Create {
        /// PLC software name.
        plc: String,
        /// SCL source text with one or more TYPE declarations.
        source: String,
        /// PLC data type group (default: PLC data types): full path, path below PLC data types or a group
        /// name unique in the PLC.
        #[serde(default)]
        group: Option<ObjectPath>,
        /// Replace existing types of the same name (modify).
        #[serde(default)]
        overwrite: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Export a PLC data type as SimaticML XML or SCL source (export reference).
    Export {
        /// UDT path.
        path: ObjectPath,
        /// `xml` (default) or `scl_source`.
        #[serde(default)]
        format: Option<tia_protocol::UdtExportFormat>,
    },
    /// Import a PLC data type from SimaticML XML (document text or an export_id of this session).
    Import {
        /// PLC software name.
        plc: String,
        /// PLC data type group (default: PLC data types): full path, path below PLC data types or a group
        /// name unique in the PLC.
        #[serde(default)]
        group: Option<ObjectPath>,
        /// The SimaticML text.
        #[serde(default)]
        document: Option<String>,
        /// An export of this session (e.g. from action=export).
        #[serde(default)]
        export_id: Option<String>,
        /// Replace an existing type of the same name.
        #[serde(default)]
        overwrite: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Delete a PLC data type (class X).
    Delete {
        /// UDT path.
        path: ObjectPath,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
}

/// `tia_db`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum DbArgs {
    /// Create (or with overwrite:true modify) global DBs from SCL source text
    /// (`DATA_BLOCK "Name" ... END_DATA_BLOCK`, ASCII), compiled right away.
    CreateGlobal {
        /// PLC software name.
        plc: String,
        /// SCL source text with one or more DATA_BLOCK declarations.
        source: String,
        /// Block group (default: Program blocks): full path, path below Program blocks or a group name
        /// unique in the PLC.
        #[serde(default)]
        group: Option<ObjectPath>,
        /// Replace existing blocks of the same name (modify).
        #[serde(default)]
        overwrite: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Create an instance DB of a function block (compiled right away).
    CreateInstance {
        /// PLC software name.
        plc: String,
        /// DB name.
        name: String,
        /// Function block path.
        fb: ObjectPath,
        /// Block group (default: Program blocks): full path, path below Program blocks or a group name
        /// unique in the PLC.
        #[serde(default)]
        group: Option<ObjectPath>,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Complete interface tree of a DB, read from its SimaticML export: sections, nested Struct members,
    /// members of PLC data types (as TIA exports them), arrays (bounds, element start values), start
    /// values, comments, retain, HMI / OPC UA access flags. Bounded by depth and max_members
    /// (`truncated`); `member` reads one subtree.
    ReadInterface {
        /// DB path.
        path: ObjectPath,
        /// Only the subtree of this member, dotted path (`Valve` or `Valve.Position`).
        #[serde(default)]
        member: Option<String>,
        /// Levels of nested members returned (default 8, max 32); deeper members are counted in
        /// `members_omitted` of their parent.
        #[serde(default)]
        depth: Option<u32>,
        /// At most this many members in the result (default 1000, max 10000); `truncated` beyond.
        #[serde(default)]
        max_members: Option<u32>,
    },
    /// Set start values (member path `a.b` -> literal), all or nothing, then compile.
    SetStartValues {
        /// DB path.
        path: ObjectPath,
        /// Member path -> literal text.
        values: std::collections::BTreeMap<String, String>,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Export a DB as SimaticML XML (export reference).
    Export {
        /// DB path.
        path: ObjectPath,
    },
    /// Import a DB from SimaticML XML (document text or an export_id of this session).
    Import {
        /// PLC software name.
        plc: String,
        /// Block group (default: Program blocks): full path, path below Program blocks or a group name
        /// unique in the PLC.
        #[serde(default)]
        group: Option<ObjectPath>,
        /// The SimaticML text.
        #[serde(default)]
        document: Option<String>,
        /// An export of this session.
        #[serde(default)]
        export_id: Option<String>,
        /// Replace an existing block of the same name.
        #[serde(default)]
        overwrite: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Delete a DB (class X).
    Delete {
        /// DB path.
        path: ObjectPath,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
}

/// `tia_lib`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum LibArgs {
    /// Project library and open global libraries, plus the global libraries TIA knows (available).
    ListLibraries {},
    /// Open a global library read-only, by file (inside an allowed root) or by name of an available library.
    OpenGlobal {
        /// Library file (.al21), absolute, inside an allowed root.
        #[serde(default)]
        file: Option<String>,
        /// Name of an `available` library (e.g. a system library).
        #[serde(default)]
        name: Option<String>,
    },
    /// Types (with versions) and type folders of a library.
    ListTypes {
        /// `Project library` or `Global libraries/<name>`.
        library: ObjectPath,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Master copies and master copy folders of a library.
    ListMasterCopies {
        /// `Project library` or `Global libraries/<name>`.
        library: ObjectPath,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Create a master copy of an object (block, UDT, tag table, device, ...) in the project library.
    CreateMasterCopy {
        /// Source object path.
        source: ObjectPath,
        /// Master copy folder (default: `Project library/Master copies`).
        #[serde(default)]
        folder: Option<ObjectPath>,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Create objects from a master copy or a library type version in a target group.
    Instantiate {
        /// Master copy or type version path.
        source: ObjectPath,
        /// Target group (block group, PLC data type group, tag table group).
        target: ObjectPath,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
}

/// `tia_object`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ObjectArgs {
    /// Reflection-style description of an object (or of one of its services).
    Describe {
        /// Object path (also `Project library/...` and `Global libraries/<name>/...`).
        path: ObjectPath,
        /// Describe this service of the object (a name from `services`).
        #[serde(default)]
        service: Option<String>,
    },
    /// Attribute values.
    GetAttributes {
        /// Object path.
        path: ObjectPath,
        /// Attribute names (default: all readable).
        #[serde(default)]
        names: Option<Vec<String>>,
        /// Read the attributes of this service of the object.
        #[serde(default)]
        service: Option<String>,
    },
    /// Child objects.
    ListChildren {
        /// Object path.
        path: ObjectPath,
        /// Restrict to one composition.
        #[serde(default)]
        composition: Option<String>,
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Write attributes (class W; values read back). Passwords are never accepted.
    SetAttributes {
        /// Object path.
        path: ObjectPath,
        /// Write the attributes of this service of the object.
        #[serde(default)]
        service: Option<String>,
        /// Attribute name -> value (enums as names, objects as {"$path": "..."}).
        values: serde_json::Map<String, Value>,
        /// Validate and convert only; the project hash stays unchanged.
        #[serde(default)]
        dry_run: bool,
    },
    /// Invoke a public Openness method (or read a property) of an object, service or composition.
    /// The safety class comes from policy/method-classes.toml for the resolved member (unclassified = X).
    Invoke {
        /// Object path.
        path: ObjectPath,
        /// Invoke on this service of the object.
        #[serde(default)]
        service: Option<String>,
        /// Invoke on this composition of the object (e.g. `Blocks`, `MasterCopies`).
        #[serde(default)]
        composition: Option<String>,
        /// Method (or property) name.
        method: String,
        /// Positional arguments: scalars, enum names, {"$path": "<object path>"}, {"$file": "<absolute path in an
        /// allowed root>"}, {"$export": "<file name>"} (output file or folder in the session exports),
        /// {"$export_ref": "<export id>"} (an export of this session as input: the file, or its folder).
        #[serde(default)]
        args: Vec<Value>,
        /// Parameter type names of one overload (as in describe), to disambiguate.
        #[serde(default)]
        signature: Option<Vec<String>>,
        /// Required for class X members.
        #[serde(default)]
        confirm: bool,
        /// One-time token for class D members (mode online).
        #[serde(default)]
        token: Option<String>,
        /// Resolve the member and its class, convert the arguments; do not call.
        #[serde(default)]
        dry_run: bool,
    },
}

/// `tia_hw`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum HwArgs {
    /// Search the hardware catalog.
    CatalogSearch {
        /// Search text: article number, part of a type identifier or type name, e.g. `6ES7 511-1AK`.
        filter: String,
        /// Only entries pluggable into this type identifier.
        #[serde(default)]
        compatible_with: Option<String>,
        /// Maximum entries (default 50, at most 500).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Devices with their device items (flattened tree).
    List {
        /// Only this device (`Devices/<device>`).
        #[serde(default)]
        device: Option<ObjectPath>,
    },
    /// One device, device item, subnet or IO system.
    Describe {
        /// `Devices/...` or `Networks/...` path.
        path: ObjectPath,
    },
    /// I/O addresses (DeviceItem.Addresses: start address, length, IO type, further attributes TIA reports)
    /// of a device or device item and, by default, of every item below it.
    ListAddresses {
        /// Device (`Devices/<device>`) or device item.
        path: ObjectPath,
        /// Also the items below path (default true).
        #[serde(default = "default_true")]
        recursive: bool,
    },
    /// Channels (DeviceItem.Channels: number, io_type, type and every channel parameter TIA reports, e.g. the
    /// output type / range of an analog channel) of a device or device item and, by default, of every item below it.
    ListChannels {
        /// Device (`Devices/<device>`) or device item.
        path: ObjectPath,
        /// Also the items below path (default true).
        #[serde(default = "default_true")]
        recursive: bool,
        /// Also list each attribute's access mode, type and enum members (default false).
        #[serde(default)]
        infos: bool,
    },
    /// Attribute values of a device item / its network node, IO connector, IO controller, I/O address or channel.
    GetAttributes {
        /// Object path.
        path: ObjectPath,
        /// Which object at path: item (default), node, io_connector, io_controller, network_interface, service,
        /// address (DeviceItem.Addresses[index], see list_addresses), channel (DeviceItem.Channels[index], see
        /// list_channels).
        #[serde(default)]
        scope: HwScope,
        /// Element of the scope's list (default 0).
        #[serde(default)]
        index: u32,
        /// Service type name for scope `service` (e.g. PlcAccessLevelProvider; see tia_object describe `services`).
        #[serde(default)]
        service: Option<String>,
        /// Attribute names (default: all readable).
        #[serde(default)]
        names: Option<Vec<String>>,
    },
    /// Set attributes in order, then read them back.
    SetAttributes {
        /// Object path.
        path: ObjectPath,
        /// Which object at path (see get_attributes).
        #[serde(default)]
        scope: HwScope,
        /// Element of the scope's list (default 0).
        #[serde(default)]
        index: u32,
        /// Service type name for scope `service`.
        #[serde(default)]
        service: Option<String>,
        /// `[{name, value}]`, applied in order (e.g. PnDeviceNameAutoGeneration=false before PnDeviceName).
        values: Vec<HwAttributeValue>,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Create a device with its head item (CPU / interface module) from a catalog type identifier.
    CreateDevice {
        /// Type identifier from catalog_search, e.g. `OrderNumber:6ES7 511-1AK02-0AB0/V2.9`.
        type_identifier: String,
        /// Device name.
        name: String,
        /// Name of the head device item (default: name).
        #[serde(default)]
        item_name: Option<String>,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Create an empty device container (modules are plugged afterwards).
    CreateEmptyDevice {
        /// Device type identifier, e.g. a `System:Device.*` identifier.
        type_identifier: String,
        /// Device name.
        name: String,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Plug a new module into a rack / device item at a position.
    PlugModule {
        /// Device or device item receiving the module.
        parent: ObjectPath,
        /// Type identifier from catalog_search.
        type_identifier: String,
        /// Module name.
        name: String,
        /// Slot / position number.
        position: i32,
        /// Validate only (uses CanPlugNew); change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Move a device item to another position / parent.
    Move {
        /// Device item path.
        path: ObjectPath,
        /// New parent.
        parent: ObjectPath,
        /// New position.
        position: i32,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Remove a device item (class X).
    Unplug {
        /// Device item path.
        path: ObjectPath,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Delete a device (class X).
    DeleteDevice {
        /// `Devices/<device>`.
        path: ObjectPath,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Rename a device, device item, subnet or IO system.
    Rename {
        /// Object path.
        path: ObjectPath,
        /// New name.
        new_name: String,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Subnets with their nodes and IO systems.
    ListSubnets {},
    /// Create a subnet.
    CreateSubnet {
        /// Subnet name.
        name: String,
        /// `System:Subnet.Ethernet` (default), `System:Subnet.Profibus`, `System:Subnet.Mpi`, `System:Subnet.Asi`.
        #[serde(default)]
        type_identifier: Option<String>,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Connect the node of an interface to a subnet.
    ConnectInterface {
        /// Device item with a network interface.
        path: ObjectPath,
        /// Node index (default 0).
        #[serde(default)]
        index: u32,
        /// `Networks/<subnet>`.
        subnet: ObjectPath,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Create an IO system on a controller interface (must be connected to a subnet).
    CreateIoSystem {
        /// Device item with a network interface (IO controller).
        path: ObjectPath,
        /// IO controller index (default 0).
        #[serde(default)]
        index: u32,
        /// IO system name.
        name: String,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Assign an IO device interface to an IO system.
    AssignToIoSystem {
        /// Device item with a network interface (IO device).
        path: ObjectPath,
        /// IO connector index (default 0).
        #[serde(default)]
        index: u32,
        /// `Networks/<subnet>/<io system>`.
        io_system: ObjectPath,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Delete a subnet or IO system (class X).
    DeleteNetwork {
        /// `Networks/<subnet>` or `Networks/<subnet>/<io system>`.
        path: ObjectPath,
        /// Required: confirm the destructive change.
        #[serde(default)]
        confirm: bool,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Hardware compile of a device or device item.
    CompileHardware {
        /// Device or device item path.
        path: ObjectPath,
        /// Validate only.
        #[serde(default)]
        dry_run: bool,
    },
    /// Protect the PLC configuration data of a CPU with a NEW password that the person at the PC types twice in the
    /// tia-mcp dialog (class D; ADR-0023). The agent never passes a password.
    ProtectPlcConfiguration {
        /// CPU device item path (e.g. `Devices/PLC_1/PLC_1`).
        path: ObjectPath,
        /// `confidential` (default: the confidential PLC configuration data) or `all` (all PLC configuration data).
        #[serde(default)]
        scope: Option<String>,
        /// Must be true: shows the tia-mcp password dialog (otherwise PASSWORD_REQUIRED).
        #[serde(default)]
        interactive_password: bool,
        /// Read the current protection only.
        #[serde(default)]
        dry_run: bool,
        /// One-time token from tia_server(action=issue_token) for exactly this call.
        #[serde(default)]
        token: Option<String>,
    },
    /// Export a device (or the whole project) as AutomationML.
    ExportAml {
        /// Device path; the whole project when absent.
        #[serde(default)]
        path: Option<ObjectPath>,
    },
    /// Import an AutomationML file (CAx).
    ImportAml {
        /// Export id of an earlier export of this session.
        #[serde(default)]
        export_id: Option<String>,
        /// Absolute path of an .aml file inside the session export folder.
        #[serde(default)]
        path: Option<String>,
        /// retain_tia_device (default), overwrite_tia_device, move_to_parking_lot.
        #[serde(default)]
        mode: AmlImportMode,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Export hardware as HWD YAML (TIA Portal V21.1+).
    ExportHwdYaml {
        /// Device path; the whole project when absent.
        #[serde(default)]
        path: Option<ObjectPath>,
    },
    /// Import HWD YAML (TIA Portal V21.1+).
    ImportHwdYaml {
        /// Export id of an earlier export of this session.
        #[serde(default)]
        export_id: Option<String>,
        /// Absolute path of the YAML file inside the session export folder.
        #[serde(default)]
        path: Option<String>,
        /// Validate only; change nothing.
        #[serde(default)]
        dry_run: bool,
    },
    /// Declarative hardware: compare a desired-state spec with the project and return the change set
    /// (the dry run of apply). The spec is a JSON object (YAML is not accepted).
    Plan {
        /// Desired hardware: devices (type from catalog_search, modules by slot, interfaces X1.. with ip,
        /// pn_name, subnet, io_system), subnets, io_systems, prune.
        spec: tia_hw::HwPlanSpec,
    },
    /// Execute a plan computed in this session: backup above the threshold (direct) or snapshot (copy),
    /// changes, hardware compile, oracle; rollback on failure.
    Apply {
        /// plan_id returned by plan.
        plan_id: String,
        /// Required when the plan deletes objects or carries risks.
        #[serde(default)]
        confirm: bool,
    },
    /// Port interconnections (topology): not typed yet, always UNSUPPORTED_BY_API with a workaround.
    SetTopology {
        /// Port device item path.
        port: ObjectPath,
        /// Partner port device item path.
        partner_port: ObjectPath,
    },
}

/// `tia_online`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum OnlineArgs {
    /// Preconditions report for a download; issues the one-time download token when everything is ready.
    DownloadCheck {
        /// PLC software name (see tia_project(action=list_plc_software)).
        plc: String,
        /// Download target: {kind:"plcsim", instance} or {kind:"device", ip, pn_name, pc_interface}.
        target: OnlineTarget,
        /// The download will trust the TLS certificate the target presents (explicit confirmation; default
        /// false): the issued token is bound to it. A PLCSIM instance created by this server needs no confirmation.
        #[serde(default)]
        trust_certificate: bool,
        /// The download may show the tia-mcp password dialog to the person at the PC when TIA asks for a PLC password
        /// (ADR-0023; default false): the issued token is bound to it. The agent never passes a password.
        #[serde(default)]
        interactive_password: bool,
    },
    /// Offline/online compare of the PLC software with the target (class D: token, allowlisted target).
    Compare {
        plc: String,
        target: OnlineTarget,
        /// Trust the TLS certificate the target presents (explicit confirmation, part of the token binding; default
        /// false: a certificate question fails with CONFIRMATION_REQUIRED and the certificate details). A PLCSIM
        /// instance created by this server is trusted automatically.
        #[serde(default)]
        trust_certificate: bool,
        /// When going online asks for a PLC password, show the tia-mcp password dialog to the person at the PC
        /// (ADR-0023; part of the token binding; default false: PASSWORD_REQUIRED). The agent never passes a password.
        #[serde(default)]
        interactive_password: bool,
        /// One-time token from tia_server(action=issue_token) for exactly this call.
        #[serde(default)]
        token: Option<String>,
    },
    /// Compile (0 errors) and download hardware and software to the target (class D).
    Download {
        plc: String,
        target: OnlineTarget,
        /// Allow stopping the CPU when the download needs it (default false: refused instead).
        #[serde(default)]
        stop_cpu: bool,
        /// Trust the TLS certificate the target presents (explicit confirmation, part of the token binding; default
        /// false: a certificate question fails with CONFIRMATION_REQUIRED and the certificate details). A PLCSIM
        /// instance created by this server is trusted automatically.
        #[serde(default)]
        trust_certificate: bool,
        /// When the download asks for a PLC password (e.g. protection of confidential PLC configuration data), show the
        /// tia-mcp password dialog to the person at the PC (ADR-0023; part of the token binding; default false:
        /// PASSWORD_REQUIRED). Cancel or no answer within 5 minutes: PASSWORD_CANCELLED. The agent never passes a password.
        #[serde(default)]
        interactive_password: bool,
        /// One-time token from download_check (or tia_server(action=issue_token)) for exactly this call.
        #[serde(default)]
        token: Option<String>,
    },
    /// Connect the project online with the PLC through the target and stay online (class D: token, allowlisted
    /// target; ADR-0026). Block exports are refused while online (PLC_ONLINE).
    GoOnline {
        plc: String,
        target: OnlineTarget,
        /// Trust the TLS certificate the target presents (explicit confirmation, part of the token binding; default
        /// false). A PLCSIM instance created by this server is trusted automatically.
        #[serde(default)]
        trust_certificate: bool,
        /// When going online asks for a PLC password, show the tia-mcp password dialog to the person at the PC
        /// (ADR-0023; part of the token binding; default false: PASSWORD_REQUIRED). The agent never passes a password.
        #[serde(default)]
        interactive_password: bool,
        /// One-time token from tia_server(action=issue_token) for exactly this call.
        #[serde(default)]
        token: Option<String>,
    },
    /// End the online connection of the project with the PLC, whoever opened it (class D: token bound to the PLC;
    /// ADR-0026). Nothing is sent to the device. Ask the user first: a person may be working online.
    GoOffline {
        plc: String,
        /// One-time token from tia_server(action=issue_token) for exactly this call.
        #[serde(default)]
        token: Option<String>,
    },
}

/// `tia_plcsim`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlcsimArgs {
    /// PLCSIM Advanced runtime state and instances.
    Status {},
    /// Register (if missing) and power on an instance (class D).
    Start {
        /// Instance name (letters, digits, `-`, `_`, `.`; at most 64).
        instance: String,
        /// ECPUType member name for a new instance (default: unspecified S7-1500).
        #[serde(default)]
        cpu_type: Option<String>,
        /// Power-on timeout in seconds (default 120, 10..=600).
        #[serde(default)]
        timeout_s: Option<u32>,
        /// `softbus` or `tcpip` (local TCP/IP through the Siemens PLCSIM Virtual Ethernet Adapter). Absent: keep the
        /// current global PLCSIM Advanced network mode (default softbus). A switch is undone when the instance is stopped.
        #[serde(default)]
        communication_interface: Option<SimCommunicationInterface>,
        /// `tcpip` only: IPv4 address for the instance (one of the CPU's configured addresses for a download).
        #[serde(default)]
        ip: Option<String>,
        /// `tcpip` only, with `ip`: subnet mask (default 255.255.255.0).
        #[serde(default)]
        subnet_mask: Option<String>,
        /// Start from empty memory: PLCSIM Advanced keeps an instance's program and retentive data under its name
        /// across registrations; with fresh:true that storage is cleaned before power-on. Only for an instance this
        /// call registers: refused for one that is already registered (its memory is never erased). Part of the
        /// token binding.
        #[serde(default)]
        fresh: bool,
        /// One-time token from tia_server(action=issue_token).
        #[serde(default)]
        token: Option<String>,
    },
    /// Power off and unregister an instance this server started (class D).
    Stop {
        instance: String,
        #[serde(default)]
        token: Option<String>,
    },
    /// Read PLC tags of a running instance.
    ReadTags {
        instance: String,
        /// Tag names (1..=200).
        names: Vec<String>,
    },
    /// Write PLC tags of a running instance (class D).
    WriteTags {
        instance: String,
        /// Values to write in order (1..=200), JSON bool / number / string.
        values: Vec<SimTagWrite>,
        #[serde(default)]
        token: Option<String>,
    },
}

/// `tia_exports`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExportsArgs {
    /// Exports of this session.
    List {
        /// Opaque cursor from a previous page.
        #[serde(default)]
        cursor: Option<String>,
        /// Page size (default 200, max 1000).
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Read an export. Zip exports (SIMATIC SD `.s7dcl.zip`) are returned as text: the `.s7dcl`
    /// by default, another file with `entry`, paginated by lines. Other exports: a byte range (at
    /// most 64 KiB), or lines with `line_offset` / `line_limit`.
    Read {
        /// Export id.
        export_id: String,
        /// Byte offset (default 0); byte reads only.
        #[serde(default)]
        offset: Option<u64>,
        /// Bytes to read (default and maximum 65536); byte reads only.
        #[serde(default)]
        length: Option<u64>,
        /// File inside a zip export (`T.s7res`, or just `.s7res` / `.s7dcl`); default the `.s7dcl`.
        #[serde(default)]
        entry: Option<String>,
        /// First line to return (0-based); switches to a text read by lines.
        #[serde(default)]
        line_offset: Option<u32>,
        /// Lines per page (default 400, max 2000; at most 64 KiB of text).
        #[serde(default)]
        line_limit: Option<u32>,
    },
    /// Delete one or all exports of this session.
    Purge {
        /// Export id; all exports when absent.
        #[serde(default)]
        export_id: Option<String>,
    },
}

/// A parsed tool call.
#[derive(Debug, Clone)]
pub enum ToolCall {
    Server(ServerArgs),
    Session(SessionArgs),
    Project(ProjectArgs),
    Blocks(BlocksArgs),
    Tags(TagsArgs),
    Udt(UdtArgs),
    Db(DbArgs),
    Lib(LibArgs),
    Code(CodeArgs),
    Object(ObjectArgs),
    Hw(HwArgs),
    Online(OnlineArgs),
    Plcsim(PlcsimArgs),
    Exports(ExportsArgs),
}

/// Why a call could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    UnknownTool(String),
    Invalid(String),
}

/// serde default of `tia_session(action=launch).ui` (ADR-0027: always with a user interface unless asked).
fn default_true() -> bool {
    true
}

fn parse_as<T: DeserializeOwned>(args: &Value) -> Result<T, ParseError> {
    serde_json::from_value(args.clone()).map_err(|e| ParseError::Invalid(e.to_string()))
}

impl ToolCall {
    /// Parse `args` for `tool` (step 1 of the policy flow).
    pub fn parse(tool: &str, args: &Value) -> Result<ToolCall, ParseError> {
        if !args.is_object() {
            return Err(ParseError::Invalid("arguments must be a JSON object".into()));
        }
        // `show` (ADR-0018, every class-W action) and `backup` (ADR-0020, large operations) are
        // common options handled by the core, not by the per-action types.
        let mut stripped = None;
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        if let Some(v) = args.get(SHOW_ARG)
            && takes_show(tool, args)
        {
            if !v.is_boolean() {
                return Err(ParseError::Invalid(format!("`{SHOW_ARG}` must be a boolean")));
            }
            stripped.get_or_insert_with(|| args.clone());
        }
        if let Some(v) = args.get(BACKUP_ARG)
            && crate::direct::takes_backup(tool, action)
        {
            crate::direct::BackupChoice::parse(v).map_err(ParseError::Invalid)?;
            stripped.get_or_insert_with(|| args.clone());
        }
        // ADR-0020: in edit strategy direct an overwrite makes a W action class X, confirmed with
        // `confirm:true`; the per-action types have no `confirm`, the core reads it from the args.
        let overwrite_confirm = takes_overwrite_confirm(tool, args);
        if let Some(v) = args.get(CONFIRM_ARG)
            && overwrite_confirm
        {
            if !v.is_boolean() {
                return Err(ParseError::Invalid(format!("`{CONFIRM_ARG}` must be a boolean")));
            }
            stripped.get_or_insert_with(|| args.clone());
        }
        if let Some(Value::Object(m)) = stripped.as_mut() {
            if overwrite_confirm {
                m.remove(CONFIRM_ARG);
            }
            if takes_show(tool, args) {
                m.remove(SHOW_ARG);
            }
            if crate::direct::takes_backup(tool, action) {
                m.remove(BACKUP_ARG);
            }
        }
        let args = stripped.as_ref().unwrap_or(args);
        Ok(match tool {
            "tia_server" => ToolCall::Server(parse_as(args)?),
            "tia_session" => ToolCall::Session(parse_as(args)?),
            "tia_project" => ToolCall::Project(parse_as(args)?),
            "tia_blocks" => ToolCall::Blocks(parse_as(args)?),
            "tia_tags" => ToolCall::Tags(parse_as(args)?),
            "tia_udt" => ToolCall::Udt(parse_as(args)?),
            "tia_db" => ToolCall::Db(parse_as(args)?),
            "tia_lib" => ToolCall::Lib(parse_as(args)?),
            "tia_code" => ToolCall::Code(parse_as(args)?),
            "tia_object" => ToolCall::Object(parse_as(args)?),
            "tia_hw" => ToolCall::Hw(parse_as(args)?),
            "tia_online" => ToolCall::Online(parse_as(args)?),
            "tia_plcsim" => ToolCall::Plcsim(parse_as(args)?),
            "tia_exports" => ToolCall::Exports(parse_as(args)?),
            other => return Err(ParseError::UnknownTool(other.to_owned())),
        })
    }
}

/// Per-call option of every class-W action: open the changed objects in the TIA Portal editor
/// (default: the server setting, on unless `--no-auto-show`).
pub const SHOW_ARG: &str = "show";

/// Per-call option of the large operations (ADR-0020, edit strategy direct): temporary backup
/// before the operation (`auto`, `always`, `off`, `save`).
pub const BACKUP_ARG: &str = "backup";

/// Add the `backup` property to the `oneOf` branch of every large-operation action of `tool`.
fn add_backup_option(tool: &str, schema: &mut JsonObject) {
    let Some(Value::Array(branches)) = schema.get_mut("oneOf") else {
        return;
    };
    for b in branches {
        let takes = b
            .pointer("/properties/action/const")
            .and_then(Value::as_str)
            .is_some_and(|a| crate::direct::takes_backup(tool, a));
        if let (true, Some(Value::Object(props))) = (takes, b.get_mut("properties")) {
            props.insert(
                BACKUP_ARG.into(),
                serde_json::json!({
                    "type": "string",
                    "enum": ["auto", "always", "off", "save"],
                    "description": "Edit strategy direct: temporary backup of the project before this large operation. \
                        auto (default) = when it changes more objects than the server threshold (deletes: 2 or more; \
                        AML imports and multi-object refactors: always); always; off = no backup (TIA undo only); \
                        save = like always, and save unsaved changes first (a backup copies the saved project). \
                        Ignored in edit strategy copy (every write takes a snapshot there)."
                }),
            );
        }
    }
}

/// `confirm` of an overwriting write (ADR-0020).
pub const CONFIRM_ARG: &str = "confirm";

/// Whether the action named in `args` is a class-W action of `tool` with an `overwrite` option
/// (it accepts `confirm`, needed for `overwrite:true` in edit strategy direct).
fn takes_overwrite_confirm(tool: &str, args: &Value) -> bool {
    takes_show(tool, args)
        && args
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|a| OVERWRITE_ACTIONS.contains(&(tool, a)))
}

/// Class-W actions with an `overwrite` option.
const OVERWRITE_ACTIONS: &[(&str, &str)] = &[
    ("tia_blocks", "import_sd"),
    ("tia_blocks", "import_xml"),
    ("tia_blocks", "create_from_source"),
    ("tia_udt", "create"),
    ("tia_udt", "import"),
    ("tia_db", "create_global"),
    ("tia_db", "import"),
    ("tia_tags", "import_table"),
];

/// Whether the action named in `args` is a class-W or class-X write of `tool` (it accepts `show`;
/// class X deletes / restores leave nothing to open, so there it is accepted and changes nothing).
fn takes_show(tool: &str, args: &Value) -> bool {
    args.get("action")
        .and_then(Value::as_str)
        .and_then(|a| catalog::lookup(tool, a))
        .is_some_and(|r| {
            matches!(
                r.class,
                tia_protocol::SafetyClass::W | tia_protocol::SafetyClass::X
            )
        })
}

/// Add the `show` property to the `oneOf` branch of every class-W and class-X action of `tool`.
fn add_show_option(tool: &str, schema: &mut JsonObject) {
    let Some(Value::Array(branches)) = schema.get_mut("oneOf") else {
        return;
    };
    for b in branches {
        let action = b
            .pointer("/properties/action/const")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let is_w = action
            .as_deref()
            .and_then(|a| catalog::lookup(tool, a))
            .is_some_and(|r| {
                matches!(
                    r.class,
                    tia_protocol::SafetyClass::W | tia_protocol::SafetyClass::X
                )
            });
        if let (true, Some(Value::Object(props))) = (is_w, b.get_mut("properties")) {
            if action
                .as_deref()
                .is_some_and(|a| OVERWRITE_ACTIONS.contains(&(tool, a)))
            {
                props.insert(
                    CONFIRM_ARG.into(),
                    serde_json::json!({
                        "type": "boolean",
                        "description": "Edit strategy direct: overwrite:true replaces an object of the open project \
                            (class X) and needs confirm:true."
                    }),
                );
            }
            props.insert(
                SHOW_ARG.into(),
                serde_json::json!({
                    "type": "boolean",
                    "description": "Open the changed objects in the TIA Portal editor after a successful write \n                        (session with UI only; default: on unless the server runs with --no-auto-show). \n                        false = do not open them."
                }),
            );
        }
    }
}

fn root_schema<T: JsonSchema>() -> JsonObject {
    let schema = SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<T>();
    let mut obj = match serde_json::to_value(schema) {
        Ok(Value::Object(o)) => o,
        _ => JsonObject::new(),
    };
    // MCP requires an object schema at the root; each oneOf branch is an object too.
    obj.insert("type".into(), Value::String("object".into()));
    obj.remove("$schema");
    obj
}

/// Input schema of a tool (root object with `oneOf`).
pub fn input_schema(tool: &str) -> Option<JsonObject> {
    let mut s = match tool {
        "tia_server" => root_schema::<ServerArgs>(),
        "tia_session" => root_schema::<SessionArgs>(),
        "tia_project" => root_schema::<ProjectArgs>(),
        "tia_blocks" => root_schema::<BlocksArgs>(),
        "tia_tags" => root_schema::<TagsArgs>(),
        "tia_udt" => root_schema::<UdtArgs>(),
        "tia_db" => root_schema::<DbArgs>(),
        "tia_lib" => root_schema::<LibArgs>(),
        "tia_code" => root_schema::<CodeArgs>(),
        "tia_object" => root_schema::<ObjectArgs>(),
        "tia_hw" => root_schema::<HwArgs>(),
        "tia_online" => root_schema::<OnlineArgs>(),
        "tia_plcsim" => root_schema::<PlcsimArgs>(),
        "tia_exports" => root_schema::<ExportsArgs>(),
        _ => return None,
    };
    add_show_option(tool, &mut s);
    add_backup_option(tool, &mut s);
    add_action_enum(&mut s);
    Some(s)
}

/// Root-level `action` property listing every action of the tool (the `const`s of the `oneOf`
/// branches): clients that flatten or ignore `oneOf` still see the complete action list.
fn add_action_enum(schema: &mut JsonObject) {
    let actions = schema_actions(schema);
    if actions.is_empty() {
        return;
    }
    let mut props = match schema.remove("properties") {
        Some(Value::Object(p)) => p,
        _ => JsonObject::new(),
    };
    props.insert(
        "action".into(),
        serde_json::json!({
            "type": "string",
            "enum": actions,
            "description": "The action to run; each action takes the parameters of its oneOf branch \
                (tia_server(action=list_actions) describes every action)."
        }),
    );
    schema.insert("properties".into(), Value::Object(props));
    schema.insert("required".into(), serde_json::json!(["action"]));
}

/// The `action` consts of a schema's `oneOf` branches, in schema order.
pub fn schema_actions(schema: &JsonObject) -> Vec<String> {
    schema
        .get("oneOf")
        .and_then(Value::as_array)
        .map(|branches| {
            branches
                .iter()
                .filter_map(|b| {
                    let action = b.get("properties")?.get("action")?;
                    action
                        .get("const")
                        .and_then(Value::as_str)
                        .or_else(|| action.get("enum")?.as_array()?.first()?.as_str())
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn mcp_tool(t: &ToolSpec) -> Tool {
    let h = catalog::hints(t);
    let actions: Vec<&str> = catalog::actions_of(t.name).map(|r| r.action).collect();
    let description = format!("{} Actions: {}.", t.description, actions.join(", "));
    let schema = input_schema(t.name).unwrap_or_default();
    Tool::new(t.name, description, Arc::new(schema))
        .with_title(t.title)
        .with_annotations(
            ToolAnnotations::with_title(t.title)
                .read_only(h.read_only)
                .destructive(h.destructive)
                .idempotent(h.idempotent)
                .open_world(false),
        )
}

/// Every tool, in listing order.
pub fn all_tools() -> Vec<Tool> {
    TOOLS.iter().map(mcp_tool).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{CATALOG, COMPOSITE, LOCAL};
    use serde_json::json;
    use std::collections::BTreeSet;
    use tia_protocol::{is_capability_key, method_spec};

    #[test]
    fn every_variant_has_exactly_one_catalog_row_and_vice_versa() {
        let mut from_schemas = BTreeSet::new();
        for t in TOOLS {
            let schema = input_schema(t.name).expect("schema");
            let actions = schema_actions(&schema);
            assert!(!actions.is_empty(), "{} has no oneOf actions", t.name);
            let branches = schema["oneOf"].as_array().unwrap().len();
            assert_eq!(
                actions.len(),
                branches,
                "{}: every branch has an action const",
                t.name
            );
            for a in actions {
                let rows = CATALOG
                    .iter()
                    .filter(|r| r.tool == t.name && r.action == a)
                    .count();
                assert_eq!(rows, 1, "{}.{a} must have exactly one catalog row", t.name);
                assert!(from_schemas.insert((t.name.to_owned(), a)), "duplicate variant");
            }
        }
        let from_catalog: BTreeSet<_> = CATALOG
            .iter()
            .map(|r| (r.tool.to_owned(), r.action.to_owned()))
            .collect();
        assert_eq!(from_catalog.len(), CATALOG.len(), "duplicate catalog rows");
        assert_eq!(from_schemas, from_catalog);
    }

    #[test]
    fn catalog_rows_are_valid() {
        for r in CATALOG {
            assert!(
                is_capability_key(r.capability),
                "{}.{}: bad capability {}",
                r.tool,
                r.action,
                r.capability
            );
            assert!(catalog::tool(r.tool).is_some(), "unknown tool {}", r.tool);
            assert!(!r.help.is_empty() && !r.help.contains('\n'));
            if r.method != LOCAL && r.method != COMPOSITE {
                let m = method_spec(r.method)
                    .unwrap_or_else(|| panic!("{}.{}: unknown method {}", r.tool, r.action, r.method));
                assert_eq!(
                    m.class, r.class,
                    "{}.{}: class differs from method {}",
                    r.tool, r.action, r.method
                );
            }
        }
        assert!(TOOLS.len() <= 25);
    }

    #[test]
    fn schemas_are_object_oneof_with_closed_branches() {
        for t in all_tools() {
            let s = t.schema_as_json_value();
            assert_eq!(s["type"], "object", "{}", t.name);
            for b in s["oneOf"].as_array().unwrap() {
                assert_eq!(b["type"], "object");
                assert_eq!(b["additionalProperties"], false, "{}: {b}", t.name);
                assert!(
                    b["required"].as_array().unwrap().contains(&json!("action")),
                    "{}: action required",
                    t.name
                );
            }
            let a = t.annotations.as_ref().unwrap();
            assert!(
                a.read_only_hint.is_some() && a.destructive_hint.is_some() && a.idempotent_hint.is_some()
            );
        }
    }

    #[test]
    fn annotation_rules() {
        let get = |n: &str| catalog::hints(catalog::tool(n).unwrap());
        assert!(get("tia_server").read_only);
        assert!(get("tia_project").read_only);
        assert!(!get("tia_tags").read_only);
        assert!(get("tia_tags").destructive);
        // rollback / promote / discard (ADR-0010) are class X.
        assert!(get("tia_session").destructive);
        assert!(!get("tia_session").read_only);
        assert!(!get("tia_exports").read_only);
        assert!(!get("tia_hw").read_only);
        assert!(get("tia_hw").destructive);
    }

    #[test]
    fn parse_rejects_unknown_fields_and_actions() {
        assert!(matches!(
            ToolCall::parse("tia_server", &json!({"action":"info"})),
            Ok(ToolCall::Server(ServerArgs::Info {}))
        ));
        assert!(matches!(
            ToolCall::parse("tia_server", &json!({"action":"info","x":1})),
            Err(ParseError::Invalid(_))
        ));
        assert!(matches!(
            ToolCall::parse("tia_server", &json!({"action":"nope"})),
            Err(ParseError::Invalid(_))
        ));
        assert!(matches!(
            ToolCall::parse("tia_server", &json!({})),
            Err(ParseError::Invalid(_))
        ));
        assert!(matches!(
            ToolCall::parse("tia_nope", &json!({"action":"info"})),
            Err(ParseError::UnknownTool(_))
        ));
        assert!(matches!(
            ToolCall::parse("tia_blocks", &json!({"action":"get_interface","path":"a//b"})),
            Err(ParseError::Invalid(_))
        ));
        assert!(matches!(
            ToolCall::parse(
                "tia_tags",
                &json!({"action":"delete_tag","table":"PLC_1/PLC tags/T","name":"x","confirm":true})
            ),
            Ok(ToolCall::Tags(TagsArgs::DeleteTag { confirm: true, .. }))
        ));
    }

    /// Field report: the action list a client sees must be every routed action of the tool, no
    /// more, no less: the root `action` enum, the `oneOf` consts, the "Actions:" line of the
    /// description and the catalog rows (which drive routing) all agree, for every tool.
    #[test]
    fn root_action_enum_equals_the_catalog_for_every_tool() {
        for t in all_tools() {
            let s = t.schema_as_json_value();
            let from_catalog: Vec<String> = catalog::actions_of(&t.name)
                .map(|r| r.action.to_owned())
                .collect();
            let root: Vec<String> = s["properties"]["action"]["enum"]
                .as_array()
                .unwrap_or_else(|| panic!("{}: no root action enum", t.name))
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect();
            let sorted = |mut v: Vec<String>| {
                v.sort();
                v
            };
            let consts = schema_actions(s.as_object().unwrap());
            assert_eq!(
                sorted(root.clone()),
                sorted(from_catalog.clone()),
                "{}: root action enum vs catalog",
                t.name
            );
            assert_eq!(
                sorted(consts),
                sorted(from_catalog.clone()),
                "{}: oneOf consts vs catalog",
                t.name
            );
            assert_eq!(s["required"], json!(["action"]), "{}", t.name);
            let desc = t.description.as_deref().unwrap_or_default();
            for a in &from_catalog {
                assert!(
                    desc.contains(a.as_str()),
                    "{}: description misses action {a}",
                    t.name
                );
                // Every catalog action parses as a call of this tool (it is routed).
                let parsed = ToolCall::parse(&t.name, &json!({ "action": a }));
                assert!(
                    !matches!(parsed, Err(ParseError::Invalid(ref m)) if m.contains("unknown variant")),
                    "{}.{a}: catalog action not accepted by the parser: {parsed:?}",
                    t.name
                );
            }
        }
        // The reported case: tia_session lists the editor and backup actions.
        let session = input_schema("tia_session").unwrap();
        let root = &session["properties"]["action"]["enum"];
        for a in ["show_in_editor", "show_changes", "list_backups", "restore_backup"] {
            assert!(
                root.as_array().unwrap().contains(&json!(a)),
                "tia_session misses {a}"
            );
        }
    }

    /// Every description string of a schema (tool, branch, parameter), recursively.
    fn descriptions(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                for (k, x) in m {
                    if k == "description"
                        && let Some(s) = x.as_str()
                    {
                        out.push(s.to_owned());
                    }
                    descriptions(x, out);
                }
            }
            Value::Array(a) => a.iter().for_each(|x| descriptions(x, out)),
            _ => {}
        }
    }

    /// ADR-0020: edit strategy direct is the default. A text that mentions the working copy or
    /// promote must say that it belongs to edit strategy copy; the session and the write tools
    /// describe direct as the default.
    #[test]
    fn descriptions_present_direct_as_the_default_strategy() {
        let mut texts: Vec<(String, String)> = Vec::new();
        for t in all_tools() {
            texts.push((
                t.name.to_string(),
                t.description.as_deref().unwrap_or_default().to_owned(),
            ));
            let mut d = Vec::new();
            descriptions(&t.schema_as_json_value(), &mut d);
            // Doc comments keep their line breaks in the schema: one paragraph each.
            texts.extend(
                d.into_iter()
                    .map(|s| (format!("{} schema", t.name), s.replace('\n', " "))),
            );
        }
        for r in catalog::CATALOG {
            texts.push((format!("{}.{}", r.tool, r.action), r.help.to_owned()));
        }
        texts.push(("docs/tools.md".into(), catalog::render_markdown()));
        for (whence, text) in &texts {
            let l = text.to_lowercase();
            for (i, _) in l.match_indices("working copy") {
                // Near the mention (same line, 300 bytes before, 120 after) the text names the strategy.
                let line_start = l[..i].rfind('\n').map_or(0, |p| p + 1);
                let line_end = l[i..].find('\n').map_or(l.len(), |p| i + p);
                let mut start = line_start.max(i.saturating_sub(300));
                while !l.is_char_boundary(start) {
                    start += 1;
                }
                let mut end = line_end.min(i + 120);
                while !l.is_char_boundary(end) {
                    end -= 1;
                }
                let near = &l[start..end];
                assert!(
                    near.contains("strategy copy") || near.contains("edit-strategy copy"),
                    "{whence}: mentions the working copy without edit strategy copy: {near:?}"
                );
            }
            assert!(
                !l.contains("snapshot first"),
                "{whence}: a snapshot is taken only in edit strategy copy: {text:?}"
            );
        }
        let session = catalog::tool("tia_session").unwrap().description.to_lowercase();
        assert!(session.contains("direct") && session.contains("--edit-strategy copy"));
        assert!(session.contains("default"));
        let patch = catalog::lookup("tia_code", "patch").unwrap().help.to_lowercase();
        assert!(
            patch.contains("open project"),
            "tia_code.patch writes the open project: {patch}"
        );
    }

    #[test]
    fn find_usages_accepts_table_or_plc() {
        assert!(matches!(
            ToolCall::parse(
                "tia_tags",
                &json!({"action":"find_usages","plc":"PLC_1","name":"Start"})
            ),
            Ok(ToolCall::Tags(TagsArgs::FindUsages {
                table: None,
                plc: Some(_),
                ..
            }))
        ));
        assert!(matches!(
            ToolCall::parse(
                "tia_tags",
                &json!({"action":"find_usages","table":"PLC_1/PLC tags/T","name":"Start"})
            ),
            Ok(ToolCall::Tags(TagsArgs::FindUsages {
                table: Some(_),
                plc: None,
                ..
            }))
        ));
    }
}
