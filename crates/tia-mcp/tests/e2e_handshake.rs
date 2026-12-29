//! AC-001: stdio handshake; tools/list has valid schemas and annotations; list_actions complete.
//! AC-005 (generic stdio part): the server is driven by a plain newline-delimited JSON-RPC client.

mod common;

use std::collections::BTreeSet;

use serde_json::json;

#[test]
fn ac001_handshake_tools_list_and_catalog() {
    let mut s = common::start(&[]);
    let init = &s.client.init_result;
    assert_eq!(init["serverInfo"]["name"], "tia-mcp", "{init}");
    assert!(init["capabilities"]["tools"].is_object(), "{init}");
    assert!(init["capabilities"]["resources"].is_object(), "{init}");
    assert!(init["protocolVersion"].is_string());

    let tools = s.client.list_tools().unwrap();
    assert!(!tools.is_empty() && tools.len() <= 25, "{} tools", tools.len());
    let mut from_schemas = BTreeSet::new();
    for t in &tools {
        let name = t["name"].as_str().unwrap();
        let schema = &t["inputSchema"];
        assert_eq!(schema["type"], "object", "{name}");
        let branches = schema["oneOf"]
            .as_array()
            .unwrap_or_else(|| panic!("{name}: no oneOf"));
        assert!(!branches.is_empty());
        for b in branches {
            let action = b["properties"]["action"]["const"]
                .as_str()
                .unwrap_or_else(|| panic!("{name}: branch without action const: {b}"));
            assert!(b["required"].as_array().unwrap().contains(&json!("action")));
            assert_eq!(b["additionalProperties"], false, "{name}.{action}");
            from_schemas.insert(format!("{name}.{action}"));
        }
        let a = &t["annotations"];
        for k in ["readOnlyHint", "destructiveHint", "idempotentHint"] {
            assert!(a[k].is_boolean(), "{name}: {k} missing: {a}");
        }
        assert!(t["description"].as_str().unwrap().len() > 20);
    }
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in [
        "tia_server",
        "tia_session",
        "tia_project",
        "tia_blocks",
        "tia_tags",
        "tia_udt",
        "tia_object",
        "tia_exports",
    ] {
        assert!(names.contains(&n), "missing tool {n}");
    }
    let ann = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap()["annotations"].clone();
    assert_eq!(ann("tia_server")["readOnlyHint"], true);
    assert_eq!(ann("tia_tags")["readOnlyHint"], false);
    assert_eq!(ann("tia_tags")["destructiveHint"], true);

    // list_actions is complete: exactly the oneOf branches of tools/list.
    let env = s.ok("tia_server", json!({"action":"list_actions"}));
    common::assert_envelope(&env);
    let from_catalog: BTreeSet<String> = env["data"]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            for k in ["class", "capability", "help", "method"] {
                assert!(r[k].is_string(), "{k} missing in {r}");
            }
            format!(
                "{}.{}",
                r["tool"].as_str().unwrap(),
                r["action"].as_str().unwrap()
            )
        })
        .collect();
    assert_eq!(from_catalog, from_schemas);
    assert_eq!(env["data"]["count"], from_catalog.len());

    // info works without a worker having been started.
    let env = s.ok("tia_server", json!({"action":"info"}));
    assert_eq!(env["data"]["mode"], "readonly");
    assert_eq!(env["data"]["worker"]["state"], "not_started");

    assert_eq!(s.client.shutdown(), Some(0), "server must exit 0 on stdin EOF");
}

#[test]
fn ac001_capabilities_and_selftest_with_fake() {
    let mut s = common::start(&[]);
    let env = s.ok("tia_server", json!({"action":"get_capabilities"}));
    assert_eq!(env["data"]["mode"], "readonly");
    assert_eq!(
        env["data"]["capabilities"]["block.export.xml"]["status"],
        "supported"
    );
    assert_eq!(env["meta"]["tia_version"], "V21");
    let env = s.ok("tia_server", json!({"action":"selftest"}));
    assert_eq!(env["data"]["passed"], true, "{env}");
    assert_eq!(env["data"]["project_open"], false);
    s.open_sample();
    let env = s.ok("tia_server", json!({"action":"selftest"}));
    assert_eq!(env["data"]["passed"], true, "{env}");
    let names: Vec<&str> = env["data"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["hello", "status", "capabilities", "tree_depth_1", "blocks_list_5"]
    );
    let env = s.ok("tia_server", json!({"action":"info"}));
    assert_eq!(env["data"]["worker"]["state"], "ready", "{env}");
    assert_eq!(env["data"]["worker"]["worker"], "tia-fake-worker");
}

#[test]
fn list_installations_returns_a_list() {
    let mut s = common::start(&[]);
    let env = s.ok("tia_server", json!({"action":"list_installations"}));
    assert!(env["data"]["installations"].is_array(), "{env}");
}

#[test]
fn resources_list_has_no_exports_initially_only_the_sd_guide() {
    let mut s = common::start(&[]);
    let r = s.client.request("resources/list", json!({})).unwrap();
    let uris: Vec<&str> = r["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["uri"].as_str().unwrap())
        .collect();
    // ADR-0030: the SD / LAD writing guide is always listed; no export exists yet.
    assert!(uris.contains(&"tia://docs/sd-lad"), "{r}");
    assert!(uris.iter().all(|u| u.starts_with("tia://docs/sd-lad")), "{r}");
    let g = s
        .client
        .request("resources/read", json!({"uri":"tia://docs/sd-lad/timers"}))
        .unwrap();
    let text = g["contents"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("TON"), "{g}");
    let r = s
        .client
        .raw_request("resources/read", json!({"uri":"tia://exports/nope-1"}))
        .unwrap();
    assert!(r["error"].is_object(), "{r}");
}
