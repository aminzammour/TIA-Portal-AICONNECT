//! Unit tests for every typed edit op and for validation, on real TIA V21 goldens.

use std::path::PathBuf;

use tia_ir::xml::model::{FlgItem, Operand, WireEnd};
use tia_ir::xml::*;

fn golden(name: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden/lad")
        .join(format!("{name}.xml"));
    std::fs::read_to_string(p).unwrap()
}

fn doc(name: &str) -> SimaticDocument {
    SimaticDocument::parse(&golden(name)).unwrap()
}

/// Applies an op, checks write→parse equality, no validation errors, and idempotence.
fn apply_ok(d: &mut SimaticDocument, op: &EditOp) -> EditOutcome {
    let out = d.apply(op).unwrap_or_else(|e| panic!("{op:?}: {e}"));
    let re = SimaticDocument::parse(&d.write()).expect("output parses");
    assert_eq!(&re, d, "write/parse not stable after {op:?}");
    assert_eq!(re.model(), d.model());
    let errors: Vec<_> = d
        .validate()
        .into_iter()
        .filter(|i| i.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{op:?}: {errors:?}");
    let before = d.clone();
    let again = d.apply(op).unwrap_or_else(|e| panic!("second {op:?}: {e}"));
    assert!(
        again.changes.is_empty(),
        "not idempotent: {op:?} -> {:?}",
        again.changes
    );
    assert_eq!(&before, d);
    out
}

fn apply_err(d: &mut SimaticDocument, op: &EditOp) -> EditError {
    let before = d.clone();
    let e = d.apply(op).expect_err("op should fail");
    assert_eq!(&before, d, "failed op changed the document");
    e
}

fn contact_coil(a: &str, q: &str) -> Vec<InstructionSpec> {
    vec![
        InstructionSpec {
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
                    endpoint: Endpoint::Operand(OperandSpec::local(a)),
                },
            ],
            outputs: vec![],
        },
        // UIds in a fresh network: Contact=1, Access=2, wires 3,4; Coil=5.
        InstructionSpec {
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
                    endpoint: Endpoint::Operand(OperandSpec::local(q)),
                },
            ],
            outputs: vec![],
        },
    ]
}

fn lad_net(title: &str, ins: Vec<InstructionSpec>) -> NetworkSpec {
    NetworkSpec {
        language: "LAD".into(),
        title: Some(title.into()),
        comment: None,
        culture: None,
        instructions: ins,
        source_xml: None,
    }
}

fn flg(d: &SimaticDocument, n: usize) -> tia_ir::xml::model::FlgNet {
    match d.model().networks[n].body.clone() {
        NetworkBody::FlgNet(f) => f,
        b => panic!("{b:?}"),
    }
}

#[test]
fn add_network_then_delete_restores_bytes() {
    let src = golden("01_contact_coil");
    let mut d = SimaticDocument::parse(&src).unwrap();
    let out = apply_ok(
        &mut d,
        &EditOp::AddNetwork {
            index: None,
            network: lad_net("Second", contact_coil("a", "q")),
        },
    );
    assert_eq!(out.created.len(), 1);
    let m = d.model();
    assert_eq!(m.networks.len(), 2);
    assert_eq!(m.networks[1].title[0].text, "Second");
    assert_eq!(m.networks[1].title[0].culture, "en-US");
    let f = flg(&d, 1);
    assert_eq!(f.parts.len(), 4);
    assert_eq!(f.wires.len(), 4);
    assert!(matches!(&f.wires[0].ends[0], WireEnd::Powerrail));
    // Layout in TIA's style: canonical writer reproduces the edited document exactly.
    assert_eq!(d.write_canonical(), d.write());
    let id = out.created[0].clone();
    apply_ok(
        &mut d,
        &EditOp::DeleteNetwork {
            network: NetworkRef::Id(id),
        },
    );
    assert_eq!(d.write(), src);
}

#[test]
fn add_network_at_index_move_and_delete() {
    let src = golden("67_multi_network");
    let mut d = SimaticDocument::parse(&src).unwrap();
    let n0 = d.model().networks.len();
    let out = apply_ok(
        &mut d,
        &EditOp::AddNetwork {
            index: Some(0),
            network: lad_net("First", vec![]),
        },
    );
    let id = out.created[0].clone();
    assert_eq!(d.model().networks[0].id.as_deref(), Some(id.as_str()));
    apply_ok(
        &mut d,
        &EditOp::MoveNetwork {
            network: NetworkRef::Id(id.clone()),
            to: n0,
        },
    );
    assert_eq!(d.model().networks[n0].id.as_deref(), Some(id.as_str()));
    apply_ok(
        &mut d,
        &EditOp::DeleteNetwork {
            network: NetworkRef::Id(id),
        },
    );
    assert_eq!(d.write(), src);
    let e = apply_err(
        &mut d,
        &EditOp::AddNetwork {
            index: Some(99),
            network: lad_net("x", vec![]),
        },
    );
    assert_eq!(e.code, "INVALID_ARGUMENT");
}

#[test]
fn move_network_round_trip() {
    let src = golden("67_multi_network");
    let mut d = SimaticDocument::parse(&src).unwrap();
    let id = d.model().networks[0].id.clone().unwrap();
    apply_ok(
        &mut d,
        &EditOp::MoveNetwork {
            network: NetworkRef::Id(id.clone()),
            to: 2,
        },
    );
    assert_eq!(d.model().networks[2].id.as_deref(), Some(id.as_str()));
    apply_ok(
        &mut d,
        &EditOp::MoveNetwork {
            network: NetworkRef::Id(id),
            to: 0,
        },
    );
    assert_eq!(d.write(), src);
}

#[test]
fn delete_network_by_index_and_missing_id() {
    let mut d = doc("67_multi_network");
    let n = d.model().networks.len();
    let out = d
        .apply(&EditOp::DeleteNetwork {
            network: NetworkRef::Index(1),
        })
        .unwrap();
    assert_eq!(out.changes[0].kind, ChangeKind::Removed);
    assert_eq!(d.model().networks.len(), n - 1);
    let out = d
        .apply(&EditOp::DeleteNetwork {
            network: NetworkRef::Id("FFFF".into()),
        })
        .unwrap();
    assert!(out.changes.is_empty() && out.note.is_some());
    assert_eq!(
        apply_err(
            &mut d,
            &EditOp::DeleteNetwork {
                network: NetworkRef::Index(42)
            }
        )
        .code,
        "NETWORK_NOT_FOUND"
    );
}

#[test]
fn replace_network_keeps_ids() {
    let mut d = doc("01_contact_coil");
    let id = d.model().networks[0].id.clone();
    let out = apply_ok(
        &mut d,
        &EditOp::ReplaceNetwork {
            network: NetworkRef::Index(0),
            with: lad_net("Replaced", contact_coil("q", "q")),
        },
    );
    assert_eq!(out.changes[0].kind, ChangeKind::Modified);
    let m = d.model();
    assert_eq!(m.networks[0].id, id);
    assert_eq!(m.networks[0].title[0].text, "Replaced");
    let f = flg(&d, 0);
    assert!(
        f.parts
            .iter()
            .filter_map(|p| if let FlgItem::Access(a) = p {
                a.root_symbol()
            } else {
                None
            })
            .all(|s| s == "q")
    );
}

#[test]
fn network_title_and_comment() {
    let src = golden("01_contact_coil");
    let mut d = SimaticDocument::parse(&src).unwrap();
    apply_ok(
        &mut d,
        &EditOp::SetNetworkTitle {
            network: NetworkRef::Index(0),
            culture: None,
            text: "Motor <on> & \"run\"".into(),
        },
    );
    apply_ok(
        &mut d,
        &EditOp::SetNetworkComment {
            network: NetworkRef::Index(0),
            culture: None,
            text: "Comment".into(),
        },
    );
    assert_eq!(d.model().networks[0].title[0].text, "Motor <on> & \"run\"");
    assert!(d.write().contains("<Text>Motor &lt;on&gt; &amp; \"run\"</Text>"));
    // A second culture adds an item.
    apply_ok(
        &mut d,
        &EditOp::SetNetworkTitle {
            network: NetworkRef::Index(0),
            culture: Some("de-DE".into()),
            text: "Motor".into(),
        },
    );
    assert_eq!(d.model().networks[0].title.len(), 2);
    let mut d = SimaticDocument::parse(&src).unwrap();
    apply_ok(
        &mut d,
        &EditOp::SetNetworkTitle {
            network: NetworkRef::Index(0),
            culture: None,
            text: "x".into(),
        },
    );
    apply_ok(
        &mut d,
        &EditOp::SetNetworkTitle {
            network: NetworkRef::Index(0),
            culture: None,
            text: "".into(),
        },
    );
    assert_eq!(d.write(), src);
}

#[test]
fn add_instruction_branch_and_idempotence() {
    let mut d = doc("01_contact_coil");
    // A second coil on the contact output (parallel branch on the existing wire 27).
    let ins = InstructionSpec {
        instruction: BoxSpec::Part(PartSpec {
            name: "SCoil".into(),
            ..Default::default()
        }),
        inputs: vec![
            PinConnection {
                pin: "in".into(),
                endpoint: Endpoint::Pin {
                    uid: "23".into(),
                    pin: "out".into(),
                },
            },
            PinConnection {
                pin: "operand".into(),
                endpoint: Endpoint::Operand(OperandSpec::local("q")),
            },
        ],
        outputs: vec![],
    };
    let out = apply_ok(
        &mut d,
        &EditOp::AddInstruction {
            network: NetworkRef::Index(0),
            instruction: ins.clone(),
        },
    );
    assert_eq!(out.created, vec!["29".to_string()]);
    let f = flg(&d, 0);
    let w27 = f.wires.iter().find(|w| w.uid == "27").unwrap();
    assert_eq!(w27.ends.len(), 3);
    assert!(
        f.parts
            .iter()
            .any(|p| matches!(p, FlgItem::Part(p) if p.name == "SCoil" && p.uid == "29"))
    );
    assert_eq!(d.write_canonical(), d.write());
    // Unknown source pin.
    let mut bad = ins.clone();
    bad.inputs[0].endpoint = Endpoint::Pin {
        uid: "999".into(),
        pin: "out".into(),
    };
    assert_eq!(
        apply_err(
            &mut d,
            &EditOp::AddInstruction {
                network: NetworkRef::Index(0),
                instruction: bad
            }
        )
        .code,
        "UID_NOT_FOUND"
    );
}

#[test]
fn add_instruction_type_mismatch_is_refused() {
    let mut d = doc("08_eq_int");
    let int_member = d
        .model()
        .interface
        .iter()
        .flat_map(|s| s.members.clone())
        .find(|m| m.datatype == "Int")
        .unwrap()
        .name;
    let ins = InstructionSpec {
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
                endpoint: Endpoint::Operand(OperandSpec::local(&int_member)),
            },
        ],
        outputs: vec![PinConnection {
            pin: "out".into(),
            endpoint: Endpoint::Open,
        }],
    };
    let e = apply_err(
        &mut d,
        &EditOp::AddInstruction {
            network: NetworkRef::Index(0),
            instruction: ins,
        },
    );
    assert_eq!(e.code, "VALIDATION");
    assert!(e.issues.iter().any(|i| i.code == "TYPE_MISMATCH"), "{e}");
}

#[test]
fn powerrail_only_in_lad() {
    let mut d = doc("01_contact_coil");
    let spec = NetworkSpec {
        language: "FBD".into(),
        title: None,
        comment: None,
        culture: None,
        instructions: vec![],
        source_xml: None,
    };
    apply_ok(
        &mut d,
        &EditOp::AddNetwork {
            index: None,
            network: spec,
        },
    );
    let ins = InstructionSpec {
        instruction: BoxSpec::Part(PartSpec {
            name: "Coil".into(),
            ..Default::default()
        }),
        inputs: vec![PinConnection {
            pin: "in".into(),
            endpoint: Endpoint::Powerrail,
        }],
        outputs: vec![],
    };
    assert_eq!(
        apply_err(
            &mut d,
            &EditOp::AddInstruction {
                network: NetworkRef::Index(1),
                instruction: ins
            }
        )
        .code,
        "INVALID_ARGUMENT"
    );
}

#[test]
fn add_call_with_instance() {
    let mut d = doc("26_ton_fb");
    let ins = InstructionSpec {
        instruction: BoxSpec::Call(CallSpec {
            name: "FC_Scale".into(),
            block_type: "FC".into(),
            instance: None,
            parameters: vec![ParameterSpec {
                name: "Raw".into(),
                section: "Input".into(),
                data_type: "Time".into(),
            }],
        }),
        inputs: vec![
            PinConnection {
                pin: "en".into(),
                endpoint: Endpoint::Powerrail,
            },
            PinConnection {
                pin: "Raw".into(),
                endpoint: Endpoint::Operand(OperandSpec::local("elapsed")),
            },
        ],
        outputs: vec![],
    };
    apply_ok(
        &mut d,
        &EditOp::AddInstruction {
            network: NetworkRef::Index(0),
            instruction: ins.clone(),
        },
    );
    // A Bool operand on a Time parameter is refused.
    let mut bad = ins;
    if let BoxSpec::Call(c) = &mut bad.instruction {
        c.name = "FC_Other".into();
    }
    bad.inputs[1].endpoint = Endpoint::Operand(OperandSpec::local("start"));
    let e = apply_err(
        &mut d,
        &EditOp::AddInstruction {
            network: NetworkRef::Index(0),
            instruction: bad,
        },
    );
    assert!(e.issues.iter().any(|i| i.code == "TYPE_MISMATCH"), "{e}");
}

#[test]
fn replace_instruction_and_set_operand() {
    let mut d = doc("01_contact_coil");
    let neg = BoxSpec::Part(PartSpec {
        name: "Contact".into(),
        negated: vec!["operand".into()],
        ..Default::default()
    });
    apply_ok(
        &mut d,
        &EditOp::ReplaceInstruction {
            network: NetworkRef::Index(0),
            uid: "23".into(),
            with: neg,
        },
    );
    // Same text as the real export of a negated contact (02_i_contact).
    assert!(d.write().contains("<Part Name=\"Contact\" UId=\"23\">\n                  <Negated Name=\"operand\" />\n                </Part>"));
    apply_ok(
        &mut d,
        &EditOp::SetOperand {
            network: NetworkRef::Index(0),
            uid: "21".into(),
            operand: OperandSpec::local("q"),
        },
    );
    let f = flg(&d, 0);
    let FlgItem::Access(a) = f.part("21").unwrap() else {
        panic!()
    };
    assert_eq!(a.root_symbol(), Some("q"));
    let e = apply_err(
        &mut d,
        &EditOp::SetOperand {
            network: NetworkRef::Index(0),
            uid: "21".into(),
            operand: OperandSpec::local("nope"),
        },
    );
    assert!(e.issues.iter().any(|i| i.code == "SYMBOL_UNKNOWN"));
    assert_eq!(
        apply_err(
            &mut d,
            &EditOp::SetOperand {
                network: NetworkRef::Index(0),
                uid: "23".into(),
                operand: OperandSpec::local("q")
            }
        )
        .code,
        "UID_NOT_FOUND"
    );
    // Literal and typed constants, array index.
    apply_ok(
        &mut d,
        &EditOp::SetOperand {
            network: NetworkRef::Index(0),
            uid: "21".into(),
            operand: OperandSpec::Global {
                path: vec![ComponentSpec {
                    name: "Tags".into(),
                    index: vec![OperandSpec::Literal {
                        value: "3".into(),
                        data_type: "DInt".into(),
                    }],
                }],
            },
        },
    );
    let f = flg(&d, 0);
    let FlgItem::Access(a) = f.part("21").unwrap() else {
        panic!()
    };
    let Operand::Symbol { components } = &a.operand else {
        panic!()
    };
    assert_eq!(components[0].access_modifier.as_deref(), Some("Array"));
}

#[test]
fn add_member_layout_collisions_and_delete() {
    let src = golden("01_contact_coil");
    let mut d = SimaticDocument::parse(&src).unwrap();
    let m = MemberSpec {
        name: "x".into(),
        datatype: "Int".into(),
        ..Default::default()
    };
    apply_ok(
        &mut d,
        &EditOp::AddMember {
            section: "InOut".into(),
            parent: vec![],
            member: m.clone(),
            index: None,
        },
    );
    assert!(d.write().contains(
        "<Section Name=\"InOut\">\n            <Member Name=\"x\" Datatype=\"Int\" />\n          </Section>"
    ));
    // Different definition, same name -> collision; same name in another section too.
    let m2 = MemberSpec {
        datatype: "Real".into(),
        ..m.clone()
    };
    assert_eq!(
        apply_err(
            &mut d,
            &EditOp::AddMember {
                section: "InOut".into(),
                parent: vec![],
                member: m2,
                index: None
            }
        )
        .code,
        "NAME_COLLISION"
    );
    assert_eq!(
        apply_err(
            &mut d,
            &EditOp::AddMember {
                section: "Temp".into(),
                parent: vec![],
                member: m.clone(),
                index: None
            }
        )
        .code,
        "NAME_COLLISION"
    );
    apply_ok(
        &mut d,
        &EditOp::DeleteMember {
            member: MemberPath::new("InOut", &["x"]),
        },
    );
    assert_eq!(d.write(), src);
    // Struct with comment, start value and attributes, at index 0.
    let s = MemberSpec {
        name: "cfg".into(),
        datatype: "Struct".into(),
        comment: Some("settings".into()),
        attributes: vec![BoolAttrSpec {
            name: "ExternalAccessible".into(),
            value: false,
        }],
        members: vec![MemberSpec {
            name: "limit".into(),
            datatype: "Int".into(),
            start_value: Some("10".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    apply_ok(
        &mut d,
        &EditOp::AddMember {
            section: "Input".into(),
            parent: vec![],
            member: s,
            index: Some(0),
        },
    );
    let mm = d.model();
    let cfg = &mm.interface[0].members[0];
    assert_eq!(cfg.name, "cfg");
    assert_eq!(cfg.comment[0].text, "settings");
    assert_eq!(cfg.members[0].start_value.as_ref().unwrap().value, "10");
    apply_ok(
        &mut d,
        &EditOp::AddMember {
            section: "Input".into(),
            parent: vec!["cfg".into()],
            member: MemberSpec {
                name: "on".into(),
                datatype: "Bool".into(),
                ..Default::default()
            },
            index: None,
        },
    );
    assert_eq!(d.model().interface[0].members[0].members.len(), 2);
    assert_eq!(
        apply_err(
            &mut d,
            &EditOp::AddMember {
                section: "Nope".into(),
                parent: vec![],
                member: m,
                index: None
            }
        )
        .code,
        "SECTION_NOT_FOUND"
    );
}

#[test]
fn modify_member_and_change_type() {
    let mut d = doc("26_ton_fb");
    let p = MemberPath::new("Input", &["start"]);
    apply_ok(
        &mut d,
        &EditOp::ModifyMember {
            member: p.clone(),
            changes: MemberChanges {
                start_value: Some("true".into()),
                comment: Some("Start button".into()),
                remanence: Some("Retain".into()),
                attributes: vec![BoolAttrSpec {
                    name: "ExternalWritable".into(),
                    value: false,
                }],
                ..Default::default()
            },
        },
    );
    let m = d.model();
    let s = &m.interface[0].members[0];
    assert_eq!(s.start_value.as_ref().unwrap().value, "true");
    assert_eq!(s.comment[0].text, "Start button");
    assert_eq!(s.remanence.as_deref(), Some("Retain"));
    assert!(
        s.attributes
            .iter()
            .any(|a| a.name == "ExternalWritable" && a.value == "false")
    );
    // Removing again.
    apply_ok(
        &mut d,
        &EditOp::ModifyMember {
            member: p.clone(),
            changes: MemberChanges {
                start_value: Some(String::new()),
                comment: Some(String::new()),
                ..Default::default()
            },
        },
    );
    assert!(d.model().interface[0].members[0].start_value.is_none());
    assert!(d.model().interface[0].members[0].comment.is_empty());
    // Change the timer type: informative instance interface is dropped, version kept as given.
    apply_ok(
        &mut d,
        &EditOp::ChangeType {
            member: MemberPath::new("Static", &["T1"]),
            datatype: "TOF_TIME".into(),
            version: Some("1.0".into()),
        },
    );
    let m = d.model();
    let t1 = m
        .interface
        .iter()
        .find(|s| s.name == "Static")
        .unwrap()
        .members
        .iter()
        .find(|x| x.name == "T1")
        .unwrap()
        .clone();
    assert_eq!(t1.datatype, "TOF_TIME");
    assert!(t1.sections.is_empty());
    assert!(
        d.write()
            .contains("<Member Name=\"T1\" Datatype=\"TOF_TIME\" Version=\"1.0\"")
    );
    // Bool -> Int on a contact operand is refused.
    let e = apply_err(
        &mut d,
        &EditOp::ChangeType {
            member: p,
            datatype: "Int".into(),
            version: None,
        },
    );
    assert!(e.issues.iter().any(|i| i.code == "TYPE_MISMATCH"), "{e}");
}

#[test]
fn rename_symbol_updates_references() {
    let mut d = doc("01_contact_coil");
    let out = apply_ok(
        &mut d,
        &EditOp::RenameSymbol {
            from: "a".into(),
            to: "start".into(),
        },
    );
    assert_eq!(out.changes.len(), 2);
    let m = d.model();
    assert_eq!(m.interface[0].members[0].name, "start");
    let f = flg(&d, 0);
    let FlgItem::Access(a) = f.part("21").unwrap() else {
        panic!()
    };
    assert_eq!(a.root_symbol(), Some("start"));
    assert_eq!(
        apply_err(
            &mut d,
            &EditOp::RenameSymbol {
                from: "start".into(),
                to: "Q".into()
            }
        )
        .code,
        "NAME_COLLISION"
    );
    assert_eq!(
        apply_err(
            &mut d,
            &EditOp::RenameSymbol {
                from: "zz".into(),
                to: "yy".into()
            }
        )
        .code,
        "SYMBOL_NOT_FOUND"
    );
    // Multi-instance: the Instance component follows.
    let mut d = doc("26_ton_fb");
    apply_ok(
        &mut d,
        &EditOp::RenameSymbol {
            from: "T1".into(),
            to: "Timer1".into(),
        },
    );
    let f = flg(&d, 0);
    let ton = f
        .parts
        .iter()
        .find_map(|p| {
            if let FlgItem::Part(p) = p {
                (p.name == "TON").then_some(p.clone())
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(ton.instance.unwrap().components[0].name, "Timer1");
}

#[test]
fn comments_and_attributes() {
    let src = golden("26_ton_fb");
    let mut d = SimaticDocument::parse(&src).unwrap();
    apply_ok(
        &mut d,
        &EditOp::SetComment {
            target: CommentTarget::Block,
            culture: None,
            text: "Block comment".into(),
        },
    );
    apply_ok(
        &mut d,
        &EditOp::SetComment {
            target: CommentTarget::BlockTitle,
            culture: None,
            text: "Title".into(),
        },
    );
    apply_ok(
        &mut d,
        &EditOp::SetComment {
            target: CommentTarget::Member(MemberPath::new("Output", &["elapsed"])),
            culture: None,
            text: "ET".into(),
        },
    );
    apply_ok(
        &mut d,
        &EditOp::SetComment {
            target: CommentTarget::Part {
                network: NetworkRef::Index(0),
                uid: "25".into(),
            },
            culture: None,
            text: "timer".into(),
        },
    );
    let m = d.model();
    assert_eq!(m.comment[0].text, "Block comment");
    assert_eq!(m.title[0].text, "Title");
    let f = flg(&d, 0);
    let FlgItem::Part(p) = f.part("25").unwrap() else {
        panic!()
    };
    assert_eq!(p.comment[0].text, "timer");
    apply_ok(
        &mut d,
        &EditOp::SetAttribute {
            target: AttributeTarget::Block,
            name: "HeaderAuthor".into(),
            value: Some("me".into()),
        },
    );
    assert!(d.write().contains("<HeaderAuthor>me</HeaderAuthor>"));
    apply_ok(
        &mut d,
        &EditOp::SetAttribute {
            target: AttributeTarget::Member(MemberPath::new("Input", &["start"])),
            name: "SetPoint".into(),
            value: Some("true".into()),
        },
    );
    apply_ok(
        &mut d,
        &EditOp::SetAttribute {
            target: AttributeTarget::Member(MemberPath::new("Input", &["start"])),
            name: "Accessibility".into(),
            value: Some("Public".into()),
        },
    );
    apply_ok(
        &mut d,
        &EditOp::SetAttribute {
            target: AttributeTarget::Part {
                network: NetworkRef::Index(0),
                uid: "25".into(),
            },
            name: "DisabledENO".into(),
            value: Some("true".into()),
        },
    );
    assert_eq!(
        apply_err(
            &mut d,
            &EditOp::SetAttribute {
                target: AttributeTarget::Member(MemberPath::new("Input", &["start"])),
                name: "Remanence".into(),
                value: Some("Forever".into())
            }
        )
        .code,
        "INVALID_ARGUMENT"
    );
    // Undo everything -> original bytes.
    apply_ok(
        &mut d,
        &EditOp::SetAttribute {
            target: AttributeTarget::Part {
                network: NetworkRef::Index(0),
                uid: "25".into(),
            },
            name: "DisabledENO".into(),
            value: None,
        },
    );
    apply_ok(
        &mut d,
        &EditOp::SetAttribute {
            target: AttributeTarget::Member(MemberPath::new("Input", &["start"])),
            name: "SetPoint".into(),
            value: None,
        },
    );
    apply_ok(
        &mut d,
        &EditOp::SetAttribute {
            target: AttributeTarget::Block,
            name: "HeaderAuthor".into(),
            value: Some(String::new()),
        },
    );
    for t in [
        CommentTarget::Block,
        CommentTarget::BlockTitle,
        CommentTarget::Member(MemberPath::new("Output", &["elapsed"])),
        CommentTarget::Part {
            network: NetworkRef::Index(0),
            uid: "25".into(),
        },
    ] {
        apply_ok(
            &mut d,
            &EditOp::SetComment {
                target: t,
                culture: None,
                text: String::new(),
            },
        );
    }
    assert_eq!(d.write(), src);
    // A new block attribute goes to its alphabetical position.
    apply_ok(
        &mut d,
        &EditOp::SetAttribute {
            target: AttributeTarget::Block,
            name: "LibraryConformanceStatus".into(),
            value: Some("x".into()),
        },
    );
    let names: Vec<String> = d.model().attributes.iter().map(|a| a.name.clone()).collect();
    let i = names
        .iter()
        .position(|n| n == "LibraryConformanceStatus")
        .unwrap();
    assert!(
        names[i - 1].as_str() < "LibraryConformanceStatus"
            && names[i + 1].as_str() > "LibraryConformanceStatus"
    );
}

#[test]
fn unknown_nodes_survive_edits() {
    let src = golden("01_contact_coil")
        .replace(
            "<Part Name=\"Coil\" UId=\"24\" />",
            "<Part Name=\"Coil\" UId=\"24\" FutureAttr=\"1\"><FutureChild x=\"y\">t</FutureChild></Part>",
        )
        .replace(
            "  <Engineering version=\"V21\" />",
            "  <Engineering version=\"V21\" />\n  <FutureInfo a='b' />",
        );
    let mut d = SimaticDocument::parse(&src).unwrap();
    assert_eq!(d.write(), src);
    let names: Vec<String> = d.model().unknown.iter().map(|u| u.name.clone()).collect();
    assert_eq!(names, vec!["FutureInfo".to_string(), "FutureChild".to_string()]);
    apply_ok(
        &mut d,
        &EditOp::RenameSymbol {
            from: "q".into(),
            to: "motor".into(),
        },
    );
    apply_ok(
        &mut d,
        &EditOp::AddNetwork {
            index: None,
            network: lad_net("n", contact_coil("a", "motor")),
        },
    );
    let out = d.write();
    assert!(out.contains("<FutureInfo a='b' />"));
    assert!(out.contains("FutureAttr=\"1\"><FutureChild x=\"y\">t</FutureChild></Part>"));
}

#[test]
fn validation_rules() {
    let src = golden("01_contact_coil");
    let codes = |s: &str| -> Vec<&'static str> {
        SimaticDocument::parse(s)
            .unwrap()
            .validate()
            .into_iter()
            .filter(|i| i.severity == Severity::Error)
            .map(|i| i.code)
            .collect()
    };
    assert!(codes(&src).is_empty());
    assert!(codes(&src.replace("<Wire UId=\"28\">", "<Wire UId=\"27\">")).contains(&"UID_DUPLICATE"));
    assert!(
        codes(&src.replace("<IdentCon UId=\"22\" />", "<IdentCon UId=\"99\" />")).contains(&"WIRE_DANGLING")
    );
    assert!(
        codes(&src.replace(
            "<NameCon UId=\"23\" Name=\"out\" />",
            "<NameCon UId=\"77\" Name=\"out\" />"
        ))
        .contains(&"WIRE_DANGLING")
    );
    assert!(codes(&src.replace("<ProgrammingLanguage>LAD</ProgrammingLanguage>\n        </AttributeList>\n        <ObjectList>\n          <MultilingualText ID=\"4\"", "<ProgrammingLanguage>FBD</ProgrammingLanguage>\n        </AttributeList>\n        <ObjectList>\n          <MultilingualText ID=\"4\"")).contains(&"POWERRAIL_NOT_LAD"));
    assert!(
        codes(&src.replace(
            "<Powerrail />\n                  <NameCon UId=\"23\" Name=\"in\" />",
            "<NameCon UId=\"23\" Name=\"in\" />\n                  <Powerrail />"
        ))
        .contains(&"POWERRAIL_NOT_SOURCE")
    );
    assert!(
        codes(&src.replace(
            "<Member Name=\"q\" Datatype=\"Bool\"",
            "<Member Name=\"A\" Datatype=\"Bool\""
        ))
        .contains(&"NAME_COLLISION")
    );
    assert!(codes(&src.replace("ID=\"4\"", "ID=\"5\"")).contains(&"ID_DUPLICATE"));
    assert!(
        codes(&src.replace(
            "<Member Name=\"a\" Datatype=\"Bool\"",
            "<Member Name=\"a\" Datatype=\"Int\""
        ))
        .contains(&"TYPE_MISMATCH")
    );
    assert!(
        codes(&src.replace("<Component Name=\"a\" />", "<Component Name=\"zz\" />"))
            .contains(&"SYMBOL_UNKNOWN")
    );
    assert!(
        codes(&src.replace(
            "<NameCon UId=\"24\" Name=\"in\" />",
            "<NameCon UId=\"24\" Name=\"operand\" />"
        ))
        .contains(&"PIN_MULTIPLY_DRIVEN")
    );
    assert!(SimaticDocument::parse("<Document><x></Document>").is_err());
    assert_eq!(
        SimaticDocument::parse("<Other />").unwrap_err().code,
        "NOT_SIMATICML"
    );
}

#[test]
fn apply_all_is_atomic() {
    let src = golden("01_contact_coil");
    let mut d = SimaticDocument::parse(&src).unwrap();
    let ops = vec![
        EditOp::SetNetworkTitle {
            network: NetworkRef::Index(0),
            culture: None,
            text: "t".into(),
        },
        EditOp::DeleteNetwork {
            network: NetworkRef::Index(5),
        },
    ];
    let (i, e) = d.apply_all(&ops).unwrap_err();
    assert_eq!((i, e.code), (1, "NETWORK_NOT_FOUND"));
    assert_eq!(d.write(), src);
}

#[test]
fn ops_from_json() {
    let j = r#"[
      {"op":"set_network_title","network":{"index":0},"text":"Start"},
      {"op":"add_member","section":"Temp","member":{"name":"tmp","datatype":"Int"}},
      {"op":"add_instruction","network":{"index":0},"instruction":{
         "instruction":{"part":{"name":"Coil"}},
         "inputs":[{"pin":"in","endpoint":{"pin":{"uid":"23","pin":"out"}}},
                   {"pin":"operand","endpoint":{"operand":{"local":{"path":[{"name":"a"}]}}}}]}},
      {"op":"set_attribute","target":"block","name":"HeaderVersion","value":"0.2"},
      {"op":"rename_symbol","from":"tmp","to":"scratch"}
    ]"#;
    let ops: Vec<EditOp> = serde_json::from_str(j).unwrap();
    let mut d = doc("01_contact_coil");
    let outs = d.apply_all(&ops).unwrap();
    assert!(outs.iter().all(|o| !o.changes.is_empty()));
    serde_json::to_string(&outs).unwrap();
}

/// SCL body view, built from the element names of the shipped SCL/Common XSDs (no SCL golden
/// yet: **[VERIFY]** against a real export).
#[test]
fn scl_body_tokens() {
    let src = golden("01_contact_coil");
    let start = src.find("<FlgNet").unwrap();
    let end = src.find("</FlgNet>").unwrap() + "</FlgNet>".len();
    let scl = "<StructuredText xmlns=\"http://www.siemens.com/automation/Openness/SW/NetworkSource/StructuredText/v4\"><Access Scope=\"LocalVariable\" UId=\"21\"><Symbol><Component Name=\"q\" /></Symbol></Access><Blank /><Token Text=\":=\" UId=\"22\" /><Blank /><Access Scope=\"LocalVariable\" UId=\"23\"><Symbol><Component Name=\"a\" /></Symbol></Access><Token Text=\";\" UId=\"24\" /><NewLine /></StructuredText>";
    let s = format!("{}{}{}", &src[..start], scl, &src[end..]).replace("<ProgrammingLanguage>LAD</ProgrammingLanguage>\n        </AttributeList>\n        <ObjectList>\n          <MultilingualText ID=\"4\"", "<ProgrammingLanguage>SCL</ProgrammingLanguage>\n        </AttributeList>\n        <ObjectList>\n          <MultilingualText ID=\"4\"");
    let mut d = SimaticDocument::parse(&s).unwrap();
    assert_eq!(d.write(), s);
    let NetworkBody::Scl(b) = d.model().networks[0].body.clone() else {
        panic!()
    };
    assert_eq!(b.source_text(), "#q := #a;\n");
    apply_ok(
        &mut d,
        &EditOp::RenameSymbol {
            from: "a".into(),
            to: "start".into(),
        },
    );
    let NetworkBody::Scl(b) = d.model().networks[0].body.clone() else {
        panic!()
    };
    assert_eq!(b.source_text(), "#q := #start;\n");
}

/// Regression (shape seen in real V21 exports that compile cleanly): a bit slice of a DInt
/// member (`SliceAccessModifier="x3"`) on a contact is Bool, not DInt.
#[test]
fn slice_access_types_follow_the_slice() {
    let src = golden("01_contact_coil").replace(
        "<Member Name=\"a\" Datatype=\"Bool\"",
        "<Member Name=\"a\" Datatype=\"DInt\"",
    );
    let errors = |s: &str| -> Vec<&'static str> {
        SimaticDocument::parse(s)
            .unwrap()
            .validate()
            .into_iter()
            .filter(|i| i.severity == Severity::Error)
            .map(|i| i.code)
            .collect()
    };
    assert_eq!(errors(&src), vec!["TYPE_MISMATCH"]);
    let bit = src.replace(
        "<Component Name=\"a\" />",
        "<Component Name=\"a\" SliceAccessModifier=\"x3\" />",
    );
    assert!(errors(&bit).is_empty(), "{:?}", errors(&bit));
    let byte = src.replace(
        "<Component Name=\"a\" />",
        "<Component Name=\"a\" SliceAccessModifier=\"b0\" />",
    );
    assert_eq!(errors(&byte), vec!["TYPE_MISMATCH"]);
}

/// Real V21 exports write an empty LAD network as `<NetworkSource />`; add_network without
/// instructions does the same, and add_instruction creates the FlgNet on demand.
#[test]
fn empty_network_shape_and_first_instruction() {
    let mut d = doc("01_contact_coil");
    apply_ok(
        &mut d,
        &EditOp::AddNetwork {
            index: None,
            network: lad_net("", vec![]),
        },
    );
    assert!(d.write().contains("<NetworkSource />"));
    assert_eq!(d.model().networks[1].body, NetworkBody::Empty);
    apply_ok(
        &mut d,
        &EditOp::AddInstruction {
            network: NetworkRef::Index(1),
            instruction: contact_coil("a", "q").remove(0),
        },
    );
    assert_eq!(flg(&d, 1).parts.len(), 2);
}

/// SCL shapes seen in real V21 exports (neutral names): line comment with a `Text` child,
/// a call `Access Scope="Call"` with `Instruction`, nested tokens and `Parameter`s.
#[test]
fn scl_real_shapes_render() {
    let src = golden("01_contact_coil");
    let start = src.find("<FlgNet").unwrap();
    let end = src.find("</FlgNet>").unwrap() + "</FlgNet>".len();
    let scl = concat!(
        "<StructuredText xmlns=\"http://www.siemens.com/automation/Openness/SW/NetworkSource/StructuredText/v4\">",
        "<LineComment Inserted=\"false\" NoClosingBracket=\"false\" UId=\"21\"><Text UId=\"22\"> note</Text></LineComment>",
        "<NewLine Num=\"1\" UId=\"23\" />",
        "<Access Scope=\"Call\" UId=\"24\"><Instruction Name=\"F\" UId=\"25\"><Token Text=\"(\" UId=\"26\" />",
        "<Parameter Name=\"IN\" UId=\"27\"><Blank Num=\"1\" UId=\"28\" /><Token Text=\":=\" UId=\"29\" /><Blank Num=\"1\" UId=\"30\" />",
        "<Access Scope=\"LocalVariable\" UId=\"31\"><Symbol UId=\"32\"><Component Name=\"a\" UId=\"33\" /></Symbol></Access></Parameter>",
        "<Token Text=\")\" UId=\"34\" /></Instruction></Access><Token Text=\";\" UId=\"35\" />",
        "</StructuredText>"
    );
    let s = format!("{}{}{}", &src[..start], scl, &src[end..]);
    let mut d = SimaticDocument::parse(&s).unwrap();
    assert_eq!(d.write(), s);
    assert!(d.model().unknown.is_empty());
    let NetworkBody::Scl(b) = d.model().networks[0].body.clone() else {
        panic!()
    };
    assert_eq!(b.source_text(), "// note\nF(IN := #a);");
    apply_ok(
        &mut d,
        &EditOp::RenameSymbol {
            from: "a".into(),
            to: "x".into(),
        },
    );
    let NetworkBody::Scl(b) = d.model().networks[0].body.clone() else {
        panic!()
    };
    assert_eq!(b.source_text(), "// note\nF(IN := #x);");
}
