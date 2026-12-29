//! SD LAD: round trip, unknown constructs, semantic comparison, builder (T0, synthetic inputs).

use tia_ir::sd::{
    ArgDir, BlockKind, Element, LadBuilder, NetworkBody, Newline, NormalizeOptions, OperandKind, VarSection,
    WireRef, normalize, parse, semantic_eq, semantic_eq_with,
};

fn crlf_bom(s: &str) -> String {
    format!("\u{feff}{}", s.replace('\n', "\r\n"))
}

fn assert_exact(src: &str) -> tia_ir::sd::SdDocument {
    let doc = parse(src).expect("parses");
    assert_eq!(doc.print(), src, "print(parse(x)) == x");
    doc
}

fn assert_canonical(src: &str) -> tia_ir::sd::SdDocument {
    let doc = assert_exact(src);
    assert_eq!(doc.fallbacks(), Vec::<String>::new());
    assert_eq!(doc.print_canonical(), src);
    doc
}

/// Empty LAD OB as exported by our real V21 TIA.
const EMPTY_OB: &str = r#"{
    S7_Optimized := "TRUE";
    S7_PreferredLanguage := "LAD";
    S7_Version := "0.1"
}
ORGANIZATION_BLOCK "Main"
    { S7_Language := "LAD" }
    NETWORK
        RUNG wire#powerrail
        END_RUNG
    END_NETWORK
END_ORGANIZATION_BLOCK
"#;

/// Synthetic FB using every construct seen in real exports (names invented).
const FB_SRC: &str = r#"{
    S7_BlockComment := "MLC_x1";
    S7_BlockNumber := "42";
    S7_Optimized := "TRUE";
    S7_PreferredLanguage := "LAD";
    S7_Version := "0.1"
}
FUNCTION_BLOCK "Conveyor"
    VAR_INPUT
        {
            S7_Access := "ReadOnly := External";
            S7_Visibility := "Hidden := External"
        }
        Run : Bool;
        Speed : Int := 100;
    END_VAR
    VAR_OUTPUT
        { S7_Access := "ReadOnly := External" }
        Busy : Bool;
    END_VAR
    VAR_IN_OUT
        Counter : _.CounterType;
    END_VAR
    VAR
        Tmr : STRUCT
            { S7_Setpoint := "False" }
            Delay : TON_TIME;
        END_STRUCT;
        Edges : Array[0..3] of Bool;
        Child : _.ChildFb;
        "M" : USInt;
    END_VAR
    VAR_TEMP
        "i" : Int;
    END_VAR
    VAR CONSTANT
        MaxSpeed : Int := 1500;
    END_VAR

    {
        S7_Language := "LAD";
        S7_NetworkTitle := "MLC_n1"
    }
    NETWORK
        RUNG wire#powerrail
            Contact( #Run )
            I_Contact( "Global_Stop" )
            wire#w1
            Contact( "Data_DB".Sub.Flags[2] )
            wire#w2
            Coil( #Busy )
        END_RUNG
        RUNG wire#w1
            Contact( #Edges[1] )
        END_RUNG wire#w2
        RUNG wire#powerrail
            I_Contact( #Busy )
            Not()
            I_Coil( "Lamp" )
        END_RUNG
    END_NETWORK
    {
        S7_Language := "LAD";
        S7_NetworkTitle := "MLC_n2"
    }
    NETWORK
        RUNG wire#powerrail
            Contact( #Run )
            S_RS(
                operand := #Busy,
                s1 := wire#w1
            )
        END_RUNG
        RUNG wire#powerrail
            Contact( #Run )
            { S7_Templates := "time_type := Time" }
            #Tmr.Delay.TON(
                pt := T#5s,
                et =>··
            )
        END_RUNG wire#w1
    END_NETWORK
    { S7_Language := "LAD" }
    NETWORK
        RUNG wire#powerrail
            Contact( #Run )
            P_Contact(
                operand := "Clock",
                bit := #Edges[0]
            )
            wire#w1
            { S7_Templates := "DestType := USInt" }
            Inc( #Counter."M" )
        END_RUNG
        RUNG wire#w1
            { S7_Templates := "SrcType := USInt" }
            EQ_Contact(
                in1 := #Counter."M",
                in2 := 16#3C
            )
            Move(
                in := 0,
                out1 => #Counter."M"
            )
            Add(
                in1 := #Speed,
                in2 := -10,
                out => #Speed
            )
        END_RUNG
        RUNG wire#powerrail
            P_Trig( #Edges[3] )
            #Child(
                enable := TRUE,
                level := #Speed
            )
            "Helper_Fc"(
                x := false,
                y => "Out_Tag"
            )
        END_RUNG
    END_NETWORK
    {
        S7_Language := "SCL";
        S7_NetworkComment := "MLC_c1";
        S7_NetworkTitle := "MLC_n3"
    }
    NETWORK
        FOR #i := 1 TO 3 DO
            IF #Edges[#i] THEN
                #"M" += 1;
            END_IF;
        END_FOR;
············
········
    END_NETWORK
END_FUNCTION_BLOCK
"#;

/// `·` marks significant trailing spaces (editors strip them).
fn fb() -> String {
    FB_SRC.replace('·', " ")
}

const DB: &str = r#"{
    S7_BlockNumber := "7";
    S7_Optimized := "TRUE";
    S7_StandardRetain := "FALSE";
    S7_Version := "0.1"
}
DATA_BLOCK Plant_DB
    VAR
        { S7_Access := "ReadOnly := External" }
        Mode : USInt;
    END_VAR

    VAR RETAIN
        { S7_Setpoint := "False" }
        Hours : Array[1..2] of _.CounterType;
    END_VAR
END_DATA_BLOCK
"#;

const DERIVED_DB: &str = "{\n    S7_Optimized := \"TRUE\";\n    S7_Version := \"0.1\"\n}\nDATA_BLOCK Cfg_DB : Cfg_Type\nEND_DATA_BLOCK\n";

const UDT: &str = r#"TYPE
    CounterType : STRUCT
        { S7_MLC := "MLC_t1" }
        "S" : USInt;
        "M" : USInt;
        H : UDInt := 0;
        Limits : STRUCT
            Max : Time := T#5m;
        END_STRUCT;
    END_STRUCT;
END_TYPE
"#;

#[test]
fn empty_ob_round_trips_with_bom_and_crlf() {
    let src = crlf_bom(EMPTY_OB);
    let doc = assert_canonical(&src);
    assert!(doc.bom);
    assert_eq!(doc.newline, Newline::CrLf);
    assert_eq!(doc.block.kind, BlockKind::OrganizationBlock);
    assert_eq!(doc.block.name, "Main");
    let NetworkBody::Lad(r) = &doc.block.networks[0].body else {
        panic!("LAD body")
    };
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].start, WireRef::Powerrail);
    assert!(r[0].elements.is_empty());
    // LF without BOM round-trips too.
    assert_canonical(EMPTY_OB);
}

#[test]
fn synthetic_fb_is_canonical_and_structured() {
    let doc = assert_canonical(&crlf_bom(&fb()));
    let b = &doc.block;
    assert_eq!(b.kind, BlockKind::FunctionBlock);
    assert_eq!(b.sections.len(), 6);
    let VarSection::Vars { keyword, members, .. } = &b.sections[0] else {
        panic!()
    };
    assert_eq!(keyword, "VAR_INPUT");
    assert_eq!(members[1].init.as_deref(), Some("100"));
    let VarSection::Vars { members, .. } = &b.sections[3] else {
        panic!()
    };
    assert_eq!(members[0].children.as_ref().unwrap()[0].name, "Delay");
    assert_eq!(b.networks.len(), 4);
    assert_eq!(b.networks[0].title(), Some("MLC_n1"));
    assert_eq!(b.networks[0].blank_before, 1);

    let NetworkBody::Lad(r) = &b.networks[1].body else {
        panic!()
    };
    let Element::Call(srs) = &r[0].elements[1] else {
        panic!()
    };
    assert_eq!(srs.name, "S_RS");
    assert_eq!(srs.args[1].value.wire(), Some(WireRef::named("w1")));
    let Element::Call(ton) = &r[1].elements[1] else {
        panic!()
    };
    assert_eq!(ton.instance.as_ref().unwrap().text, "#Tmr.Delay");
    assert_eq!(ton.name, "TON");
    assert_eq!(
        ton.pragma.as_ref().unwrap().get("S7_Templates"),
        Some("time_type := Time")
    );
    assert_eq!(ton.args[1].dir, ArgDir::Out);
    assert_eq!(ton.args[1].value.kind(), OperandKind::Empty);
    assert_eq!(r[1].end, Some(WireRef::named("w1")));

    let NetworkBody::Lad(r) = &b.networks[2].body else {
        panic!()
    };
    let Element::Call(child) = &r[2].elements[1] else {
        panic!()
    };
    assert_eq!(child.instance.as_ref().unwrap().text, "#Child");
    assert_eq!(child.name, "");
    let Element::Call(fc) = &r[2].elements[2] else {
        panic!()
    };
    assert_eq!(fc.name, "\"Helper_Fc\"");
    assert!(fc.instance.is_none());

    let NetworkBody::Raw(scl) = &b.networks[3].body else {
        panic!("SCL stays raw")
    };
    assert!(scl.starts_with("        FOR #i"));
    assert!(scl.ends_with("            \n        \n"));
}

#[test]
fn data_blocks_and_types_round_trip() {
    let db = assert_canonical(&crlf_bom(DB));
    assert!(!db.block.name_quoted);
    assert_eq!(db.block.name, "Plant_DB");
    let VarSection::Vars {
        keyword,
        blank_before,
        ..
    } = &db.block.sections[1]
    else {
        panic!()
    };
    assert_eq!((keyword.as_str(), *blank_before), ("VAR RETAIN", 1));

    let d = assert_canonical(DERIVED_DB);
    assert_eq!(d.block.return_type.as_deref(), Some("Cfg_Type"));

    let t = assert_canonical(&crlf_bom(UDT));
    assert!(t.header_pragmas.is_none());
    assert_eq!(t.block.kind, BlockKind::Type);
    assert_eq!(t.block.name, "CounterType");
}

#[test]
fn function_with_return_type() {
    let src = "{\n    S7_Optimized := \"TRUE\";\n    S7_PreferredLanguage := \"LAD\";\n    S7_Version := \"0.1\"\n}\nFUNCTION \"Scale\" : Void\n    VAR_INPUT\n        x : Int;\n    END_VAR\n\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Move(\n                in := #x,\n                out1 => \"Y\"\n            )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";
    let d = assert_canonical(src);
    assert_eq!(d.block.return_type.as_deref(), Some("Void"));
}

#[test]
fn unknown_constructs_survive() {
    // Comment inside a rung, unknown statement, odd indentation, unknown section content,
    // an FBD network and text after the networks.
    let src = r#"{
    S7_Optimized := "TRUE";
    S7_PreferredLanguage := "LAD";
    S7_Version := "0.1"
}
FUNCTION_BLOCK "Odd"
    VAR
        a : Bool; // trailing comment
    END_VAR
    { S7_Language := "LAD" }
    NETWORK
        RUNG wire#powerrail
            // a comment
            Contact(   #a )
            FutureThing #a := 1
            Coil( #a )
        END_RUNG
    END_NETWORK
    { S7_Language := "FBD" }
    NETWORK
        RUNG #a
            A( in2 := #a )
        END_RUNG
    END_NETWORK
    SOMETHING_NEW
END_FUNCTION_BLOCK
"#;
    let doc = assert_exact(src);
    let fb = doc.fallbacks();
    assert!(fb.iter().any(|f| f == "section #1: raw"), "{fb:?}");
    assert!(fb.iter().any(|f| f == "network #1: verbatim"), "{fb:?}");
    assert!(fb.iter().any(|f| f.contains("element #1: raw")), "{fb:?}");
    assert!(fb.iter().any(|f| f == "network #2: raw FBD body"), "{fb:?}");
    assert!(fb.iter().any(|f| f == "block: raw tail"), "{fb:?}");
    let NetworkBody::Lad(r) = &doc.block.networks[0].body else {
        panic!()
    };
    assert_eq!(r[0].elements[0], Element::Raw("// a comment".into()));
    assert_eq!(r[0].elements[2], Element::Raw("FutureThing #a := 1".into()));
    let Element::Call(c) = &r[0].elements[1] else {
        panic!()
    };
    assert_eq!(c.positional[0].text, "#a");
}

#[test]
fn mixed_newlines_and_leading_blank_lines_survive() {
    let src = format!("\n{}", EMPTY_OB.replacen('\n', "\r\n", 3));
    let doc = assert_exact(&src);
    assert_eq!(doc.fallbacks(), vec!["document: verbatim".to_string()]);
}

#[test]
fn not_sd_is_an_error() {
    assert!(parse("hello world").is_err());
    assert!(parse("FUNCTION_BLOCK \"x\"\n").is_err());
}

#[test]
fn semantic_eq_ignores_formatting_bom_and_wire_numbers() {
    let tia = parse(&crlf_bom(&fb())).unwrap();
    // Same program, hand-written: compact layout, other wire ids, other case, LF, no BOM.
    let hand = fb()
        .replace("wire#w1", "wire#b7")
        .replace("wire#w2", "wire#a")
        .replace("Contact( #Run )", "contact(#run)")
        .replace(
            "            Move(\n                in := 0,\n                out1 => #Counter.\"M\"\n            )",
            "            MOVE(IN:=0, OUT1=>#Counter.\"M\")",
        )
        .replace("{\n        S7_Language := \"LAD\";\n        S7_NetworkTitle := \"MLC_n1\"\n    }", "{ S7_NetworkTitle := \"MLC_n1\"; S7_Language := \"LAD\" }");
    let hand = parse(&hand).unwrap();
    assert_eq!(semantic_eq(&tia, &hand), Ok(()));
    // Case-sensitive mode sees the difference.
    let cs = NormalizeOptions {
        case_sensitive: true,
        ..Default::default()
    };
    assert!(semantic_eq_with(&tia, &hand, cs).is_err());
}

#[test]
fn semantic_eq_reports_located_differences() {
    let a = parse(&fb()).unwrap();
    let b = parse(
        &fb()
            .replacen("I_Contact( \"Global_Stop\" )", "Contact( \"Global_Stop\" )", 1)
            .replace("pt := T#5s", "pt := T#6s")
            .replace("MLC_n2", "MLC_other"),
    )
    .unwrap();
    let diffs = semantic_eq(&a, &b).unwrap_err();
    let text: Vec<String> = diffs.iter().map(ToString::to_string).collect();
    assert!(
        text.iter()
            .any(|d| d.starts_with("network #1 / rung #1 / element #2:")
                && d.contains("I_Contact(\"Global_Stop\")")),
        "{text:#?}"
    );
    assert!(
        text.iter()
            .any(|d| d.starts_with("network #2 / rung #2 / element #2:") && d.contains("T#6s")),
        "{text:#?}"
    );
    assert!(
        text.iter().any(|d| d.starts_with("network #2 / pragma")),
        "{text:#?}"
    );

    // Titles can be ignored.
    let c = parse(&fb().replace("MLC_n2", "MLC_other")).unwrap();
    assert!(semantic_eq(&a, &c).is_err());
    let o = NormalizeOptions {
        ignore_network_titles: true,
        ..Default::default()
    };
    assert_eq!(semantic_eq_with(&a, &c, o), Ok(()));
}

#[test]
fn wire_topology_changes_are_detected() {
    let a = parse(&fb()).unwrap();
    // Swap which rung end joins which wire: renumbering cannot hide it.
    let b = parse(&fb().replacen("END_RUNG wire#w2", "END_RUNG wire#w1", 1)).unwrap();
    let diffs = semantic_eq(&a, &b).unwrap_err();
    assert!(
        diffs.iter().any(|d| d.path == "network #1 / rung #2 / end"),
        "{diffs:?}"
    );
}

#[test]
fn normalize_is_idempotent() {
    let a = parse(&crlf_bom(&fb())).unwrap();
    let n1 = normalize(&a, NormalizeOptions::default());
    let n2 = normalize(&n1, NormalizeOptions::default());
    assert_eq!(n1, n2);
    // The normalized document is printable and parses back to itself.
    let re = parse(&n1.print()).unwrap();
    assert_eq!(normalize(&re, NormalizeOptions::default()), n1);
}

#[test]
fn builder_emits_tia_layout() {
    let doc = LadBuilder::function_block("Motor")
        .var("VAR_INPUT", "Start", "Bool")
        .var("VAR_INPUT", "Stop", "Bool")
        .var("VAR_OUTPUT", "Run", "Bool")
        .var("VAR", "Tmr", "TON_TIME")
        .network()
        .title("Self-holding")
        .rung()
        .contact("#Start")
        .wire("w1")
        .i_contact("#Stop")
        .coil("#Run")
        .rung_from("w1")
        .contact("#Run")
        .end_at("w1")
        .network()
        .rung()
        .contact("#Run")
        .templates("time_type := Time")
        .instance_call(
            "#Tmr",
            "TON",
            &[("pt", ArgDir::In, "T#5s"), ("et", ArgDir::Out, "")],
        )
        .rung()
        .not_()
        .move_("0", "\"Speed\"")
        .newline(Newline::Lf)
        .build();
    let expected = r#"{
    S7_Optimized := "TRUE";
    S7_PreferredLanguage := "LAD";
    S7_Version := "0.1"
}
FUNCTION_BLOCK "Motor"
    VAR_INPUT
        Start : Bool;
        Stop : Bool;
    END_VAR
    VAR_OUTPUT
        Run : Bool;
    END_VAR
    VAR
        Tmr : TON_TIME;
    END_VAR

    {
        S7_Language := "LAD";
        S7_NetworkTitle := "Self-holding"
    }
    NETWORK
        RUNG wire#powerrail
            Contact( #Start )
            wire#w1
            I_Contact( #Stop )
            Coil( #Run )
        END_RUNG
        RUNG wire#w1
            Contact( #Run )
        END_RUNG wire#w1
    END_NETWORK
    { S7_Language := "LAD" }
    NETWORK
        RUNG wire#powerrail
            Contact( #Run )
            { S7_Templates := "time_type := Time" }
            #Tmr.TON(
                pt := T#5s,
                et =>··
            )
        END_RUNG
        RUNG wire#powerrail
            Not()
            Move(
                in := 0,
                out1 => "Speed"
            )
        END_RUNG
    END_NETWORK
END_FUNCTION_BLOCK
"#;
    let expected = expected.replace('·', " ");
    assert_eq!(doc.print(), format!("\u{feff}{expected}"));
    let back = parse(&doc.print()).unwrap();
    assert_eq!(back, doc);
}

#[test]
fn builder_defaults_to_crlf_bom_and_scl_networks_are_raw() {
    let text = LadBuilder::organization_block("Main")
        .header_pragma("S7_BlockNumber", "1")
        .contact("\"Start\"")
        .coil("\"Lamp\"")
        .scl_network("        \"Lamp\" := FALSE;")
        .to_text();
    assert!(text.starts_with("\u{feff}{\r\n    S7_BlockNumber := \"1\";\r\n"));
    let doc = assert_canonical(&text);
    assert!(matches!(doc.block.networks[1].body, NetworkBody::Raw(_)));
}

/// Constructs found in a large real V21 corpus (reproduced with invented names):
/// whitespace-only line before a box (ENO disabled), element pragma with several entries
/// (`"; "` separator), unconnected input `x :=  ,`, several outputs, FB call with a global
/// instance DB, method call on an array element of a global DB.
const CORPUS_CONSTRUCTS: &str = r#"{
    S7_BlockNumber := "900";
    S7_BlockTitle := "MLC_b1";
    S7_Optimized := "FALSE";
    S7_PreferredLanguage := "LAD";
    S7_Version := "0.1"
}
FUNCTION "Demo_Fc" : Void
    { S7_Language := "LAD" }
    NETWORK
        RUNG wire#powerrail
············
            Move(
                in := 0,
                out1 => "Area".a,
                out2 => "Area".b,
                out3 => "Area".c
            )
            Contact( "Area".go )
            {
                S7_Templates := "SrcType := Int";·
                S7_GenerateENO := "TRUE"
            }
            Add(
                in1 := "Area".n,
                in2 := 1,
                out => "Area".n
            )
············
            Sub(
                in1 := "Area".n,
                in2 := 2,
                out => "Area".m
            )
        END_RUNG
        RUNG wire#powerrail
            "Unit_DB"(
                iA := "Area".a,
                iB :=··,
                oC => "Area".c,
                oD =>··
            )
            { S7_Templates := "time_type := Time" }
            "Timers_DB".T[7].TON(
                pt := T#2s,
                et =>··
            )
        END_RUNG
    END_NETWORK
END_FUNCTION
"#;

#[test]
fn corpus_constructs_are_canonical() {
    let src = crlf_bom(&CORPUS_CONSTRUCTS.replace('·', " "));
    let doc = assert_canonical(&src);
    let NetworkBody::Lad(r) = &doc.block.networks[0].body else {
        panic!()
    };
    let calls: Vec<&tia_ir::sd::Call> = r
        .iter()
        .flat_map(|r| &r.elements)
        .filter_map(|e| match e {
            Element::Call(c) => Some(c),
            _ => None,
        })
        .collect();
    let eno: Vec<bool> = calls.iter().map(|c| c.disabled_eno).collect();
    assert_eq!(eno, [true, false, false, true, false, false]);
    assert_eq!(calls[0].args.len(), 4);
    let p = calls[2].pragma.as_ref().unwrap();
    assert!(p.multiline);
    assert_eq!(p.get("S7_GenerateENO"), Some("TRUE"));
    assert_eq!(calls[4].name, "\"Unit_DB\"");
    assert_eq!(calls[4].args[1].value.kind(), OperandKind::Empty);
    assert_eq!(calls[5].instance.as_ref().unwrap().text, "\"Timers_DB\".T[7]");
    assert_eq!(calls[5].name, "TON");

    // The ENO flag is semantic: dropping the blank line is reported.
    let other = parse(&src.replacen(
        "        RUNG wire#powerrail\r\n            \r\n",
        "        RUNG wire#powerrail\r\n",
        1,
    ))
    .unwrap();
    let diffs = semantic_eq(&doc, &other).unwrap_err();
    assert_eq!(diffs.len(), 1, "{diffs:?}");
    assert!(diffs[0].expected.starts_with("[ENO disabled] Move("), "{diffs:?}");
}

/// Real V21 (run 20261208-111550-lad1): TIA re-exports some local names quoted (`"a" : Bool`,
/// `#"a"`). Quoted and unquoted plain names are the same name; globals keep their quotes; the
/// printer stays byte-exact.
#[test]
fn quoted_local_names_are_semantically_equal_but_printed_as_written() {
    let plain = "FUNCTION \"F\" : Void\n    VAR_INPUT\n        a : Bool;\n    END_VAR\n\n    { S7_Language := \"LAD\" }\n    NETWORK\n        RUNG wire#powerrail\n            Contact( #a )\n            Coil( \"a\" )\n        END_RUNG\n    END_NETWORK\nEND_FUNCTION\n";
    let quoted = plain
        .replace("        a : Bool;", "        \"a\" : Bool;")
        .replace("#a", "#\"a\"");
    let (p, q) = (assert_canonical(plain), assert_canonical(&quoted));
    assert!(semantic_eq(&p, &q).is_ok(), "{:?}", semantic_eq(&p, &q));
    // A global "a" is a different object than the local #a.
    let global = plain.replace("Contact( #a )", "Contact( \"a\" )");
    assert!(semantic_eq(&p, &parse(&global).unwrap()).is_err());
    // Names that need quotes are not unquoted.
    let spaced = quoted.replace("\"a\" : Bool", "\"a b\" : Bool");
    assert!(semantic_eq(&q, &parse(&spaced).unwrap()).is_err());
}

/// Agents and editors strip the spaces TIA leaves at line ends (`et =>  `, `"; ` in element
/// pragmas, the indented blank line of a disabled ENO): the network is still fully understood,
/// kept byte-exact and not reported as a fallback.
#[test]
fn trailing_spaces_stripped_are_no_fallback() {
    let src = r#"FUNCTION "T_Trim" : Void
    { S7_Language := "LAD" }
    NETWORK
        RUNG wire#powerrail
            Contact( #a )
            {
                S7_Templates := "SrcType := Real";
                S7_Expression := "IN1+IN2"
            }
            Calculate(
                in1 := #x,
                in2 := #y,
                out => #z
            )
            { S7_Templates := "time_type := Time" }
            #t.TON(
                pt := #d,
                et =>
            )
        END_RUNG
        RUNG wire#powerrail

            Move(
                in := #x,
                out1 => #y
            )
        END_RUNG
    END_NETWORK
END_FUNCTION
"#;
    let doc = assert_exact(src);
    assert_eq!(doc.fallbacks(), Vec::<String>::new());
    let NetworkBody::Lad(r) = &doc.block.networks[0].body else {
        panic!()
    };
    let Element::Call(m) = &r[1].elements[0] else {
        panic!()
    };
    assert!(
        m.disabled_eno,
        "an empty line before a box still means DisabledENO"
    );
    // Other layout differences stay reported.
    let odd = src.replace("Contact( #a )", "Contact(   #a )");
    assert_eq!(
        parse(&odd).unwrap().fallbacks(),
        vec!["network #1: verbatim".to_string()]
    );
}
