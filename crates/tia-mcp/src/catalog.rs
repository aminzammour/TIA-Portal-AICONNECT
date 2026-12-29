//! The action catalog (`docs/mcp-design.md` "Tools"): one static row per tool action with its
//! safety class, capability key, one-line help and worker method (or `local`).
//!
//! `tia_server(action=list_actions)` returns this table; `tia-mcp gen-docs` renders it into
//! `docs/tools.md`. Tests assert that every input-enum variant of every tool has exactly one row.

use serde::Serialize;
use tia_protocol::SafetyClass;

/// Worker method value for actions answered by the server itself.
pub const LOCAL: &str = "local";
/// Worker method value for actions the server orchestrates from several worker calls and file
/// operations (working-copy workflow, ADR-0010); they go through the full policy flow.
pub const COMPOSITE: &str = "composite";

/// One catalog row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ActionSpec {
    pub tool: &'static str,
    pub action: &'static str,
    pub class: SafetyClass,
    /// Capability key (one of `tia_protocol::CAPABILITY_KEYS`).
    pub capability: &'static str,
    pub help: &'static str,
    /// Worker method, or [`LOCAL`].
    pub method: &'static str,
    /// Changes server-local state (files of this session) although the class is R.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub local_side_effect: bool,
}

impl ActionSpec {
    pub fn is_local(&self) -> bool {
        self.method == LOCAL
    }
}

/// One MCP tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ToolSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// `idempotentHint`.
    pub idempotent: bool,
}

const fn row(
    tool: &'static str,
    action: &'static str,
    class: SafetyClass,
    capability: &'static str,
    method: &'static str,
    help: &'static str,
) -> ActionSpec {
    ActionSpec {
        tool,
        action,
        class,
        capability,
        help,
        method,
        local_side_effect: false,
    }
}

/// A `tia_code` analysis action: class R, local side effect (the export cache of this session).
const fn code_read(action: &'static str, help: &'static str) -> ActionSpec {
    ActionSpec {
        local_side_effect: true,
        ..row(
            "tia_code",
            action,
            SafetyClass::R,
            "block.export.xml",
            COMPOSITE,
            help,
        )
    }
}

use SafetyClass::{D, R, W, X};

/// Tools in listing order.
pub static TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "tia_server",
        title: "TIA MCP server",
        description: "Server information, environment checks and the action catalog. \
            Start with action=list_actions to discover every action of every tool.",
        idempotent: true,
    },
    ToolSpec {
        name: "tia_session",
        title: "TIA Portal session",
        description: "Connect to TIA Portal (launch/attach), open, create, save and close projects, \
            session status (worker state; restart=true replaces a stuck worker). Edit strategy direct (the \
            default, ADR-0020): writes change the open project, one TIA undo step per call (Edit > Undo in TIA \
            Portal reverts it), nothing is saved automatically (save when satisfied; close_project / disconnect \
            with unsaved changes need save or discard); large operations take a temporary backup first \
            (list_backups, restore_backup). The server option --edit-strategy copy writes a working copy \
            instead (edit strategy copy only: rollback to an automatic snapshot, promote, discard). With a TIA \
            user interface (launch: the default), show_in_editor opens an object in its TIA editor (Openness has no \
            API to close an editor) and show_changes opens the objects this session changed.",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_project",
        title: "Project tree",
        description: "Browse the open project: tree by stable paths, project description with content hash, \
            devices and PLC software.",
        idempotent: true,
    },
    ToolSpec {
        name: "tia_blocks",
        title: "PLC blocks",
        description: "List PLC blocks, read interfaces, export as SimaticML XML / SCL source / SIMATIC SD \
            (returned as export references), compile, import SIMATIC SD documents (the LAD write path; \
            check them first with the local lad_check) and SimaticML XML documents (import_xml), generate \
            blocks from SCL / DB source (create_from_source), delete (needs confirm). Successful writes \
            open the written blocks in the TIA editor (session with UI; show:false skips it).",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_tags",
        title: "PLC tags",
        description: "PLC tag tables and tags: list, create single or bulk (all or nothing, conflict report \
            first), change in place (set_tag / set_tags_bulk: type, address, multilingual comments, HMI/OPC UA \
            flags), rename, export / import a tag table as SimaticML, delete single or bulk (needs confirm; a \
            referenced tag is only deleted with force:true and confirm:true), user constants (list, create, \
            delete). dry_run on every write.",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_udt",
        title: "PLC data types",
        description: "PLC data types (UDTs): list, create / modify from SCL source (TYPE ... END_TYPE), export as \
            SimaticML or SCL source, import SimaticML (round trip), delete (needs confirm).",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_db",
        title: "Data blocks",
        description: "Global and instance data blocks: create a global DB from SCL source (DATA_BLOCK ... END_DATA_BLOCK; \
            overwrite:true modifies), create an instance DB of an FB, read the interface with start values, set start \
            values, export / import SimaticML (round trip), delete (needs confirm). New DBs are compiled right away.",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_lib",
        title: "Libraries",
        description: "Project library and global libraries (opened read-only): list libraries, types with versions, \
            master copies; create a master copy of a block / UDT / tag table in the project library; instantiate a \
            master copy or a type version into a group. Library objects are also reachable through tia_object at \
            `Project library/...` and `Global libraries/<name>/...`.",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_code",
        title: "Code analysis and structured edits",
        description: "Analysis of a PLC's code on an export set (blocks as SimaticML / SCL source, UDTs, tag \
            tables) cached per session by project hash and computed off the Openness thread: parse, explain, \
            lint (profile=bugs: logic rules only; lines=[...] for foreign-line references between machine \
            lines), find_references, call_graph, read_write_map, unused, duplicates, metrics, semantic diff \
            (current / snapshot / export set / folder), render / render_many (readable text, many blocks to \
            files), compare_blocks, compare_twins (twin blocks of identical lines, normalized). Sets come from a persistent per-project export cache \
            that re-exports only changed objects (`set.cache` reports exported / reused / cascaded; \
            cache=refresh exports all, ADR-0021). cache=auto (default) reuses a set whose project hash was \
            checked less than TIA_MCP_REVALIDATE_S ago (default 30 s, 0 = always check) if no call that may \
            change the project ran since, and pages with a cursor stay on their set; edits made by hand in \
            TIA Portal inside that window show at the next check. A build runs in the background: after a bounded wait \
            (TIA_MCP_EXPORT_WAIT_S, default 240 s) the call answers status export_in_progress with progress \
            and ETA; repeat the same call. Writes (rolled back on failure) change the open project (edit \
            strategy direct, the default; a temporary backup before a rename refactor): patch (typed edit ops \
            on a SimaticML block, validate, import, compile) and refactor_rename_symbol (plan) + apply.",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_hw",
        title: "Hardware and networks",
        description: "Hardware configuration: search the hardware catalog for type identifiers (never invent \
            them), list and describe devices and device items, create devices, plug / move / unplug modules, \
            rename, read and write attributes (IP address, PROFINET name, ... of an interface node; start \
            address of an I/O address; channel parameters such as the output range of an analog channel; with \
            read-back), list I/O addresses and channels, subnets, IO systems, hardware compile, AML export / import, declarative plan + apply. \
            Writes change the open project (edit strategy direct, the default); unplug / delete_device / \
            delete_network need confirm:true.",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_object",
        title: "Generic Openness object",
        description: "Generic object layer: describe any object by path (attributes, children, services, \
            methods), read and write attributes, list children, invoke any public Openness method (or read a \
            property) of an object, service or composition. The class of an invoke comes from \
            policy/method-classes.toml for the resolved member: R in any mode, W in mode edit (writes the open \
            project), X needs confirm:true (unclassified members are X); class-D members (online, device, passwords) \
            are refused with PERMISSION_MODE (ADR-0026): online work goes through tia_online.",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_online",
        title: "Online (gated)",
        description: "Online actions on a PLC, gated (ADR-0016): download_check reports every precondition and \
            issues the one-time download token when ready; compare (offline vs online), download and go_online \
            need mode `online`, a one-time token, a target in the online allowlist (default empty: nothing allowed) and, \
            for download, a compile with 0 errors right before it. Targets: a PLCSIM Advanced instance \
            ({kind:\"plcsim\", instance}) or a device ({kind:\"device\", ip, pn_name, pc_interface}). PLC \
            passwords never come from the agent and are never stored: with interactive_password:true (part of \
            the token) the person at this PC types a password TIA asks for in the tia-mcp dialog; otherwise \
            PASSWORD_REQUIRED, cancel = PASSWORD_CANCELLED (ADR-0023). The TLS \
            certificate of a PLCSIM instance this server created is trusted automatically; any other target that \
            asks to verify its certificate needs trust_certificate:true (explicit confirmation, bound to the token), \
            else CONFIRMATION_REQUIRED with the certificate details. go_offline ends the project's online \
            connection with a PLC (mode online + token bound to the PLC, no target): the way out of PLC_ONLINE \
            after asking the user (ADR-0026).",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_plcsim",
        title: "PLCSIM Advanced",
        description: "S7-PLCSIM Advanced runtime: status, start / stop an instance (only instances this server \
            started can be stopped), read / write PLC tags of a running instance to check the behaviour of \
            downloaded logic. start, stop and write_tags are class D (mode online + one-time token from \
            tia_server(action=issue_token)).",
        idempotent: false,
    },
    ToolSpec {
        name: "tia_exports",
        title: "Session exports",
        description: "Files exported in this session (also readable as MCP resources tia://exports/<id>): \
            list, read a bounded byte range, purge.",
        idempotent: false,
    },
];

/// The catalog, grouped by tool in [`TOOLS`] order.
pub static CATALOG: &[ActionSpec] = &[
    // tia_server
    row(
        "tia_server",
        "info",
        R,
        "worker.core",
        LOCAL,
        "Server version, permission mode, data dir and worker state (does not start the worker).",
    ),
    row(
        "tia_server",
        "doctor",
        R,
        "worker.core",
        LOCAL,
        "Run the environment doctor (scripts/doctor.ps1) and return its report.",
    ),
    row(
        "tia_server",
        "list_installations",
        R,
        "worker.core",
        LOCAL,
        "TIA Portal Openness installations found in the Windows registry (version, public API versions, assemblies on disk), the \"Siemens TIA Openness\" group status of the current logon (token and local group) and hints for what is missing.",
    ),
    row(
        "tia_server",
        "get_capabilities",
        R,
        "worker.core",
        LOCAL,
        "Permission mode, allowed roots and the worker's capability matrix (starts the worker).",
    ),
    row(
        "tia_server",
        "list_actions",
        R,
        "worker.core",
        LOCAL,
        "This catalog: tool, action, class, capability, help, worker method.",
    ),
    row(
        "tia_server",
        "selftest",
        R,
        "worker.core",
        LOCAL,
        "Short battery against the connected worker (hello, status, capabilities, tree, blocks).",
    ),
    row(
        "tia_server",
        "issue_token",
        R,
        "worker.core",
        LOCAL,
        "One-time confirmation token (5 minutes, one use) for a class-D call: give the tool and its exact arguments; \
         only in mode online, only for class-D actions (an online target must be allowlisted).",
    ),
    // tia_session
    row(
        "tia_session",
        "launch",
        R,
        "session.launch",
        "session.launch",
        "Start a new TIA Portal instance with its user interface (default) and connect to it. If a TIA Portal is \
         already open (e.g. left open by an earlier server), prefer list_running + attach: launch then warns \
         TIA_ALREADY_RUNNING with the attach call. With the user interface it is never closed when the server \
         stops (the user may be working in it). ui=false starts it without user interface (less memory; for \
         tests): it cannot outlive the server, so when the server stops with unsaved changes they are LOST \
         (ADR-0027).",
    ),
    row(
        "tia_session",
        "attach",
        R,
        "session.attach",
        "session.attach",
        "Attach to a running TIA Portal process (e.g. one an earlier tia-mcp server left open): by pid (see \
         list_running), or without pid the first one \
         with an open project. Each attempt waits at most timeout_s (default 60); an unapproved Openness \
         access stops at once (AWAITING_USER_APPROVAL). Detaching never closes that TIA Portal.",
    ),
    row(
        "tia_session",
        "list_running",
        R,
        "session.list_running",
        "session.list_running",
        "List running TIA Portal processes with their open project and whether they have a user interface \
         (attach to one instead of launching another).",
    ),
    row(
        "tia_session",
        "create_project",
        W,
        "project.create",
        "session.create_project",
        "Create a new project <dir>/<name> (dir must be inside an allowed root).",
    ),
    row(
        "tia_session",
        "retrieve_archive",
        W,
        "project.retrieve_archive",
        "session.retrieve_archive",
        "Retrieve a project archive (.zapNN) into a new or empty target_dir and open it; older versions need upgrade=true (archive and target_dir inside allowed roots). \
         Runs in the background: after the wait budget (240 s) the answer is status retrieve_in_progress (elapsed_s, \
         phase); repeat the same call or tia_session(action=status) (field retrieve) for the outcome; other calls are \
         refused (TIMEOUT) meanwhile. It cannot be cancelled: it continues in TIA Portal if the client gives up.",
    ),
    row(
        "tia_session",
        "open_project",
        R,
        "project.open",
        "session.open_project",
        "Open a project file (path must be inside an allowed root).",
    ),
    row(
        "tia_session",
        "save",
        W,
        "project.save",
        "session.save",
        "Save the open project. Edit strategy direct: writes are never saved automatically; save when the \
         changes are right (until then Edit > Undo / Ctrl+Z in TIA Portal reverts them).",
    ),
    row(
        "tia_session",
        "close_project",
        R,
        "project.close",
        "session.close_project",
        "Close the open project. Edit strategy direct: with unsaved changes it needs save=true (save first) or \
         discard=true (close without saving); else CONFIRMATION_REQUIRED. A project already closed in TIA \
         Portal (by a person or another client) answers ok with already_closed=true; open_project then works \
         without a disconnect.",
    ),
    row(
        "tia_session",
        "disconnect",
        R,
        "session.core",
        "session.disconnect",
        "Disconnect from TIA Portal (closes it only if this session launched it; an attached TIA Portal and its \
         project are left as they are). Edit strategy direct: a launched TIA Portal whose project has unsaved \
         changes needs save=true or discard=true; else CONFIRMATION_REQUIRED. (Stopping the server, unlike this \
         action, never closes a TIA Portal with user interface.)",
    ),
    row(
        "tia_session",
        "status",
        R,
        "session.core",
        "session.status",
        "Connection and project status: open project, unsaved changes and transactions (edit strategy direct); \
         original, working copy and retained snapshots (edit strategy copy); \
         worker state (a busy worker is kept; a dead one is replaced; restart=true, plus confirm=true when \
         a launched TIA Portal may have unsaved changes, replaces it). It also says when the project was \
         closed in TIA Portal (project_closed_in_tia) or TIA Portal has exited (tia_exited, degraded_reason): \
         then launch or attach works at once, no disconnect is needed.",
    ),
    row(
        "tia_session",
        "rollback",
        X,
        "snapshot",
        "snapshot.restore",
        "Edit strategy copy only (--edit-strategy copy): restore an automatic snapshot of the open working copy \
         (default: the newest; needs confirm:true). In direct (the default) use Edit > Undo in TIA Portal, or \
         restore_backup.",
    ),
    row(
        "tia_session",
        "promote",
        X,
        "project.save",
        COMPOSITE,
        "Edit strategy copy only (--edit-strategy copy; in direct, the default, save instead). Without confirm: diff \
         summary original vs working copy. With confirm:true: save and close the working copy, move the original \
         to <project>-backup-<ts> next to it, put the working copy in its place and reopen it (edit strategy copy).",
    ),
    row(
        "tia_session",
        "discard",
        X,
        "project.close",
        COMPOSITE,
        "Edit strategy copy only: close and delete the working copy, reopen the original (needs confirm:true). In direct \
         (the default) close_project with discard=true drops unsaved changes.",
    ),
    row(
        "tia_session",
        "list_backups",
        R,
        "snapshot",
        COMPOSITE,
        "Edit strategy direct: the temporary backups of this session (taken before large operations: bulk deletes, \
         AML imports, hardware plans and refactors above the threshold, or backup=always), newest first, with the \
         project they belong to.",
    ),
    row(
        "tia_session",
        "restore_backup",
        X,
        "snapshot",
        "snapshot.restore",
        "Edit strategy direct: restore a temporary backup of the open project (default: the newest; needs \
         confirm:true): close the project, replace its folder by the backup, reopen it. Everything changed after \
         the backup, saved or not, is lost.",
    ),
    row(
        "tia_session",
        "show_in_editor",
        R,
        "ui.show_in_editor",
        "ui.show_in_editor",
        "Open a block, tag table, PLC data type, watch / force table or device (or the nearest of these above \
         path) in the TIA Portal editor; without path the hardware editor of the project in view \
         (device|network|topology). Needs a session with UI (launch, the default, or attach to a TIA with UI), else \
         UNSUPPORTED_BY_API. Changes nothing in the project. focus (default true) brings the TIA Portal window to the \
         front afterwards; the result says focused true|false (Windows may refuse the foreground). For a block, used_by \
         lists the blocks that call it when this session already holds an export set of its PLC (no TIA call). There \
         is no action to close an editor: Openness offers no API for it (V21 inventory: ShowInEditor / ShowHwEditor \
         only); close it in TIA Portal.",
    ),
    row(
        "tia_session",
        "show_changes",
        R,
        "ui.show_in_editor",
        COMPOSITE,
        "Open in the TIA Portal editor the objects changed by this session's writes (blocks, tag tables, UDTs, \
         DBs, devices), newest first, at most limit (default and max 10; more = warning TRUNCATED); paths picks \
         specific ones. Objects that cannot be opened are warnings. Needs a session with UI. TIA Portal is brought to \
         the front after the last editor (focus, default true; result focused).",
    ),
    // tia_project
    row(
        "tia_project",
        "tree",
        R,
        "project.tree",
        "project.tree",
        "Project tree below root (default whole project) to depth (default 2), paginated.",
    ),
    row(
        "tia_project",
        "describe",
        R,
        "project.hash",
        "project.hash",
        "Open project: name, path, modified flag, content hash, PLC software.",
    ),
    row(
        "tia_project",
        "list_devices",
        R,
        "project.list_devices",
        "project.list_devices",
        "Devices of the project with type identifier and order number, paginated.",
    ),
    row(
        "tia_project",
        "list_plc_software",
        R,
        "project.list_plc_software",
        "project.list_plc_software",
        "PLC software containers (name + device path), paginated.",
    ),
    // tia_blocks
    row(
        "tia_blocks",
        "list",
        R,
        "block.list",
        "blocks.list",
        "Blocks of a PLC (optionally one group: full path, path below Program blocks or a group name unique in the \
         PLC; an ambiguous name is VALIDATION_FAILED with the candidates), sorted by path, paginated.",
    ),
    row(
        "tia_blocks",
        "get_interface",
        R,
        "block.interface",
        "blocks.get_interface",
        "Interface sections and members of a block.",
    ),
    row(
        "tia_blocks",
        "export_xml",
        R,
        "block.export.xml",
        "blocks.export",
        "Export a block as SimaticML XML; returns an export reference. While the project is online with the PLC, TIA \
         exports no block: PLC_ONLINE (go offline in TIA Portal, then repeat; ADR-0026).",
    ),
    row(
        "tia_blocks",
        "export_source",
        R,
        "block.export.scl_source",
        "blocks.export",
        "Export a block as SCL source; returns an export reference.",
    ),
    row(
        "tia_blocks",
        "export_simatic_sd",
        R,
        "block.export.simatic_sd",
        "blocks.export",
        "Export a block in SIMATIC SD format; returns an export reference. Titles and comments are \
         text ids (MLC_...) in the .s7dcl whose texts TIA writes to a .s7res (both packed in a \
         .s7dcl.zip): the result resolves them (texts_in, texts id -> {culture: text}, block_texts, \
         network_texts; bounded). When TIA refuses SD for the block (STL / GRAPH, some blocks of \
         migrated projects) the block is exported as SimaticML instead: format xml, \
         requested_format simatic_sd, fallback {code: SD_FALLBACK_XML, reason} and warning \
         SD_FALLBACK_XML. A TIMEOUT is not retried (the call still runs in TIA): use export_xml.",
    ),
    row(
        "tia_blocks",
        "compile",
        W,
        "block.compile",
        "plc.compile",
        "Compile a PLC software or block; diagnostics in the envelope. At most max_messages (default and \
         limit 1000) messages are listed, errors first, then warnings, then info when they do not all fit; \
         severity=error|warning lists only those; listing has the per-severity totals and truncated \
         (warning COMPILE_MESSAGES_TRUNCATED). A compile changes the project (project_modified): tia-mcp \
         never saves, saving is up to the person.",
    ),
    row(
        "tia_blocks",
        "import_sd",
        W,
        "block.import.simatic_sd",
        "blocks.import_sd",
        "Import a block (e.g. LAD) from a SIMATIC SD .s7dcl document, then compile it; a new block that \
         does not compile is removed again (COMPILE_FAILED). Existing name needs overwrite:true.",
    ),
    row(
        "tia_blocks",
        "lad_check",
        R,
        "session.core",
        LOCAL,
        "Check a SIMATIC SD document locally (no TIA call; document or file): parse error with line, \
         semantic findings per network with their evidence (undeclared operands, pins, CALCULATE, instances; \
         globals against the PLC's newest export set with plc=), kept-verbatim fallbacks, whether the layout is \
         TIA-canonical. Use before import_sd.",
    ),
    row(
        "tia_blocks",
        "lad_check_tia",
        W,
        "block.import.simatic_sd",
        COMPOSITE,
        "Let TIA check an SD document: a renamed temporary copy is imported and compiled, then deleted; import \
         and compile errors per network (line of its NETWORK keyword), networks isolated one by one when TIA's \
         import message names none. The block named in the document is not touched.",
    ),
    row(
        "tia_blocks",
        "patch_network",
        W,
        "block.import.simatic_sd",
        COMPOSITE,
        "Replace, insert or delete networks of a block through its SIMATIC SD export (network by number or \
         title; text or file; title/comment inline): splice, check (dry_run stops here), import with overwrite, \
         compile; errors per network, a failure re-imports the original.",
    ),
    row(
        "tia_blocks",
        "sd_reference",
        R,
        "session.core",
        LOCAL,
        "The SIMATIC SD / LAD writing guide: topics (structure, rungs, contacts, timers, counters, calls, \
         texts, ...) with examples verified on real TIA (run ids), instruction table with verified pins. \
         Also resource tia://docs/sd-lad.",
    ),
    row(
        "tia_blocks",
        "import_xml",
        W,
        "block.import.xml",
        "blocks.import_xml",
        "Import a block from a SimaticML XML document (e.g. a real export) into a block group; an existing \
         name needs overwrite:true. Compile it afterwards with action=compile.",
    ),
    row(
        "tia_blocks",
        "create_from_source",
        W,
        "block.import.scl_source",
        "blocks.create_from_source",
        "Generate blocks from SCL / DB external source text (ASCII; .scl/.db/.udt/.awl), compile them; new blocks \
         that do not compile are removed again (COMPILE_FAILED with source rows). Existing names need overwrite:true.",
    ),
    row(
        "tia_blocks",
        "delete",
        X,
        "block.delete",
        "blocks.delete",
        "Delete a block (needs confirm:true; one TIA undo step in edit strategy direct).",
    ),
    // tia_tags
    row(
        "tia_tags",
        "list_tables",
        R,
        "tags.list",
        "tags.list_tables",
        "Tag tables of a PLC with tag counts, paginated.",
    ),
    row(
        "tia_tags",
        "list_tags",
        R,
        "tags.list",
        "tags.list_tags",
        "Tags of a tag table, paginated.",
    ),
    row(
        "tia_tags",
        "find_usages",
        R,
        "xref.tag_usages",
        "xref.tag_usages",
        "Where a tag is used: objects (block paths) and locations from the Openness cross-references. Give the tag \
         table, or plc + name: the server finds the table holding the tag (several: VALIDATION_FAILED with the \
         candidates). source=\"unavailable\" means TIA offered no cross-references (the empty list then says nothing).",
    ),
    row(
        "tia_tags",
        "create_tag",
        W,
        "tags.create",
        "tags.create_tag",
        "Create a tag in a tag table (dry_run validates without changing the project).",
    ),
    row(
        "tia_tags",
        "create_tags_bulk",
        W,
        "tags.bulk",
        "tags.create_tags_bulk",
        "Create up to 1000 tags in one table in one call, all or nothing (one TIA undo step). Conflicts are \
         reported first: duplicate names (in the request or the PLC) refuse the call, duplicate / overlapping \
         addresses come back as warnings. dry_run reports without writing.",
    ),
    row(
        "tia_tags",
        "set_tag",
        W,
        "tags.set",
        "tags.set_tag",
        "Change a tag in place (no delete / re-create): data type, address, comment in the editing language, \
         comments in other project languages (comments: {culture: text}), accessible / visible / writable from \
         HMI/OPC UA. Returns the tag read back (with every language's comment).",
    ),
    row(
        "tia_tags",
        "set_tags_bulk",
        W,
        "tags.bulk",
        "tags.set_tags_bulk",
        "Change up to 1000 tags of one table in place, all or nothing, in one call (fields as set_tag).",
    ),
    row(
        "tia_tags",
        "rename_tag",
        W,
        "tags.rename",
        "tags.rename_tag",
        "Rename a tag (blocks keep their symbolic references).",
    ),
    row(
        "tia_tags",
        "export_table",
        R,
        "tags.table.export",
        "tags.export_table",
        "Export a tag table as SimaticML XML (the format TIA imports); returns an export reference.",
    ),
    row(
        "tia_tags",
        "import_table",
        W,
        "tags.table.import",
        "tags.import_table",
        "Import a tag table from SimaticML XML (document, export_id or a file in the allowed roots) in one call. \
         Name conflicts with other tables of the PLC refuse the import, address overlaps are warnings; an \
         existing table of that name needs overwrite:true (+ confirm:true). dry_run reports without writing.",
    ),
    row(
        "tia_tags",
        "delete_tag",
        X,
        "tags.delete",
        "tags.delete_tag",
        "Delete a tag (needs confirm:true). A tag with usages (xref.tag_usages) \
         or unknown usages is refused unless force:true.",
    ),
    row(
        "tia_tags",
        "delete_tags_bulk",
        X,
        "tags.bulk",
        "tags.delete_tags_bulk",
        "Delete several tags of one table, all or nothing (needs confirm:true; referenced tags need \
         force:true as for delete_tag).",
    ),
    row(
        "tia_tags",
        "create_table",
        W,
        "tags.table.create",
        "tags.create_table",
        "Create a tag table (in PLC tags or a tag table group).",
    ),
    row(
        "tia_tags",
        "list_constants",
        R,
        "tags.constants",
        "tags.list_constants",
        "User constants of a tag table (name, data type, value, comment).",
    ),
    row(
        "tia_tags",
        "create_constant",
        W,
        "tags.constants",
        "tags.create_constant",
        "Create a user constant; modify its value with tia_object set_attributes on <table>/<constant> (Value).",
    ),
    row(
        "tia_tags",
        "delete_constant",
        X,
        "tags.constants",
        "tags.delete_constant",
        "Delete a user constant (needs confirm:true).",
    ),
    // tia_udt
    row(
        "tia_udt",
        "list",
        R,
        "udt.list",
        "udt.list",
        "PLC data types of a PLC, paginated.",
    ),
    row(
        "tia_udt",
        "create",
        W,
        "block.import.scl_source",
        "blocks.create_from_source",
        "Create (overwrite:true: modify) PLC data types from SCL source text (TYPE ... END_TYPE), compiled; a type \
         that does not compile is removed again (COMPILE_FAILED).",
    ),
    row(
        "tia_udt",
        "export",
        R,
        "udt.export",
        "udt.export",
        "Export a PLC data type as SimaticML XML (default) or SCL source; returns an export reference.",
    ),
    row(
        "tia_udt",
        "import",
        W,
        "block.import.xml",
        "blocks.import_xml",
        "Import a PLC data type from SimaticML XML (document or export_id); an existing name needs overwrite:true.",
    ),
    row(
        "tia_udt",
        "delete",
        X,
        "udt.delete",
        "udt.delete",
        "Delete a PLC data type (needs confirm:true).",
    ),
    // tia_db
    row(
        "tia_db",
        "create_global",
        W,
        "block.import.scl_source",
        "blocks.create_from_source",
        "Create (overwrite:true: modify) global DBs from SCL source text (DATA_BLOCK ... END_DATA_BLOCK), compiled; \
         a DB that does not compile is removed again (COMPILE_FAILED).",
    ),
    row(
        "tia_db",
        "create_instance",
        W,
        "db.create_instance",
        "db.create_instance",
        "Create an instance DB of a function block (auto number), compiled right away.",
    ),
    row(
        "tia_db",
        "read_interface",
        R,
        "block.interface",
        COMPOSITE,
        "Complete interface tree of a DB from its SimaticML export: sections, nested Struct and PLC data type members, \
         arrays (bounds, element start values), start values, comments, retain, HMI / OPC UA access; bounded by \
         depth / max_members (truncated), member reads one subtree.",
    ),
    row(
        "tia_db",
        "set_start_values",
        W,
        "db.set_start_values",
        "db.set_start_values",
        "Set start values of DB members (member path -> literal), all or nothing, then compile.",
    ),
    row(
        "tia_db",
        "export",
        R,
        "block.export.xml",
        "blocks.export",
        "Export a DB as SimaticML XML; returns an export reference.",
    ),
    row(
        "tia_db",
        "import",
        W,
        "block.import.xml",
        "blocks.import_xml",
        "Import a DB from SimaticML XML (document or export_id); an existing name needs overwrite:true.",
    ),
    row(
        "tia_db",
        "delete",
        X,
        "block.delete",
        "blocks.delete",
        "Delete a DB (needs confirm:true).",
    ),
    // tia_lib
    row(
        "tia_lib",
        "list_libraries",
        R,
        "lib.read",
        "lib.list",
        "Project library, open global libraries and the global libraries TIA knows (available, system ones flagged).",
    ),
    row(
        "tia_lib",
        "open_global",
        R,
        "lib.read",
        "lib.open_global",
        "Open a global library read-only (by file inside an allowed root, or by name of an available library).",
    ),
    row(
        "tia_lib",
        "list_types",
        R,
        "lib.read",
        "lib.list_types",
        "Types of a library with their versions (number, state) and the type folders, paginated.",
    ),
    row(
        "tia_lib",
        "list_master_copies",
        R,
        "lib.read",
        "lib.list_master_copies",
        "Master copies and master copy folders of a library, paginated.",
    ),
    row(
        "tia_lib",
        "create_master_copy",
        W,
        "lib.write",
        "lib.create_master_copy",
        "Create a master copy of a block / UDT / tag table / device in a master copy folder of the project library.",
    ),
    row(
        "tia_lib",
        "instantiate",
        W,
        "lib.write",
        "lib.instantiate",
        "Create objects from a master copy or library type version in a block / data type / tag table group (CreateFrom).",
    ),
    // tia_code (ADR-0014): analysis runs on a cached export set, never on the Openness thread.
    code_read(
        "parse",
        "Export (or reuse) the PLC's export set (blocks, UDTs, tag tables) and parse it: set id, counts, load diagnostics, symbol table (paged).",
    ),
    code_read(
        "explain",
        "Structured digest of one block for LLMs (schema tia-analysis/explain/v1): interface, calls, tags touched, networks.",
    ),
    code_read(
        "lint",
        "Lint findings with category logic / style, paged, from policy/lint-rules.toml or inline TOML rules. profile=all (default) | bugs (logic rules: multiple-writers, constant-condition, instance-reuse, set-without-reset, write-to-input, temp-read-before-write, duplicate-network, foreign-line) | style (naming, comment coverage, network size, magic numbers, unused locals, complexity); by_rule / by_category counts. lines=[{name, token?, block_pattern?, tag_pattern?, address_ranges?}] declares machine lines: foreign-line reports blocks of one line that reference tags, DBs, members, blocks or addresses of another (block, network, operand).",
    ),
    code_read(
        "find_references",
        "Every reference to a symbol (tag:X, block:X, udt:X, member:block:B/a.b, \"DB\".member or a plain name) with kind (read / write / read_write / call / instance / declaration / type_use) and location, paged. Callers of a block = its call and instance references. source=auto (default) asks TIA Portal's own cross-references first (no export, seconds; data.source=tia_xref, location.tia = TIA's location text, location.network when it names one) and falls back to the export set (warning XREF_FROM_EXPORT) when TIA cannot answer; source=tia never exports; source=export (or cache=reuse) reads the export set (operand text, line, SimaticML part).",
    ),
    code_read(
        "call_graph",
        "Call graph of user blocks: nodes with depth, callers, callees (paged), edges, roots, max depth, recursion cycles.",
    ),
    code_read(
        "read_write_map",
        "Readers and writers of each global operand (paged), or the reads and writes of one block.",
    ),
    code_read(
        "unused",
        "Unused blocks, tags, instance DBs, UDTs and blocks unreachable from OBs, paged.",
    ),
    code_read("duplicates", "Duplicate networks (exact and structural), paged."),
    code_read(
        "metrics",
        "Complexity metrics per code block (networks, instructions, operands, cyclomatic complexity, nesting), paged.",
    ),
    code_read(
        "diff",
        "Semantic diff of two export sets (a, b: current | snapshot id of a tia_code write | set id | absolute export folder): blocks (header, interface, networks), UDTs, tags.",
    ),
    code_read(
        "render",
        "Readable text of a block (block name from the export set, or path), rendered_by \"tia-mcp from SimaticML\": LAD as SIMATIC SD rungs, STL as STL, SCL as SCL, FBD as a box list; numbered networks with language, resolved title / comment, calls and instances; paged by network (network=<n> for one).",
    ),
    code_read(
        "compare_blocks",
        "Compare two blocks network by network apart from names (ignore_names, default true): structure and literals must match, names must map one to one a -> b; returns the mapping and the differences.",
    ),
    code_read(
        "compare_twins",
        "Twin blocks of identical machine lines (line_map {\"LineA\": \"LineB\"}): every block whose name holds a line token is paired with the block named with the twin token, both sides' line tokens become one placeholder in every name, declared address_offsets (per area I / Q / M, bytes) and literal_offset are applied, and the pair is compared strictly (LAD / FBD / STL rendered, networks paired by structure; SCL / DB sources line by line): only real differences per pair and network (a twin naming the other line's tag is one). Counts, unpaired blocks, differing pairs paged; report_file writes the whole result to a JSON file.",
    ),
    code_read(
        "render_many",
        "Readable text of many blocks (blocks, pattern glob, folder = block group, code_only; none = all) written to files in the data dir: one per block and / or one combined file (layout files | combined | both) plus index.json (block -> file, networks, unsupported constructs). Returns the folder, index and combined file (file_path), counts and the file list (paged). LAD as SIMATIC SD rungs, STL, SCL, FBD box list as in render; SCL blocks / DBs as their source.",
    ),
    row(
        "tia_code",
        "patch",
        W,
        "block.import.xml",
        COMPOSITE,
        "Typed edit ops on a SimaticML block: export, apply + validate (dry_run stops here and returns the diff), import with overwrite into the open project (edit strategy direct, the default), compile; import or compile errors roll the block back (re-import of the original).",
    ),
    ActionSpec {
        local_side_effect: true,
        ..row(
            "tia_code",
            "refactor_rename_symbol",
            R,
            "block.export.xml",
            COMPOSITE,
            "Plan a project-wide rename of a tag, block or member: text edits, worker operations, references out of reach, conflicts; returns plan_id (changes nothing).",
        )
    },
    row(
        "tia_code",
        "apply",
        W,
        "block.import.xml",
        COMPOSITE,
        "Execute a rename plan of this session: PLAN_STALE if the project changed, snapshot, rename the declaration, re-import referencing blocks, compile the PLC (0 errors) else roll back. An incomplete plan needs confirm:true.",
    ),
    // tia_hw
    row(
        "tia_hw",
        "catalog_search",
        R,
        "hw.catalog",
        "hw.catalog_search",
        "Search the hardware catalog (article number / type text); type identifiers exactly as the catalog gives them.",
    ),
    row(
        "tia_hw",
        "list",
        R,
        "hw.read",
        "hw.list_devices",
        "Devices with every device item (path, position, type identifier, order number, interface flag).",
    ),
    row(
        "tia_hw",
        "describe",
        R,
        "hw.read",
        "hw.describe",
        "One device, device item (children, free plug locations, interface nodes / IO systems, its own I/O \
         addresses), subnet or IO system.",
    ),
    row(
        "tia_hw",
        "list_addresses",
        R,
        "hw.read",
        "hw.list_addresses",
        "I/O addresses (DeviceItem.Addresses: io_type, start_address, length, controllers and every further \
         attribute TIA reports) of a device / device item and the items below it. Change a start address with \
         set_attributes scope=address, index.",
    ),
    row(
        "tia_hw",
        "list_channels",
        R,
        "hw.read",
        "hw.list_channels",
        "Channels (DeviceItem.Channels: index, number, io_type, type and every channel parameter TIA reports, e.g. \
         the output type / range of an analog channel; infos:true adds access modes and enum members) of a device / \
         device item and the items below it. Change a parameter with set_attributes scope=channel, index.",
    ),
    row(
        "tia_hw",
        "get_attributes",
        R,
        "hw.read",
        "hw.get_attributes",
        "Attribute values of a device item or of its interface node / IO connector / IO controller / I/O address / channel (scope, index).",
    ),
    row(
        "tia_hw",
        "set_attributes",
        W,
        "hw.attributes",
        "hw.set_attributes",
        "Set attributes in order (e.g. Address, SubnetMask, PnDeviceName of a node, StartAddress of an I/O address, a channel \
         parameter with scope=channel) and verify by read-back; restores on mismatch or when TIA refuses a value.",
    ),
    row(
        "tia_hw",
        "create_device",
        W,
        "hw.create_device",
        "hw.create_device",
        "Create a device with its head item (CPU / interface module) from a catalog type identifier.",
    ),
    row(
        "tia_hw",
        "create_empty_device",
        W,
        "hw.create_device",
        "hw.create_device",
        "Create an empty device container from a device type identifier; plug modules afterwards.",
    ),
    row(
        "tia_hw",
        "plug_module",
        W,
        "hw.plug",
        "hw.plug_module",
        "Plug a new module at a position (checked with CanPlugNew; dry_run only checks).",
    ),
    row(
        "tia_hw",
        "move",
        W,
        "hw.plug",
        "hw.move",
        "Move a device item to another position or parent (checked with CanPlugMove).",
    ),
    row(
        "tia_hw",
        "unplug",
        X,
        "hw.delete",
        "hw.unplug",
        "Remove a device item (needs confirm:true).",
    ),
    row(
        "tia_hw",
        "delete_device",
        X,
        "hw.delete",
        "hw.delete_device",
        "Delete a device (needs confirm:true).",
    ),
    row(
        "tia_hw",
        "rename",
        W,
        "hw.rename",
        "hw.rename",
        "Rename a device, device item, subnet or IO system.",
    ),
    row(
        "tia_hw",
        "list_subnets",
        R,
        "hw.read",
        "hw.list_subnets",
        "Subnets with connected nodes (address) and IO systems (controller, devices).",
    ),
    row(
        "tia_hw",
        "create_subnet",
        W,
        "hw.network",
        "hw.create_subnet",
        "Create a subnet (default System:Subnet.Ethernet).",
    ),
    row(
        "tia_hw",
        "connect_interface",
        W,
        "hw.network",
        "hw.connect_interface",
        "Connect the node of an interface (device item) to a subnet.",
    ),
    row(
        "tia_hw",
        "create_io_system",
        W,
        "hw.network",
        "hw.create_io_system",
        "Create an IO system on a controller interface that is connected to a subnet.",
    ),
    row(
        "tia_hw",
        "assign_to_io_system",
        W,
        "hw.network",
        "hw.assign_to_io_system",
        "Assign an IO device interface to an IO system.",
    ),
    row(
        "tia_hw",
        "delete_network",
        X,
        "hw.network",
        "hw.delete_network",
        "Delete a subnet or an IO system (needs confirm:true).",
    ),
    row(
        "tia_hw",
        "compile_hardware",
        W,
        "hw.compile",
        "hw.compile",
        "Hardware compile of a device or device item; diagnostics in the envelope.",
    ),
    row(
        "tia_hw",
        "protect_plc_configuration",
        D,
        "hw.protect",
        "hw.protect_plc_configuration",
        "Protect the confidential PLC configuration data of a CPU (scope `confidential`, default) or all of it (`all`) \
         with a NEW password that the person at this PC types twice in the tia-mcp dialog (interactive_password:true, \
         ADR-0023; the agent never passes a password; cancel = PASSWORD_CANCELLED). Needs mode online and a token \
         (class D). An existing password is never changed. dry_run reads the current protection.",
    ),
    row(
        "tia_hw",
        "export_aml",
        R,
        "hw.aml_export",
        "hw.export_aml",
        "Export a device (or the whole project) as AutomationML; returns an export reference.",
    ),
    row(
        "tia_hw",
        "import_aml",
        W,
        "hw.aml_import",
        "hw.import_aml",
        "Import an AutomationML file (export_id or path in the export folder); mode decides about existing devices.",
    ),
    row(
        "tia_hw",
        "export_hwd_yaml",
        R,
        "hw.hwd_yaml",
        "hw.export_hwd_yaml",
        "Export hardware as HWD YAML (needs TIA Portal V21.1; use export_aml otherwise).",
    ),
    row(
        "tia_hw",
        "import_hwd_yaml",
        W,
        "hw.hwd_yaml",
        "hw.import_hwd_yaml",
        "Import HWD YAML (needs TIA Portal V21.1; use import_aml otherwise).",
    ),
    ActionSpec {
        local_side_effect: true,
        ..row(
            "tia_hw",
            "plan",
            R,
            "hw.read",
            COMPOSITE,
            "Desired hardware (JSON spec: devices, modules, interfaces, subnets, IO systems, prune) vs the project: \
             ordered changes with class, risks and plan_id; changes nothing (the dry run of apply). YAML is not \
             accepted.",
        )
    },
    row(
        "tia_hw",
        "apply",
        W,
        "hw.network",
        COMPOSITE,
        "Execute a plan of this session: PLAN_STALE if the project changed, snapshot, changes, hardware compile, \
         re-read + oracle; any failure restores the snapshot. Deletes or risks need confirm:true.",
    ),
    row(
        "tia_hw",
        "set_topology",
        R,
        "hw.read",
        LOCAL,
        "Port interconnections are not typed yet: always UNSUPPORTED_BY_API with the tia_object workaround.",
    ),
    // tia_object
    row(
        "tia_object",
        "describe",
        R,
        "object.describe",
        "object.describe",
        "Type, attributes (with access), children, services and methods of any object.",
    ),
    row(
        "tia_object",
        "get_attributes",
        R,
        "object.get_attributes",
        "object.get_attributes",
        "Attribute values of an object (all readable ones or the given names).",
    ),
    row(
        "tia_object",
        "list_children",
        R,
        "object.list_children",
        "object.list_children",
        "Child objects (optionally of one composition), paginated.",
    ),
    row(
        "tia_object",
        "set_attributes",
        W,
        "object.set_attributes",
        "object.set_attributes",
        "Write attributes of an object or one of its services (values converted to the attribute type, read back); \
         passwords are never accepted.",
    ),
    row(
        "tia_object",
        "invoke",
        X,
        "object.invoke",
        COMPOSITE,
        "Invoke a public Openness method (or read a property) of an object / service / composition, resolved by \
         reflection; effective class from policy/method-classes.toml for the member (R any mode, W mode edit, X \
         confirm; unclassified = X). Class-D members (online, device, passwords) are never invoked here: \
         PERMISSION_MODE naming the typed action to use (ADR-0026). dry_run returns the member id and class only.",
    ),
    // tia_online
    row(
        "tia_online",
        "download_check",
        R,
        "online.download",
        COMPOSITE,
        "Preconditions of a download (mode online, target allowlisted, PG/PC interface and target address, PLCSIM \
         instance running, compile runs right before the download) with the PLC's connection configuration; when \
         everything is ready in mode online it issues the one-time download token (5 minutes); with \
         trust_certificate:true that token covers a download that trusts the target's TLS certificate, with \
         interactive_password:true one that may show the tia-mcp password dialog to the person at this PC. A CPU \
         with user management (configuration.access_control enabled) adds the check user_legitimation: it fails \
         without interactive_password (TIA would ask for user credentials half way, leaving a partial load).",
    ),
    row(
        "tia_online",
        "compare",
        D,
        "online.compare",
        COMPOSITE,
        "Offline/online compare of the PLC software with the target (PlcSoftware.CompareToOnline): differences only. \
         Needs mode online, an allowlisted target and a one-time token. A TLS certificate question of a target \
         other than an owned PLCSIM instance needs trust_certificate:true (else CONFIRMATION_REQUIRED with the \
         certificate). A password question when going online: interactive_password:true lets the person at this PC \
         type it in the tia-mcp dialog (else PASSWORD_REQUIRED; cancel = PASSWORD_CANCELLED).",
    ),
    row(
        "tia_online",
        "download",
        D,
        "online.download",
        COMPOSITE,
        "Download hardware and software of the PLC (the open project) to the target: mode online, allowlisted target, \
         one-time token, then software + hardware compile with 0 errors right before the download (else \
         COMPILE_FAILED, nothing downloaded). A CPU stop needs stop_cpu:true. A PLC password TIA asks for (e.g. \
         protection of confidential PLC configuration data) is typed by the person at this PC in the tia-mcp dialog \
         when interactive_password:true (ADR-0023; part of the token; never passed by the agent), else \
         PASSWORD_REQUIRED; cancel or no answer in 5 minutes = PASSWORD_CANCELLED. A CPU with user management asks \
         for user credentials (user type, user name, password, typed by the person in the same dialog; rejected = \
         PASSWORD_REQUIRED). A download stopped after TIA started loading is an error starting with \"download \
         INTERRUPTED\" (partial load, CPU state, repeat the download), never ok. A TLS certificate question of a \
         target other than an owned PLCSIM instance needs trust_certificate:true (else CONFIRMATION_REQUIRED with \
         the certificate). TIA exports no block while the project is online with the PLC: if the project is online \
         after the download and was offline before it, the server goes offline again (decision post/OnlineProvider, \
         ADR-0026); on V21 with PLCSIM Advanced the project was already offline after the download (no decision).",
    ),
    row(
        "tia_online",
        "go_online",
        D,
        "online.compare",
        COMPOSITE,
        "Connect the project online with the PLC through the target (OnlineProvider.GoOnline) and stay online: mode \
         online, allowlisted target, one-time token (ADR-0026). TLS and password questions as for compare. While \
         online TIA exports no block (PLC_ONLINE); tia_online(action=go_offline) ends it. Already online: \
         changed:false.",
    ),
    row(
        "tia_online",
        "go_offline",
        D,
        "online.compare",
        COMPOSITE,
        "End the online connection of the project with the PLC (OnlineProvider.GoOffline), whoever opened it: mode \
         online and a one-time token bound to the PLC (no target: nothing is sent to the device, so no allowlist). \
         Ask the user first when a person went online in TIA Portal (they may be monitoring). Already offline: \
         changed:false (ADR-0026).",
    ),
    // tia_plcsim
    row(
        "tia_plcsim",
        "status",
        R,
        "plcsim_adv",
        "sim.status",
        "PLCSIM Advanced runtime: available, API version, network mode, instances with operating state.",
    ),
    row(
        "tia_plcsim",
        "start",
        D,
        "plcsim_adv",
        "sim.start",
        "Register (if missing) and power on a PLCSIM Advanced instance. A license dialog of PLCSIM Advanced blocks the \
         power-on: TIA_DIALOG_BLOCKED (a human must activate a license). PLCSIM Advanced keeps an instance's \
         program under its name across registrations: fresh:true cleans that storage before power-on (only for an \
         instance this call registers; refused for a registered one).",
    ),
    row(
        "tia_plcsim",
        "stop",
        D,
        "plcsim_adv",
        "sim.stop",
        "Power off and unregister an instance this server started (never another one).",
    ),
    row(
        "tia_plcsim",
        "read_tags",
        R,
        "plcsim_adv",
        "sim.read_tags",
        "Read PLC tags of an instance by name (1..200).",
    ),
    row(
        "tia_plcsim",
        "write_tags",
        D,
        "plcsim_adv",
        "sim.write_tags",
        "Write PLC tags of an instance (1..200, in order), e.g. inputs for a behaviour check.",
    ),
    // tia_exports
    row(
        "tia_exports",
        "list",
        R,
        "session.core",
        LOCAL,
        "Exports of this session with id, size, media type and resource URI, paginated.",
    ),
    row(
        "tia_exports",
        "read",
        R,
        "session.core",
        LOCAL,
        "Read an export: SD zips as text (the .s7dcl, or `entry` e.g. .s7res) by lines (line_offset / line_limit); other files by byte range (offset, at most 64 KiB) or by lines.",
    ),
    ActionSpec {
        local_side_effect: true,
        ..row(
            "tia_exports",
            "purge",
            R,
            "session.core",
            LOCAL,
            "Delete one export (export_id) or all exports of this session (local files only).",
        )
    },
];

/// Catalog row of `tool.action`.
pub fn lookup(tool: &str, action: &str) -> Option<&'static ActionSpec> {
    CATALOG.iter().find(|r| r.tool == tool && r.action == action)
}

/// Tool spec by name.
pub fn tool(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|t| t.name == name)
}

/// Rows of one tool, in catalog order.
pub fn actions_of(tool: &str) -> impl Iterator<Item = &'static ActionSpec> + '_ {
    CATALOG.iter().filter(move |r| r.tool == tool)
}

/// Annotation hints of a tool, derived from its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hints {
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
}

/// `readOnlyHint` iff every action is class R without local side effects; `destructiveHint` iff
/// any action is X or D (or deletes local files); `idempotentHint` from the tool spec.
pub fn hints(t: &ToolSpec) -> Hints {
    let rows: Vec<_> = actions_of(t.name).collect();
    Hints {
        read_only: rows
            .iter()
            .all(|r| r.class == SafetyClass::R && !r.local_side_effect),
        destructive: rows
            .iter()
            .any(|r| matches!(r.class, SafetyClass::X | SafetyClass::D) || r.local_side_effect),
        idempotent: t.idempotent,
    }
}

/// Markdown for `docs/tools.md` (`tia-mcp gen-docs`).
pub fn render_markdown() -> String {
    let mut out = String::new();
    out.push_str("# tia-mcp tools\n\n");
    out.push_str(
        "<!-- Generated by `tia-mcp gen-docs` from crates/tia-mcp/src/catalog.rs. Do not edit by hand; \
         a test fails when this file drifts from the catalog. -->\n\n",
    );
    out.push_str(
        "Every tool takes `{\"action\": \"<name>\", ...}`; the input schema is a `oneOf` with one branch \
         per action, and its root property `action` enumerates every action. Classes: **R** read, **W** write (mode `edit`/`online`), **X** destructive (also \
         `confirm:true`), **D** device/online (mode `online` + one-time token). Edit strategy direct (the \
         default, ADR-0020): writes change the open project, one TIA undo step per call, never saved \
         automatically, a temporary backup before large operations; the server option `--edit-strategy copy` \
         writes a working copy with snapshots instead (edit strategy copy: rollback / promote / discard). \
         Every response is the uniform envelope \
         (`ok`, `data` | `error`, `warnings`, `diagnostics`, `next_hints`, `meta`).\n\n",
    );
    out.push_str(
        "After every successful class-W write the changed objects (at most 5; the rest in \
         `not_shown_paths`) are opened in the TIA Portal editor when the session has a user interface \
         (ADR-0018); the result reports `shown_in_editor` (and `shown_paths` or `shown_reason`). Every W \
         action takes `show:false` to skip it; the server flag `--no-auto-show` turns the default off.\n\n",
    );
    out.push_str(
        "Where it changed (ADR-0018): the result of every write that changes a block, data block or PLC data \
         type (`tia_blocks` import_sd / import_xml / create_from_source, `tia_udt` create / import, `tia_db` \
         create_global / create_instance / set_start_values / import, `tia_code` patch / apply) carries \
         `changes`: per object (at most 5) `block`, `change` (created / modified / unchanged / unknown with \
         `reason`), `networks` ({`number` as TIA shows it, `old_number`, `title`, `kind` added / removed / \
         modified / moved, `summary`, `details`}), `interface` or `members` (section, name, kind, datatype, \
         changed fields such as the start value), `lines` for SCL blocks (line 1 = first line after BEGIN), \
         bounded with `*_omitted` counts and `truncated`, and a readable `summary`, also the first entry of \
         `next_hints`. It never fails the write: `changes_reason` says why it is missing. In edit strategy \
         direct, `overwrite:true` needs `confirm:true`.\n\n",
    );
    out.push_str(&format!("{} tools, {} actions.\n", TOOLS.len(), CATALOG.len()));
    for t in TOOLS {
        let h = hints(t);
        out.push_str(&format!(
            "\n## `{}` — {}\n\n{}\n\n",
            t.name, t.title, t.description
        ));
        out.push_str(&format!(
            "Annotations: readOnlyHint={}, destructiveHint={}, idempotentHint={}\n\n",
            h.read_only, h.destructive, h.idempotent
        ));
        out.push_str("| Action | Class | Capability | Worker method | Help |\n|---|---|---|---|---|\n");
        for r in actions_of(t.name) {
            out.push_str(&format!(
                "| `{}` | {} | `{}` | `{}` | {} |\n",
                r.action,
                r.class.as_str(),
                r.capability,
                r.method,
                r.help.replace('|', "\\|")
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docs_tools_md_matches_the_catalog() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/tools.md");
        let on_disk = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            on_disk == render_markdown(),
            "docs/tools.md is out of date: run `cargo run -p tia-mcp -- gen-docs --out docs/tools.md`"
        );
    }

    #[test]
    fn markdown_lists_every_action() {
        let md = render_markdown();
        for r in CATALOG {
            assert!(md.contains(&format!("| `{}` | {} |", r.action, r.class.as_str())));
        }
    }
}
