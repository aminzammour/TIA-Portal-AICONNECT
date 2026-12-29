//! Property tests (AC-063 T1): for random valid specs, plan → apply (in-memory executor) → oracle reports no
//! mismatch, and re-planning is empty (idempotence); also from a random non-empty starting state.

use proptest::prelude::*;
use tia_hw::*;

const DEV_TYPES: [&str; 3] = [
    "OrderNumber:TEST-PLACEHOLDER-A/V1.0",
    "OrderNumber:TEST-PLACEHOLDER-B/V2.1",
    "System:Test.C",
];
const MOD_TYPES: [&str; 3] = [
    "OrderNumber:TEST-PLACEHOLDER-DI/V1.0",
    "GSD:TEST.XML/M/1",
    "System:Test.Module",
];
const SUBNETS: [(&str, SubnetKind); 3] = [
    ("PN_0", SubnetKind::Profinet),
    ("PN_1", SubnetKind::Profinet),
    ("DP_2", SubnetKind::Profibus),
];

#[derive(Debug, Clone)]
struct RawDevice {
    present: bool,
    ty: usize,
    modules: Vec<(u32, usize, bool, Option<i64>)>, // slot, type, named, attribute
    iface: Option<(usize, bool, bool, bool)>,      // subnet, ip, pn name, joins io system
    comment: Option<usize>,
}

fn raw_device() -> impl Strategy<Value = RawDevice> {
    (
        prop::bool::weighted(0.8),
        0..DEV_TYPES.len(),
        prop::collection::vec(
            (
                1u32..7,
                0..MOD_TYPES.len(),
                any::<bool>(),
                prop::option::of(0i64..3),
            ),
            0..4,
        ),
        // Dense networks: most devices have an interface, so IO systems and memberships change between specs.
        prop::option::weighted(
            0.85,
            (
                prop_oneof![3 => Just(0usize), 1 => Just(1), 1 => Just(2)],
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
            ),
        ),
        prop::option::of(0usize..3),
    )
        .prop_map(|(present, ty, modules, iface, comment)| RawDevice {
            present,
            ty,
            modules,
            iface,
            comment,
        })
}

fn arb_spec() -> impl Strategy<Value = HwPlanSpec> {
    (
        any::<bool>(),
        prop::collection::vec(raw_device(), 4),
        prop::array::uniform3(prop::bool::weighted(0.8)),
        prop::array::uniform3(0usize..5),
    )
        .prop_map(|(prune, raw, subnet_on, ctrl_seed)| build(prune, &raw, subnet_on, ctrl_seed))
}

fn build(prune: bool, raw: &[RawDevice], subnet_on: [bool; 3], ctrl_seed: [usize; 3]) -> HwPlanSpec {
    let mut spec = HwPlanSpec {
        prune,
        ..Default::default()
    };
    for (k, (name, kind)) in SUBNETS.iter().enumerate() {
        if subnet_on[k] {
            spec.subnets.push(SubnetSpec {
                name: (*name).into(),
                kind: *kind,
            });
        }
    }
    // Which devices sit on which subnet (only declared subnets).
    let on_subnet = |d: usize| -> Option<usize> {
        let r = &raw[d];
        r.iface
            .and_then(|(k, ..)| subnet_on[k].then_some(k))
            .filter(|_| r.present)
    };
    // One IO system per subnet with at least one device; the controller is picked by the seed.
    let mut controller = [None; 3];
    // Two possible IO system names per subnet, so a later spec can move members and controllers between
    // IO systems on the same subnet.
    let io_name = |k: usize| {
        format!(
            "IO_{k}{}",
            if (ctrl_seed[k] / 2).is_multiple_of(2) {
                "a"
            } else {
                "b"
            }
        )
    };
    for k in 0..3 {
        let on: Vec<usize> = (0..raw.len()).filter(|&d| on_subnet(d) == Some(k)).collect();
        if !on.is_empty() && ctrl_seed[k] < 4 {
            let c = on[(ctrl_seed[k] + ctrl_seed[k] / 2) % on.len()];
            controller[k] = Some(c);
            spec.io_systems.push(IoSystemSpec {
                name: io_name(k),
                controller: InterfaceRef::new(format!("D{c}"), "X1"),
                subnet: if ctrl_seed[k].is_multiple_of(2) {
                    Some(SUBNETS[k].0.into())
                } else {
                    None
                },
            });
        }
    }
    for (d, r) in raw.iter().enumerate() {
        if !r.present {
            continue;
        }
        let mut dev = DeviceSpec {
            name: format!("D{d}"),
            type_identifier: DEV_TYPES[r.ty].into(),
            modules: vec![],
            interfaces: vec![],
            attributes: Default::default(),
        };
        if let Some(c) = r.comment {
            dev.attributes.insert("comment".into(), format!("c{c}").into());
        }
        let mut slots = std::collections::BTreeSet::new();
        for &(slot, ty, named, a) in &r.modules {
            if !slots.insert(slot) {
                continue;
            }
            let mut m = ModuleSpec {
                rack: 0,
                slot,
                type_identifier: MOD_TYPES[ty].into(),
                name: named.then(|| format!("M{slot}")),
                attributes: Default::default(),
            };
            if let Some(a) = a {
                m.attributes.insert("start_address".into(), a.into());
            }
            dev.modules.push(m);
        }
        if let Some((k, ip, pn, joins)) = r.iface {
            let declared = subnet_on[k];
            let ethernet = SUBNETS[k].1 == SubnetKind::Profinet;
            let io = controller[k].filter(|_| declared && (joins || controller[k] == Some(d)));
            dev.interfaces.push(InterfaceSpec {
                name: "X1".into(),
                ip: (ip && ethernet).then(|| format!("10.0.{k}.{}/24", d + 1)),
                pn_name: (pn && ethernet).then(|| format!("dev-{d}")),
                // A member may leave its subnet implied by the IO system.
                subnet: (declared && !(io.is_some() && controller[k] != Some(d) && ip))
                    .then(|| SUBNETS[k].0.into()),
                io_system: io.map(|_| io_name(k)),
                attributes: Default::default(),
            });
        }
        spec.devices.push(dev);
    }
    spec
}

fn converge(start: &HwState, spec: &HwPlanSpec) -> Result<HwState, TestCaseError> {
    let hash = start.fingerprint();
    let p = plan(start, spec, &hash).map_err(|e| TestCaseError::fail(format!("plan: {e:?}")))?;
    let again = plan(start, spec, &hash).unwrap();
    prop_assert_eq!(&again, &p, "plan must be deterministic");
    let mut ex = StateExecutor::new(start.clone());
    let rep = apply_checked(&p, &hash, &mut ex, &mut |_| Ok(())).unwrap();
    prop_assert!(rep.ok, "apply failed: {:?}\nplan: {:#?}", rep, p.changes);
    let after = ex.state;
    let mm = oracle(spec, &after);
    prop_assert!(mm.is_empty(), "oracle: {:?}\nplan: {:#?}", mm, p.changes);
    let idem = plan(&after, spec, &after.fingerprint()).unwrap();
    prop_assert!(idem.is_empty(), "not idempotent: {:#?}", idem.changes);
    // A plan made for the old state is stale once applied (unless nothing changed).
    if !p.is_empty() {
        prop_assert!(check_fresh(&p, &after.fingerprint()).is_err());
    }
    Ok(after)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn generated_specs_are_valid(spec in arb_spec()) {
        let issues = validate(&spec);
        prop_assert!(issues.is_empty(), "{:?}\n{:#?}", issues, spec);
    }

    #[test]
    fn plan_from_empty_converges(spec in arb_spec()) {
        converge(&HwState::default(), &spec)?;
    }

    #[test]
    fn plan_from_any_state_converges(a in arb_spec(), b in arb_spec()) {
        let start = converge(&HwState::default(), &HwPlanSpec { prune: false, ..a })?;
        converge(&start, &b)?;
    }

    #[test]
    fn apply_reports_partition_on_failure(spec in arb_spec(), at in 0usize..20) {
        let p = plan(&HwState::default(), &spec, "h").unwrap();
        let mut ex = RecordingExecutor::failing_at(at);
        let rep = apply(&p, &mut ex, &mut |_| Ok(()));
        let n = p.changes.len();
        if at < n {
            prop_assert!(!rep.ok);
            prop_assert_eq!(rep.done.len(), at);
            prop_assert_eq!(rep.not_run.len(), n - at - 1);
        } else {
            prop_assert!(rep.ok);
            prop_assert_eq!(rep.done.len(), n);
        }
    }
}
