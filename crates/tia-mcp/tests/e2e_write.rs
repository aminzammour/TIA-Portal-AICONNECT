//! T2: the MCP-level write workflow (ADR-0010) against the fake worker — working copy (SPEC 9.1,
//! ADR-0008), automatic snapshots + rollback (9.2), referenced-tag delete (AC-030), promote,
//! discard, and readonly refusing all of it (AC-002).

mod common;

use std::path::{Path, PathBuf};

use common::{PLC, TABLE};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// A LAD block that reads `"Start"` and writes `"MotorOn"` (global tags of the sample project).
const USES_START: &str = "{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}\nFUNCTION \"T_Use\" : Void\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( \"Start\" )\n            Coil( \"MotorOn\" )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";

/// Project folder `<fixtures>/Plant/` (strictly inside the allowed root, so promote can put a
/// backup next to it) with an empty `Plant.ap21` (the fake loads its sample) and one extra file.
fn plant(s: &common::Server) -> PathBuf {
    let dir = s.fixtures.join("Plant");
    std::fs::create_dir_all(dir.join("IM")).unwrap();
    std::fs::write(dir.join("Plant.ap21"), b"").unwrap();
    std::fs::write(dir.join("IM").join("data.bin"), b"original bytes").unwrap();
    dir.join("Plant.ap21")
}

/// sha256 over every file (relative path + content) of a folder, sorted.
fn tree_hash(dir: &Path) -> String {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                let rel = p.strip_prefix(base).unwrap().display().to_string();
                out.push((rel, std::fs::read(&p).unwrap()));
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files);
    files.sort();
    let mut h = Sha256::new();
    for (name, bytes) in files {
        h.update(name.as_bytes());
        h.update([0]);
        h.update(&bytes);
    }
    hex::encode(h.finalize())
}

fn open(s: &mut common::Server, path: &Path) -> Value {
    s.ok(
        "tia_session",
        json!({"action":"open_project","path":path.display().to_string()}),
    )
}

fn create(s: &mut common::Server, name: &str) -> Value {
    s.ok(
        "tia_tags",
        json!({"action":"create_tag","table":TABLE,"name":name,"datatype":"Bool"}),
    )
}

fn status(s: &mut common::Server) -> Value {
    s.ok("tia_session", json!({"action":"status"}))["data"].clone()
}

fn hash(s: &mut common::Server) -> String {
    s.ok("tia_project", json!({"action":"describe"}))["data"]["hash"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn tag_names(s: &mut common::Server) -> Vec<String> {
    s.ok("tia_tags", json!({"action":"list_tags","table":TABLE}))["data"]["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

fn same_path(a: &str, b: &Path) -> bool {
    a.replace('/', "\\")
        .eq_ignore_ascii_case(&b.display().to_string().replace('/', "\\"))
}

#[test]
fn first_write_creates_a_visible_working_copy_and_leaves_the_original_byte_identical() {
    let mut s = common::start(&["--mode", "edit"]);
    let original = plant(&s);
    let dir = original.parent().unwrap().to_path_buf();
    let before = tree_hash(&dir);
    s.ok("tia_session", json!({"action":"launch","ui":true}));
    open(&mut s, &original);

    // A dry run validates on the original and makes no copy.
    s.ok(
        "tia_tags",
        json!({"action":"create_tag","table":TABLE,"name":"Dry","datatype":"Bool","dry_run":true}),
    );
    let st = status(&mut s);
    assert!(st["working_copy"].is_null(), "{st}");
    assert!(same_path(st["project"]["path"].as_str().unwrap(), &original));

    // The first write: working copy under <data>/work/Plant-wc-<ts>/, opened in the same TIA (UI).
    let env = create(&mut s, "WcTag1");
    let wc = env["data"]["working_copy"]["working_copy"]
        .as_str()
        .expect("working copy reported")
        .to_owned();
    assert_eq!(env["data"]["working_copy"]["reused"], false);
    assert!(env["data"]["snapshot_id"].is_string(), "{env}");
    let wc_path = PathBuf::from(&wc);
    let wc_dir = wc_path.parent().unwrap().to_path_buf();
    assert!(wc_dir.starts_with(s.data.join("work")), "{wc}");
    assert!(
        wc_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("Plant-wc-")
    );
    assert_eq!(
        std::fs::read(wc_dir.join("IM").join("data.bin")).unwrap(),
        b"original bytes",
        "the whole project folder is copied"
    );
    let st = status(&mut s);
    assert!(
        same_path(st["project"]["path"].as_str().unwrap(), &wc_path),
        "{st}"
    );
    assert_eq!(
        st["ui"], true,
        "the working copy is open in the TIA with UI: {st}"
    );
    assert!(same_path(st["original_path"].as_str().unwrap(), &original));
    assert_eq!(st["working_copy"]["open"], true);
    assert_eq!(st["working_copy"]["dirty"], true);
    assert_eq!(st["working_copy"]["unsaved"], true);
    assert_eq!(st["snapshots"].as_array().unwrap().len(), 1);

    // Later writes and save go to the copy.
    let env = create(&mut s, "WcTag2");
    assert!(env["data"].get("working_copy").is_none(), "{env}");
    s.ok("tia_session", json!({"action":"save"}));
    let saved = std::fs::read_to_string(&wc_path).unwrap();
    assert!(
        saved.contains("WcTag2"),
        "the working copy file holds the saved project"
    );
    assert_eq!(status(&mut s)["working_copy"]["unsaved"], false);
    assert_eq!(tree_hash(&dir), before, "the original folder is byte-identical");

    // Reopening the original and writing again reuses the copy.
    s.ok("tia_session", json!({"action":"close_project"}));
    let env = open(&mut s, &original);
    assert!(env["next_hints"].to_string().contains("working copy"), "{env}");
    let env = create(&mut s, "WcTag3");
    assert_eq!(env["data"]["working_copy"]["reused"], true, "{env}");
    assert!(same_path(
        env["data"]["working_copy"]["working_copy"].as_str().unwrap(),
        &wc_path
    ));
    let names = tag_names(&mut s);
    for t in ["WcTag1", "WcTag2", "WcTag3"] {
        assert!(names.iter().any(|n| n == t), "{t} missing: {names:?}");
    }
    assert_eq!(tree_hash(&dir), before, "the original folder is byte-identical");
}

#[test]
fn every_write_takes_a_snapshot_and_rollback_restores_its_hash() {
    let mut s = common::start(&["--mode", "edit", "--keep-snapshots", "3"]);
    let original = plant(&s);
    s.ok("tia_session", json!({"action":"launch","ui":false}));
    open(&mut s, &original);
    let first = create(&mut s, "A")["data"]["snapshot_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let h_a = hash(&mut s);
    let env = create(&mut s, "B");
    let snap_b = env["data"]["snapshot_id"].as_str().unwrap().to_owned();
    assert_ne!(snap_b, first);
    assert_ne!(hash(&mut s), h_a);

    // class X: confirm required; unknown ids are refused.
    s.err(
        "tia_session",
        json!({"action":"rollback"}),
        "CONFIRMATION_REQUIRED",
    );
    s.err(
        "tia_session",
        json!({"action":"rollback","snapshot_id":"snap-999","confirm":true}),
        "NOT_FOUND",
    );
    // Default: the newest snapshot = the state before B.
    let env = s.ok("tia_session", json!({"action":"rollback","confirm":true}));
    assert_eq!(env["data"]["snapshot_id"], snap_b);
    assert_eq!(env["data"]["hash"], h_a);
    assert_eq!(hash(&mut s), h_a, "rollback restores the snapshot's hash");
    assert!(!tag_names(&mut s).contains(&"B".to_owned()));

    // Only the newest 3 are kept.
    for t in ["C", "D", "E"] {
        create(&mut s, t);
    }
    let st = status(&mut s);
    let kept: Vec<&str> = st["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["snapshot_id"].as_str().unwrap())
        .collect();
    assert_eq!(kept.len(), 3, "{st}");
    assert!(!kept.contains(&first.as_str()));
    assert!(
        st["snapshots"][2]["label"]
            .as_str()
            .unwrap()
            .starts_with("tia_tags.create_tag")
    );
    s.err(
        "tia_session",
        json!({"action":"rollback","snapshot_id":first,"confirm":true}),
        "NOT_FOUND",
    );

    // The audit log records the snapshot of each write.
    let audited: Vec<Value> = s
        .audit_lines()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .filter(|e: &Value| e["action"] == "create_tag")
        .collect();
    assert_eq!(audited.len(), 5);
    assert!(
        audited.iter().all(|e| e["snapshot_id"].is_string()),
        "{audited:?}"
    );
    assert_eq!(audited[1]["snapshot_id"], snap_b);
}

#[test]
fn ac030_referenced_tag_delete_is_refused_without_force_and_confirm() {
    let mut s = common::start(&["--mode", "edit"]);
    let original = plant(&s);
    s.ok("tia_session", json!({"action":"launch","ui":false}));
    open(&mut s, &original);
    s.ok(
        "tia_blocks",
        json!({"action":"import_sd","plc":PLC,"name":"T_Use","document":USES_START}),
    );
    let del = |name: &str| json!({"action":"delete_tag","table":TABLE,"name":name,"confirm":true});

    let env = s.err("tia_tags", del("Start"), "CONFIRMATION_REQUIRED");
    let msg = env["error"]["message"].as_str().unwrap();
    assert!(msg.contains("`Start`") && msg.contains("T_Use"), "{env}");
    assert!(env["error"]["hint"].as_str().unwrap().contains("force:true"));
    let mut dry = del("Start");
    dry["dry_run"] = json!(true);
    s.err("tia_tags", dry, "CONFIRMATION_REQUIRED");
    let mut forced_no_confirm = del("Start");
    forced_no_confirm["force"] = json!(true);
    forced_no_confirm["confirm"] = json!(false);
    s.err("tia_tags", forced_no_confirm, "CONFIRMATION_REQUIRED");
    assert!(tag_names(&mut s).contains(&"Start".to_owned()));

    // An unreferenced tag needs only confirm.
    let env = s.ok("tia_tags", del("Stop"));
    assert!(env["data"].get("forced_usages").is_none());

    // force + confirm deletes and reports what was broken.
    let mut forced = del("Start");
    forced["force"] = json!(true);
    let env = s.ok("tia_tags", forced);
    assert_eq!(env["data"]["forced_usages"][0]["tag"], "Start", "{env}");
    assert_eq!(env["warnings"][0]["code"], "FORCED_DELETE");
    assert!(!tag_names(&mut s).contains(&"Start".to_owned()));

    // Bulk: all or nothing, same rule.
    create(&mut s, "X1");
    create(&mut s, "X2");
    let env = s.err(
        "tia_tags",
        json!({"action":"delete_tags_bulk","table":TABLE,"names":["X1","MotorOn"],"confirm":true}),
        "CONFIRMATION_REQUIRED",
    );
    assert!(env["error"]["message"].as_str().unwrap().contains("`MotorOn`"));
    assert!(
        tag_names(&mut s).contains(&"X1".to_owned()),
        "nothing was deleted"
    );
    s.err(
        "tia_tags",
        json!({"action":"delete_tags_bulk","table":TABLE,"names":[],"confirm":true}),
        "VALIDATION_FAILED",
    );
    let env = s.ok(
        "tia_tags",
        json!({"action":"delete_tags_bulk","table":TABLE,"names":["X1","X2"],"confirm":true}),
    );
    assert_eq!(env["data"]["deleted"], json!(["X1", "X2"]));
    assert!(env["data"]["snapshot_id"].is_string());
}

#[test]
fn ac030_unavailable_cross_references_count_as_referenced() {
    let mut s = common::start(&["--mode", "edit", "--fake-arg=--no-capability=xref.tag_usages"]);
    let original = plant(&s);
    s.ok("tia_session", json!({"action":"launch","ui":false}));
    open(&mut s, &original);
    let env = s.err(
        "tia_tags",
        json!({"action":"delete_tag","table":TABLE,"name":"Stop","confirm":true}),
        "CONFIRMATION_REQUIRED",
    );
    assert!(
        env["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cross-references are unavailable"),
        "{env}"
    );
    let env = s.ok(
        "tia_tags",
        json!({"action":"delete_tag","table":TABLE,"name":"Stop","confirm":true,"force":true}),
    );
    assert_eq!(env["data"]["forced_usages"][0]["source"], "unavailable");
}

#[test]
fn promote_shows_the_diff_then_replaces_the_original_and_keeps_a_backup() {
    let mut s = common::start(&["--mode", "edit"]);
    let original = plant(&s);
    let dir = original.parent().unwrap().to_path_buf();
    let before = tree_hash(&dir);
    s.ok("tia_session", json!({"action":"launch","ui":true}));
    open(&mut s, &original);
    // Nothing to promote before the first write.
    s.err("tia_session", json!({"action":"promote"}), "VALIDATION_FAILED");
    let wc = create(&mut s, "PromTag")["data"]["working_copy"]["working_copy"]
        .as_str()
        .unwrap()
        .to_owned();
    let wc_dir = PathBuf::from(&wc).parent().unwrap().to_path_buf();

    // Without confirm: the diff only.
    let env = s.ok("tia_session", json!({"action":"promote"}));
    let d = &env["data"]["diff"];
    assert_eq!(env["data"]["promoted"], false);
    assert_eq!(d["changes"], 1, "{d}");
    assert_eq!(d["tags"]["added"], json!([format!("{TABLE}/PromTag")]));
    assert_eq!(d["blocks"]["changed"], json!([]));
    assert_eq!(
        d["blocks"]["unverified"], 0,
        "the sample fits the export budget: {d}"
    );
    assert!(env["next_hints"].to_string().contains("confirm:true"));
    assert_eq!(tree_hash(&dir), before, "the preview changes nothing");

    let env = s.ok("tia_session", json!({"action":"promote","confirm":true}));
    assert_eq!(env["data"]["promoted"], true, "{env}");
    let backup = PathBuf::from(env["data"]["backup"].as_str().unwrap());
    assert_eq!(
        backup.parent().unwrap(),
        s.fixtures,
        "backup next to the original folder"
    );
    assert!(
        backup
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("Plant-backup-")
    );
    assert_eq!(tree_hash(&backup), before, "the backup is the untouched original");
    assert!(!wc_dir.exists(), "the working copy moved into place");
    assert!(std::fs::read_to_string(&original).unwrap().contains("PromTag"));
    assert_eq!(
        std::fs::read(dir.join("IM").join("data.bin")).unwrap(),
        b"original bytes"
    );
    let st = status(&mut s);
    assert!(
        same_path(st["project"]["path"].as_str().unwrap(), &original),
        "{st}"
    );
    assert!(st["working_copy"].is_null(), "{st}");
    assert!(tag_names(&mut s).contains(&"PromTag".to_owned()));

    // The next write starts a new working copy of the promoted original.
    let env = create(&mut s, "AfterPromote");
    assert_eq!(env["data"]["working_copy"]["reused"], false);
    assert!(backup.is_dir(), "the backup is never deleted automatically");
}

#[test]
fn promote_refuses_a_project_folder_that_is_an_allowed_root() {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample(); // <fixtures>/Sample.ap21: the project folder is the allowed root itself
    let before = tree_hash(&s.fixtures);
    create(&mut s, "T1");
    let env = s.call("tia_session", json!({"action":"promote","confirm":true}));
    assert_eq!(env["ok"], false, "{env}");
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("allowed root"),
        "{env}"
    );
    assert_eq!(tree_hash(&s.fixtures), before);
    assert!(status(&mut s)["working_copy"].is_object(), "the copy is kept");
}

#[test]
fn discard_removes_the_working_copy_and_reopens_the_original() {
    let mut s = common::start(&["--mode", "edit"]);
    let original = plant(&s);
    let dir = original.parent().unwrap().to_path_buf();
    let before = tree_hash(&dir);
    s.ok("tia_session", json!({"action":"launch","ui":false}));
    open(&mut s, &original);
    let wc = create(&mut s, "Gone")["data"]["working_copy"]["working_copy"]
        .as_str()
        .unwrap()
        .to_owned();
    let wc_dir = PathBuf::from(&wc).parent().unwrap().to_path_buf();
    s.ok("tia_session", json!({"action":"save"}));
    s.err(
        "tia_session",
        json!({"action":"discard"}),
        "CONFIRMATION_REQUIRED",
    );
    let env = s.ok("tia_session", json!({"action":"discard","confirm":true}));
    assert_eq!(env["data"]["reopened"], true);
    assert!(!wc_dir.exists());
    let st = status(&mut s);
    assert!(
        same_path(st["project"]["path"].as_str().unwrap(), &original),
        "{st}"
    );
    assert!(st["working_copy"].is_null());
    assert!(!tag_names(&mut s).contains(&"Gone".to_owned()));
    assert_eq!(tree_hash(&dir), before);
    s.err(
        "tia_session",
        json!({"action":"discard","confirm":true}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn readonly_refuses_every_workflow_action() {
    let mut s = common::start(&[]);
    let original = plant(&s);
    let before = tree_hash(original.parent().unwrap());
    s.ok("tia_session", json!({"action":"launch","ui":false}));
    open(&mut s, &original);
    for args in [
        json!({"action":"rollback","confirm":true}),
        json!({"action":"promote"}),
        json!({"action":"promote","confirm":true}),
        json!({"action":"discard","confirm":true}),
    ] {
        let env = s.err("tia_session", args, "PERMISSION_MODE");
        common::assert_envelope(&env);
    }
    s.err(
        "tia_tags",
        json!({"action":"delete_tags_bulk","table":TABLE,"names":["Stop"],"confirm":true,"force":true}),
        "PERMISSION_MODE",
    );
    s.err(
        "tia_tags",
        json!({"action":"create_tag","table":TABLE,"name":"X","datatype":"Bool"}),
        "PERMISSION_MODE",
    );
    assert!(!s.data.join("work").exists(), "no working copy in readonly mode");
    assert!(status(&mut s)["working_copy"].is_null());
    assert_eq!(tree_hash(original.parent().unwrap()), before);
}
