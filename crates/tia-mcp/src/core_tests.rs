//! Policy-flow tests against an in-process worker double (no processes).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tia_policy::Mode;
use tia_protocol::{Capability, ErrorCode, HelloResult};
use tia_supervisor::{BoxFuture, CallError, SessionHealth, WorkerConnection};

use crate::config::Config;
use crate::core::Core;
use crate::worker::WorkerFactory;

type Handler = dyn Fn(&str, &Value) -> Result<Value, CallError> + Send + Sync;

struct Double {
    hello: HelloResult,
    calls: Mutex<Vec<String>>,
    handler: Box<Handler>,
}

impl WorkerConnection for Double {
    fn call<'a>(&'a self, method: &'a str, params: Value) -> BoxFuture<'a, Result<Value, CallError>> {
        self.calls.lock().unwrap().push(method.to_owned());
        let r = (self.handler)(method, &params);
        Box::pin(async move { r })
    }
    fn state(&self) -> SessionHealth {
        SessionHealth::Ready
    }
    fn hello(&self) -> Option<&HelloResult> {
        Some(&self.hello)
    }
    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct Factory(Arc<Double>);

impl WorkerFactory for Factory {
    fn spawn(&self) -> BoxFuture<'_, Result<Arc<dyn WorkerConnection>, CallError>> {
        let d = self.0.clone();
        Box::pin(async move { Ok(d as Arc<dyn WorkerConnection>) })
    }
    fn describe(&self) -> Value {
        json!({"program": "double"})
    }
}

fn hello(unsupported: &[(&str, Option<&str>)]) -> HelloResult {
    let mut caps: BTreeMap<String, Capability> = tia_protocol::CAPABILITY_KEYS
        .iter()
        .map(|k| ((*k).to_owned(), Capability::supported()))
        .collect();
    for (k, min) in unsupported {
        caps.insert(
            (*k).to_owned(),
            Capability::unsupported("test", min.map(str::to_owned)),
        );
    }
    HelloResult {
        protocol_version: 1,
        worker: "double".into(),
        worker_version: "0".into(),
        tia_version: "V21".into(),
        tia_build: None,
        pid: 1,
        capabilities: caps,
        features: Vec::new(),
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    data: PathBuf,
    core: Arc<Core>,
    double: Arc<Double>,
}

impl Fixture {
    fn new(mode: Mode, unsupported: &[(&str, Option<&str>)], handler: Box<Handler>) -> Fixture {
        Fixture::with_strategy(tia_policy::EditStrategy::Copy, mode, unsupported, handler)
    }

    fn with_strategy(
        strategy: tia_policy::EditStrategy,
        mode: Mode,
        unsupported: &[(&str, Option<&str>)],
        handler: Box<Handler>,
    ) -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("projects");
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&root).unwrap();
        let double = Arc::new(Double {
            hello: hello(unsupported),
            calls: Mutex::new(Vec::new()),
            handler,
        });
        let cfg = Config::new(mode, data.clone(), vec![root.clone()], None, Vec::new())
            .with_work_dir(&double_work_dir())
            .with_edit_strategy(strategy);
        let core = Arc::new(Core::new(cfg, Box::new(Factory(double.clone()))).unwrap());
        Fixture {
            _tmp: tmp,
            root,
            data,
            core,
            double,
        }
    }

    fn calls(&self) -> Vec<String> {
        self.double.calls.lock().unwrap().clone()
    }

    async fn call(&self, tool: &str, args: Value) -> Value {
        serde_json::to_value(self.core.call(tool.to_owned(), args).await).unwrap()
    }
}

/// Work dir of the fixtures; the double's open project lies in it (a working copy), so writes
/// take snapshots without copying anything.
fn double_work_dir() -> PathBuf {
    std::env::temp_dir().join("tia-mcp-core-tests").join("work")
}

fn double_project() -> String {
    double_work_dir()
        .join("P-wc-1")
        .join("P.ap21")
        .display()
        .to_string()
}

fn ok_handler() -> Box<Handler> {
    Box::new(|method, _p| {
        Ok(match method {
            "session.status" => {
                json!({"connected": true, "mode": "launched", "project": {"name": "P", "path": double_project(), "modified": false}})
            }
            "tags.create_tag" => {
                json!({"changed": true, "tag": {"name":"T","datatype":"Bool","address":"%M0.0"}})
            }
            "tags.delete_tag" => json!({"changed": true}),
            "xref.tag_usages" => json!({"usages": [], "source": "openness_xref"}),
            "snapshot.create" => json!({"snapshot_id": "snap-1", "hash": "h"}),
            "project.list_devices" => {
                json!({"devices": (0..5).map(|i| json!({"path": format!("Devices/D{i}"), "name": format!("D{i}")})).collect::<Vec<_>>()})
            }
            "object.get_attributes" => json!({"values": {"Big": "x".repeat(100_000)}}),
            "session.open_project" => json!({"connected": true, "mode": "launched"}),
            "blocks.import_sd" => json!({
                "changed": true, "imported": ["PLC_1/Program blocks/T_Lad"],
                "compile": {"state":"error","errors":1,"warnings":0,"messages":[
                    {"path":"PLC_1/Program blocks/T_Lad","severity":"warning","description":"w"}]}
            }),
            // A headless TIA (ADR-0018): the automatic editor opening after a write reports no_ui.
            "ui.show_in_editor" => {
                return Err(CallError::new(ErrorCode::UnsupportedByApi, "no user interface"));
            }
            "blocks.get_interface" => {
                return Err(CallError::new(ErrorCode::NotFound, "no block `X`").with_hint("check the path"));
            }
            "object.describe" => panic!("double panics on purpose"),
            _ => json!({}),
        })
    })
}

fn code(env: &Value) -> &str {
    env["error"]["code"].as_str().unwrap_or("<ok>")
}

const CREATE: &str =
    r#"{"action":"create_tag","table":"PLC_1/PLC tags/Default tag table","name":"T","datatype":"Bool"}"#;

#[tokio::test]
async fn readonly_write_is_denied_without_calling_the_worker() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    let env = f.call("tia_tags", serde_json::from_str(CREATE).unwrap()).await;
    assert_eq!(env["ok"], false);
    assert_eq!(code(&env), "PERMISSION_MODE");
    // ADR-0029: the hint tells the person how to switch the running server (no restart).
    let hint = env["error"]["hint"].as_str().unwrap();
    // A server with a non-default data dir names it, so `tia-mcp config` finds its status folder.
    assert!(
        hint.contains("config set mode edit --pid") && hint.contains("tia-mcp --data-dir"),
        "{hint}"
    );
    assert!(
        hint.contains("tia-mcp-control") && hint.contains("no restart"),
        "{hint}"
    );
    assert!(hint.contains("The agent cannot change the mode"), "{hint}");
    assert!(f.calls().is_empty(), "worker must not be called: {:?}", f.calls());
    assert_eq!(env["meta"]["session_id"], f.core.config().session_id);
}

#[tokio::test]
async fn edit_mode_allows_write_and_x_needs_confirm() {
    let f = Fixture::new(Mode::Edit, &[], ok_handler());
    let env = f.call("tia_tags", serde_json::from_str(CREATE).unwrap()).await;
    assert_eq!(env["ok"], true, "{env}");
    // Every write: status (working copy?) and a snapshot first.
    assert_eq!(
        f.calls(),
        [
            "session.status",
            "snapshot.create",
            "tags.create_tag",
            "ui.show_in_editor"
        ]
    );
    assert_eq!(env["data"]["snapshot_id"], "snap-1");
    // After the write the server tries to open the tag table in the editor (UI unknown yet).
    assert_eq!(env["data"]["shown_in_editor"], false, "{env}");
    assert!(env["data"]["shown_reason"].as_str().unwrap().starts_with("no_ui"));

    let del = json!({"action":"delete_tag","table":"PLC_1/PLC tags/Default tag table","name":"T"});
    let env = f.call("tia_tags", del.clone()).await;
    assert_eq!(code(&env), "CONFIRMATION_REQUIRED");
    assert_eq!(f.calls().len(), 4);

    let mut confirmed = del;
    confirmed["confirm"] = json!(true);
    let env = f.call("tia_tags", confirmed).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["snapshot_id"], "snap-1");
    assert_eq!(
        f.calls(),
        [
            "session.status",
            "snapshot.create",
            "tags.create_tag",
            "ui.show_in_editor",
            "xref.tag_usages",
            "session.status",
            "snapshot.create",
            "tags.delete_tag"
        ]
    );
}

#[tokio::test]
async fn unsupported_capability_is_refused_before_policy_and_worker() {
    let f = Fixture::new(
        Mode::Readonly,
        &[("block.export.simatic_sd", Some("V21"))],
        ok_handler(),
    );
    let env = f
        .call(
            "tia_blocks",
            json!({"action":"export_simatic_sd","path":"PLC_1/Program blocks/FB"}),
        )
        .await;
    assert_eq!(code(&env), "UNSUPPORTED_ON_VERSION");
    assert!(env["error"]["hint"].as_str().unwrap().contains("V21"));
    assert!(f.calls().is_empty());
}

#[tokio::test]
async fn validation_failures_are_envelopes() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    for (tool, args) in [
        ("tia_tags", json!({"action":"create_tag"})),
        ("tia_tags", json!({"action":"bogus"})),
        ("tia_nope", json!({"action":"x"})),
        ("tia_server", json!({"action":"info","extra":1})),
        ("tia_project", json!({"action":"list_devices","cursor":"garbage"})),
    ] {
        let env = f.call(tool, args.clone()).await;
        assert_eq!(code(&env), "VALIDATION_FAILED", "{tool} {args}: {env}");
        assert!(env["error"]["message"].is_string());
    }
}

#[tokio::test]
async fn worker_errors_keep_their_code() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    let env = f
        .call(
            "tia_blocks",
            json!({"action":"get_interface","path":"PLC_1/Program blocks/X"}),
        )
        .await;
    assert_eq!(code(&env), "NOT_FOUND");
    assert_eq!(env["error"]["hint"], "check the path");
}

#[tokio::test]
async fn panics_become_internal_with_incident() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    let env = f
        .call("tia_object", json!({"action":"describe","path":"Project"}))
        .await;
    assert_eq!(code(&env), "INTERNAL");
    let incident = env["error"]["incident_id"].as_str().unwrap();
    assert!(incident.starts_with("inc-"));
    assert!(
        !env.to_string().contains("on purpose"),
        "panic text must not leak: {env}"
    );
    // The server keeps working.
    let env = f.call("tia_server", json!({"action":"info"})).await;
    assert_eq!(env["ok"], true);
}

#[tokio::test]
async fn local_pagination_walks_all_items() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    let mut cursor: Option<String> = None;
    let mut names = Vec::new();
    for _ in 0..10 {
        let mut args = json!({"action":"list_devices","limit":2});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let env = f.call("tia_project", args).await;
        assert_eq!(env["ok"], true, "{env}");
        assert_eq!(env["data"]["total"], 5);
        for d in env["data"]["devices"].as_array().unwrap() {
            names.push(d["name"].as_str().unwrap().to_owned());
        }
        cursor = env["data"]["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(names, ["D0", "D1", "D2", "D3", "D4"]);
}

#[tokio::test]
async fn oversized_data_becomes_an_export() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    let env = f
        .call("tia_object", json!({"action":"get_attributes","path":"Project"}))
        .await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["meta"]["truncated"], true);
    let id = env["data"]["export"]["export_id"].as_str().unwrap().to_owned();
    assert!(env.to_string().len() < 64 * 1024);
    let read = f
        .call(
            "tia_exports",
            json!({"action":"read","export_id":id,"length":100}),
        )
        .await;
    assert_eq!(read["ok"], true, "{read}");
    assert_eq!(read["data"]["length"], 100);
    let list = f.call("tia_exports", json!({"action":"list"})).await;
    assert_eq!(list["data"]["total"], 1);
    let purge = f.call("tia_exports", json!({"action":"purge"})).await;
    assert_eq!(purge["data"]["purged"].as_array().unwrap().len(), 1);
}

/// Field report 2026-12-15: large results had to be read in 64 KiB pieces (agents spawned helper agents
/// for it). The export is a file in the data dir whose absolute path, format and size are in the response.
#[tokio::test]
async fn oversized_data_is_a_file_with_its_path_format_and_size() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    let env = f
        .call("tia_object", json!({"action":"get_attributes","path":"Project"}))
        .await;
    assert_eq!(env["ok"], true, "{env}");
    let d = &env["data"];
    assert_eq!(d["delivery"], "export", "{env}");
    let e = &d["export"];
    assert_eq!(e["format"], "json");
    let file = PathBuf::from(e["file_path"].as_str().unwrap());
    assert!(
        file.is_absolute() && file.starts_with(&f.data),
        "{}",
        file.display()
    );
    let bytes = std::fs::read(&file).unwrap();
    assert_eq!(e["bytes"], bytes.len() as u64);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(v.is_object());
    assert!(
        d["note"]
            .as_str()
            .unwrap()
            .contains("smaller `limit` keeps every page inline"),
        "{env}"
    );
    assert!(env["next_hints"].to_string().contains("file_path"), "{env}");
    // The data dir is an allowed root: the agent may name the file in later calls.
    assert!(f.core.check_path(&file).is_ok());
}

#[tokio::test]
async fn project_paths_must_stay_inside_allowed_roots() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    let sep = std::path::MAIN_SEPARATOR;
    let escape = format!("{}{sep}..{sep}..{sep}evil.ap21", f.root.display());
    for p in [escape.as_str(), "relative.ap21", "C:evil.ap21"] {
        let env = f
            .call("tia_session", json!({"action":"open_project","path":p}))
            .await;
        assert_eq!(code(&env), "VALIDATION_FAILED", "{p}: {env}");
    }
    assert!(f.calls().is_empty());
    let inside = f.root.join("Sample.ap21");
    let env = f
        .call(
            "tia_session",
            json!({"action":"open_project","path":inside.display().to_string()}),
        )
        .await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(f.calls(), ["session.open_project"]);
}

/// Field report 2026-12-15: a path outside the allowed roots (an archive in Downloads) needed a separate
/// get_capabilities call to learn the roots. Every refused path names them in `details` and the hint.
#[tokio::test]
async fn a_refused_path_names_the_allowed_roots() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    let sep = std::path::MAIN_SEPARATOR;
    let outside = std::env::temp_dir()
        .join("tia-mcp-outside-roots")
        .join("Downloads")
        .join("A.zap21");
    let escape = format!("{}{sep}..{sep}..{sep}evil.ap21", f.root.display());
    let protected = f.data.join("config.toml");
    for p in [
        outside.display().to_string(),
        escape,
        "relative.ap21".to_owned(),
        protected.display().to_string(),
    ] {
        let env = f
            .call("tia_session", json!({"action":"open_project","path":p}))
            .await;
        assert_eq!(code(&env), "VALIDATION_FAILED", "{p}: {env}");
        let roots: Vec<String> = env["error"]["details"]["allowed_roots"]
            .as_array()
            .unwrap_or_else(|| panic!("no details.allowed_roots: {env}"))
            .iter()
            .map(|r| r.as_str().unwrap().to_owned())
            .collect();
        let hint = env["error"]["hint"].as_str().unwrap();
        for want in [&f.root, &f.data] {
            let want = want.display().to_string().to_lowercase();
            assert!(
                roots.iter().any(|r| r.to_lowercase() == want),
                "{want} not in {roots:?}"
            );
            assert!(hint.to_lowercase().contains(&want), "{hint}");
        }
        assert!(
            hint.contains("Allowed roots:") && !hint.contains("see get_capabilities"),
            "{hint}"
        );
    }
    assert!(f.calls().is_empty());
}

#[tokio::test]
async fn audit_log_has_one_redacted_line_per_call() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    f.call("tia_server", json!({"action":"info"})).await;
    f.call(
        "tia_session",
        json!({"action":"open_project","path":"x","password":"hunter2"}),
    )
    .await;
    f.call("tia_tags", serde_json::from_str(CREATE).unwrap()).await;
    let text = std::fs::read_to_string(f.data.join("audit.jsonl")).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 3);
    assert!(!text.contains("hunter2"));
    assert_eq!(lines[1]["error_code"], "VALIDATION_FAILED");
    assert_eq!(lines[2]["error_code"], "PERMISSION_MODE");
    assert_eq!(lines[2]["class"], "W");
    for k in [
        "ts",
        "session_id",
        "tool",
        "action",
        "class",
        "target",
        "ok",
        "elapsed_ms",
    ] {
        assert!(lines[2].get(k).is_some(), "missing {k}");
    }
}

#[tokio::test]
async fn info_does_not_start_the_worker_but_capabilities_do() {
    let f = Fixture::new(Mode::Edit, &[], ok_handler());
    let env = f.call("tia_server", json!({"action":"info"})).await;
    assert_eq!(env["data"]["worker"]["state"], "not_started");
    assert_eq!(env["data"]["mode"], "edit");
    let env = f.call("tia_server", json!({"action":"get_capabilities"})).await;
    assert_eq!(env["ok"], true);
    assert_eq!(env["data"]["capabilities"]["tags.create"]["status"], "supported");
    assert_eq!(env["meta"]["tia_version"], "V21");
}

const LAD_DOC: &str = "{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}\nFUNCTION \"T_Lad\" : Void\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( \"Start\" )\n            Coil( \"MotorOn\" )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";

#[tokio::test]
async fn import_sd_is_a_write_and_maps_compile_messages() {
    let args = json!({"action":"import_sd","plc":"PLC_1","name":"T_Lad","document":LAD_DOC});
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    let env = f.call("tia_blocks", args.clone()).await;
    assert_eq!(code(&env), "PERMISSION_MODE", "{env}");
    assert!(f.calls().is_empty());

    let f = Fixture::new(Mode::Edit, &[], ok_handler());
    let env = f.call("tia_blocks", args).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(
        f.calls(),
        [
            "session.status",
            "snapshot.create",
            "blocks.import_sd",
            // "where it changed" (ADR-0018): the written block is exported after the write
            "blocks.export",
            "ui.show_in_editor"
        ]
    );
    assert_eq!(env["data"]["snapshot_id"], "snap-1");
    assert_eq!(env["data"]["imported"][0], "PLC_1/Program blocks/T_Lad");
    // The mock export is no block document: the write succeeds, the summary says why it is missing.
    assert_eq!(env["data"]["changes"]["blocks"][0]["change"], "unknown", "{env}");
    assert_eq!(env["diagnostics"][0]["severity"], "warning");
}

#[tokio::test]
async fn lad_check_is_local_and_reports_errors_and_fallbacks() {
    let f = Fixture::new(Mode::Readonly, &[], ok_handler());
    let env = f
        .call("tia_blocks", json!({"action":"lad_check","document":LAD_DOC}))
        .await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["valid"], true);
    assert_eq!(env["data"]["name"], "T_Lad");
    assert_eq!(env["data"]["kind"], "FUNCTION");
    assert_eq!(env["data"]["rungs"], 1);
    assert_eq!(env["data"]["elements"], 2);
    assert_eq!(env["data"]["canonical"], true);
    assert_eq!(env["data"]["fallbacks"], json!([]));

    let odd = LAD_DOC.replace("Coil( \"MotorOn\" )", "Coil( \"MotorOn\" ) ???");
    let env = f
        .call("tia_blocks", json!({"action":"lad_check","document":odd}))
        .await;
    assert_eq!(env["data"]["valid"], true, "{env}");
    assert!(!env["data"]["fallbacks"].as_array().unwrap().is_empty(), "{env}");
    assert_eq!(env["diagnostics"][0]["code"], "SD_FALLBACK");

    let env = f
        .call("tia_blocks", json!({"action":"lad_check","document":"hello"}))
        .await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["valid"], false);
    assert_eq!(env["diagnostics"][0]["severity"], "error");
    assert!(
        f.calls().is_empty(),
        "lad_check must not call the worker: {:?}",
        f.calls()
    );
}

#[tokio::test]
async fn disconnect_reports_how_tia_was_closed_and_warns_when_forced() {
    for (closed, warned) in [
        ("clean", false),
        ("detached", false),
        ("window_closed", false),
        ("forced", true),
        ("failed", true),
    ] {
        let f = Fixture::new(
            Mode::Readonly,
            &[],
            Box::new(move |method, _p| {
                Ok(match method {
                    "session.disconnect" => json!({"closed": closed, "tia_pid": 4242}),
                    _ => json!({}),
                })
            }),
        );
        let env = f.call("tia_session", json!({"action": "disconnect"})).await;
        assert_eq!(env["ok"], true, "{env}");
        assert_eq!(env["data"], json!({"closed": closed, "tia_pid": 4242}));
        let warnings = env["warnings"].as_array().cloned().unwrap_or_default();
        let has = warnings.iter().any(|w| {
            w["code"] == "TIA_NOT_CLOSED_CLEANLY" && w["message"].as_str().unwrap().contains("4242")
        });
        assert_eq!(has, warned, "{closed}: {env}");
    }
}

fn hw_handler() -> Box<Handler> {
    Box::new(|method, p| {
        Ok(match method {
            "session.status" => {
                json!({"connected": true, "mode": "launched", "project": {"name": "P", "path": double_project(), "modified": false}})
            }
            "snapshot.create" => json!({"snapshot_id": "snap-1", "hash": "h"}),
            "hw.catalog_search" => {
                json!({"entries": [{"type_identifier": "OrderNumber:6ES7 511-1AK02-0AB0/V2.9"}], "total": 1, "truncated": false})
            }
            "hw.create_device" => {
                assert_eq!(p["empty"], json!(p["type_identifier"] == "System:Device.S71500"));
                json!({"changed": true, "path": format!("Devices/{}", p["name"].as_str().unwrap())})
            }
            "hw.create_subnet" => {
                assert_eq!(p["type_identifier"], "System:Subnet.Ethernet");
                json!({"changed": true, "path": "Networks/PN_1"})
            }
            "hw.delete_device" => json!({"changed": true}),
            "hw.compile" => json!({"state":"error","errors":1,"warnings":0,"messages":[
                {"path":"PLC_1","severity":"error","description":"no IO system"}]}),
            _ => json!({}),
        })
    })
}

#[tokio::test]
async fn hw_reads_are_readonly_safe_and_writes_take_the_write_flow() {
    let f = Fixture::new(Mode::Readonly, &[], hw_handler());
    let env = f
        .call(
            "tia_hw",
            json!({"action":"catalog_search","filter":"6ES7 511-1AK"}),
        )
        .await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(
        env["data"]["entries"][0]["type_identifier"],
        "OrderNumber:6ES7 511-1AK02-0AB0/V2.9"
    );
    let create = json!({"action":"create_device","type_identifier":"OrderNumber:6ES7 511-1AK02-0AB0/V2.9","name":"PLC_1"});
    let env = f.call("tia_hw", create.clone()).await;
    assert_eq!(code(&env), "PERMISSION_MODE");
    assert_eq!(f.calls(), ["hw.catalog_search"]);

    let f = Fixture::new(Mode::Edit, &[], hw_handler());
    let env = f.call("tia_hw", create).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["path"], "Devices/PLC_1");
    assert_eq!(env["data"]["snapshot_id"], "snap-1");
    let env = f
        .call(
            "tia_hw",
            json!({"action":"create_empty_device","type_identifier":"System:Device.S71500","name":"S1"}),
        )
        .await;
    assert_eq!(env["ok"], true, "{env}");
    let env = f
        .call("tia_hw", json!({"action":"create_subnet","name":"PN_1"}))
        .await;
    assert_eq!(env["data"]["path"], "Networks/PN_1", "{env}");
    // Hardware compile: no snapshot, diagnostics mapped.
    let before = f.calls().len();
    let env = f
        .call(
            "tia_hw",
            json!({"action":"compile_hardware","path":"Devices/PLC_1"}),
        )
        .await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["diagnostics"][0]["severity"], "error");
    assert_eq!(env["warnings"][0]["code"], "COMPILE_FAILED");
    // Field log 2026-12-15: after a real compile the server reads the project state once more to report
    // that the compile left the project modified (saving is up to the person).
    assert_eq!(
        &f.calls()[before..],
        ["session.status", "hw.compile", "session.status"]
    );
    // This double's status reports no unsaved changes: the answer says so instead of guessing.
    assert_eq!(env["data"]["project_modified"], false, "{env}");
    assert!(
        env["next_hints"][0]
            .as_str()
            .is_some_and(|h| h.contains("never saves")),
        "{env}"
    );
}

#[tokio::test]
async fn hw_deletes_need_confirm_and_snapshot() {
    let f = Fixture::new(Mode::Edit, &[], hw_handler());
    let del = json!({"action":"delete_device","path":"Devices/PLC_1"});
    let env = f.call("tia_hw", del.clone()).await;
    assert_eq!(code(&env), "CONFIRMATION_REQUIRED");
    assert!(f.calls().is_empty());
    let mut confirmed = del;
    confirmed["confirm"] = json!(true);
    let env = f.call("tia_hw", confirmed).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(
        f.calls(),
        ["session.status", "snapshot.create", "hw.delete_device"]
    );
    for action in ["unplug", "delete_network"] {
        let env = f
            .call("tia_hw", json!({"action":action,"path":"Networks/PN_1"}))
            .await;
        assert_eq!(code(&env), "CONFIRMATION_REQUIRED", "{action}");
    }
}

#[tokio::test]
async fn hw_unsupported_operations_are_explained() {
    // HWD YAML needs V21.1: refused by the capability check before the worker is called.
    let f = Fixture::new(Mode::Edit, &[("hw.hwd_yaml", Some("V21.1"))], hw_handler());
    let env = f.call("tia_hw", json!({"action":"export_hwd_yaml"})).await;
    assert_eq!(code(&env), "UNSUPPORTED_ON_VERSION", "{env}");
    assert!(env["error"]["hint"].as_str().unwrap().contains("V21.1"));
    // Topology is not typed: UNSUPPORTED_BY_API with a workaround, answered locally.
    let env = f
        .call(
            "tia_hw",
            json!({"action":"set_topology","port":"Devices/A/B/Port_1","partner_port":"Devices/C/D/Port_1"}),
        )
        .await;
    assert_eq!(code(&env), "UNSUPPORTED_BY_API", "{env}");
    assert!(env["error"]["hint"].as_str().unwrap().contains("tia_object"));
    assert!(f.calls().is_empty(), "{:?}", f.calls());
    // Imports need exactly one source.
    let env = f.call("tia_hw", json!({"action":"import_aml"})).await;
    assert_eq!(code(&env), "VALIDATION_FAILED", "{env}");
    let env = f
        .call(
            "tia_hw",
            json!({"action":"set_attributes","path":"Devices/PLC_1","values":[]}),
        )
        .await;
    assert_eq!(code(&env), "VALIDATION_FAILED", "{env}");
}

// ---------------------------------------------------------------------------------------------
// Edit strategy direct (ADR-0020)

fn direct(mode: Mode, handler: Box<Handler>) -> Fixture {
    Fixture::with_strategy(tia_policy::EditStrategy::Direct, mode, &[], handler)
}

/// The double with a project whose `modified` flag is `modified`.
fn direct_handler(modified: bool) -> Box<Handler> {
    let ok = ok_handler();
    Box::new(move |method, p| match method {
        "session.status" => Ok(
            json!({"connected": true, "mode": "launched", "project": {"name": "P", "path": "C:/projects/P/P.ap21", "modified": modified}}),
        ),
        "session.save" => Ok(json!({"changed": true})),
        "session.close_project" => Ok(json!({"connected": true})),
        "session.disconnect" => Ok(json!({"closed": "clean", "tia_pid": 7})),
        "tags.delete_tags_bulk" => Ok(json!({"changed": true, "deleted": ["A", "B"]})),
        "snapshot.restore" => Ok(json!({"snapshot_id": "snap-1", "hash": ""})),
        _ => ok(method, p),
    })
}

/// Field report: a successful save answered `unsaved_changes: true` plus the "not saved" hint.
#[tokio::test]
async fn direct_save_reports_the_project_saved() {
    let f = direct(Mode::Edit, direct_handler(true));
    let env = f.call("tia_session", json!({"action": "save"})).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["unsaved_changes"], false, "{env}");
    let hint = crate::direct::UNSAVED_HINT;
    assert!(
        !env["next_hints"]
            .to_string()
            .contains(&hint[..hint.len().min(40)]),
        "{env}"
    );
}

#[tokio::test]
async fn direct_writes_the_open_project_without_working_copy_or_snapshot() {
    let f = direct(Mode::Edit, direct_handler(false));
    let env = f.call("tia_tags", serde_json::from_str(CREATE).unwrap()).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(f.calls(), ["tags.create_tag", "ui.show_in_editor"]);
    assert_eq!(env["data"]["unsaved_changes"], true);
    assert!(env["data"].get("working_copy").is_none());
    assert!(env["data"].get("snapshot_id").is_none());
    let hints = env["next_hints"].to_string();
    assert!(
        hints.contains("tia_session(action=save)") && hints.contains("Ctrl+Z"),
        "{hints}"
    );
}

#[tokio::test]
async fn direct_needs_no_confirm_for_w_but_for_overwrite_and_x() {
    let f = direct(Mode::Edit, direct_handler(false));
    // W without confirm: done (see above). An overwrite is class X in direct.
    let env = f
        .call(
            "tia_blocks",
            json!({"action": "import_xml", "plc": "PLC_1", "document": "<x/>", "overwrite": true}),
        )
        .await;
    assert_eq!(code(&env), "CONFIRMATION_REQUIRED", "{env}");
    assert!(env["error"]["hint"].as_str().unwrap().contains("Ctrl+Z"), "{env}");
    // ... and confirm:true is accepted by the action (not an unknown argument).
    let env = f
        .call(
            "tia_blocks",
            json!({"action": "import_xml", "plc": "PLC_1", "document": "<x/>", "overwrite": true, "confirm": true}),
        )
        .await;
    assert_ne!(code(&env), "CONFIRMATION_REQUIRED", "{env}");
    assert_ne!(code(&env), "VALIDATION_FAILED", "{env}");
    let env = f
        .call(
            "tia_blocks",
            json!({"action": "import_xml", "plc": "PLC_1", "document": "<x/>", "overwrite": true, "confirm": "yes"}),
        )
        .await;
    assert_eq!(code(&env), "VALIDATION_FAILED", "{env}");
    // A delete (X) needs confirm.
    let env = f
        .call(
            "tia_tags",
            json!({"action": "delete_tag", "table": "PLC_1/T", "name": "A"}),
        )
        .await;
    assert_eq!(code(&env), "CONFIRMATION_REQUIRED", "{env}");
    // Only the confirmed overwrite reached a write method.
    let writes: Vec<String> = f.calls().into_iter().filter(|c| c != "session.status").collect();
    assert_eq!(writes, ["blocks.import_xml"], "{:?}", f.calls());
}

#[tokio::test]
async fn direct_refuses_working_copy_actions() {
    let f = direct(Mode::Edit, direct_handler(false));
    for action in ["promote", "discard", "rollback"] {
        let env = f
            .call("tia_session", json!({"action": action, "confirm": true}))
            .await;
        assert_eq!(code(&env), "VALIDATION_FAILED", "{action}: {env}");
        assert!(
            env["error"]["hint"].as_str().unwrap().contains("restore_backup"),
            "{env}"
        );
    }
}

#[tokio::test]
async fn direct_bulk_delete_takes_a_backup_only_from_two_objects() {
    let f = direct(Mode::Edit, direct_handler(false));
    let one = json!({"action": "delete_tags_bulk", "table": "PLC_1/T", "names": ["A"], "confirm": true});
    let env = f.call("tia_tags", one).await;
    assert_eq!(env["ok"], true, "{env}");
    assert!(
        !f.calls().contains(&"snapshot.create".to_owned()),
        "{:?}",
        f.calls()
    );
    let two = json!({"action": "delete_tags_bulk", "table": "PLC_1/T", "names": ["A", "B"], "confirm": true});
    let env = f.call("tia_tags", two).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["backup_id"], "snap-1", "{env}");
    assert!(
        f.calls().contains(&"snapshot.create".to_owned()),
        "{:?}",
        f.calls()
    );
    // backup:"off" skips it.
    let n = f.calls().len();
    let off = json!({"action": "delete_tags_bulk", "table": "PLC_1/T", "names": ["A", "B"], "confirm": true, "backup": "off"});
    let env = f.call("tia_tags", off).await;
    assert_eq!(env["ok"], true, "{env}");
    assert!(
        !f.calls()[n..].contains(&"snapshot.create".to_owned()),
        "{:?}",
        f.calls()
    );
    // list_backups shows the one backup.
    let env = f.call("tia_session", json!({"action": "list_backups"})).await;
    assert_eq!(env["data"]["backups"].as_array().unwrap().len(), 1, "{env}");
    assert_eq!(env["data"]["backups"][0]["backup_id"], "snap-1");
}

#[tokio::test]
async fn direct_backup_of_an_unsaved_project_needs_save_or_off() {
    let f = direct(Mode::Edit, direct_handler(true));
    let two = json!({"action": "delete_tags_bulk", "table": "PLC_1/T", "names": ["A", "B"], "confirm": true});
    let env = f.call("tia_tags", two.clone()).await;
    assert_eq!(code(&env), "CONFIRMATION_REQUIRED", "{env}");
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("backup:\"save\""),
        "{env}"
    );
    assert!(!f.calls().contains(&"tags.delete_tags_bulk".to_owned()));
    let mut save = two.clone();
    save["backup"] = json!("save");
    let env = f.call("tia_tags", save).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["backup_id"], "snap-1");
}

#[tokio::test]
async fn direct_restore_backup_needs_confirm_and_a_backup_of_the_open_project() {
    let f = direct(Mode::Edit, direct_handler(false));
    let env = f
        .call(
            "tia_session",
            json!({"action": "restore_backup", "confirm": true}),
        )
        .await;
    assert_eq!(code(&env), "NOT_FOUND", "{env}");
    let two = json!({"action": "delete_tags_bulk", "table": "PLC_1/T", "names": ["A", "B"], "confirm": true});
    assert_eq!(f.call("tia_tags", two).await["ok"], true);
    let env = f.call("tia_session", json!({"action": "restore_backup"})).await;
    assert_eq!(code(&env), "CONFIRMATION_REQUIRED", "{env}");
    let env = f
        .call(
            "tia_session",
            json!({"action": "restore_backup", "confirm": true}),
        )
        .await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["backup_id"], "snap-1");
    assert!(f.calls().contains(&"snapshot.restore".to_owned()));
}

#[tokio::test]
async fn direct_close_and_disconnect_with_unsaved_changes_need_save_or_discard() {
    for action in ["close_project", "disconnect"] {
        let f = direct(Mode::Edit, direct_handler(true));
        let env = f.call("tia_session", json!({"action": action})).await;
        assert_eq!(code(&env), "CONFIRMATION_REQUIRED", "{action}: {env}");
        assert!(
            !f.calls()
                .iter()
                .any(|c| c.starts_with("session.close") || c == "session.disconnect")
        );
        let env = f
            .call(
                "tia_session",
                json!({"action": action, "save": true, "discard": true}),
            )
            .await;
        assert_eq!(code(&env), "VALIDATION_FAILED", "{env}");
        let env = f
            .call("tia_session", json!({"action": action, "save": true}))
            .await;
        assert_eq!(env["ok"], true, "{env}");
        assert_eq!(env["data"]["saved"], true);
        assert!(f.calls().contains(&"session.save".to_owned()));
    }
    // discard closes without saving; readonly cannot save.
    let f = direct(Mode::Readonly, direct_handler(true));
    let env = f
        .call("tia_session", json!({"action": "close_project", "save": true}))
        .await;
    assert_eq!(code(&env), "PERMISSION_MODE", "{env}");
    let env = f
        .call("tia_session", json!({"action": "close_project", "discard": true}))
        .await;
    assert_eq!(env["ok"], true, "{env}");
    assert!(!f.calls().contains(&"session.save".to_owned()));
}

#[tokio::test]
async fn direct_disconnect_of_an_attached_tia_closes_nothing_and_needs_no_choice() {
    let ok = direct_handler(true);
    let f = direct(
        Mode::Edit,
        Box::new(move |method, p| match method {
            "session.status" => Ok(
                json!({"connected": true, "mode": "attached", "project": {"name": "P", "path": "C:/projects/P/P.ap21", "modified": true}}),
            ),
            _ => ok(method, p),
        }),
    );
    let env = f.call("tia_session", json!({"action": "disconnect"})).await;
    assert_eq!(env["ok"], true, "{env}");
    assert!(!f.calls().contains(&"session.save".to_owned()));
}

/// Field report: group names and find_usages without a table (resolve.rs). The double's project
/// has two groups named `Sub` and tag `Dup` in two tables.
fn names_handler(seen: Arc<Mutex<Vec<(String, Value)>>>) -> Box<Handler> {
    Box::new(move |method, p| {
        seen.lock().unwrap().push((method.to_owned(), p.clone()));
        Ok(match method {
            "project.tree" => json!({"nodes": [
                {"path": "PLC_1/Program blocks/-- FC -- UNIT1", "kind": "PlcBlockUserGroup", "name": "-- FC -- UNIT1", "has_children": true},
                {"path": "PLC_1/Program blocks/A/Sub", "kind": "PlcBlockUserGroup", "name": "Sub", "has_children": false},
                {"path": "PLC_1/Program blocks/B/Sub", "kind": "PlcBlockUserGroup", "name": "Sub", "has_children": false}
            ]}),
            "blocks.list" => json!({"blocks": []}),
            "tags.list_tables" => json!({"tables": [
                {"path": "PLC_1/PLC tags/T1", "name": "T1", "tag_count": 2},
                {"path": "PLC_1/PLC tags/T2", "name": "T2", "tag_count": 1},
                {"path": "PLC_1/PLC tags/Empty", "name": "Empty", "tag_count": 0}
            ]}),
            "tags.list_tags" => {
                let t = p["table"].as_str().unwrap_or_default();
                if t.ends_with("T1") {
                    json!({"tags": [{"name": "Start", "datatype": "Bool", "address": "%I0.0"},
                                    {"name": "Dup", "datatype": "Bool", "address": "%M0.0"}]})
                } else {
                    json!({"tags": [{"name": "Dup", "datatype": "Bool", "address": "%M0.1"}]})
                }
            }
            "xref.tag_usages" => json!({"usages": [], "source": "openness_xref"}),
            _ => json!({}),
        })
    })
}

#[tokio::test]
async fn group_names_resolve_to_full_paths_and_ambiguity_lists_candidates() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let f = Fixture::new(Mode::Readonly, &[], names_handler(seen.clone()));
    let list = |g: &str| json!({"action": "list", "plc": "PLC_1", "group": g});
    let group_sent = || {
        seen.lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(m, _)| m == "blocks.list")
            .map(|(_, p)| p["group"].clone())
    };
    // The group name alone (unique).
    let env = f.call("tia_blocks", list("-- FC -- UNIT1")).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(group_sent(), Some(json!("PLC_1/Program blocks/-- FC -- UNIT1")));
    // A path below Program blocks: no tree search.
    seen.lock().unwrap().clear();
    let env = f.call("tia_blocks", list("Program blocks/A/Sub")).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(group_sent(), Some(json!("PLC_1/Program blocks/A/Sub")));
    assert!(!seen.lock().unwrap().iter().any(|(m, _)| m == "project.tree"));
    // The full path passes unchanged, without a tree search.
    seen.lock().unwrap().clear();
    let env = f.call("tia_blocks", list("PLC_1/Program blocks/B/Sub")).await;
    assert_eq!(env["ok"], true, "{env}");
    assert!(!seen.lock().unwrap().iter().any(|(m, _)| m == "project.tree"));
    // Ambiguous: VALIDATION_FAILED with both candidates; nothing listed.
    seen.lock().unwrap().clear();
    let env = f.call("tia_blocks", list("Sub")).await;
    assert_eq!(code(&env), "VALIDATION_FAILED", "{env}");
    let msg = env["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("PLC_1/Program blocks/A/Sub") && msg.contains("PLC_1/Program blocks/B/Sub"),
        "{msg}"
    );
    assert_eq!(group_sent(), None);
    // A relative path disambiguates.
    let env = f.call("tia_blocks", list("B/Sub")).await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(group_sent(), Some(json!("PLC_1/Program blocks/B/Sub")));
    // Unknown.
    let env = f.call("tia_blocks", list("Nope")).await;
    assert_eq!(code(&env), "NOT_FOUND", "{env}");
}

#[tokio::test]
async fn find_usages_with_plc_finds_the_table() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let f = Fixture::new(Mode::Readonly, &[], names_handler(seen.clone()));
    let env = f
        .call(
            "tia_tags",
            json!({"action": "find_usages", "plc": "PLC_1", "name": "Start"}),
        )
        .await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["table"], "PLC_1/PLC tags/T1");
    let xref = seen
        .lock()
        .unwrap()
        .iter()
        .find(|(m, _)| m == "xref.tag_usages")
        .map(|(_, p)| p.clone())
        .unwrap();
    assert_eq!(xref, json!({"table": "PLC_1/PLC tags/T1", "name": "Start"}));
    // An empty table is not listed.
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|(m, p)| m == "tags.list_tags" && p["table"] == "PLC_1/PLC tags/Empty")
    );
    // Case-insensitive fallback answers with TIA's spelling.
    let env = f
        .call(
            "tia_tags",
            json!({"action": "find_usages", "plc": "PLC_1", "name": "start"}),
        )
        .await;
    assert_eq!(env["data"]["name"], "Start", "{env}");
    // In two tables: the candidates.
    let env = f
        .call(
            "tia_tags",
            json!({"action": "find_usages", "plc": "PLC_1", "name": "Dup"}),
        )
        .await;
    assert_eq!(code(&env), "VALIDATION_FAILED", "{env}");
    let msg = env["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("PLC_1/PLC tags/T1") && msg.contains("PLC_1/PLC tags/T2"),
        "{msg}"
    );
    // Neither table nor plc.
    let env = f
        .call("tia_tags", json!({"action": "find_usages", "name": "Start"}))
        .await;
    assert_eq!(code(&env), "VALIDATION_FAILED", "{env}");
    // Missing everywhere.
    let env = f
        .call(
            "tia_tags",
            json!({"action": "find_usages", "plc": "PLC_1", "name": "Nope"}),
        )
        .await;
    assert_eq!(code(&env), "NOT_FOUND", "{env}");
}

// ---------------------------------------------------------------------------------------------
// Field report 2026-12-14: argument mix-ups and hints

fn field_handler() -> Box<Handler> {
    let ok = ok_handler();
    Box::new(move |method, p| match method {
        "project.list_plc_software" => {
            Ok(json!({"plcs": [{"name": "PLC_1", "device_path": "Devices/S71500"}]}))
        }
        "hw.list_devices" if p["device"] == "Devices/S71500" => {
            Ok(json!({"devices": [], "truncated": false}))
        }
        "hw.list_devices" => Err(CallError::new(
            ErrorCode::ValidationFailed,
            "`PLC_1` is a PlcSoftware, expected a device",
        )),
        "object.set_attributes" => Err(CallError::new(ErrorCode::NotFound, "object not found")),
        "object.invoke" => Err(CallError::new(
            ErrorCode::NotFound,
            "`PLC_1/Program blocks` has no method `CreateOB`",
        )),
        "plc.compile" => Ok(
            json!({"state": "error", "errors": 1, "warnings": 0, "messages": [{
            "path": "PLC_1", "severity": "error",
            "description": "Password for confidential PLC configuration data is not configured in the PLC."}]}),
        ),
        _ => ok(method, p),
    })
}

#[tokio::test]
async fn unknown_fields_name_the_parameters_of_the_action() {
    let f = Fixture::new(Mode::Edit, &[], field_handler());
    let env = f
        .call(
            "tia_blocks",
            json!({"action":"lad_check_tia","plc":"PLC_1","name":"FC_X","document":"x"}),
        )
        .await;
    assert_eq!(code(&env), "VALIDATION_FAILED");
    let hint = env["error"]["hint"].as_str().unwrap();
    assert!(hint.contains("lad_check_tia) takes: document, file"), "{hint}");
    // `show` is accepted on every write, class X included (nothing to open after a delete).
    let env = f
        .call(
            "tia_tags",
            json!({"action":"delete_tag","table":"PLC_1/PLC tags/T","name":"a","confirm":true,"show":false}),
        )
        .await;
    assert_eq!(env["ok"], true, "{env}");
}

#[tokio::test]
async fn hw_list_with_a_plc_software_name_lists_its_device() {
    let f = Fixture::new(Mode::Readonly, &[], field_handler());
    let env = f.call("tia_hw", json!({"action":"list","device":"PLC_1"})).await;
    assert_eq!(env["ok"], true, "{env}");
    assert!(f.calls().contains(&"project.list_plc_software".to_owned()));
    let env = f
        .call("tia_hw", json!({"action":"list","device":"Devices/S71500"}))
        .await;
    assert_eq!(env["ok"], true, "{env}");
}

#[tokio::test]
async fn tag_attribute_and_create_ob_failures_point_to_typed_actions() {
    let f = Fixture::new(Mode::Edit, &[], field_handler());
    let env = f
        .call(
            "tia_object",
            json!({"action":"set_attributes","path":"PLC_1/PLC tags/Default tag table/Start","values":{"Comment":"x"}}),
        )
        .await;
    assert_eq!(code(&env), "NOT_FOUND", "{env}");
    let hint = env["error"]["hint"].as_str().unwrap();
    assert!(
        hint.contains("tia_tags(action=set_tag, table=\"PLC_1/PLC tags/Default tag table\", name=\"Start\""),
        "{hint}"
    );
    let env = f
        .call(
            "tia_object",
            json!({"action":"invoke","path":"PLC_1/Program blocks","composition":"Blocks","method":"CreateOB","args":["OB_C"]}),
        )
        .await;
    assert_eq!(code(&env), "NOT_FOUND", "{env}");
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("import_sd"),
        "{env}"
    );
}

#[tokio::test]
async fn compile_without_configuration_password_points_to_the_protection_action() {
    let f = Fixture::new(Mode::Edit, &[], field_handler());
    let env = f
        .call("tia_blocks", json!({"action":"compile","path":"PLC_1"}))
        .await;
    assert_eq!(env["ok"], true, "{env}");
    let hints = env["next_hints"].to_string();
    assert!(hints.contains("protect_plc_configuration"), "{hints}");
    assert!(hints.contains("never the agent"), "{hints}");
}

// ---------------------------------------------------------------------------------------------
// Field report 2026-12-14: tia_code patch of a block whose export TIA refuses on import

/// A double with one SimaticML block whose text is `block`: `blocks.export` writes it into the session
/// export folder (`dir`, set after the fixture exists), `blocks.import_xml` refuses `Card` on `Sub` like
/// V21 (nothing changed) and otherwise stores the file, `plc.compile` fails while input `x` is a Bool or a text says BREAK.
fn patch_handler(block: Arc<Mutex<String>>, dir: Arc<Mutex<Option<PathBuf>>>) -> Box<Handler> {
    let direct = direct_handler(false);
    Box::new(move |method, p| match method {
        "blocks.export" => {
            let d = dir.lock().unwrap().clone().expect("export dir");
            std::fs::create_dir_all(&d).unwrap();
            let file = d.join("FC_Field.xml");
            let text = block.lock().unwrap().clone();
            std::fs::write(&file, &text).unwrap();
            Ok(
                json!({"export_id": "e1-1", "path": file.to_string_lossy(), "bytes": text.len(),
                      "sha256": "0", "media_type": "application/xml"}),
            )
        }
        "blocks.import_xml" => {
            let text = std::fs::read_to_string(p["path"].as_str().unwrap()).unwrap();
            if tia_ir::xml::import_fix::drop_part_template(&text, "Card", "Sub")
                .unwrap()
                .1
                > 0
            {
                return Err(CallError::new(
                    ErrorCode::ImportFailed,
                    "importing `code-1-FC_Field.xml` failed: Error when calling method 'Import' of type 'PlcBlockComposition'.",
                )
                .with_details(json!({"messages": [
                    "Error when calling method 'Import' of type 'PlcBlockComposition'.",
                    "Cannot create the 'SW.Blocks.CompileUnit' object with Simatic ML ID 'D' at line number 30 at line position 8.",
                    "The node 'TemplateValue' with the name 'Card' and the type 'cardinality' is invalid at the element 'Sub' with UID '24'."
                ]})));
            }
            *block.lock().unwrap() = text;
            Ok(json!({"changed": true, "imported": ["PLC_1/Program blocks/FC_Field"]}))
        }
        "project.hash" => Ok(json!({"hash": "h"})),
        "plc.compile" => {
            let b = block.lock().unwrap();
            let errors = u32::from(b.contains("Name=\"x\" Datatype=\"Bool\"") || b.contains("BREAK"));
            Ok(
                json!({"state": if errors > 0 {"error"} else {"success"}, "errors": errors, "warnings": 0, "messages": []}),
            )
        }
        _ => direct(method, p),
    })
}

const FIELD_FC: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Document>
  <SW.Blocks.FC ID="0">
    <AttributeList>
      <Interface><Sections xmlns="http://www.siemens.com/automation/Openness/SW/Interface/v5">
  <Section Name="Input">
    <Member Name="x" Datatype="Real" />
    <Member Name="y" Datatype="Real" />
  </Section>
  <Section Name="Output">
    <Member Name="z" Datatype="Real" />
  </Section>
</Sections></Interface>
      <MemoryLayout>Optimized</MemoryLayout>
      <Name>FC_Field</Name>
      <Number>1</Number>
      <ProgrammingLanguage>LAD</ProgrammingLanguage>
    </AttributeList>
    <ObjectList>
      <SW.Blocks.CompileUnit ID="3" CompositionName="CompileUnits">
        <AttributeList>
          <NetworkSource><FlgNet xmlns="http://www.siemens.com/automation/Openness/SW/NetworkSource/FlgNet/v5">
              <Parts>
                <Access Scope="LocalVariable" UId="21"><Symbol><Component Name="x" /></Symbol></Access>
                <Access Scope="LocalVariable" UId="22"><Symbol><Component Name="y" /></Symbol></Access>
                <Access Scope="LocalVariable" UId="23"><Symbol><Component Name="z" /></Symbol></Access>
                <Part Name="Sub" UId="24" DisabledENO="true">
                  <TemplateValue Name="Card" Type="Cardinality">2</TemplateValue>
                  <TemplateValue Name="SrcType" Type="Type">Real</TemplateValue>
                </Part>
              </Parts>
              <Wires>
                <Wire UId="25"><Powerrail /><NameCon UId="24" Name="en" /></Wire>
                <Wire UId="26"><IdentCon UId="21" /><NameCon UId="24" Name="in1" /></Wire>
                <Wire UId="27"><IdentCon UId="22" /><NameCon UId="24" Name="in2" /></Wire>
                <Wire UId="28"><NameCon UId="24" Name="out" /><IdentCon UId="23" /></Wire>
              </Wires>
            </FlgNet></NetworkSource>
          <ProgrammingLanguage>LAD</ProgrammingLanguage>
        </AttributeList>
      </SW.Blocks.CompileUnit>
    </ObjectList>
  </SW.Blocks.FC>
</Document>
"#;

fn patch_fixture() -> (Fixture, Arc<Mutex<String>>) {
    let block = Arc::new(Mutex::new(FIELD_FC.to_owned()));
    let dir = Arc::new(Mutex::new(None));
    let f = direct(Mode::Edit, patch_handler(block.clone(), dir.clone()));
    *dir.lock().unwrap() = Some(f.core.cfg.export_dir.clone());
    (f, block)
}

#[tokio::test]
async fn patch_drops_a_template_tia_refuses_and_says_so() {
    let (f, block) = patch_fixture();
    let env = f
        .call(
            "tia_code",
            json!({"action":"patch","path":"PLC_1/Program blocks/FC_Field",
                   "ops":[{"op":"set_comment","target":{"member":{"section":"Input","path":["x"]}},"text":"upper"}]}),
        )
        .await;
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["warnings"][0]["code"], "IMPORT_FIXED", "{env}");
    let now = block.lock().unwrap().clone();
    assert!(now.contains("upper"), "{now}");
    assert!(!now.contains("Name=\"Card\""), "{now}");
    assert!(now.contains("Name=\"SrcType\""), "{now}");
}

#[tokio::test]
async fn failed_patch_rollback_is_verified_and_never_loses_the_block() {
    let (f, block) = patch_fixture();
    let env = f
        .call(
            "tia_code",
            json!({"action":"patch","path":"PLC_1/Program blocks/FC_Field",
                   "ops":[{"op":"change_type","member":{"section":"Input","path":["x"]},"datatype":"Bool"}]}),
        )
        .await;
    assert_eq!(code(&env), "COMPILE_FAILED", "{env}");
    let msg = env["error"]["message"].as_str().unwrap();
    assert!(msg.contains("verified by a fresh export"), "{msg}");
    assert!(!msg.contains("ROLLBACK FAILED"), "{msg}");
    let now = block.lock().unwrap().clone();
    assert!(
        now.contains("Name=\"x\" Datatype=\"Real\""),
        "the original is back: {now}"
    );
}

/// A change TIA's semantic summary may call "unchanged" (a member comment) still counts as changed:
/// the rollback imports the original again instead of keeping the patched block.
#[tokio::test]
async fn rollback_compares_the_exact_export_text() {
    let (f, block) = patch_fixture();
    let env = f
        .call(
            "tia_code",
            json!({"action":"patch","path":"PLC_1/Program blocks/FC_Field",
                   "ops":[{"op":"set_comment","target":{"member":{"section":"Input","path":["x"]}},"text":"BREAK"}]}),
        )
        .await;
    assert_eq!(code(&env), "COMPILE_FAILED", "{env}");
    assert!(
        env["error"]["message"]
            .as_str()
            .unwrap()
            .contains("rolled back: the original"),
        "{env}"
    );
    assert!(!block.lock().unwrap().contains("BREAK"));
}
