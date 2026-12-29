//! Property tests: random edit sequences on real golden documents.
//!
//! For every step: a successful op is stable under write→parse (equal tree and equal IR),
//! is idempotent (a second application changes nothing), and introduces no validation
//! error; a failed op leaves the document untouched. Unknown nodes injected before the
//! edits survive all of them.

use std::path::PathBuf;

use proptest::prelude::*;
use tia_ir::xml::model::FlgItem;
use tia_ir::xml::*;

fn goldens() -> Vec<String> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/lad");
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "xml"))
        .collect();
    v.sort();
    v.into_iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect()
}

const UNKNOWN_ELEMENT: &str = "<FutureInfo a='b'><Inner>t&amp;x</Inner></FutureInfo>";
const UNKNOWN_ATTR: &str = "FutureAttr=\"x &lt; y\"";

fn inject_unknowns(src: &str) -> String {
    let s = src.replacen(
        "  <Engineering version=\"V21\" />",
        &format!("  <Engineering version=\"V21\" />\n  {UNKNOWN_ELEMENT}"),
        1,
    );
    s.replacen(" ID=\"0\">", &format!(" ID=\"0\" {UNKNOWN_ATTR}>"), 1)
}

const TEXTS: &[&str] = &[
    "",
    "Start",
    "Motor <on> & \"off\"",
    "Ünïcödé ✓",
    "  spaced  ",
    "a'b",
];

type Seed = (u8, u16, u16, u8);

fn bool_members(d: &SimaticDocument) -> Vec<String> {
    d.model()
        .interface
        .iter()
        .filter(|s| s.name != "Return")
        .flat_map(|s| s.members.iter())
        .filter(|m| m.datatype == "Bool")
        .map(|m| m.name.clone())
        .collect()
}

fn net_ref(d: &SimaticDocument, a: u16) -> Option<NetworkRef> {
    let nets = d.model().networks;
    if nets.is_empty() {
        return None;
    }
    nets[a as usize % nets.len()].id.clone().map(NetworkRef::Id)
}

fn op_from_seed(d: &SimaticDocument, (kind, a, b, t): Seed) -> Option<EditOp> {
    let m = d.model();
    let bools = bool_members(d);
    let pick_bool =
        |x: u16| -> Option<String> { (!bools.is_empty()).then(|| bools[x as usize % bools.len()].clone()) };
    let text = TEXTS[t as usize % TEXTS.len()].to_string();
    let members: Vec<MemberPath> = m
        .interface
        .iter()
        .filter(|s| s.name != "Return")
        .flat_map(|s| {
            s.members
                .iter()
                .map(|x| MemberPath::new(&s.name, &[x.name.as_str()]))
        })
        .collect();
    let pick_member = |x: u16| -> Option<MemberPath> {
        (!members.is_empty()).then(|| members[x as usize % members.len()].clone())
    };
    Some(match kind % 15 {
        0 => {
            let mut ins = Vec::new();
            if let (Some(x), Some(y)) = (pick_bool(a), pick_bool(b)) {
                ins.push(InstructionSpec {
                    instruction: BoxSpec::Part(PartSpec {
                        name: "Contact".into(),
                        ..Default::default()
                    }),
                    inputs: vec![
                        PinConnection {
                            pin: "in".into(),
                            endpoint: Endpoint::Powerrail,
                        },
                        PinConnection {
                            pin: "operand".into(),
                            endpoint: Endpoint::Operand(OperandSpec::local(&x)),
                        },
                    ],
                    outputs: vec![],
                });
                ins.push(InstructionSpec {
                    instruction: BoxSpec::Part(PartSpec {
                        name: "Coil".into(),
                        ..Default::default()
                    }),
                    inputs: vec![
                        PinConnection {
                            pin: "in".into(),
                            endpoint: Endpoint::Pin {
                                uid: "1".into(),
                                pin: "out".into(),
                            },
                        },
                        PinConnection {
                            pin: "operand".into(),
                            endpoint: Endpoint::Operand(OperandSpec::local(&y)),
                        },
                    ],
                    outputs: vec![],
                });
            }
            let n = m.networks.len();
            let index = if b % 2 == 0 {
                None
            } else {
                Some(a as usize % (n + 1))
            };
            EditOp::AddNetwork {
                index,
                network: NetworkSpec {
                    language: "LAD".into(),
                    title: Some(text),
                    comment: None,
                    culture: None,
                    instructions: ins,
                    source_xml: None,
                },
            }
        }
        1 => EditOp::DeleteNetwork {
            network: net_ref(d, a)?,
        },
        2 => EditOp::MoveNetwork {
            network: net_ref(d, a)?,
            to: b as usize % m.networks.len().max(1),
        },
        3 => EditOp::SetNetworkTitle {
            network: net_ref(d, a)?,
            culture: None,
            text,
        },
        4 => EditOp::SetNetworkComment {
            network: net_ref(d, a)?,
            culture: if b % 3 == 0 { Some("de-DE".into()) } else { None },
            text,
        },
        5 => EditOp::AddInstruction {
            network: net_ref(d, a)?,
            instruction: InstructionSpec {
                instruction: BoxSpec::Part(PartSpec {
                    name: if b % 2 == 0 { "Contact" } else { "Coil" }.into(),
                    ..Default::default()
                }),
                inputs: vec![
                    PinConnection {
                        pin: "in".into(),
                        endpoint: Endpoint::Powerrail,
                    },
                    PinConnection {
                        pin: "operand".into(),
                        endpoint: Endpoint::Operand(OperandSpec::local(&pick_bool(b)?)),
                    },
                ],
                outputs: if b % 2 == 0 {
                    vec![PinConnection {
                        pin: "out".into(),
                        endpoint: Endpoint::Open,
                    }]
                } else {
                    vec![]
                },
            },
        },
        6 | 13 => {
            let nr = net_ref(d, a)?;
            let NetworkRef::Id(id) = &nr else { return None };
            let net = m.networks.iter().find(|n| n.id.as_deref() == Some(id.as_str()))?;
            let NetworkBody::FlgNet(f) = &net.body else {
                return None;
            };
            if kind % 15 == 6 {
                let uids: Vec<String> = f
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        FlgItem::Access(x)
                            if x.root_symbol().is_some_and(|s| bools.iter().any(|b| b == s)) =>
                        {
                            x.uid.clone()
                        }
                        _ => None,
                    })
                    .collect();
                if uids.is_empty() {
                    return None;
                }
                EditOp::SetOperand {
                    network: nr,
                    uid: uids[b as usize % uids.len()].clone(),
                    operand: OperandSpec::local(&pick_bool(b / 3)?),
                }
            } else {
                let contacts: Vec<String> = f
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        FlgItem::Part(x) if x.name == "Contact" => Some(x.uid.clone()),
                        _ => None,
                    })
                    .collect();
                if contacts.is_empty() {
                    return None;
                }
                let negated = if b % 2 == 0 {
                    vec!["operand".to_string()]
                } else {
                    vec![]
                };
                EditOp::ReplaceInstruction {
                    network: nr,
                    uid: contacts[b as usize % contacts.len()].clone(),
                    with: BoxSpec::Part(PartSpec {
                        name: "Contact".into(),
                        negated,
                        ..Default::default()
                    }),
                }
            }
        }
        7 => {
            let secs: Vec<String> = m
                .interface
                .iter()
                .filter(|s| s.name != "Return")
                .map(|s| s.name.clone())
                .collect();
            if secs.is_empty() {
                return None;
            }
            EditOp::AddMember {
                section: secs[a as usize % secs.len()].clone(),
                parent: vec![],
                member: MemberSpec {
                    name: format!("pm{}", b % 7),
                    datatype: ["Bool", "Int", "Real"][t as usize % 3].into(),
                    comment: (t % 2 == 0).then(|| text.clone()).filter(|c| !c.is_empty()),
                    ..Default::default()
                },
                index: (a % 3 == 0).then_some(0),
            }
        }
        8 => EditOp::ModifyMember {
            member: pick_member(a)?,
            changes: MemberChanges {
                comment: Some(text),
                start_value: (b % 3 == 0).then(String::new),
                ..Default::default()
            },
        },
        9 => EditOp::DeleteMember {
            member: pick_member(a)?,
        },
        10 => EditOp::RenameSymbol {
            from: pick_member(a)?.path[0].clone(),
            to: format!("r{}", b % 5),
        },
        11 => EditOp::SetComment {
            target: if b % 2 == 0 {
                CommentTarget::Block
            } else {
                CommentTarget::BlockTitle
            },
            culture: None,
            text,
        },
        12 => EditOp::SetAttribute {
            target: AttributeTarget::Block,
            name: ["HeaderAuthor", "HeaderFamily", "HeaderName"][b as usize % 3].into(),
            value: Some(text),
        },
        _ => {
            let mp = pick_member(a)?;
            EditOp::ChangeType {
                member: mp,
                datatype: ["Bool", "Int", "Word"][b as usize % 3].into(),
                version: None,
            }
        }
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    #[test]
    fn random_edit_sequences(g in 0usize..68, seeds in prop::collection::vec((any::<u8>(), any::<u16>(), any::<u16>(), any::<u8>()), 1..10)) {
        let all = goldens();
        let src = inject_unknowns(&all[g % all.len()]);
        let mut d = SimaticDocument::parse(&src).unwrap();
        prop_assert_eq!(d.write(), src.clone());
        let base_errors = d.validate().into_iter().filter(|i| i.severity == Severity::Error).count();
        prop_assert_eq!(base_errors, 0);
        for s in seeds {
            let Some(op) = op_from_seed(&d, s) else { continue };
            let before = d.clone();
            match d.apply(&op) {
                Ok(_) => {
                    let text = d.write();
                    let re = SimaticDocument::parse(&text).unwrap();
                    prop_assert_eq!(&re, &d, "tree differs after write/parse: {:?}", op);
                    prop_assert_eq!(re.model(), d.model());
                    let snapshot = d.clone();
                    let again = d.apply(&op);
                    prop_assert!(again.as_ref().is_ok_and(|o| o.changes.is_empty()), "not idempotent: {:?} -> {:?}", op, again);
                    prop_assert_eq!(&snapshot, &d);
                    let errs: Vec<_> = d.validate().into_iter().filter(|i| i.severity == Severity::Error).collect();
                    prop_assert!(errs.is_empty(), "{:?} -> {:?}", op, errs);
                }
                Err(_) => prop_assert_eq!(&before, &d, "failed op changed the document: {:?}", op),
            }
        }
        let out = d.write();
        prop_assert!(out.contains(UNKNOWN_ELEMENT), "unknown element lost");
        prop_assert!(out.contains(UNKNOWN_ATTR), "unknown attribute lost");
        let re = SimaticDocument::parse(&out).unwrap();
        prop_assert_eq!(re.model(), d.model());
        prop_assert!(d.model().unknown.iter().any(|u| u.name == "FutureInfo"));
    }
}

/// Guard against a vacuous property: every op kind of the generator succeeds on the goldens.
#[test]
fn generator_exercises_every_op_kind() {
    let all = goldens();
    let mut ok = [0usize; 15];
    for (gi, src) in all.iter().enumerate() {
        for kind in 0u8..15 {
            for i in 0u16..4 {
                let mut d = SimaticDocument::parse(src).unwrap();
                let seed = (kind, i + gi as u16, i * 7 + 1, (i as u8) + 1);
                if let Some(op) = op_from_seed(&d, seed)
                    && d.apply(&op).is_ok_and(|o| !o.changes.is_empty())
                {
                    ok[kind as usize] += 1;
                }
            }
        }
    }
    assert!(ok.iter().all(|&n| n > 0), "successful ops per kind: {ok:?}");
    eprintln!("successful ops per kind: {ok:?}");
}
