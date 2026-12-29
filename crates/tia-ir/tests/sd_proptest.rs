//! Property tests: random LAD rungs → print → parse → identical tree; wire renaming is invisible
//! to `semantic_eq`.

use proptest::prelude::*;
use tia_ir::sd::{
    Arg, ArgDir, BlockKind, Call, Element, Network, NetworkBody, Operand, Pragma, Rung, SdBlock, SdDocument,
    WireRef, parse, semantic_eq,
};

const RESERVED: [&str; 6] = ["RUNG", "END_RUNG", "NETWORK", "END_NETWORK", "WIRE", "END_WIRE"];

fn ident() -> impl Strategy<Value = String> {
    "[A-Za-z][A-Za-z0-9_]{0,7}".prop_filter("reserved", |s| {
        !RESERVED.iter().any(|r| r.eq_ignore_ascii_case(s))
    })
}

fn operand() -> impl Strategy<Value = String> {
    prop_oneof![
        ident().prop_map(|i| format!("\"{i}\"")),
        ident().prop_map(|i| format!("#{i}")),
        (ident(), ident()).prop_map(|(a, b)| format!("#{a}.{b}")),
        (ident(), 0u8..9).prop_map(|(a, n)| format!("#{a}[{n}]")),
        (ident(), ident(), 0u8..9).prop_map(|(a, b, n)| format!("\"{a}\".{b}[{n}]")),
        ident().prop_map(|a| format!("#{a}.\"M\"")),
        (0i32..30000).prop_map(|n| n.to_string()),
        Just("-10".to_string()),
        Just("T#5s".to_string()),
        Just("TRUE".to_string()),
        Just("16#FF".to_string()),
    ]
}

fn wire_id() -> impl Strategy<Value = String> {
    (1u8..10).prop_map(|n| format!("w{n}"))
}

fn templates() -> impl Strategy<Value = Option<Pragma>> {
    prop_oneof![
        3 => Just(None),
        1 => prop_oneof![
            Just("time_type := Time"),
            Just("DestType := USInt"),
            Just("SrcType := Int")
        ]
        .prop_map(|v| Some(Pragma::new().with("S7_Templates", v))),
        1 => Just(Some(
            Pragma::new()
                .with("S7_Templates", "SrcType := Int")
                .with("S7_GenerateENO", "TRUE"),
        )),
    ]
}

fn named_args() -> impl Strategy<Value = Vec<Arg>> {
    prop::collection::vec(
        (
            ident(),
            prop::bool::ANY,
            prop_oneof![4 => operand(), 1 => Just(String::new())],
        )
            .prop_map(|(name, out, v)| Arg {
                name,
                dir: if out { ArgDir::Out } else { ArgDir::In },
                value: Operand::new(&v),
            }),
        1..5,
    )
}

fn call() -> impl Strategy<Value = Call> {
    let positional = (
        prop_oneof![
            Just("Contact".to_string()),
            Just("I_Contact".to_string()),
            Just("Coil".to_string()),
            Just("I_Coil".to_string()),
            Just("P_Trig".to_string()),
            ident(),
        ],
        prop::collection::vec(operand(), 1..3),
        templates(),
    )
        .prop_map(|(name, ops, pragma)| Call {
            pragma,
            name,
            positional: ops.iter().map(|o| Operand::new(o)).collect(),
            ..Call::default()
        });
    let empty = Just(Call {
        name: "Not".to_string(),
        ..Call::default()
    });
    let named = (
        prop_oneof![ident(), ident().prop_map(|i| format!("\"{i}\""))],
        named_args(),
        templates(),
        prop::bool::weighted(0.2),
    )
        .prop_map(|(name, args, pragma, disabled_eno)| Call {
            pragma,
            name,
            args,
            disabled_eno,
            ..Call::default()
        });
    let on_instance = (
        prop_oneof![
            ident().prop_map(|i| format!("#{i}")),
            (ident(), ident()).prop_map(|(a, b)| format!("#{a}.{b}")),
            ident().prop_map(|i| format!("\"{i}\"")),
        ],
        prop_oneof![Just("TON".to_string()), ident()],
        named_args(),
        templates(),
    )
        .prop_map(|(inst, name, args, pragma)| Call {
            pragma,
            instance: Some(Operand::new(&inst)),
            name,
            args,
            ..Call::default()
        });
    let direct_instance = (
        prop_oneof![
            ident().prop_map(|i| format!("#{i}")),
            (ident(), 1u8..4).prop_map(|(i, n)| format!("#{i}[{n}]")),
        ],
        named_args(),
    )
        .prop_map(|(inst, args)| Call {
            instance: Some(Operand::new(&inst)),
            args,
            ..Call::default()
        });
    prop_oneof![
        4 => positional,
        1 => empty,
        2 => named,
        2 => on_instance,
        1 => direct_instance,
    ]
}

fn element() -> impl Strategy<Value = Element> {
    prop_oneof![
        5 => call().prop_map(Element::Call),
        1 => wire_id().prop_map(|w| Element::Wire(WireRef::Named(w))),
    ]
}

fn rung() -> impl Strategy<Value = Rung> {
    (
        prop_oneof![
            3 => Just(WireRef::Powerrail),
            1 => wire_id().prop_map(WireRef::Named),
        ],
        prop::collection::vec(element(), 0..6),
        prop::option::of(wire_id().prop_map(WireRef::Named)),
    )
        .prop_map(|(start, elements, end)| Rung { start, elements, end })
}

fn network() -> impl Strategy<Value = Network> {
    (
        prop::collection::vec(rung(), 1..4),
        prop::option::of("MLC_[A-Za-z0-9]{1,4}"),
    )
        .prop_map(|(rungs, title)| {
            let mut n = Network::lad(rungs);
            if let Some(t) = title {
                n.pragmas.as_mut().unwrap().set("S7_NetworkTitle", &t);
            }
            n
        })
}

fn document() -> impl Strategy<Value = SdDocument> {
    (prop::collection::vec(network(), 1..4), prop::bool::ANY).prop_map(|(networks, crlf)| {
        let mut b = SdBlock::new(BlockKind::FunctionBlock, "Gen");
        b.networks = networks;
        let mut d = SdDocument::new(b);
        let mut p = Pragma::new()
            .with("S7_Optimized", "TRUE")
            .with("S7_PreferredLanguage", "LAD")
            .with("S7_Version", "0.1");
        p.multiline = true;
        d.header_pragmas = Some(p);
        if !crlf {
            d.newline = tia_ir::sd::Newline::Lf;
            d.bom = false;
        }
        d
    })
}

fn rename_wires(doc: &mut SdDocument) {
    let f = |w: &mut WireRef| {
        if let WireRef::Named(id) = w {
            *id = format!("x_{id}");
        }
    };
    for n in &mut doc.block.networks {
        if let NetworkBody::Lad(rungs) = &mut n.body {
            for r in rungs {
                f(&mut r.start);
                if let Some(e) = &mut r.end {
                    f(e);
                }
                for e in &mut r.elements {
                    match e {
                        Element::Wire(w) => f(w),
                        Element::Call(c) => {
                            for a in &mut c.args {
                                if let Some(mut w) = a.value.wire() {
                                    f(&mut w);
                                    a.value = Operand::new(&w.to_string());
                                }
                            }
                        }
                        Element::Raw(_) => {}
                    }
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn print_parse_is_identity(doc in document()) {
        let text = doc.print();
        let back = parse(&text).expect("generated text parses");
        prop_assert_eq!(back.fallbacks(), Vec::<String>::new());
        prop_assert_eq!(&back, &doc);
        prop_assert_eq!(back.print(), text);
    }

    #[test]
    fn wire_renaming_is_semantically_invisible(doc in document()) {
        let mut renamed = doc.clone();
        rename_wires(&mut renamed);
        let a = parse(&doc.print()).unwrap();
        let b = parse(&renamed.print()).unwrap();
        prop_assert_eq!(semantic_eq(&a, &b), Ok(()));
    }

    #[test]
    fn compact_layout_is_semantically_equal(doc in document()) {
        // Collapse every LAD body onto one line: the parser is whitespace-insensitive there.
        let text = doc.print().replace("\r\n", "\n");
        let mut out = String::new();
        let mut in_body = false;
        for line in text.lines() {
            let t = line.trim();
            if t == "NETWORK" { in_body = true; out.push_str(line); out.push('\n'); continue; }
            if t == "END_NETWORK" { in_body = false; out.push('\n'); }
            // A whitespace-only line is significant (ENO disabled marker): keep it as an empty line.
            if in_body && t.is_empty() { out.push_str("\n\n"); continue; }
            if in_body { out.push_str(t); out.push(' '); } else { out.push_str(line); out.push('\n'); }
        }
        let compact = parse(&out).unwrap();
        let original = parse(&text).unwrap();
        prop_assert_eq!(semantic_eq(&original, &compact), Ok(()));
    }
}
