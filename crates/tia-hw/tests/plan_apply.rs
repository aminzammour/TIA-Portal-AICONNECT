//! T1 tests for the hardware planning core (AC-063, T1 part). Type identifiers here are syntax-only placeholders
//! (or the SPEC §5.5 example); they are never sent to TIA.

use std::collections::BTreeSet;

use serde_json::json;
use tia_hw::validate::codes;
use tia_hw::*;

fn fixture(name: &str) -> HwPlanSpec {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    HwPlanSpec::from_json(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn kinds(p: &HwPlan) -> Vec<&'static str> {
    p.changes.iter().map(|c| c.op.kind()).collect()
}

fn run(state: HwState, p: &HwPlan) -> HwState {
    let mut ex = StateExecutor::new(state);
    let rep = apply(p, &mut ex, &mut |_| panic!("no rollback expected"));
    assert!(rep.ok, "{rep:?}");
    ex.state
}

fn risk_codes(p: &HwPlan) -> BTreeSet<&str> {
    p.risks.iter().map(|r| r.code.as_str()).collect()
}

#[test]
fn basic_spec_from_empty_plans_in_dependency_order_and_converges() {
    let spec = fixture("spec_basic.json");
    assert!(validate(&spec).is_empty(), "{:?}", validate(&spec));
    let p = plan(&HwState::default(), &spec, "h0").unwrap();
    assert_eq!(
        kinds(&p),
        [
            "create_device",
            "create_device",
            "plug_module",
            "plug_module",
            "set_attributes", // ET200SP_1 device comment
            "set_attributes", // DQ_1 start_address
            "set_attributes", // ET200SP_1/X1 ip, mask, pn name
            "set_attributes", // PLC_1/X1
            "create_subnet",
            "connect_interface",
            "connect_interface",
            "create_io_system",
            "assign_to_io_system",
        ]
    );
    assert_eq!(p.changes[0].id, "c001-create_device");
    assert_eq!(p.changes[12].id, "c013-assign_to_io_system");
    assert!(p.risks.is_empty());
    // implied subnet of the IO device, implied subnet of the IO system
    assert_eq!(
        p.changes[10].op,
        HwOp::ConnectInterface {
            device: "PLC_1".into(),
            interface: "X1".into(),
            subnet: "PN_1".into()
        }
    );
    assert_eq!(
        p.changes[6].after,
        json!({"ip_address": "192.168.0.10", "pn_name": "et200sp-1", "subnet_mask": "255.255.255.0"})
    );
    assert_eq!(
        p.changes[6].before,
        json!({"ip_address": null, "pn_name": null, "subnet_mask": null})
    );

    let after = run(HwState::default(), &p);
    assert_eq!(oracle(&spec, &after), vec![]);
    let again = plan(&after, &spec, "h1").unwrap();
    assert!(again.is_empty(), "{:?}", again.changes);
}

#[test]
fn plan_id_is_deterministic_and_bound_to_project_hash() {
    let spec = fixture("spec_basic.json");
    let a = plan(&HwState::default(), &spec, "h0").unwrap();
    let b = plan(&HwState::default(), &spec, "h0").unwrap();
    let c = plan(&HwState::default(), &spec, "h9").unwrap();
    assert_eq!(a, b);
    assert_ne!(a.plan_id, c.plan_id);
    assert!(a.plan_id.starts_with("hwp-"));
    // Spec order does not matter.
    let mut rev = spec.clone();
    rev.devices.reverse();
    assert_eq!(plan(&HwState::default(), &rev, "h0").unwrap().plan_id, a.plan_id);
}

#[test]
fn stale_plan_is_rejected() {
    let spec = fixture("spec_basic.json");
    let p = plan(&HwState::default(), &spec, "h0").unwrap();
    assert!(check_fresh(&p, "h0").is_ok());
    let err = check_fresh(&p, "h1").unwrap_err();
    assert_eq!(PlanStale::CODE, "PLAN_STALE");
    assert!(err.to_string().starts_with("PLAN_STALE"));
    let mut ex = RecordingExecutor::default();
    let r = apply_checked(&p, "h1", &mut ex, &mut |_| Ok(()));
    assert_eq!(r.unwrap_err().expected, "h0");
    assert!(ex.calls.is_empty(), "a stale plan must not touch the project");
}

#[test]
fn apply_stops_at_first_failure_and_rolls_back() {
    let spec = fixture("spec_basic.json");
    let p = plan(&HwState::default(), &spec, "h0").unwrap();
    let mut ex = RecordingExecutor::failing_at(3);
    let mut rolled = None;
    let rep = apply(&p, &mut ex, &mut |done| {
        rolled = Some(done.to_vec());
        Ok(())
    });
    assert!(!rep.ok);
    assert_eq!(rep.done.len(), 3);
    assert_eq!(rep.failed.as_ref().unwrap().id, p.changes[3].id);
    assert_eq!(rep.failed.as_ref().unwrap().error.code, "OPENNESS_EXCEPTION");
    assert_eq!(rep.not_run.len(), p.changes.len() - 4);
    assert_eq!(rep.rollback, RollbackOutcome::Done);
    assert_eq!(rolled.unwrap(), rep.done);
    assert_eq!(ex.calls.len(), 4);
    assert_eq!(
        ex.calls,
        p.changes[..4].iter().map(|c| c.op.clone()).collect::<Vec<_>>()
    );

    let mut ex = RecordingExecutor::failing_at(0);
    let rep = apply(&p, &mut ex, &mut |_| {
        Err(ExecError::new("INTERNAL", "restore failed"))
    });
    assert!(matches!(rep.rollback, RollbackOutcome::Failed { .. }));
    assert!(rep.done.is_empty());
}

#[test]
fn invalid_spec_reports_stable_codes_with_paths() {
    let issues = validate(&fixture("spec_invalid.json"));
    let got: BTreeSet<(String, String)> = issues.iter().map(|i| (i.code.clone(), i.path.clone())).collect();
    let want = [
        (codes::INVALID_TYPE_IDENTIFIER, "$.devices[0].type"),
        (codes::INVALID_IP, "$.devices[0].interfaces[0].ip"),
        (codes::INVALID_PN_NAME, "$.devices[0].interfaces[0].pn_name"),
        (codes::UNKNOWN_SUBNET, "$.devices[0].interfaces[0].subnet"),
        (codes::DUPLICATE_NAME, "$.devices[1].name"),
        (codes::SLOT_COLLISION, "$.devices[1].modules[1].slot"),
        (codes::INVALID_TYPE_IDENTIFIER, "$.devices[1].modules[1].type"),
        (codes::IP_NOT_HOST, "$.devices[1].interfaces[0].ip"),
        (codes::UNKNOWN_IO_SYSTEM, "$.devices[1].interfaces[0].io_system"),
        (codes::INVALID_PN_NAME, "$.devices[2].interfaces[1].pn_name"),
        (codes::UNKNOWN_DEVICE, "$.io_systems[0].controller.device"),
        (codes::IO_SYSTEM_WITHOUT_SUBNET, "$.io_systems[0].subnet"),
    ];
    for (c, p) in want {
        assert!(
            got.contains(&(c.to_string(), p.to_string())),
            "missing {c} at {p}; got {got:?}"
        );
    }
    assert_eq!(got.len(), want.len(), "{got:?}");
    // plan refuses an invalid spec
    assert!(plan(&HwState::default(), &fixture("spec_invalid.json"), "h").is_err());
}

#[test]
fn cross_checks_duplicate_ip_network_and_pn_names() {
    let spec: HwPlanSpec = serde_json::from_value(json!({
        "devices": [
            {"name": "A", "type": "System:Test.A", "interfaces": [{"ip": "10.0.0.1/24", "pn_name": "a", "subnet": "PN"}]},
            {"name": "B", "type": "System:Test.A", "interfaces": [{"ip": "10.0.0.1/24", "pn_name": "a", "subnet": "PN"}]},
            {"name": "C", "type": "System:Test.A", "interfaces": [{"ip": "10.0.1.3/24", "subnet": "PN"}]},
            {"name": "D", "type": "System:Test.A", "interfaces": [{"ip": "10.0.0.4/24", "subnet": "PN2", "io_system": "IO"}]}
        ],
        "subnets": [{"name": "PN"}, {"name": "PN2"}, {"name": "MPI_1", "type": "MPI"}],
        "io_systems": [{"name": "IO", "controller": {"device": "A", "interface": "X1"}}]
    }))
    .unwrap();
    let got: BTreeSet<(String, String)> = validate(&spec).into_iter().map(|i| (i.code, i.path)).collect();
    let want: BTreeSet<(String, String)> = [
        (codes::DUPLICATE_IP, "$.devices[1].interfaces[0].ip"),
        (codes::DUPLICATE_PN_NAME, "$.devices[1].interfaces[0].pn_name"),
        (codes::IP_SUBNET_MISMATCH, "$.devices[2].interfaces[0].ip"),
        (
            codes::IO_SYSTEM_SUBNET_CONFLICT,
            "$.devices[3].interfaces[0].subnet",
        ),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    assert_eq!(got, want);

    let bad_io: HwPlanSpec = serde_json::from_value(json!({
        "devices": [{"name": "A", "type": "System:Test.A", "interfaces": [{"subnet": "M"}]}],
        "subnets": [{"name": "M", "type": "MPI"}],
        "io_systems": [{"name": "IO", "controller": {"device": "A", "interface": "X1"}, "subnet": "M"},
                       {"name": "IO2", "controller": {"device": "A", "interface": "X1"}, "subnet": "M"}]
    }))
    .unwrap();
    let codes_: BTreeSet<String> = validate(&bad_io).into_iter().map(|i| i.code).collect();
    assert!(codes_.contains(codes::IO_SYSTEM_SUBNET_KIND));
    assert!(codes_.contains(codes::DUPLICATE_CONTROLLER));
}

#[test]
fn unknown_fields_and_attribute_conflicts_are_rejected() {
    assert!(HwPlanSpec::from_json(r#"{"devices": [], "bogus": 1}"#).is_err());
    let spec: HwPlanSpec = serde_json::from_value(json!({
        "devices": [{"name": "A", "type": "System:Test.A",
            "attributes": {"Bad-Key": 1, "nothing": null},
            "modules": [{"slot": 1, "type": "System:Test.M", "attributes": {"name": "x"}}],
            "interfaces": [{"attributes": {"ip_address": "10.0.0.1"}}]}]
    }))
    .unwrap();
    let got: Vec<String> = validate(&spec).into_iter().map(|i| i.code).collect();
    assert_eq!(
        got,
        [
            codes::INVALID_ATTRIBUTE,
            codes::INVALID_ATTRIBUTE,
            codes::ATTRIBUTE_CONFLICT,
            codes::ATTRIBUTE_CONFLICT
        ]
    );
}

#[test]
fn pn_name_rules() {
    for ok in [
        "et200sp-1",
        "plc",
        "a.b-c.d0",
        "port-12",
        "port-123x",
        "port-1234",
        "1.2.3",
        "x".repeat(63).as_str(),
    ] {
        assert!(validate_pn_name(ok).is_ok(), "{ok}");
    }
    let long = format!(
        "{}.{}.{}.{}",
        "a".repeat(60),
        "b".repeat(60),
        "c".repeat(60),
        "d".repeat(60)
    );
    for bad in [
        "",
        "Plc",
        "plc_1",
        "-a",
        "a-",
        "a..b",
        ".a",
        "a.",
        "port-123",
        "port-123-45678",
        "1.2.3.4",
        "xn--abc",
        "ä",
        &"x".repeat(64),
        &long,
    ] {
        assert!(validate_pn_name(bad).is_err(), "{bad}");
    }
}

#[test]
fn ip_rules() {
    let ip = parse_ip("192.168.0.1/24").unwrap();
    assert_eq!(ip.mask().unwrap().to_string(), "255.255.255.0");
    assert_eq!(ip.network().unwrap().to_string(), "192.168.0.0");
    assert!(parse_ip("10.1.2.3").unwrap().prefix.is_none());
    for (s, code) in [
        ("192.168.0.256", codes::INVALID_IP),
        ("192.168.0.01/24", codes::INVALID_IP),
        ("127.0.0.1", codes::INVALID_IP),
        ("0.1.2.3", codes::INVALID_IP),
        ("224.0.0.1", codes::INVALID_IP),
        ("10.0.0.1/31", codes::INVALID_PREFIX),
        ("10.0.0.1/0", codes::INVALID_PREFIX),
        ("10.0.0.1/024", codes::INVALID_PREFIX),
        ("10.0.0.0/8", codes::IP_NOT_HOST),
        ("10.255.255.255/8", codes::IP_NOT_HOST),
    ] {
        assert_eq!(parse_ip(s).unwrap_err().0, code, "{s}");
    }
}

#[test]
fn type_identifier_syntax() {
    assert_eq!(
        validate_type_identifier("OrderNumber:6ES7 511-1AK02-0AB0/V2.9"),
        Ok(TypeIdKind::OrderNumber)
    );
    assert_eq!(
        validate_type_identifier("OrderNumber:TEST-X"),
        Ok(TypeIdKind::OrderNumber)
    );
    assert_eq!(
        validate_type_identifier("GSD:GSDML-V2.3-TEST.XML/DAP/DAP1"),
        Ok(TypeIdKind::Gsd)
    );
    assert_eq!(
        validate_type_identifier("System:Rack.Test"),
        Ok(TypeIdKind::System)
    );
    for bad in [
        "",
        "6ES7 511-1AK02-0AB0",
        "OrderNumber:",
        "OrderNumber: 6ES7/V1.0",
        "OrderNumber:6ES7/2.9",
        "OrderNumber:6ES7/V",
        "OrderNumber:6ES7/V2..9",
        "OrderNumber:6ES7#1/V1.0",
        "GSD:file.xml",
        "GSD:file.xml//x",
        "System:",
        "System:a b",
        "ordernumber:6ES7/V1.0",
    ] {
        assert!(validate_type_identifier(bad).is_err(), "{bad}");
    }
}

fn applied_basic() -> (HwPlanSpec, HwState) {
    let spec = fixture("spec_basic.json");
    let st = run(
        HwState::default(),
        &plan(&HwState::default(), &spec, "h").unwrap(),
    );
    (spec, st)
}

#[test]
fn device_type_change_recreates_and_reconnects() {
    let (mut spec, st) = applied_basic();
    spec.devices[1].type_identifier = "OrderNumber:TEST-PLACEHOLDER-HEAD/V2.0".into();
    let p = plan(&st, &spec, "h").unwrap();
    assert_eq!(
        p.changes[0].op,
        HwOp::DeleteDevice {
            device: "ET200SP_1".into()
        }
    );
    assert!(p.changes[0].before.is_object());
    assert!(risk_codes(&p).contains("RISK_RECREATE_DEVICE"));
    assert!(kinds(&p).contains(&"assign_to_io_system"));
    let after = run(st, &p);
    assert_eq!(oracle(&spec, &after), vec![]);
    assert!(plan(&after, &spec, "h").unwrap().is_empty());
}

#[test]
fn controller_type_change_recreates_io_system() {
    let (mut spec, st) = applied_basic();
    spec.devices[0].type_identifier = "OrderNumber:6ES7 511-1AK02-0AB0/V3.0".into();
    let p = plan(&st, &spec, "h").unwrap();
    assert_eq!(&kinds(&p)[..2], ["delete_io_system", "delete_device"]);
    let rc = risk_codes(&p);
    assert!(
        rc.contains("RISK_DELETE_IO_SYSTEM") && rc.contains("RISK_RECREATE_DEVICE"),
        "{rc:?}"
    );
    let after = run(st, &p);
    assert_eq!(oracle(&spec, &after), vec![]);
}

#[test]
fn ip_and_pn_name_change_in_io_system_is_a_risk() {
    let (mut spec, st) = applied_basic();
    spec.devices[1].interfaces[0].ip = Some("192.168.0.11/24".into());
    spec.devices[1].interfaces[0].pn_name = Some("et200sp-renamed".into());
    let p = plan(&st, &spec, "h").unwrap();
    assert_eq!(kinds(&p), ["set_attributes"]);
    assert_eq!(
        p.changes[0].before,
        json!({"ip_address": "192.168.0.10", "pn_name": "et200sp-1"})
    );
    let rc = risk_codes(&p);
    assert!(rc.contains("RISK_IP_CHANGE_IN_IO_SYSTEM") && rc.contains("RISK_PN_NAME_CHANGE_IN_IO_SYSTEM"));
    assert!(p.risks.iter().all(|r| r.change_id == "c001-set_attributes"));
}

#[test]
fn prune_deletes_unmentioned_objects_in_reverse_order() {
    let (_, st) = applied_basic();
    let spec: HwPlanSpec = serde_json::from_value(json!({
        "prune": true,
        "devices": [{"name": "PLC_1", "type": "OrderNumber:6ES7 511-1AK02-0AB0/V2.9"}]
    }))
    .unwrap();
    let p = plan(&st, &spec, "h").unwrap();
    assert_eq!(kinds(&p), ["delete_io_system", "delete_subnet", "delete_device"]);
    let rc = risk_codes(&p);
    assert!(rc.contains("RISK_DELETE_DEVICE") && rc.contains("RISK_DELETE_SUBNET"));
    let after = run(st.clone(), &p);
    assert_eq!(oracle(&spec, &after), vec![]);
    // without prune, nothing is removed and the unmentioned objects stay
    let keep = HwPlanSpec { prune: false, ..spec };
    assert!(plan(&st, &keep, "h").unwrap().is_empty());
    assert_eq!(oracle(&keep, &st), vec![]);
}

#[test]
fn module_changes_replace_rename_and_prune() {
    let (mut spec, st) = applied_basic();
    spec.prune = true;
    let et = &mut spec.devices[1];
    et.modules[0].type_identifier = "OrderNumber:TEST-PLACEHOLDER-DI16/V1.0".into(); // slot 1: replace
    et.modules[1].name = Some("DQ_renamed".into()); // slot 2: rename
    et.modules.push(ModuleSpec {
        rack: 0,
        slot: 3,
        type_identifier: "OrderNumber:TEST-PLACEHOLDER-AI/V1.0".into(),
        name: None,
        attributes: Default::default(),
    });
    let p = plan(&st, &spec, "h").unwrap();
    assert_eq!(
        kinds(&p),
        ["unplug_module", "plug_module", "plug_module", "set_attributes"]
    );
    assert_eq!(
        p.changes[3].op,
        HwOp::SetAttributes {
            target: AttrTarget::Module {
                device: "ET200SP_1".into(),
                rack: 0,
                slot: 2
            },
            attributes: [("name".to_string(), json!("DQ_renamed"))].into(),
        }
    );
    assert!(risk_codes(&p).contains("RISK_REPLACE_MODULE"));
    let after = run(st, &p);
    assert_eq!(oracle(&spec, &after), vec![]);

    // prune removes a module the spec drops
    spec.devices[1].modules.truncate(1);
    let p = plan(&after, &spec, "h").unwrap();
    assert_eq!(kinds(&p), ["unplug_module", "unplug_module"]);
    assert!(risk_codes(&p).contains("RISK_UNPLUG_MODULE"));
}

#[test]
fn built_in_items_are_never_unplugged_or_replaced() {
    let (mut spec, mut st) = applied_basic();
    spec.prune = true;
    st.device_mut("PLC_1").unwrap().items.push(DeviceItem {
        name: "CPU".into(),
        rack: 0,
        slot: 1,
        type_identifier: Some("OrderNumber:6ES7 511-1AK02-0AB0/V2.9".into()),
        built_in: true,
        attributes: Default::default(),
        children: vec![],
    });
    assert!(plan(&st, &spec, "h").unwrap().is_empty());
    assert_eq!(oracle(&spec, &st), vec![]);
    spec.devices[0].modules.push(ModuleSpec {
        rack: 0,
        slot: 1,
        type_identifier: "OrderNumber:TEST-PLACEHOLDER-DI/V1.0".into(),
        name: None,
        attributes: Default::default(),
    });
    let err = plan(&st, &spec, "h").unwrap_err();
    assert_eq!(err[0].code, codes::SLOT_OCCUPIED_BY_BUILT_IN);
}

#[test]
fn moving_an_interface_between_io_systems() {
    let (mut spec, st) = applied_basic();
    // second controller on the same subnet, ET200SP moves to it
    spec.devices.push(DeviceSpec {
        name: "PLC_2".into(),
        type_identifier: "OrderNumber:6ES7 511-1AK02-0AB0/V2.9".into(),
        modules: vec![],
        interfaces: vec![InterfaceSpec {
            name: "X1".into(),
            ip: Some("192.168.0.2/24".into()),
            pn_name: Some("plc-2".into()),
            subnet: Some("PN_1".into()),
            io_system: None,
            attributes: Default::default(),
        }],
        attributes: Default::default(),
    });
    spec.io_systems.push(IoSystemSpec {
        name: "IO_2".into(),
        controller: InterfaceRef::new("PLC_2", "X1"),
        subnet: None,
    });
    spec.devices[1].interfaces[0].io_system = Some("IO_2".into());
    let p = plan(&st, &spec, "h").unwrap();
    assert_eq!(
        kinds(&p),
        [
            "unassign_from_io_system",
            "create_device",
            "set_attributes",
            "connect_interface",
            "create_io_system",
            "assign_to_io_system"
        ]
    );
    assert!(risk_codes(&p).contains("RISK_LEAVE_IO_SYSTEM"));
    let after = run(st, &p);
    assert_eq!(oracle(&spec, &after), vec![]);
    assert!(plan(&after, &spec, "h").unwrap().is_empty());
}

#[test]
fn oracle_reports_each_kind_of_mismatch() {
    let (mut spec, mut st) = applied_basic();
    st.device_mut("ET200SP_1").unwrap().items.retain(|i| i.slot != 2);
    st.device_mut("ET200SP_1").unwrap().interfaces[0]
        .attributes
        .insert("ip_address".into(), json!("192.168.0.99"));
    st.io_systems[0].members.clear();
    st.subnets[0].kind = SubnetKind::Profibus;
    st.device_mut("PLC_1").unwrap().type_identifier = "OrderNumber:OTHER/V1.0".into();
    spec.prune = true;
    st.devices.push(Device {
        name: "EXTRA".into(),
        type_identifier: "System:Test.X".into(),
        items: vec![],
        interfaces: vec![],
        attributes: Default::default(),
    });
    let got: BTreeSet<(String, String)> = oracle(&spec, &st).into_iter().map(|m| (m.code, m.path)).collect();
    let want: BTreeSet<(String, String)> = [
        ("HW_DEVICE_TYPE_MISMATCH", "/devices/PLC_1/type"),
        ("HW_MISSING_MODULE", "/devices/ET200SP_1/modules/0/2"),
        (
            "HW_ATTRIBUTE_MISMATCH",
            "/devices/ET200SP_1/interfaces/X1/ip_address",
        ),
        (
            "HW_IO_MEMBERSHIP_MISMATCH",
            "/devices/ET200SP_1/interfaces/X1/io_system",
        ),
        ("HW_SUBNET_TYPE_MISMATCH", "/subnets/PN_1/type"),
        ("HW_UNEXPECTED_OBJECT", "/devices/EXTRA"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    assert_eq!(got, want);
}

#[test]
fn wire_format_is_stable() {
    let spec = fixture("spec_basic.json");
    let p = plan(&HwState::default(), &spec, "h0").unwrap();
    let v = serde_json::to_value(&p.changes[0]).unwrap();
    assert_eq!(
        v,
        json!({"id": "c001-create_device", "op": "create_device", "device": "ET200SP_1",
               "type_identifier": "OrderNumber:TEST-PLACEHOLDER-HEAD/V1.0", "before": null,
               "after": {"name": "ET200SP_1", "type_identifier": "OrderNumber:TEST-PLACEHOLDER-HEAD/V1.0"}})
    );
    let back: HwPlan = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
    assert_eq!(back, p);
    // JSON schemas exist for the protocol-facing types
    let s = serde_json::to_value(schemars::schema_for!(HwPlanSpec)).unwrap();
    assert!(s["properties"]["devices"].is_object());
    let _ = schemars::schema_for!(HwPlan);
    let _ = schemars::schema_for!(HwState);
    // state fingerprint ignores order
    let (_, st) = applied_basic();
    let mut rev = st.clone();
    rev.devices.reverse();
    assert_eq!(st.fingerprint(), rev.fingerprint());
}

#[test]
fn subnet_type_change_recreates_subnet_and_its_io_system() {
    let (mut spec, st) = applied_basic();
    spec.subnets[0].kind = SubnetKind::Profibus;
    let p = plan(&st, &spec, "h").unwrap();
    assert_eq!(
        kinds(&p),
        [
            "delete_io_system",
            "delete_subnet",
            "create_subnet",
            "connect_interface",
            "connect_interface",
            "create_io_system",
            "assign_to_io_system"
        ]
    );
    let after = run(st, &p);
    assert_eq!(oracle(&spec, &after), vec![]);
}

#[test]
fn strict_model_refuses_implicit_cascades() {
    let (_, st) = applied_basic();
    for op in [
        HwOp::DeleteDevice {
            device: "PLC_1".into(),
        },
        HwOp::DeleteSubnet {
            subnet: "PN_1".into(),
        },
        HwOp::DisconnectInterface {
            device: "ET200SP_1".into(),
            interface: "X1".into(),
            subnet: "PN_1".into(),
        },
    ] {
        let mut s = st.clone();
        assert_eq!(s.apply_op(&op).unwrap_err().code, "VALIDATION_FAILED", "{op:?}");
        assert_eq!(s, st, "a refused op must not change the state");
    }
}

/// Poll a future that never waits on anything outside itself (the in-crate async executors).
fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

#[test]
fn apply_async_matches_apply_and_rolls_back_through_the_executor() {
    let spec = fixture("spec_basic.json");
    let p = plan(&HwState::default(), &spec, "h0").unwrap();
    // Success: same report and end state as the synchronous apply.
    let mut sync = StateExecutor::new(HwState::default());
    let want = apply(&p, &mut sync, &mut |_| panic!("no rollback expected"));
    let mut ex = SyncAsAsync::new(StateExecutor::new(HwState::default()));
    let got = block_on(apply_async(&p, &mut ex));
    assert_eq!(got, want);
    assert!(oracle(&spec, &ex.inner.state).is_empty());
    // Failure in the middle: stops, reports done / failed / not run, and the executor's rollback restores the
    // state from before the first op.
    let before = HwState::default();
    let mut ex = SyncAsAsync::new(RecordingExecutor::failing_at(3));
    let rep = block_on(apply_async(&p, &mut ex));
    assert!(!rep.ok);
    assert_eq!(rep.done.len(), 3);
    assert_eq!(rep.failed.as_ref().unwrap().id, p.changes[3].id);
    assert_eq!(rep.not_run.len(), p.changes.len() - 4);
    assert_eq!(rep.rollback, RollbackOutcome::Done);
    assert!(
        ex.inner.calls.is_empty(),
        "rollback restores the executor from before the first op"
    );
    let mut st = SyncAsAsync::new(StateExecutor::new(before.clone()));
    let mut bad = p.clone();
    bad.changes[2].op = HwOp::DeleteDevice {
        device: "no-such-device".into(),
    };
    let rep = block_on(apply_async(&bad, &mut st));
    assert_eq!(rep.failed.as_ref().unwrap().error.code, "NOT_FOUND");
    assert_eq!(st.inner.state, before);
}
