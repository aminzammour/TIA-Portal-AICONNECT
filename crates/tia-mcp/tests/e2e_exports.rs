//! AC-004 (bounded output, pagination, export references, MCP resources) and AC-032 (dry_run
//! leaves the project hash unchanged).

mod common;

use common::{FB, PLC, TABLE};
use serde_json::json;

#[test]
fn ac004_block_list_pagination_walks_all_blocks() {
    let mut s = common::start(&[]);
    s.open_sample();
    let all = s.ok("tia_blocks", json!({"action":"list","plc":PLC}));
    let expected: Vec<String> = all["data"]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["path"].as_str().unwrap().to_owned())
        .collect();
    assert!(expected.len() >= 3, "{all}");
    assert!(all["data"].get("next_cursor").is_none());

    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut args = json!({"action":"list","plc":PLC,"limit":2});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let env = s.ok("tia_blocks", args);
        let blocks = env["data"]["blocks"].as_array().unwrap();
        assert!(blocks.len() <= 2);
        seen.extend(blocks.iter().map(|b| b["path"].as_str().unwrap().to_owned()));
        pages += 1;
        cursor = env["data"]["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
        assert!(env["next_hints"][0].as_str().unwrap().contains("cursor"));
        assert!(pages < 20, "pagination does not terminate");
    }
    assert_eq!(seen, expected);
    assert_eq!(pages, expected.len().div_ceil(2));
    s.err(
        "tia_blocks",
        json!({"action":"list","plc":PLC,"cursor":"bogus"}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn ac004_export_reference_resource_and_bounded_read() {
    let mut s = common::start(&[]);
    s.open_sample();
    let env = s.ok("tia_blocks", json!({"action":"export_xml","path":FB}));
    let id = env["data"]["export_id"].as_str().unwrap().to_owned();
    let uri = env["data"]["uri"].as_str().unwrap().to_owned();
    assert_eq!(uri, format!("tia://exports/{id}"));
    assert_eq!(env["data"]["media_type"], "application/xml");
    let bytes = env["data"]["bytes"].as_u64().unwrap();
    assert!(bytes > 0);
    assert!(
        env.get("content").is_none() && !env.to_string().contains("<?xml"),
        "content must not be inline"
    );

    let list = s.client.request("resources/list", json!({})).unwrap();
    assert!(
        list["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["uri"] == uri.as_str()),
        "{list}"
    );
    let r = s.client.request("resources/read", json!({"uri": uri})).unwrap();
    let text = r["contents"][0]["text"].as_str().unwrap();
    assert_eq!(text.len() as u64, bytes);
    assert!(text.contains('<'));
    assert_eq!(r["contents"][0]["mimeType"], "application/xml");

    let part = s.ok(
        "tia_exports",
        json!({"action":"read","export_id":id,"offset":0,"length":10}),
    );
    assert_eq!(part["data"]["length"], 10);
    assert_eq!(part["data"]["content"].as_str().unwrap(), &text[..10]);
    assert_eq!(part["data"]["eof"], false);
    let big = s.ok(
        "tia_exports",
        json!({"action":"read","export_id":id,"length":100_000_000u64}),
    );
    assert!(big["data"]["length"].as_u64().unwrap() <= 65536);
    assert_eq!(big["data"]["total_bytes"], bytes);

    let listed = s.ok("tia_exports", json!({"action":"list"}));
    assert_eq!(listed["data"]["total"], 1);
    for path in [
        "tia://exports/../../audit",
        "tia://exports/..%2Faudit",
        "file:///C:/Windows/win.ini",
    ] {
        let r = s
            .client
            .raw_request("resources/read", json!({"uri": path}))
            .unwrap();
        assert!(r["error"].is_object(), "{path}: {r}");
    }
    s.err(
        "tia_exports",
        json!({"action":"read","export_id":"../audit"}),
        "NOT_FOUND",
    );

    let other = s.ok("tia_blocks", json!({"action":"export_source","path":FB}));
    assert_eq!(other["data"]["format"], "scl_source");
    let purged = s.ok("tia_exports", json!({"action":"purge","export_id":id}));
    assert_eq!(purged["data"]["purged"], json!([id]));
    let r = s
        .client
        .raw_request("resources/read", json!({"uri": uri}))
        .unwrap();
    assert!(r["error"].is_object());
    let listed = s.ok("tia_exports", json!({"action":"list"}));
    assert_eq!(listed["data"]["total"], 1);
}

#[test]
fn ac004_tree_and_tags_are_paginated() {
    let mut s = common::start(&[]);
    s.open_sample();
    let env = s.ok("tia_project", json!({"action":"tree","depth":5,"limit":3}));
    assert!(env["data"]["nodes"].as_array().unwrap().len() <= 3);
    assert!(env["data"]["next_cursor"].is_string(), "{env}");
    let env = s.ok("tia_tags", json!({"action":"list_tags","table":TABLE,"limit":1}));
    assert_eq!(env["data"]["tags"].as_array().unwrap().len(), 1);
    assert!(env["data"]["next_cursor"].is_string());
    let env = s.ok("tia_tags", json!({"action":"list_tables","plc":PLC}));
    assert_eq!(env["data"]["total"], 1);
    let env = s.ok("tia_udt", json!({"action":"list","plc":PLC}));
    assert!(!env["data"]["udts"].as_array().unwrap().is_empty());
    let env = s.ok(
        "tia_object",
        json!({"action":"list_children","path":"PLC_1/Program blocks","limit":1}),
    );
    assert_eq!(env["data"]["children"].as_array().unwrap().len(), 1);
    let env = s.ok("tia_project", json!({"action":"list_devices"}));
    assert!(!env["data"]["devices"].as_array().unwrap().is_empty());
}

#[test]
fn ac032_dry_run_leaves_project_hash_unchanged() {
    let mut s = common::start(&["--mode", "edit"]);
    s.open_sample();
    let hash = |s: &mut common::Server| {
        let env = s.ok("tia_project", json!({"action":"describe"}));
        env["data"]["hash"].as_str().unwrap().to_owned()
    };
    let h0 = hash(&mut s);
    assert_eq!(h0.len(), 64);
    let env = s.ok(
        "tia_tags",
        json!({"action":"create_tag","table":TABLE,"name":"DryTag","datatype":"Int","address":"%MW20","dry_run":true}),
    );
    assert_eq!(env["data"]["changed"], true);
    assert_eq!(env["data"]["dry_run"], true);
    assert_eq!(hash(&mut s), h0, "dry_run create_tag changed the project");
    let env = s.ok(
        "tia_tags",
        json!({"action":"delete_tag","table":TABLE,"name":"Start","dry_run":true,"confirm":true}),
    );
    assert!(
        env["data"].get("snapshot_id").is_none(),
        "dry_run takes no snapshot"
    );
    assert_eq!(hash(&mut s), h0, "dry_run delete_tag changed the project");
    s.ok("tia_session", json!({"action":"save","dry_run":true}));
    assert_eq!(hash(&mut s), h0);
    s.ok(
        "tia_tags",
        json!({"action":"create_tag","table":TABLE,"name":"RealTag","datatype":"Int"}),
    );
    assert_ne!(hash(&mut s), h0, "a real create_tag must change the hash");
}
