//! Method registry (`docs/worker-protocol.md` §6, §7).

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::editor::*;
use crate::hw::*;
use crate::m6::*;
use crate::online::*;
use crate::types::*;
use crate::xref::*;

/// Safety class of a method: R read, W write (working copy), X destructive, D device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub enum SafetyClass {
    R,
    W,
    X,
    D,
}

impl SafetyClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            SafetyClass::R => "R",
            SafetyClass::W => "W",
            SafetyClass::X => "X",
            SafetyClass::D => "D",
        }
    }

    /// Whether the method changes the project or a device (and therefore takes `dry_run`).
    pub const fn is_write(self) -> bool {
        !matches!(self, SafetyClass::R)
    }
}

/// Supervisor-side timeout class (§7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimeoutClass {
    Fast,
    Normal,
    Long,
}

impl TimeoutClass {
    /// Default timeout in milliseconds: fast 10 s, normal 120 s, long 1800 s.
    pub const fn default_ms(self) -> u64 {
        match self {
            TimeoutClass::Fast => 10_000,
            TimeoutClass::Normal => 120_000,
            TimeoutClass::Long => 1_800_000,
        }
    }
}

/// One row of the method table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MethodSpec {
    pub name: &'static str,
    pub class: SafetyClass,
    pub timeout: TimeoutClass,
    /// Capability key (one of [`crate::CAPABILITY_KEYS`]) that must be supported.
    pub capability: &'static str,
}

/// Compile-time link between a method name and its params / result types.
pub trait RpcMethod {
    const NAME: &'static str;
    type Params: Serialize + DeserializeOwned + JsonSchema;
    type Result: Serialize + DeserializeOwned + JsonSchema;
}

/// Callback used to enumerate all params / result types (schema generation).
pub trait TypeVisitor {
    fn visit<T: JsonSchema>(&mut self);
}

macro_rules! methods {
    ($( $konst:ident / $marker:ident = $name:literal, $class:ident, $timeout:ident, $cap:literal,
        $params:ty => $result:ty; )*) => {
        $(
            #[doc = concat!("`", $name, "`")]
            pub const $konst: &str = $name;
        )*

        /// Marker types implementing [`RpcMethod`], one per method.
        pub mod rpc {
            use super::*;
            $(
                #[doc = concat!("`", $name, "`")]
                #[derive(Debug, Clone, Copy)]
                pub struct $marker;
                impl RpcMethod for $marker {
                    const NAME: &'static str = $name;
                    type Params = $params;
                    type Result = $result;
                }
            )*
        }

        /// Every v1 method, in documentation order.
        pub static METHODS: &[MethodSpec] = &[
            $( MethodSpec {
                name: $name,
                class: SafetyClass::$class,
                timeout: TimeoutClass::$timeout,
                capability: $cap,
            }, )*
        ];

        /// Visit the params and result type of every method (duplicates included).
        pub fn visit_method_types<V: TypeVisitor>(v: &mut V) {
            $( v.visit::<$params>(); v.visit::<$result>(); )*
        }
    };
}

methods! {
    WORKER_HELLO / WorkerHello = "worker.hello", R, Fast, "worker.core", HelloParams => HelloResult;
    WORKER_SHUTDOWN / WorkerShutdown = "worker.shutdown", R, Fast, "worker.core", ShutdownParams => DisconnectResult;
    SESSION_CONFIGURE / SessionConfigure = "session.configure", R, Fast, "session.core",
        ConfigureParams => EmptyResult;
    SESSION_STATUS / SessionStatusMethod = "session.status", R, Fast, "session.core",
        EmptyParams => SessionStatus;
    SESSION_LIST_RUNNING / SessionListRunning = "session.list_running", R, Fast, "session.list_running",
        EmptyParams => ListRunningResult;
    SESSION_LAUNCH / SessionLaunch = "session.launch", R, Long, "session.launch", LaunchParams => SessionStatus;
    SESSION_ATTACH / SessionAttach = "session.attach", R, Long, "session.attach", AttachParams => SessionStatus;
    SESSION_OPEN_PROJECT / SessionOpenProject = "session.open_project", R, Long, "project.open",
        OpenProjectParams => SessionStatus;
    SESSION_CREATE_PROJECT / SessionCreateProject = "session.create_project", W, Long, "project.create",
        CreateProjectParams => SessionStatus;
    SESSION_SAVE / SessionSave = "session.save", W, Long, "project.save", SaveParams => ChangedResult;
    SESSION_CLOSE_PROJECT / SessionCloseProject = "session.close_project", R, Normal, "project.close",
        EmptyParams => CloseProjectResult;
    SESSION_DISCONNECT / SessionDisconnect = "session.disconnect", R, Normal, "session.core",
        EmptyParams => DisconnectResult;
    PROJECT_TREE / ProjectTree = "project.tree", R, Normal, "project.tree", TreeParams => TreeResult;
    PROJECT_LIST_DEVICES / ProjectListDevices = "project.list_devices", R, Normal, "project.list_devices",
        EmptyParams => ListDevicesResult;
    PROJECT_LIST_PLC_SOFTWARE / ProjectListPlcSoftware = "project.list_plc_software", R, Normal,
        "project.list_plc_software", EmptyParams => ListPlcSoftwareResult;
    PROJECT_HASH / ProjectHash = "project.hash", R, Normal, "project.hash", EmptyParams => ProjectHashResult;
    BLOCKS_LIST / BlocksList = "blocks.list", R, Normal, "block.list", BlocksListParams => BlocksListResult;
    BLOCKS_EXPORT / BlocksExport = "blocks.export", R, Normal, "block.export.xml", BlockExportParams => ExportRef;
    BLOCKS_GET_INTERFACE / BlocksGetInterface = "blocks.get_interface", R, Normal, "block.interface",
        PathParams => BlockInterface;
    TAGS_LIST_TABLES / TagsListTables = "tags.list_tables", R, Normal, "tags.list", PlcParams => ListTablesResult;
    TAGS_LIST_TAGS / TagsListTags = "tags.list_tags", R, Normal, "tags.list", ListTagsParams => ListTagsResult;
    TAGS_CREATE_TAG / TagsCreateTag = "tags.create_tag", W, Normal, "tags.create",
        CreateTagParams => CreateTagResult;
    TAGS_DELETE_TAG / TagsDeleteTag = "tags.delete_tag", X, Normal, "tags.delete", DeleteTagParams => ChangedResult;
    UDT_LIST / UdtList = "udt.list", R, Normal, "udt.list", PlcParams => UdtListResult;
    PLC_COMPILE / PlcCompile = "plc.compile", W, Long, "block.compile", CompileParams => CompileResult;
    SNAPSHOT_CREATE / SnapshotCreate = "snapshot.create", W, Long, "snapshot",
        SnapshotCreateParams => SnapshotCreateResult;
    SNAPSHOT_RESTORE / SnapshotRestore = "snapshot.restore", X, Long, "snapshot",
        SnapshotRestoreParams => SnapshotRestoreResult;
    OBJECT_DESCRIBE / ObjectDescribe = "object.describe", R, Normal, "object.describe",
        ObjectDescribeParams => ObjectDescription;
    OBJECT_GET_ATTRIBUTES / ObjectGetAttributes = "object.get_attributes", R, Normal, "object.get_attributes",
        GetAttributesParams => GetAttributesResult;
    OBJECT_LIST_CHILDREN / ObjectListChildren = "object.list_children", R, Normal, "object.list_children",
        ListChildrenParams => ListChildrenResult;
    // M2 writes (§6.1), in documentation order.
    TAGS_CREATE_TABLE / TagsCreateTable = "tags.create_table", W, Normal, "tags.table.create",
        CreateTableParams => TableChangedResult;
    TAGS_RENAME_TABLE / TagsRenameTable = "tags.rename_table", W, Normal, "tags.table.rename",
        RenameTableParams => TableChangedResult;
    TAGS_DELETE_TABLE / TagsDeleteTable = "tags.delete_table", X, Normal, "tags.table.delete",
        DeleteTableParams => ChangedResult;
    TAGS_SET_TAG / TagsSetTag = "tags.set_tag", W, Normal, "tags.set", SetTagParams => TagChangedResult;
    TAGS_RENAME_TAG / TagsRenameTag = "tags.rename_tag", W, Normal, "tags.rename",
        RenameTagParams => TagChangedResult;
    TAGS_CREATE_TAGS_BULK / TagsCreateTagsBulk = "tags.create_tags_bulk", W, Long, "tags.bulk",
        CreateTagsBulkParams => CreateTagsBulkResult;
    TAGS_DELETE_TAGS_BULK / TagsDeleteTagsBulk = "tags.delete_tags_bulk", X, Long, "tags.bulk",
        DeleteTagsBulkParams => DeleteTagsBulkResult;
    TAGS_LIST_CONSTANTS / TagsListConstants = "tags.list_constants", R, Normal, "tags.constants",
        TableParams => ListConstantsResult;
    TAGS_CREATE_CONSTANT / TagsCreateConstant = "tags.create_constant", W, Normal, "tags.constants",
        CreateConstantParams => ChangedResult;
    TAGS_DELETE_CONSTANT / TagsDeleteConstant = "tags.delete_constant", X, Normal, "tags.constants",
        DeleteConstantParams => ChangedResult;
    XREF_TAG_USAGES / XrefTagUsages = "xref.tag_usages", R, Normal, "xref.tag_usages",
        TagUsagesParams => TagUsagesResult;
    // ADR-0028: native cross-references of a block / PLC data type / tag and their members (Long: the
    // time TIA needs on a large project is not measured yet).
    XREF_REFERENCES / XrefReferences = "xref.references", R, Long, "xref.references",
        XrefParams => XrefResult;
    BLOCKS_CREATE_FROM_SOURCE / BlocksCreateFromSource = "blocks.create_from_source", W, Long,
        "block.create_from_source", CreateFromSourceParams => CreateFromSourceResult;
    BLOCKS_IMPORT_XML / BlocksImportXml = "blocks.import_xml", W, Long, "block.import.xml",
        ImportXmlParams => ImportXmlResult;
    BLOCKS_IMPORT_SD / BlocksImportSd = "blocks.import_sd", W, Long, "block.import.simatic_sd",
        ImportSdParams => ImportSdResult;
    BLOCKS_DELETE / BlocksDelete = "blocks.delete", X, Long, "block.delete", DeletePathParams => ChangedResult;
    BLOCKS_RENAME / BlocksRename = "blocks.rename", W, Long, "block.rename",
        RenameBlockParams => PathChangedResult;
    UDT_EXPORT / UdtExport = "udt.export", R, Normal, "udt.export", UdtExportParams => ExportRef;
    UDT_DELETE / UdtDelete = "udt.delete", X, Long, "udt.delete", DeletePathParams => ChangedResult;
    DB_CREATE_INSTANCE / DbCreateInstance = "db.create_instance", W, Long, "db.create_instance",
        CreateInstanceParams => CreateInstanceResult;
    DB_SET_START_VALUES / DbSetStartValues = "db.set_start_values", W, Long, "db.set_start_values",
        SetStartValuesParams => SetStartValuesResult;
    SNAPSHOT_LIST / SnapshotList = "snapshot.list", R, Fast, "snapshot", EmptyParams => SnapshotListResult;
    SESSION_RETRIEVE_ARCHIVE / SessionRetrieveArchive = "session.retrieve_archive", W, Long,
        "project.retrieve_archive", RetrieveArchiveParams => RetrieveArchiveResult;
    // M3 hardware (§6.2), in documentation order.
    HW_CATALOG_SEARCH / HwCatalogSearch = "hw.catalog_search", R, Normal, "hw.catalog",
        CatalogSearchParams => CatalogSearchResult;
    HW_LIST_DEVICES / HwListDevices = "hw.list_devices", R, Normal, "hw.read", HwListParams => HwListResult;
    HW_DESCRIBE / HwDescribe = "hw.describe", R, Normal, "hw.read", PathParams => HwDescription;
    HW_GET_ATTRIBUTES / HwGetAttributes = "hw.get_attributes", R, Normal, "hw.read",
        HwGetAttributesParams => HwGetAttributesResult;
    HW_SET_ATTRIBUTES / HwSetAttributes = "hw.set_attributes", W, Normal, "hw.attributes",
        HwSetAttributesParams => HwSetAttributesResult;
    HW_CREATE_DEVICE / HwCreateDevice = "hw.create_device", W, Long, "hw.create_device",
        HwCreateDeviceParams => HwCreateDeviceResult;
    HW_PLUG_MODULE / HwPlugModule = "hw.plug_module", W, Long, "hw.plug", HwPlugModuleParams => PathChangedResult;
    HW_MOVE / HwMove = "hw.move", W, Long, "hw.plug", HwMoveParams => PathChangedResult;
    HW_UNPLUG / HwUnplug = "hw.unplug", X, Long, "hw.delete", DeletePathParams => ChangedResult;
    HW_DELETE_DEVICE / HwDeleteDevice = "hw.delete_device", X, Long, "hw.delete", DeletePathParams => ChangedResult;
    HW_RENAME / HwRename = "hw.rename", W, Normal, "hw.rename", HwRenameParams => PathChangedResult;
    HW_LIST_SUBNETS / HwListSubnets = "hw.list_subnets", R, Normal, "hw.read", EmptyParams => HwListSubnetsResult;
    HW_CREATE_SUBNET / HwCreateSubnet = "hw.create_subnet", W, Normal, "hw.network",
        HwCreateSubnetParams => PathChangedResult;
    HW_CONNECT_INTERFACE / HwConnectInterface = "hw.connect_interface", W, Normal, "hw.network",
        HwConnectParams => PathChangedResult;
    HW_CREATE_IO_SYSTEM / HwCreateIoSystem = "hw.create_io_system", W, Normal, "hw.network",
        HwCreateIoSystemParams => PathChangedResult;
    HW_ASSIGN_TO_IO_SYSTEM / HwAssignToIoSystem = "hw.assign_to_io_system", W, Normal, "hw.network",
        HwAssignIoSystemParams => ChangedResult;
    HW_DISCONNECT_INTERFACE / HwDisconnectInterface = "hw.disconnect_interface", W, Normal, "hw.network",
        HwInterfaceWriteParams => ChangedResult;
    HW_UNASSIGN_FROM_IO_SYSTEM / HwUnassignFromIoSystem = "hw.unassign_from_io_system", W, Normal, "hw.network",
        HwInterfaceWriteParams => ChangedResult;
    HW_DELETE_NETWORK / HwDeleteNetwork = "hw.delete_network", X, Normal, "hw.network",
        DeletePathParams => ChangedResult;
    HW_COMPILE / HwCompile = "hw.compile", W, Long, "hw.compile", CompileParams => CompileResult;
    HW_EXPORT_AML / HwExportAml = "hw.export_aml", R, Long, "hw.aml_export", HwExportParams => ExportRef;
    HW_IMPORT_AML / HwImportAml = "hw.import_aml", W, Long, "hw.aml_import", HwImportAmlParams => HwImportAmlResult;
    HW_EXPORT_HWD_YAML / HwExportHwdYaml = "hw.export_hwd_yaml", R, Long, "hw.hwd_yaml", HwExportParams => ExportRef;
    HW_IMPORT_HWD_YAML / HwImportHwdYaml = "hw.import_hwd_yaml", W, Long, "hw.hwd_yaml",
        HwImportFileParams => ChangedResult;
    // ADR-0023: the password is typed by the person in the worker's dialog (Long: the dialog waits up to 5 min).
    HW_PROTECT_PLC_CONFIGURATION / HwProtectPlcConfiguration = "hw.protect_plc_configuration", D, Long, "hw.protect",
        HwProtectPlcConfigParams => HwProtectPlcConfigResult;
    // M5 online (§6.3), in documentation order.
    ONLINE_CONFIGURATION / OnlineConfiguration = "online.configuration", R, Normal, "online.download",
        OnlineConfigParams => OnlineConfigResult;
    ONLINE_COMPARE / OnlineCompare = "online.compare", R, Long, "online.compare",
        OnlineCompareParams => OnlineCompareResult;
    ONLINE_DOWNLOAD / OnlineDownload = "online.download", D, Long, "online.download",
        OnlineDownloadParams => OnlineDownloadResult;
    // ADR-0026: go online / offline as typed actions (capability online.compare: the same connection as a compare).
    ONLINE_GO_ONLINE / OnlineGoOnline = "online.go_online", D, Long, "online.compare",
        OnlineGoOnlineParams => OnlineStateChangeResult;
    ONLINE_GO_OFFLINE / OnlineGoOffline = "online.go_offline", D, Normal, "online.compare",
        OnlineGoOfflineParams => OnlineStateChangeResult;
    SIM_STATUS / SimStatus = "sim.status", R, Normal, "plcsim_adv", EmptyParams => SimStatusResult;
    SIM_START / SimStart = "sim.start", D, Long, "plcsim_adv", SimStartParams => SimStartResult;
    SIM_STOP / SimStop = "sim.stop", D, Long, "plcsim_adv", SimStopParams => ChangedResult;
    SIM_READ_TAGS / SimReadTags = "sim.read_tags", R, Normal, "plcsim_adv",
        SimReadTagsParams => SimReadTagsResult;
    SIM_WRITE_TAGS / SimWriteTags = "sim.write_tags", D, Normal, "plcsim_adv",
        SimWriteTagsParams => SimWriteTagsResult;
    // M6 generic object writes and libraries (§6.4), in documentation order.
    OBJECT_SET_ATTRIBUTES / ObjectSetAttributes = "object.set_attributes", W, Normal, "object.set_attributes",
        SetAttributesParams => SetAttributesResult;
    OBJECT_INVOKE / ObjectInvoke = "object.invoke", W, Long, "object.invoke", InvokeParams => InvokeResult;
    LIB_LIST / LibList = "lib.list", R, Normal, "lib.read", EmptyParams => LibListResult;
    LIB_OPEN_GLOBAL / LibOpenGlobal = "lib.open_global", R, Long, "lib.read", LibOpenGlobalParams => LibraryInfo;
    LIB_LIST_TYPES / LibListTypes = "lib.list_types", R, Normal, "lib.read", LibraryParams => LibTypesResult;
    LIB_LIST_MASTER_COPIES / LibListMasterCopies = "lib.list_master_copies", R, Normal, "lib.read",
        LibraryParams => LibMasterCopiesResult;
    LIB_CREATE_MASTER_COPY / LibCreateMasterCopy = "lib.create_master_copy", W, Long, "lib.write",
        LibCreateMasterCopyParams => PathChangedResult;
    LIB_INSTANTIATE / LibInstantiate = "lib.instantiate", W, Long, "lib.write",
        LibInstantiateParams => LibInstantiateResult;
    // UI (§6.5).
    UI_SHOW_IN_EDITOR / UiShowInEditor = "ui.show_in_editor", R, Normal, "ui.show_in_editor",
        ShowInEditorParams => ShowInEditorResult;
    // Export cache (§6.7, ADR-0021).
    BLOCKS_EXPORT_MANY / BlocksExportMany = "blocks.export_many", R, Long, "block.export.xml",
        ExportManyParams => ExportManyResult;
    // Tag table files, bulk tag updates and I/O addresses (§6.9).
    TAGS_SET_TAGS_BULK / TagsSetTagsBulk = "tags.set_tags_bulk", W, Long, "tags.bulk",
        SetTagsBulkParams => SetTagsBulkResult;
    TAGS_EXPORT_TABLE / TagsExportTable = "tags.export_table", R, Normal, "tags.table.export",
        TableParams => ExportRef;
    TAGS_IMPORT_TABLE / TagsImportTable = "tags.import_table", W, Long, "tags.table.import",
        ImportTableParams => ImportTableResult;
    HW_LIST_ADDRESSES / HwListAddresses = "hw.list_addresses", R, Normal, "hw.read",
        HwListAddressesParams => HwListAddressesResult;
    // Channels (§6.10).
    HW_LIST_CHANNELS / HwListChannels = "hw.list_channels", R, Normal, "hw.read",
        HwListChannelsParams => HwListChannelsResult;
}

/// Look up a method by name.
pub fn method_spec(name: &str) -> Option<&'static MethodSpec> {
    METHODS.iter().find(|m| m.name == name)
}

/// ADR-0020: write methods a worker runs inside an Openness transaction when
/// `session.configure.transactions` is true (docs/worker-protocol.md §6.6). Mirrored by
/// `workers/Worker.V21.Handlers/Handlers/EditTransactions.cs`.
pub const TRANSACTIONAL_METHODS: &[&str] = &[
    "tags.create_tag",
    "tags.delete_tag",
    "tags.create_table",
    "tags.rename_table",
    "tags.delete_table",
    "tags.set_tag",
    "tags.rename_tag",
    "tags.create_tags_bulk",
    "tags.delete_tags_bulk",
    "tags.create_constant",
    "tags.delete_constant",
    "blocks.create_from_source",
    "blocks.import_xml",
    "blocks.import_sd",
    "blocks.delete",
    "blocks.rename",
    "udt.delete",
    "db.create_instance",
    "db.set_start_values",
    "hw.set_attributes",
    "hw.create_device",
    "hw.plug_module",
    "hw.move",
    "hw.unplug",
    "hw.delete_device",
    "hw.rename",
    "hw.create_subnet",
    "hw.connect_interface",
    "hw.create_io_system",
    "hw.assign_to_io_system",
    "hw.disconnect_interface",
    "hw.unassign_from_io_system",
    "hw.delete_network",
    "object.set_attributes",
    "object.invoke",
    "lib.create_master_copy",
    "lib.instantiate",
    "tags.set_tags_bulk",
    "tags.import_table",
];

/// ADR-0020: write methods that never run inside a transaction: not allowed there (help topic
/// "Transaction handling": compile, save, create / open / close project; "Import of CAx data": not
/// inside an exclusive access) or they replace the project (snapshots).
pub const NON_TRANSACTIONAL_WRITES: &[&str] = &[
    "plc.compile",
    "hw.compile",
    "hw.import_aml",
    "hw.import_hwd_yaml",
    "session.save",
    "session.create_project",
    "session.retrieve_archive",
    "snapshot.create",
    "snapshot.restore",
];

/// `object.invoke` members (name prefixes) that run without a transaction.
pub const INVOKE_NON_TRANSACTIONAL_PREFIXES: &[&str] = &[
    "Compile",
    "Save",
    "Close",
    "Open",
    "Archive",
    "Retrieve",
    "GoOnline",
    "GoOffline",
    "Download",
    "Upload",
    "ImportCaxData",
    "ExportCaxData",
    "ProjectText",
    "ExportProjectTexts",
    "ImportProjectTexts",
    "Upgrade",
];

/// At most this many characters in a transaction label.
pub const MAX_TRANSACTION_LABEL: usize = 200;

/// Undo description of a transactional call: `tia-mcp: <method> <target> <name>`, where target is
/// the first of the params `path`, `table`, `parent`, `plc`, `device` and name the first of `name`,
/// `file_name`, `method` (strings only). At most [`MAX_TRANSACTION_LABEL`] characters (`…` marks a
/// cut). The worker gives it to `ExclusiveAccess(text)` and `Transaction(project, text)`.
pub fn transaction_label(method: &str, params: &serde_json::Value) -> String {
    let first = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| params.get(*k).and_then(serde_json::Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let mut label = format!("tia-mcp: {method}");
    for part in [
        first(&["path", "table", "parent", "plc", "device"]),
        first(&["name", "file_name", "method"]),
    ]
    .into_iter()
    .flatten()
    {
        label.push(' ');
        label.push_str(&part);
    }
    if label.chars().count() <= MAX_TRANSACTION_LABEL {
        label
    } else {
        let mut cut: String = label.chars().take(MAX_TRANSACTION_LABEL - 1).collect();
        cut.push('…');
        cut
    }
}

/// How a worker with transactions on runs `method` with `params` (ADR-0020).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionUse {
    /// Inside one transaction.
    Transaction,
    /// A write that is not allowed inside a transaction.
    NotTransactional,
    /// Reads and dry runs: nothing to group.
    None,
}

/// See [`TransactionUse`].
pub fn transaction_use(method: &str, params: &serde_json::Value) -> TransactionUse {
    if params.get("dry_run").and_then(serde_json::Value::as_bool) == Some(true) {
        return TransactionUse::None;
    }
    if NON_TRANSACTIONAL_WRITES.contains(&method) {
        return TransactionUse::NotTransactional;
    }
    if method == "object.invoke" {
        let member = params
            .get("method")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if INVOKE_NON_TRANSACTIONAL_PREFIXES
            .iter()
            .any(|p| member.starts_with(p))
        {
            return TransactionUse::NotTransactional;
        }
    }
    if TRANSACTIONAL_METHODS.contains(&method) {
        TransactionUse::Transaction
    } else {
        TransactionUse::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::is_capability_key;

    /// Method column of docs/worker-protocol.md §6, in table order.
    const DOC_METHODS: &[(&str, &str)] = &[
        ("worker.hello", "R"),
        ("worker.shutdown", "R"),
        ("session.configure", "R"),
        ("session.status", "R"),
        ("session.list_running", "R"),
        ("session.launch", "R"),
        ("session.attach", "R"),
        ("session.open_project", "R"),
        ("session.create_project", "W"),
        ("session.save", "W"),
        ("session.close_project", "R"),
        ("session.disconnect", "R"),
        ("project.tree", "R"),
        ("project.list_devices", "R"),
        ("project.list_plc_software", "R"),
        ("project.hash", "R"),
        ("blocks.list", "R"),
        ("blocks.export", "R"),
        ("blocks.get_interface", "R"),
        ("tags.list_tables", "R"),
        ("tags.list_tags", "R"),
        ("tags.create_tag", "W"),
        ("tags.delete_tag", "X"),
        ("udt.list", "R"),
        ("plc.compile", "W"),
        ("snapshot.create", "W"),
        ("snapshot.restore", "X"),
        ("object.describe", "R"),
        ("object.get_attributes", "R"),
        ("object.list_children", "R"),
        // §6.1 (methods already in §6 are not repeated)
        ("tags.create_table", "W"),
        ("tags.rename_table", "W"),
        ("tags.delete_table", "X"),
        ("tags.set_tag", "W"),
        ("tags.rename_tag", "W"),
        ("tags.create_tags_bulk", "W"),
        ("tags.delete_tags_bulk", "X"),
        ("tags.list_constants", "R"),
        ("tags.create_constant", "W"),
        ("tags.delete_constant", "X"),
        ("xref.tag_usages", "R"),
        ("xref.references", "R"),
        ("blocks.create_from_source", "W"),
        ("blocks.import_xml", "W"),
        ("blocks.import_sd", "W"),
        ("blocks.delete", "X"),
        ("blocks.rename", "W"),
        ("udt.export", "R"),
        ("udt.delete", "X"),
        ("db.create_instance", "W"),
        ("db.set_start_values", "W"),
        ("snapshot.list", "R"),
        ("session.retrieve_archive", "W"),
        // §6.2
        ("hw.catalog_search", "R"),
        ("hw.list_devices", "R"),
        ("hw.describe", "R"),
        ("hw.get_attributes", "R"),
        ("hw.set_attributes", "W"),
        ("hw.create_device", "W"),
        ("hw.plug_module", "W"),
        ("hw.move", "W"),
        ("hw.unplug", "X"),
        ("hw.delete_device", "X"),
        ("hw.rename", "W"),
        ("hw.list_subnets", "R"),
        ("hw.create_subnet", "W"),
        ("hw.connect_interface", "W"),
        ("hw.create_io_system", "W"),
        ("hw.assign_to_io_system", "W"),
        ("hw.disconnect_interface", "W"),
        ("hw.unassign_from_io_system", "W"),
        ("hw.delete_network", "X"),
        ("hw.compile", "W"),
        ("hw.export_aml", "R"),
        ("hw.import_aml", "W"),
        ("hw.export_hwd_yaml", "R"),
        ("hw.import_hwd_yaml", "W"),
        ("hw.protect_plc_configuration", "D"),
        // §6.3
        ("online.configuration", "R"),
        ("online.compare", "R"),
        ("online.download", "D"),
        ("online.go_online", "D"),
        ("online.go_offline", "D"),
        ("sim.status", "R"),
        ("sim.start", "D"),
        ("sim.stop", "D"),
        ("sim.read_tags", "R"),
        ("sim.write_tags", "D"),
        // §6.4
        ("object.set_attributes", "W"),
        ("object.invoke", "W"),
        ("lib.list", "R"),
        ("lib.open_global", "R"),
        ("lib.list_types", "R"),
        ("lib.list_master_copies", "R"),
        ("lib.create_master_copy", "W"),
        ("lib.instantiate", "W"),
        // §6.5
        ("ui.show_in_editor", "R"),
        // §6.7
        ("blocks.export_many", "R"),
        // §6.9
        ("tags.set_tags_bulk", "W"),
        ("tags.export_table", "R"),
        ("tags.import_table", "W"),
        ("hw.list_addresses", "R"),
        // §6.10
        ("hw.list_channels", "R"),
    ];

    /// §6.1 timeout rule: block / type / DB writes, bulk, generation, compile and snapshots are
    /// `long`; simple tag operations and every enumeration of project content `normal`.
    #[test]
    fn m2_timeout_classes() {
        let t = |n: &str| method_spec(n).unwrap().timeout;
        for n in [
            BLOCKS_CREATE_FROM_SOURCE,
            BLOCKS_IMPORT_XML,
            BLOCKS_IMPORT_SD,
            BLOCKS_DELETE,
            BLOCKS_RENAME,
            UDT_DELETE,
            DB_CREATE_INSTANCE,
            DB_SET_START_VALUES,
            TAGS_CREATE_TAGS_BULK,
            TAGS_DELETE_TAGS_BULK,
            SESSION_SAVE,
            SNAPSHOT_CREATE,
            SNAPSHOT_RESTORE,
            SESSION_RETRIEVE_ARCHIVE,
        ] {
            assert_eq!(t(n), TimeoutClass::Long, "{n}");
        }
        for n in [
            TAGS_CREATE_TABLE,
            TAGS_RENAME_TABLE,
            TAGS_DELETE_TABLE,
            TAGS_SET_TAG,
            TAGS_RENAME_TAG,
            TAGS_CREATE_CONSTANT,
            TAGS_DELETE_CONSTANT,
        ] {
            assert_eq!(t(n), TimeoutClass::Normal, "{n}");
        }
        // Enumerations of project content are never `fast`: on a real project of ~930 blocks the
        // first list after opening takes 7-10 s (ADR-0019).
        for n in [
            PROJECT_TREE,
            PROJECT_LIST_DEVICES,
            PROJECT_LIST_PLC_SOFTWARE,
            PROJECT_HASH,
            BLOCKS_LIST,
            TAGS_LIST_TABLES,
            TAGS_LIST_TAGS,
            TAGS_LIST_CONSTANTS,
            UDT_LIST,
            OBJECT_LIST_CHILDREN,
            HW_LIST_DEVICES,
        ] {
            assert_eq!(t(n), TimeoutClass::Normal, "{n}");
        }
        // `fast` only for calls whose cost does not grow with the project (snapshot.list reads
        // the snapshot folder, not the project).
        let fast: Vec<&str> = METHODS
            .iter()
            .filter(|m| m.timeout == TimeoutClass::Fast)
            .map(|m| m.name)
            .collect();
        assert_eq!(
            fast,
            [
                WORKER_HELLO,
                WORKER_SHUTDOWN,
                SESSION_CONFIGURE,
                SESSION_STATUS,
                SESSION_LIST_RUNNING,
                SNAPSHOT_LIST
            ]
        );
    }

    #[test]
    fn methods_match_doc_table_exactly() {
        let ours: Vec<(&str, &str)> = METHODS.iter().map(|m| (m.name, m.class.as_str())).collect();
        assert_eq!(ours, DOC_METHODS);
    }

    #[test]
    fn method_capabilities_are_known() {
        for m in METHODS {
            assert!(
                is_capability_key(m.capability),
                "{} has unknown capability {}",
                m.name,
                m.capability
            );
        }
        for f in [
            ExportFormat::Xml,
            ExportFormat::SclSource,
            ExportFormat::SimaticSd,
        ] {
            assert!(is_capability_key(f.capability_key()));
        }
    }

    #[test]
    fn lookup_and_constants() {
        assert_eq!(method_spec(PLC_COMPILE).unwrap().timeout, TimeoutClass::Long);
        assert_eq!(method_spec(WORKER_HELLO).unwrap().timeout, TimeoutClass::Fast);
        assert_eq!(<rpc::TagsDeleteTag as RpcMethod>::NAME, TAGS_DELETE_TAG);
        assert!(method_spec("nope").is_none());
        assert_eq!(TimeoutClass::Long.default_ms(), 1_800_000);
    }

    #[test]
    fn class_and_timeout_serialization() {
        assert_eq!(serde_json::to_string(&SafetyClass::X).unwrap(), r#""X""#);
        assert_eq!(
            serde_json::to_string(&TimeoutClass::Normal).unwrap(),
            r#""normal""#
        );
        let spec = serde_json::to_value(method_spec(TAGS_DELETE_TAG).unwrap()).unwrap();
        assert_eq!(
            spec,
            serde_json::json!({"name":"tags.delete_tag","class":"X","timeout":"normal","capability":"tags.delete"})
        );
    }

    /// Every write method's params accept `dry_run` and default it to false.
    #[test]
    fn write_methods_take_dry_run() {
        struct Check(Vec<String>);
        impl TypeVisitor for Check {
            fn visit<T: JsonSchema>(&mut self) {
                self.0.push(T::schema_name().into_owned());
            }
        }
        for m in METHODS.iter().filter(|m| m.class.is_write()) {
            let schema = match m.name {
                SESSION_CREATE_PROJECT => schemars::schema_for!(CreateProjectParams),
                SESSION_RETRIEVE_ARCHIVE => schemars::schema_for!(RetrieveArchiveParams),
                SESSION_SAVE => schemars::schema_for!(SaveParams),
                TAGS_CREATE_TAG => schemars::schema_for!(CreateTagParams),
                TAGS_DELETE_TAG => schemars::schema_for!(DeleteTagParams),
                PLC_COMPILE => schemars::schema_for!(CompileParams),
                SNAPSHOT_CREATE => schemars::schema_for!(SnapshotCreateParams),
                SNAPSHOT_RESTORE => schemars::schema_for!(SnapshotRestoreParams),
                TAGS_CREATE_TABLE => schemars::schema_for!(CreateTableParams),
                TAGS_RENAME_TABLE => schemars::schema_for!(RenameTableParams),
                TAGS_DELETE_TABLE => schemars::schema_for!(DeleteTableParams),
                TAGS_SET_TAG => schemars::schema_for!(SetTagParams),
                TAGS_RENAME_TAG => schemars::schema_for!(RenameTagParams),
                TAGS_CREATE_TAGS_BULK => schemars::schema_for!(CreateTagsBulkParams),
                TAGS_DELETE_TAGS_BULK => schemars::schema_for!(DeleteTagsBulkParams),
                TAGS_SET_TAGS_BULK => schemars::schema_for!(SetTagsBulkParams),
                TAGS_IMPORT_TABLE => schemars::schema_for!(ImportTableParams),
                TAGS_CREATE_CONSTANT => schemars::schema_for!(CreateConstantParams),
                TAGS_DELETE_CONSTANT => schemars::schema_for!(DeleteConstantParams),
                BLOCKS_CREATE_FROM_SOURCE => schemars::schema_for!(CreateFromSourceParams),
                BLOCKS_IMPORT_XML => schemars::schema_for!(ImportXmlParams),
                BLOCKS_IMPORT_SD => schemars::schema_for!(ImportSdParams),
                BLOCKS_DELETE | UDT_DELETE => schemars::schema_for!(DeletePathParams),
                BLOCKS_RENAME => schemars::schema_for!(RenameBlockParams),
                DB_CREATE_INSTANCE => schemars::schema_for!(CreateInstanceParams),
                DB_SET_START_VALUES => schemars::schema_for!(SetStartValuesParams),
                HW_SET_ATTRIBUTES => schemars::schema_for!(HwSetAttributesParams),
                HW_CREATE_DEVICE => schemars::schema_for!(HwCreateDeviceParams),
                HW_PLUG_MODULE => schemars::schema_for!(HwPlugModuleParams),
                HW_MOVE => schemars::schema_for!(HwMoveParams),
                HW_UNPLUG | HW_DELETE_DEVICE | HW_DELETE_NETWORK => schemars::schema_for!(DeletePathParams),
                HW_RENAME => schemars::schema_for!(HwRenameParams),
                HW_CREATE_SUBNET => schemars::schema_for!(HwCreateSubnetParams),
                HW_CONNECT_INTERFACE => schemars::schema_for!(HwConnectParams),
                HW_CREATE_IO_SYSTEM => schemars::schema_for!(HwCreateIoSystemParams),
                HW_ASSIGN_TO_IO_SYSTEM => schemars::schema_for!(HwAssignIoSystemParams),
                HW_DISCONNECT_INTERFACE | HW_UNASSIGN_FROM_IO_SYSTEM => {
                    schemars::schema_for!(HwInterfaceWriteParams)
                }
                HW_COMPILE => schemars::schema_for!(CompileParams),
                HW_IMPORT_AML => schemars::schema_for!(HwImportAmlParams),
                HW_IMPORT_HWD_YAML => schemars::schema_for!(HwImportFileParams),
                HW_PROTECT_PLC_CONFIGURATION => schemars::schema_for!(HwProtectPlcConfigParams),
                ONLINE_DOWNLOAD => schemars::schema_for!(OnlineDownloadParams),
                ONLINE_GO_ONLINE => schemars::schema_for!(OnlineGoOnlineParams),
                ONLINE_GO_OFFLINE => schemars::schema_for!(OnlineGoOfflineParams),
                SIM_START => schemars::schema_for!(SimStartParams),
                SIM_STOP => schemars::schema_for!(SimStopParams),
                SIM_WRITE_TAGS => schemars::schema_for!(SimWriteTagsParams),
                OBJECT_SET_ATTRIBUTES => schemars::schema_for!(SetAttributesParams),
                OBJECT_INVOKE => schemars::schema_for!(InvokeParams),
                LIB_CREATE_MASTER_COPY => schemars::schema_for!(LibCreateMasterCopyParams),
                LIB_INSTANTIATE => schemars::schema_for!(LibInstantiateParams),
                other => panic!("write method {other} not covered"),
            };
            let v = serde_json::to_value(&schema).unwrap();
            assert_eq!(v["properties"]["dry_run"]["type"], "boolean", "{}", m.name);
            assert_eq!(v["properties"]["dry_run"]["default"], false, "{}", m.name);
        }
        let mut c = Check(Vec::new());
        visit_method_types(&mut c);
        assert_eq!(c.0.len(), METHODS.len() * 2);
    }

    /// ADR-0020: every W/X method is either transactional or listed as not allowed in a transaction.
    #[test]
    fn every_project_write_has_a_transaction_policy() {
        for m in METHODS {
            if !matches!(m.class, SafetyClass::W | SafetyClass::X) {
                assert!(
                    !TRANSACTIONAL_METHODS.contains(&m.name),
                    "{} is not a write",
                    m.name
                );
                continue;
            }
            let t = TRANSACTIONAL_METHODS.contains(&m.name);
            let n = NON_TRANSACTIONAL_WRITES.contains(&m.name);
            assert!(t ^ n, "{}: transactional={t} non_transactional={n}", m.name);
        }
        for name in TRANSACTIONAL_METHODS.iter().chain(NON_TRANSACTIONAL_WRITES) {
            assert!(method_spec(name).is_some(), "{name} is not a method");
        }
    }

    #[test]
    fn transaction_use_and_labels() {
        use serde_json::json;
        assert_eq!(
            transaction_use("tags.create_tag", &json!({"table": "P/T", "name": "x"})),
            TransactionUse::Transaction
        );
        assert_eq!(
            transaction_use(
                "tags.create_tag",
                &json!({"table": "P/T", "name": "x", "dry_run": true})
            ),
            TransactionUse::None
        );
        assert_eq!(
            transaction_use("plc.compile", &json!({"path": "P"})),
            TransactionUse::NotTransactional
        );
        assert_eq!(
            transaction_use("object.invoke", &json!({"path": "P", "method": "Compile"})),
            TransactionUse::NotTransactional
        );
        assert_eq!(
            transaction_use("object.invoke", &json!({"path": "P", "method": "SetAttribute"})),
            TransactionUse::Transaction
        );
        assert_eq!(transaction_use("blocks.list", &json!({})), TransactionUse::None);
        assert_eq!(
            transaction_label("tags.create_tag", &json!({"table": "PLC_1/T", "name": "Motor"})),
            "tia-mcp: tags.create_tag PLC_1/T Motor"
        );
        assert_eq!(
            transaction_label("blocks.delete", &json!({"path": "PLC_1/Program blocks/FC1"})),
            "tia-mcp: blocks.delete PLC_1/Program blocks/FC1"
        );
        assert_eq!(transaction_label("hw.compile", &json!({})), "tia-mcp: hw.compile");
        let long = transaction_label("blocks.delete", &json!({"path": "x".repeat(500)}));
        assert_eq!(long.chars().count(), MAX_TRANSACTION_LABEL);
        assert!(long.ends_with('…'));
    }
}
