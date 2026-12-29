//! T1: serde round trips for every method's params / result, `deny_unknown_fields` on every params
//! type, and full request / response lines built from the typed registry.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tia_protocol::methods::{self, RpcMethod, rpc};
use tia_protocol::*;

/// Typed round trip: JSON → T → JSON must be identical (samples use only non-default fields
/// or explicit values so that the comparison is exact).
fn round_trip<T: Serialize + DeserializeOwned>(sample: &Value) {
    let typed: T = serde_json::from_value(sample.clone())
        .unwrap_or_else(|e| panic!("{} rejected sample {sample}: {e}", std::any::type_name::<T>()));
    let back = serde_json::to_value(&typed).unwrap();
    assert_eq!(&back, sample, "{} did not round-trip", std::any::type_name::<T>());
}

fn rejects_unknown_param<T: DeserializeOwned>(sample: &Value) {
    let mut v = sample.clone();
    v.as_object_mut().unwrap().insert("bogus_field".into(), json!(1));
    assert!(
        serde_json::from_value::<T>(v).is_err(),
        "{} accepted an unknown field",
        std::any::type_name::<T>()
    );
}

/// Checks one method: params/result round trip, unknown params rejected, request/response lines.
fn check<M: RpcMethod>(params: Value, result: Value) {
    round_trip::<M::Params>(&params);
    rejects_unknown_param::<M::Params>(&params);
    round_trip::<M::Result>(&result);

    let req = Request {
        jsonrpc: JsonRpcVersion,
        id: 42,
        method: M::NAME.into(),
        params: params.clone(),
    };
    let line = encode_line(&req).unwrap();
    let WorkerInbound::Request(back) = classify_supervisor_line(&line).unwrap() else {
        panic!("not a request")
    };
    assert_eq!(back, req);
    back.params_as::<M::Params>().unwrap();

    let resp = Response::ok(42, result.clone());
    let line = encode_line(&resp).unwrap();
    let Incoming::Response(back) = classify_worker_line(&line).unwrap() else {
        panic!("not a response")
    };
    let typed: M::Result = serde_json::from_value(back.into_result().unwrap()).unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), result);
    assert!(method_spec(M::NAME).is_some(), "{} not in METHODS", M::NAME);
}

const BLOCK: &str = "Plc_1/Program blocks/FB_Motor";
const TABLE: &str = "Plc_1/PLC tags/Default tag table";

#[test]
fn worker_methods() {
    check::<rpc::WorkerHello>(
        json!({"protocol_version": PROTOCOL_VERSION, "client": "tia-mcp/0.1.0"}),
        json!({"protocol_version":1,"worker":"Worker.V21","worker_version":"0.1.0","tia_version":"V21",
               "tia_build":"21.0.0.0","pid":1234,
               "capabilities":{"block.export.xml":{"status":"supported"},
                               "hw.hwd_yaml":{"status":"unsupported","reason":"needs V21.1"}}}),
    );
    check::<rpc::WorkerShutdown>(json!({}), json!({}));
    check::<rpc::WorkerShutdown>(json!({}), json!({"closed":"clean","tia_pid":4321}));
    // ADR-0027: keep a launched TIA Portal with unsaved changes running.
    check::<rpc::WorkerShutdown>(
        json!({"keep_unsaved": true}),
        json!({"closed":"kept_open","tia_pid":4321}),
    );
    // ADR-0027 amendment 2026-12-10: a launched TIA Portal WITH user interface is always left running.
    check::<rpc::WorkerShutdown>(
        json!({"keep_unsaved": true, "keep_ui": true}),
        json!({"closed":"kept_open","tia_pid":4321,"unsaved_changes":true}),
    );
    check::<rpc::WorkerShutdown>(
        json!({"keep_unsaved": true, "keep_ui": true}),
        json!({"closed":"kept_open","tia_pid":4321}),
    );
    assert_eq!(
        serde_json::to_value(ShutdownParams {
            keep_unsaved: true,
            keep_ui: true
        })
        .unwrap(),
        json!({"keep_unsaved": true, "keep_ui": true})
    );
    assert_eq!(tia_protocol::FEATURE_SHUTDOWN_KEEP_UI, "shutdown_keep_ui");
    assert!(serde_json::from_value::<ShutdownParams>(json!({"keep": true})).is_err());
    assert_eq!(
        serde_json::to_value(ShutdownParams::default()).unwrap(),
        json!({}),
        "the default stays `{{}}` for older workers"
    );
}

#[test]
fn hello_doc_example_with_null_build() {
    let v = json!({"protocol_version":1,"worker":"tia-fake-worker","worker_version":"0.1.0","tia_version":"V21",
                   "tia_build":null,"pid":1,"capabilities":{}});
    let h: HelloResult = serde_json::from_value(v).unwrap();
    assert_eq!(h.tia_build, None);
}

#[test]
fn session_methods() {
    let status = json!({"connected":true,"mode":"launched","tia_pid":4321,"ui":false,
                        "project":{"name":"P1","path":"C:/p/P1.ap21","modified":false}});
    check::<rpc::SessionConfigure>(
        json!({"export_dir":"C:/tmp/exports","timeouts":{"default_ms":120000,"long_ms":1800000}}),
        json!({}),
    );
    check::<rpc::SessionStatusMethod>(json!({}), status.clone());
    check::<rpc::SessionStatusMethod>(json!({}), json!({"connected":false,"mode":"none"}));
    check::<rpc::SessionListRunning>(
        json!({}),
        json!({"processes":[{"pid":1,"project_path":"C:/p/P1.ap21","mode":"ui"},{"pid":2,"mode":"headless"}]}),
    );
    check::<rpc::SessionLaunch>(json!({"ui":true}), status.clone());
    check::<rpc::SessionAttach>(
        json!({"pid":4321}),
        json!({"connected":true,"mode":"attached","tia_pid":4321}),
    );
    check::<rpc::SessionAttach>(
        json!({"timeout_s":30}),
        json!({"connected":true,"mode":"attached","tia_pid":4321}),
    );
    check::<rpc::SessionOpenProject>(json!({"path":"C:/p/P1.ap21"}), status.clone());
    check::<rpc::SessionCreateProject>(json!({"dir":"C:/p","name":"P2","dry_run":true}), status);
    check::<rpc::SessionRetrieveArchive>(
        json!({"archive":"C:/a/P1.zap19","target_dir":"C:/p/P1","upgrade":true,"dry_run":false}),
        json!({"connected":true,"mode":"launched","project":{"name":"P1","path":"C:/p/P1/P1.ap21","modified":false},
               "retrieved_from":"C:/a/P1.zap19","upgraded":true,"source_version":"V19"}),
    );
    let p: RetrieveArchiveParams =
        serde_json::from_value(json!({"archive":"C:/a/P.zap21","target_dir":"C:/p"})).unwrap();
    assert!(!p.upgrade && !p.dry_run);
    check::<rpc::SessionSave>(json!({"dry_run":false}), json!({"changed":true}));
    check::<rpc::SessionCloseProject>(json!({}), json!({}));
    check::<rpc::SessionDisconnect>(json!({}), json!({}));
    check::<rpc::SessionDisconnect>(json!({}), json!({"closed":"clean","tia_pid":4321}));
    check::<rpc::SessionDisconnect>(json!({}), json!({"closed":"forced","tia_pid":4321}));
    check::<rpc::SessionDisconnect>(json!({}), json!({"closed":"detached","tia_pid":4321}));
}

#[test]
fn project_methods() {
    check::<rpc::ProjectTree>(
        json!({"root":"Plc_1","depth":3,"cursor":"c10000000000000002","limit":10}),
        json!({"nodes":[{"path":"Plc_1/Program blocks","kind":"PlcBlockSystemGroup","name":"Program blocks",
                         "has_children":true}],"next_cursor":"c1000000000000000a"}),
    );
    check::<rpc::ProjectListDevices>(
        json!({}),
        json!({"devices":[{"path":"Devices/PLC_1","name":"PLC_1","type_identifier":"OrderNumber:6ES7 1","order_number":"6ES7 1"},
                          {"path":"Devices/HMI_1","name":"HMI_1"}]}),
    );
    check::<rpc::ProjectListPlcSoftware>(
        json!({}),
        json!({"plcs":[{"name":"Plc_1","device_path":"Devices/PLC_1"}]}),
    );
    check::<rpc::ProjectHash>(json!({}), json!({"hash":"ab12"}));
}

#[test]
fn block_methods() {
    check::<rpc::BlocksList>(
        json!({"plc":"Plc_1","group":"Plc_1/Program blocks/Motors","cursor":"c10000000000000000","limit":5}),
        json!({"blocks":[
            {"path":BLOCK,"name":"FB_Motor","kind":"FB","number":1,"language":"SCL","consistent":true},
            {"path":"Plc_1/Program blocks/Main","name":"Main","kind":"OB","number":1,"language":"LAD"},
            {"path":"Plc_1/Program blocks/DB1","name":"DB1","kind":"GlobalDB","number":1,"language":"DB"},
            {"path":"Plc_1/Program blocks/IDB","name":"IDB","kind":"InstanceDB","number":2,"language":"DB"},
            {"path":"Plc_1/Program blocks/ADB","name":"ADB","kind":"ArrayDB","number":3,"language":"DB"},
            {"path":"Plc_1/Program blocks/FC1","name":"FC1","kind":"FC","number":1,"language":"FBD"}]}),
    );
    for format in ["xml", "scl_source", "simatic_sd"] {
        check::<rpc::BlocksExport>(
            json!({"path":BLOCK,"format":format}),
            json!({"export_id":"0123456789abcdef-1","path":"C:/tmp/exports/FB_Motor.xml","bytes":123,
                   "sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                   "media_type":"application/xml"}),
        );
    }
    check::<rpc::BlocksGetInterface>(
        json!({"path":BLOCK}),
        json!({"sections":[{"name":"Input","members":[
            {"name":"Start","datatype":"Bool","start_value":"false","comment":"start cmd","retain":false},
            {"name":"Speed","datatype":"Real"}]}]}),
    );
    check::<rpc::PlcCompile>(
        json!({"path":"Plc_1","dry_run":false}),
        json!({"state":"warning","errors":0,"warnings":1,"messages":[
            {"path":BLOCK,"severity":"warning","description":"unused","line":12},
            {"path":"Plc_1","severity":"info","description":"done"}]}),
    );
}

#[test]
fn tag_and_udt_methods() {
    check::<rpc::TagsListTables>(
        json!({"plc":"Plc_1"}),
        json!({"tables":[{"path":TABLE,"name":"Default tag table","tag_count":3}]}),
    );
    check::<rpc::TagsListTags>(
        json!({"table":TABLE,"limit":2}),
        json!({"tags":[{"name":"Start","datatype":"Bool","address":"%I0.0","comment":"c"},
                       {"name":"Stop","datatype":"Bool","address":"%I0.1"}],"next_cursor":"c10000000000000002"}),
    );
    check::<rpc::TagsCreateTag>(
        json!({"table":TABLE,"name":"Run","datatype":"Bool","address":"%Q0.0","comment":"x","dry_run":true}),
        json!({"changed":false,"tag":{"name":"Run","datatype":"Bool","address":"%Q0.0","comment":"x"}}),
    );
    check::<rpc::TagsDeleteTag>(
        json!({"table":TABLE,"name":"Run","dry_run":false}),
        json!({"changed":true}),
    );
    check::<rpc::UdtList>(
        json!({"plc":"Plc_1"}),
        json!({"udts":[{"path":"Plc_1/PLC data types/UDT_Motor","name":"UDT_Motor"}]}),
    );
}

#[test]
fn snapshot_and_object_methods() {
    check::<rpc::SnapshotCreate>(
        json!({"label":"before","dry_run":false}),
        json!({"snapshot_id":"s1","hash":"h1"}),
    );
    check::<rpc::SnapshotRestore>(json!({"snapshot_id":"s1","dry_run":false}), json!({"hash":"h1"}));
    check::<rpc::ObjectDescribe>(
        json!({"path":"Devices/PLC_1"}),
        json!({"type":"Siemens.Engineering.HW.Device","attributes":[{"name":"Name","type":"String","access":"readwrite"},
               {"name":"TypeIdentifier","type":"String","access":"read"},{"name":"Secret","type":"String","access":"write"}],
               "children":[{"name":"DeviceItems","kind":"DeviceItemComposition"}],"services":["SoftwareContainer"],
               "methods":[{"name":"Delete","parameters":[],"return_type":"Void"},
                          {"name":"GetAttribute","parameters":[{"name":"name","type":"String"}],"return_type":"Object"}]}),
    );
    check::<rpc::ObjectGetAttributes>(
        json!({"path":"Devices/PLC_1","names":["Name","Count"]}),
        json!({"values":{"Count":3,"Name":"PLC_1","Nested":{"a":[1,null]}}}),
    );
    check::<rpc::ObjectListChildren>(
        json!({"path":"Devices/PLC_1","composition":"DeviceItems"}),
        json!({"children":[{"path":"Devices/PLC_1/Rail_0","name":"Rail_0","type":"DeviceItem"}]}),
    );
}

#[test]
fn m2_tag_methods() {
    let tag = json!({"name":"Run","datatype":"Bool","address":"%Q0.0","comment":"x","retain":true,
                     "accessible":true,"visible":false,"writable":true});
    check::<rpc::TagsCreateTable>(
        json!({"plc":"Plc_1","name":"T_Table","group":"Plc_1/PLC tags","dry_run":true}),
        json!({"changed":true,"table":"Plc_1/PLC tags/T_Table"}),
    );
    check::<rpc::TagsRenameTable>(
        json!({"table":"Plc_1/PLC tags/T_Table","new_name":"T_Table2","dry_run":false}),
        json!({"changed":true,"table":"Plc_1/PLC tags/T_Table2"}),
    );
    check::<rpc::TagsDeleteTable>(
        json!({"table":"Plc_1/PLC tags/T_Table2","dry_run":false}),
        json!({"changed":true}),
    );
    check::<rpc::TagsSetTag>(
        json!({"table":TABLE,"name":"Run","datatype":"Bool","address":"%Q0.0","comment":"x","retain":true,
               "accessible":true,"visible":false,"writable":true,"dry_run":false}),
        json!({"changed":true,"tag":tag}),
    );
    check::<rpc::TagsRenameTag>(
        json!({"table":TABLE,"name":"Run","new_name":"Run2","dry_run":true}),
        json!({"changed":true,"tag":{"name":"Run2","datatype":"Bool","address":"%Q0.0"}}),
    );
    check::<rpc::TagsCreateTagsBulk>(
        json!({"table":TABLE,"tags":[{"name":"A","datatype":"Int","address":"%MW2","comment":"a"},
                                     {"name":"B","datatype":"Bool"}],"dry_run":false}),
        json!({"changed":false,"created":[],"errors":[{"name":"B","code":"ALREADY_EXISTS","message":"exists"}]}),
    );
    check::<rpc::TagsDeleteTagsBulk>(
        json!({"table":TABLE,"names":["A","B"],"dry_run":false}),
        json!({"changed":true,"deleted":["A","B"]}),
    );
    check::<rpc::TagsListConstants>(
        json!({"table":TABLE}),
        json!({"constants":[{"name":"MAX","datatype":"Int","value":"10","comment":"c"},
                            {"name":"MIN","datatype":"Int","value":"0"}]}),
    );
    check::<rpc::TagsCreateConstant>(
        json!({"table":TABLE,"name":"MAX","datatype":"Int","value":"10","comment":"c","dry_run":false}),
        json!({"changed":true}),
    );
    check::<rpc::TagsDeleteConstant>(
        json!({"table":TABLE,"name":"MAX","dry_run":true}),
        json!({"changed":true}),
    );
    check::<rpc::XrefTagUsages>(
        json!({"table":TABLE,"name":"Start"}),
        json!({"usages":[{"path":BLOCK,"location":"Row 3"},{"path":"Plc_1/Program blocks/FC1"}],
               "source":"openness_xref"}),
    );
    check::<rpc::XrefTagUsages>(
        json!({"table":TABLE,"name":"Start"}),
        json!({"usages":[],"source":"unavailable"}),
    );
    // ADR-0028: TIA's cross-references of a block / UDT / tag, members as their own items.
    check::<rpc::XrefReferences>(
        json!({"plc":"Plc_1","kind":"block","name":"DB_Motor1","member":"Running","max_items":100}),
        json!({"source":"openness_xref","path":"Plc_1/Program blocks/DB_Motor1","block_kind":"InstanceDB",
               "instance_of":"FB_Motor","items":[{"member":"Running","name":"T_Use","tia_path":"PLC_1\\Program blocks",
               "location":"NW1","access":"read","reference_type":"used_by"}],"total":1,"truncated":false}),
    );
    check::<rpc::XrefReferences>(
        json!({"plc":"Plc_1","kind":"tag","name":"Start","table":TABLE}),
        json!({"source":"unavailable","path":"Plc_1/PLC tags/Default tag table/Start","items":[],"total":0,
               "truncated":false}),
    );
}

#[test]
fn m2_block_udt_db_snapshot_methods() {
    check::<rpc::BlocksCreateFromSource>(
        json!({"plc":"Plc_1","group":"Plc_1/Program blocks/Motors","file_name":"T.scl",
               "source_text":"FUNCTION \"T\" : Void\nBEGIN\nEND_FUNCTION\n","overwrite":true,"dry_run":false}),
        json!({"changed":true,"generated":["Plc_1/Program blocks/Motors/T"],
               "compile":{"state":"success","errors":0,"warnings":0,"messages":[]}}),
    );
    check::<rpc::BlocksImportXml>(
        json!({"plc":"Plc_1","export_id":"0123456789abcdef-1","overwrite":false,"dry_run":false}),
        json!({"changed":true,"imported":[BLOCK]}),
    );
    check::<rpc::BlocksImportXml>(
        json!({"plc":"Plc_1","group":"Plc_1/Program blocks","path":"C:/tmp/exports/x.xml","overwrite":true,
               "dry_run":true}),
        json!({"changed":true,"imported":[]}),
    );
    check::<rpc::BlocksImportSd>(
        json!({"plc":"Plc_1","group":"Plc_1/Program blocks","name":"T_Lad",
               "document":"FUNCTION \"T_Lad\" : Void\nEND_FUNCTION\n","resources":"x","overwrite":false,
               "dry_run":false}),
        json!({"changed":true,"imported":["Plc_1/Program blocks/T_Lad"],
               "compile":{"state":"success","errors":0,"warnings":0,"messages":[]},
               "messages":["Import finished."]}),
    );
    check::<rpc::BlocksImportSd>(
        json!({"plc":"Plc_1","name":"T_Lad","document":"x","overwrite":true,"dry_run":true}),
        json!({"changed":true,"imported":[]}),
    );
    check::<rpc::BlocksDelete>(json!({"path":BLOCK,"dry_run":false}), json!({"changed":true}));
    check::<rpc::BlocksRename>(
        json!({"path":BLOCK,"new_name":"FB_Motor2","dry_run":false}),
        json!({"changed":true,"path":"Plc_1/Program blocks/FB_Motor2"}),
    );
    for format in ["xml", "scl_source"] {
        check::<rpc::UdtExport>(
            json!({"path":"Plc_1/PLC data types/UDT_Motor","format":format}),
            json!({"export_id":"0123456789abcdef-2","path":"C:/tmp/exports/UDT_Motor.xml","bytes":12,
                   "sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                   "media_type":"application/xml"}),
        );
    }
    assert!(
        serde_json::from_value::<UdtExportParams>(
            json!({"path":"Plc_1/PLC data types/U","format":"simatic_sd"})
        )
        .is_err()
    );
    check::<rpc::UdtDelete>(
        json!({"path":"Plc_1/PLC data types/UDT_Motor","dry_run":true}),
        json!({"changed":true}),
    );
    check::<rpc::DbCreateInstance>(
        json!({"plc":"Plc_1","group":"Plc_1/Program blocks","name":"T_DB","fb":BLOCK,"dry_run":false}),
        json!({"changed":true,"path":"Plc_1/Program blocks/T_DB"}),
    );
    check::<rpc::DbSetStartValues>(
        json!({"path":"Plc_1/Program blocks/T_DB","values":{"Start":"TRUE","s.x":"1"},"dry_run":false}),
        json!({"changed":true,"applied":["Start","s.x"]}),
    );
    check::<rpc::SnapshotList>(
        json!({}),
        json!({"snapshots":[{"snapshot_id":"s1","label":"before","hash":"h1","created_at":"2026-12-08T10:00:00Z"}]}),
    );
}

#[test]
fn m2_flags_default_to_false() {
    let p: CreateFromSourceParams =
        serde_json::from_value(json!({"plc":"P","file_name":"a.scl","source_text":""})).unwrap();
    assert!(!p.overwrite && !p.dry_run && p.group.is_none());
    let p: ImportXmlParams = serde_json::from_value(json!({"plc":"P","export_id":"x-1"})).unwrap();
    assert!(!p.overwrite && !p.dry_run);
    let p: ImportSdParams = serde_json::from_value(json!({"plc":"P","name":"n","document":"d"})).unwrap();
    assert!(!p.overwrite && !p.dry_run && p.resources.is_none() && p.group.is_none());
    let p: SetTagParams = serde_json::from_value(json!({"table":TABLE,"name":"x"})).unwrap();
    assert!(!p.dry_run && p.datatype.is_none() && p.retain.is_none());
    let p: DeletePathParams = serde_json::from_value(json!({"path":BLOCK})).unwrap();
    assert!(!p.dry_run);
    // A bulk tag rejects unknown fields too.
    assert!(
        serde_json::from_value::<CreateTagsBulkParams>(
            json!({"table":TABLE,"tags":[{"name":"A","datatype":"Int","bogus":1}]})
        )
        .is_err()
    );
}

#[test]
fn dry_run_defaults_to_false() {
    let p: DeleteTagParams = serde_json::from_value(json!({"table":TABLE,"name":"x"})).unwrap();
    assert!(!p.dry_run);
    let p: SaveParams = serde_json::from_value(json!({})).unwrap();
    assert!(!p.dry_run);
    let p: CompileParams = serde_json::from_value(json!({"path":"Plc_1"})).unwrap();
    assert!(!p.dry_run);
}

#[test]
fn invalid_params_rejected() {
    // Bad path (empty segment), bad enum value, wrong type, missing required field.
    assert!(serde_json::from_value::<PathParams>(json!({"path":"Plc_1//x"})).is_err());
    assert!(serde_json::from_value::<BlockExportParams>(json!({"path":BLOCK,"format":"pdf"})).is_err());
    assert!(serde_json::from_value::<AttachParams>(json!({"pid":"12"})).is_err());
    assert!(serde_json::from_value::<HelloParams>(json!({"protocol_version":1})).is_err());
    assert!(serde_json::from_value::<EmptyParams>(json!({"x":1})).is_err());
}

#[test]
fn every_method_has_a_check() {
    // Guards the tests above against METHODS growing silently.
    assert_eq!(methods::METHODS.len(), 103);
}

#[test]
fn error_response_for_unknown_method_round_trips() {
    let resp = Response::error(Some(5), RpcError::method_not_found("blocks.nope"));
    let line = encode_line(&resp).unwrap();
    let Incoming::Response(back) = classify_worker_line(&line).unwrap() else {
        panic!()
    };
    assert_eq!(back, resp);
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["error"]["code"], -32601);
    assert_eq!(v["error"]["data"]["tia_code"], "INTERNAL");
}

#[test]
fn export_id_format() {
    let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    assert_eq!(ExportRef::make_export_id(sha, 7), "0123456789abcdef-7");
}

#[test]
fn node_kinds_closed_vocabulary() {
    // Pinned: docs/worker-protocol.md §4 node kind vocabulary (order and spelling).
    let expected = [
        "Project",
        "DevicesFolder",
        "Device",
        "DeviceItem",
        "PlcSoftware",
        "PlcBlockSystemGroup",
        "PlcBlockUserGroup",
        "OB",
        "FB",
        "FC",
        "GlobalDB",
        "InstanceDB",
        "ArrayDB",
        "PlcTagTableSystemGroup",
        "PlcTagTableUserGroup",
        "PlcTagTable",
        "PlcTag",
        "PlcTypeSystemGroup",
        "PlcTypeUserGroup",
        "PlcType",
        "ExternalSourceGroup",
        "ExternalSource",
        "TechnologyObject",
        "Subnet",
        "IoSystem",
        "Object",
    ];
    assert_eq!(NODE_KINDS, expected);
    let unique: std::collections::BTreeSet<_> = NODE_KINDS.iter().collect();
    assert_eq!(unique.len(), NODE_KINDS.len(), "duplicate node kind");
    // Every block kind is a node kind.
    for k in ["OB", "FB", "FC", "GlobalDB", "InstanceDB", "ArrayDB"] {
        let bk: BlockKind = serde_json::from_value(json!(k)).unwrap();
        assert!(is_node_kind(serde_json::to_value(bk).unwrap().as_str().unwrap()));
    }
    // Runtime / composition type names never are.
    for k in ["DeviceImpl", "DeviceComposition", "PlcBlock", "PlcBlockGroup", ""] {
        assert!(!is_node_kind(k), "{k}");
    }
}

#[test]
fn archive_major_version_from_extension() {
    assert_eq!(archive_major_version("C:/a/P.zap19"), Some(19));
    assert_eq!(archive_major_version(r"C:\a.b\P.ZAP21"), Some(21));
    assert_eq!(archive_major_version("P.zap"), None);
    assert_eq!(archive_major_version("P.zapx1"), None);
    assert_eq!(archive_major_version("P.ap21"), None);
    assert_eq!(archive_major_version(r"C:\a.zap19\P"), None);
    assert_eq!(archive_major_version("noext"), None);
}

const PLC_DEV: &str = "Devices/PLC_1";
const PN_IF: &str = "Devices/PLC_1/PLC_1/PROFINET interface_1";

#[test]
fn m3_hw_methods_round_trip() {
    let item = json!({"path":"Devices/PLC_1/PLC_1","name":"PLC_1","position":1,
        "type_identifier":"OrderNumber:6ES7 511-1AK02-0AB0/V2.9","order_number":"6ES7 511-1AK02-0AB0",
        "firmware_version":"V2.9","classification":"CPU","built_in":false,"network_interface":false});
    let iface = json!({"path":PN_IF,"name":"PROFINET interface_1","position":32768,"built_in":true,"network_interface":true});
    check::<rpc::HwCatalogSearch>(
        json!({"filter":"6ES7 511-1AK","compatible_with":"OrderNumber:x","limit":5}),
        json!({"entries":[{"type_identifier":"OrderNumber:6ES7 511-1AK02-0AB0/V2.9","article_number":"6ES7 511-1AK02-0AB0",
               "type_name":"CPU 1511-1 PN","version":"V2.9","description":"d","catalog_path":"Controller/x"}],
               "total":17,"truncated":true}),
    );
    check::<rpc::HwListDevices>(
        json!({"device":PLC_DEV}),
        json!({"devices":[{"path":PLC_DEV,"name":"PLC_1","type_identifier":"System:Device.S71500",
               "items":[item.clone(), iface.clone()]}],"truncated":false}),
    );
    check::<rpc::HwDescribe>(
        json!({"path":PN_IF}),
        json!({"path":PN_IF,"kind":"DeviceItem","name":"PROFINET interface_1","item":iface.clone(),
               "children":[],"plug_locations":[{"position":2,"label":"2"}],
               "interface":{"nodes":[{"name":"E1","node_type":"Ethernet","subnet":"Networks/PN_1",
                 "address":"192.168.0.1","subnet_mask":"255.255.255.0","pn_device_name":"plc_1"}],
                 "io_controllers":[{"io_system":"Networks/PN_1/IO_1"}],"io_connectors":[]}}),
    );
    check::<rpc::HwDescribe>(
        json!({"path":"Networks/PN_1"}),
        json!({"path":"Networks/PN_1","kind":"Subnet","name":"PN_1","children":[],"plug_locations":[],
               "subnet":{"path":"Networks/PN_1","name":"PN_1","type_identifier":"System:Subnet.Ethernet",
                 "net_type":"Ethernet","nodes":[{"interface":PN_IF,"node":"E1","address":"192.168.0.1"}],
                 "io_systems":[{"path":"Networks/PN_1/IO_1","name":"IO_1","number":100,"controller":PN_IF,"devices":[]}]}}),
    );
    check::<rpc::HwGetAttributes>(
        json!({"path":PN_IF,"scope":"node","index":0,"names":["Address"]}),
        json!({"values":{"Address":"192.168.0.1"}}),
    );
    check::<rpc::HwSetAttributes>(
        json!({"path":PN_IF,"scope":"node","index":0,
               "values":[{"name":"PnDeviceNameAutoGeneration","value":false},{"name":"PnDeviceName","value":"plc-1"}],
               "dry_run":false}),
        json!({"changed":true,"applied":["PnDeviceNameAutoGeneration","PnDeviceName"],
               "readback":{"PnDeviceName":"plc-1","PnDeviceNameAutoGeneration":false}}),
    );
    check::<rpc::HwCreateDevice>(
        json!({"type_identifier":"OrderNumber:6ES7 511-1AK02-0AB0/V2.9","name":"PLC_1","item_name":"CPU","empty":false,"dry_run":false}),
        json!({"changed":true,"path":PLC_DEV,"device":{"path":PLC_DEV,"name":"PLC_1","items":[item]}}),
    );
    check::<rpc::HwPlugModule>(
        json!({"parent":"Devices/ET_1/Rack_0","type_identifier":"OrderNumber:x","name":"DI_1","position":1,"dry_run":true}),
        json!({"changed":true,"path":"Devices/ET_1/Rack_0/DI_1"}),
    );
    check::<rpc::HwMove>(
        json!({"path":"Devices/ET_1/Rack_0/DI_1","parent":"Devices/ET_1/Rack_0","position":3,"dry_run":false}),
        json!({"changed":true,"path":"Devices/ET_1/Rack_0/DI_1"}),
    );
    check::<rpc::HwUnplug>(
        json!({"path":"Devices/ET_1/Rack_0/DI_1","dry_run":false}),
        json!({"changed":true}),
    );
    check::<rpc::HwDeleteDevice>(
        json!({"path":"Devices/ET_1","dry_run":true}),
        json!({"changed":true}),
    );
    check::<rpc::HwRename>(
        json!({"path":PLC_DEV,"new_name":"PLC_2","dry_run":false}),
        json!({"changed":true,"path":"Devices/PLC_2"}),
    );
    check::<rpc::HwListSubnets>(json!({}), json!({"subnets":[]}));
    check::<rpc::HwCreateSubnet>(
        json!({"name":"PN_1","type_identifier":"System:Subnet.Ethernet","dry_run":false}),
        json!({"changed":true,"path":"Networks/PN_1"}),
    );
    check::<rpc::HwConnectInterface>(
        json!({"path":PN_IF,"index":0,"subnet":"Networks/PN_1","dry_run":false}),
        json!({"changed":true,"path":"Networks/PN_1"}),
    );
    check::<rpc::HwCreateIoSystem>(
        json!({"path":PN_IF,"index":0,"name":"IO_1","dry_run":false}),
        json!({"changed":true,"path":"Networks/PN_1/IO_1"}),
    );
    check::<rpc::HwAssignToIoSystem>(
        json!({"path":"Devices/ET_1/IM/PROFINET interface","index":0,"io_system":"Networks/PN_1/IO_1","dry_run":false}),
        json!({"changed":true}),
    );
    check::<rpc::HwDisconnectInterface>(
        json!({"path":"Devices/ET_1/IM/PROFINET interface","index":0,"dry_run":false}),
        json!({"changed":true}),
    );
    check::<rpc::HwUnassignFromIoSystem>(
        json!({"path":"Devices/ET_1/IM/PROFINET interface","index":0,"dry_run":true}),
        json!({"changed":false}),
    );
    check::<rpc::HwDeleteNetwork>(
        json!({"path":"Networks/PN_1/IO_1","dry_run":false}),
        json!({"changed":true}),
    );
    check::<rpc::HwCompile>(
        json!({"path":PLC_DEV,"dry_run":false}),
        json!({"state":"success","errors":0,"warnings":0,"messages":[]}),
    );
    let export = json!({"export_id":"0123456789abcdef-3","path":"C:/tmp/exports/PLC_1.aml","bytes":12,
        "sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","media_type":"application/automationml+xml"});
    check::<rpc::HwExportAml>(json!({"path":PLC_DEV}), export.clone());
    check::<rpc::HwExportAml>(json!({}), export.clone());
    check::<rpc::HwImportAml>(
        json!({"export_id":"0123456789abcdef-3","mode":"overwrite_tia_device","dry_run":false}),
        json!({"changed":true,"state":"success","errors":0,"warnings":1,"messages":["m"],"devices":[PLC_DEV]}),
    );
    check::<rpc::HwExportHwdYaml>(json!({"path":PLC_DEV}), export);
    check::<rpc::HwImportHwdYaml>(
        json!({"path":"C:/tmp/x.yaml","dry_run":true}),
        json!({"changed":false}),
    );
    // Defaults.
    let p: HwImportAmlParams = serde_json::from_value(json!({"export_id":"x-1"})).unwrap();
    assert_eq!(p.mode, AmlImportMode::RetainTiaDevice);
    assert!(!p.dry_run);
    let p: HwCreateDeviceParams = serde_json::from_value(json!({"type_identifier":"t","name":"n"})).unwrap();
    assert!(!p.empty && !p.dry_run && p.item_name.is_none());
    assert!(serde_json::from_value::<HwGetAttributesParams>(json!({"path":PN_IF,"scope":"port"})).is_err());
}

#[test]
fn m5_online_methods() {
    let sim = json!({"kind":"plcsim","instance":"tia-mcp-sim"});
    check::<rpc::OnlineConfiguration>(
        json!({"plc":"PLC_1"}),
        json!({"plc":"PLC_1","device":"Devices/PLC_1","cpu":"Devices/PLC_1/PLC_1",
               "type_identifier":"OrderNumber:6ES7 511-1AK02-0AB0/V2.8",
               "nodes":[{"interface":"Devices/PLC_1/PLC_1/PROFINET interface_1","address":"192.168.0.1",
                         "pn_device_name":"plc_1"}],
               "modes":[{"name":"PN/IE","pc_interfaces":[{"name":"PLCSIM","number":1,"target_interfaces":["1 X1"]}]}],
               "online_state":"offline","simulation_support":false}),
    );
    check::<rpc::OnlineCompare>(
        json!({"plc":"PLC_1","target":sim}),
        json!({"state":"folder_contents_different","identical":false,"truncated":false,
               "differences":[{"path":"PLC_1/Program blocks/FC_1","state":"objects_different","left":"FC_1",
                               "right":"FC_1"}]}),
    );
    check::<rpc::OnlineDownload>(
        json!({"plc":"PLC_1","target":{"kind":"device","ip":"192.168.0.10","pn_name":"plc1","pc_interface":"NIC"},
               "hardware":true,"software":true,"stop_cpu":false,"start_cpu":true,"dry_run":false}),
        json!({"downloaded":true,"state":"success","errors":0,"warnings":0,"truncated":false,
               "messages":[{"state":"success","message":"Download finished."}],
               "decisions":[{"phase":"pre","kind":"StopModules","message":"stop?","decision":"StopAll"}]}),
    );
    check::<rpc::OnlineDownload>(
        json!({"plc":"PLC_1","target":sim,"hardware":true,"software":true,"stop_cpu":false,"start_cpu":true,
               "dry_run":true}),
        json!({"downloaded":false,"state":"not_run","errors":0,"warnings":0,"truncated":false,"messages":[],
               "decisions":[],"refused":"the target asks for a password"}),
    );
    // ADR-0023: a password question answered by the person (outcome only, never a value).
    check::<rpc::OnlineDownload>(
        json!({"plc":"PLC_1","target":sim,"hardware":true,"software":true,"stop_cpu":false,"start_cpu":true,
               "interactive_password":true,"dry_run":false}),
        json!({"downloaded":false,"state":"not_run","errors":0,"warnings":0,"truncated":false,"messages":[],
               "decisions":[],"refused":"password dialog cancelled",
               "password":{"kind":"PlcMasterSecretPassword","phase":"pre","outcome":"cancelled","prompts":1}}),
    );
    check::<rpc::HwProtectPlcConfiguration>(
        json!({"path":"Devices/PLC_1/PLC_1","scope":"confidential","interactive_password":true,"dry_run":false}),
        json!({"changed":true,"path":"Devices/PLC_1/PLC_1","before":"without_password","after":"with_password",
               "password":{"kind":"PlcMasterSecretConfigurator","phase":"protect","outcome":"entered","prompts":1}}),
    );
    check::<rpc::SimStatus>(
        json!({}),
        json!({"available":true,"api_version":"8.0","network_mode":"softbus",
               "instances":[{"name":"tia-mcp-sim","id":0,"cpu_type":"CPU1500_Unspecified","operating_state":"run",
                             "communication_interface":"softbus","ip":["192.168.0.1"],"owned":true}]}),
    );
    check::<rpc::SimStart>(
        json!({"instance":"tia-mcp-sim","cpu_type":"CPU1511","timeout_s":120,"dry_run":false}),
        json!({"changed":true,"created":true,"instance":{"name":"tia-mcp-sim","id":0,"owned":true}}),
    );
    check::<rpc::SimStop>(
        json!({"instance":"tia-mcp-sim","dry_run":false}),
        json!({"changed":true}),
    );
    check::<rpc::SimReadTags>(
        json!({"instance":"tia-mcp-sim","names":["Start","Motor"]}),
        json!({"values":[{"name":"Start","data_type":"bool","value":true}]}),
    );
    check::<rpc::SimWriteTags>(
        json!({"instance":"tia-mcp-sim","values":[{"name":"Start","value":true}],"dry_run":false}),
        json!({"changed":true,"written":[{"name":"Start","data_type":"bool","value":true}]}),
    );
}

#[test]
fn m6_methods() {
    check::<rpc::ObjectDescribe>(
        json!({"path":"PLC_1/Plc_1","service":"SoftwareContainer"}),
        json!({"type":"SoftwareContainer","attributes":[],"children":[],"services":[],"methods":[]}),
    );
    check::<rpc::ObjectGetAttributes>(
        json!({"path":"PLC_1","names":["Name"],"service":"NetworkInterface"}),
        json!({"values":{"Name":"x"}}),
    );
    check::<rpc::ObjectSetAttributes>(
        json!({"path":BLOCK,"service":"S","values":{"Number":7,"Kind":"Fb","Ref":{"$path":"PLC_1"}},
               "dry_run":true}),
        json!({"changed":false,"values":{"Number":7}}),
    );
    check::<rpc::ObjectInvoke>(
        json!({"path":"Plc_1/Program blocks","composition":"Blocks","method":"Find","args":["FB_Motor"],
               "signature":["String"],"expect_member":"M:Siemens.Engineering.SW.Blocks.PlcBlockComposition.Find(System.String)",
               "dry_run":false}),
        json!({"member_id":"M:Siemens.Engineering.SW.Blocks.PlcBlockComposition.Find(System.String)",
               "method":"Find","parameters":[{"name":"name","type":"String"}],"return_type":"PlcBlock",
               "invoked":true,"result":{"type":"FB","name":"FB_Motor","path":BLOCK},
               "exports":[{"export_id":"0123456789abcdef-3","path":"C:/tmp/exports/invoke/a.xml","bytes":3,
                           "sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                           "media_type":"application/xml"}]}),
    );
    check::<rpc::ObjectInvoke>(
        json!({"path":BLOCK,"method":"Delete","args":[],"dry_run":true}),
        json!({"member_id":"M:Siemens.Engineering.SW.Blocks.PlcBlock.Delete","method":"Delete","parameters":[],
               "return_type":"Void","invoked":false,"result":null}),
    );
    check::<rpc::LibList>(
        json!({}),
        json!({"libraries":[{"name":"Project library","kind":"project","path":"Project library","read_only":false},
                            {"name":"L","kind":"global","path":"Global libraries/L","file":"C:/l/L.al21","read_only":true}],
               "available":[{"name":"L","file":"C:/l/L.al21","system":true,"open":true}]}),
    );
    check::<rpc::LibOpenGlobal>(
        json!({"name":"L"}),
        json!({"name":"L","kind":"global","path":"Global libraries/L","read_only":true}),
    );
    check::<rpc::LibListTypes>(
        json!({"library":"Global libraries/L"}),
        json!({"types":[{"path":"Global libraries/L/Types/T","name":"T","type":"CodeBlockLibraryType",
                         "versions":[{"path":"Global libraries/L/Types/T/1.0.0","version":"1.0.0","state":"Released"}]}],
               "folders":["Global libraries/L/Types/F"]}),
    );
    check::<rpc::LibListMasterCopies>(
        json!({"library":"Project library"}),
        json!({"master_copies":[{"path":"Project library/Master copies/M","name":"M"}],"folders":[]}),
    );
    check::<rpc::LibCreateMasterCopy>(
        json!({"source":BLOCK,"folder":"Project library/Master copies","dry_run":false}),
        json!({"changed":true,"path":"Project library/Master copies/FB_Motor"}),
    );
    check::<rpc::LibInstantiate>(
        json!({"source":"Project library/Master copies/FB_Motor","target":"Plc_1/Program blocks","dry_run":true}),
        json!({"changed":false,"created":[]}),
    );
    // Library kinds cross as stable strings.
    assert!(serde_json::from_value::<LibraryKind>(json!("system")).is_err());
}

#[test]
fn ui_show_in_editor() {
    check::<rpc::UiShowInEditor>(json!({"path":BLOCK}), json!({"shown":BLOCK,"kind":"block"}));
    check::<rpc::UiShowInEditor>(
        json!({"path":"PLC_1","view":"network"}),
        json!({"shown":"PLC_1","kind":"device","view":"network"}),
    );
    check::<rpc::UiShowInEditor>(
        json!({"view":"topology"}),
        json!({"kind":"hw_editor","view":"topology"}),
    );
    assert_eq!(
        method_spec(methods::UI_SHOW_IN_EDITOR).unwrap().class,
        SafetyClass::R
    );
    assert!(serde_json::from_value::<HwView>(json!("Network")).is_err());
}

#[test]
fn blocks_export_many_and_change_tokens() {
    check::<rpc::BlocksExportMany>(
        json!({"items":[{"path":BLOCK,"formats":["scl_source","xml"]},{"path":"Plc_1/Program blocks/Main","formats":["xml"]}]}),
        json!({"items":[
            {"path":BLOCK,"format":"scl_source","export":{"export_id":"0123456789abcdef-1","path":"C:/tmp/exports/FB_Motor.scl",
              "bytes":12,"sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","media_type":"text/x-scl"},
             "modified":"2026-12-09T03:00:00.0000000Z","elapsed_ms":120},
            {"path":"Plc_1/Program blocks/Main","error":{"code":"OPENNESS_EXCEPTION","message":"inconsistent"},
             "consistent":false,"elapsed_ms":40}],
          "elapsed_ms":170}),
    );
    check::<rpc::BlocksList>(
        json!({"plc":"Plc_1"}),
        json!({"blocks":[{"path":BLOCK,"name":"FB_Motor","kind":"FB","number":1,"language":"SCL",
                          "modified":"2026-12-09T03:00:00.0000000Z"}]}),
    );
    assert_eq!(
        method_spec(methods::BLOCKS_EXPORT_MANY).unwrap().class,
        SafetyClass::R
    );
    assert!(
        serde_json::from_value::<tia_protocol::ExportManyParams>(
            json!({"items":[{"path":BLOCK,"formats":["pdf"]}]})
        )
        .is_err()
    );
}

#[test]
fn tag_files_bulk_updates_and_io_addresses() {
    // worker-protocol 6.9.
    check::<rpc::TagsSetTagsBulk>(
        json!({"table":TABLE,"tags":[{"name":"A","address":"%MW2","comments":{"de-DE":"x"},"writable":false},{"name":"B"}],
               "dry_run":true}),
        json!({"changed":true,
               "tags":[{"name":"A","datatype":"Int","address":"%MW2","writable":false,"comments":{"de-DE":"x","en-US":"y"}}],
               "errors":[{"name":"C","code":"NOT_FOUND","message":"m"}]}),
    );
    check::<rpc::TagsExportTable>(
        json!({"table":TABLE}),
        json!({"export_id":"0123456789abcdef-1","path":"C:/tmp/exports/t.xml","bytes":12,
               "sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","media_type":"application/xml"}),
    );
    check::<rpc::TagsImportTable>(
        json!({"plc":"Plc_1","group":"Plc_1/PLC tags/G","path":"C:/x/t.xml","overwrite":true,"dry_run":true}),
        json!({"changed":true,"tables":["Plc_1/PLC tags/G/T"]}),
    );
    check::<rpc::HwListAddresses>(
        json!({"path":"Devices/ET_1","recursive":false}),
        json!({"addresses":[{"item":"Devices/ET_1/DI_1","index":0,"io_type":["input"],"start_address":0,"length":1,
                             "controllers":["Devices/PLC_1/CPU"],"attributes":{"ProcessImage":"OB1-PI"}}],
               "truncated":false}),
    );
    for m in [methods::TAGS_SET_TAGS_BULK, methods::TAGS_IMPORT_TABLE] {
        assert_eq!(method_spec(m).unwrap().class, SafetyClass::W, "{m}");
    }
    assert_eq!(
        method_spec(methods::HW_LIST_ADDRESSES).unwrap().class,
        SafetyClass::R
    );
    // recursive defaults to true
    let p: HwListAddressesParams = serde_json::from_value(json!({"path":"Devices/ET_1"})).unwrap();
    assert!(p.recursive);
}

/// §6.10: channels of a device item and their attributes.
#[test]
fn hw_channels_messages() {
    check::<rpc::HwListChannels>(
        json!({"path":"Devices/ET_1","recursive":false,"infos":true}),
        json!({"channels":[{"item":"Devices/ET_1/AQ_1","index":0,"number":0,"io_type":"output","type":"analog",
                            "attributes":{"A":"B","N":1},
                            "infos":[{"name":"A","access":"readwrite","type":"UInt64","value_enum":"A","enum_values":["B","C"]},
                                     {"name":"N","access":"read","type":"Int32"}]}],
               "truncated":false}),
    );
    assert_eq!(
        method_spec(methods::HW_LIST_CHANNELS).unwrap().class,
        SafetyClass::R
    );
    let p: HwListChannelsParams = serde_json::from_value(json!({"path":"Devices/ET_1"})).unwrap();
    assert!(p.recursive && !p.infos);
    check::<rpc::HwGetAttributes>(
        json!({"path":"Devices/ET_1/AQ_1","scope":"channel","index":1}),
        json!({"values":{"A":"B"}}),
    );
}
