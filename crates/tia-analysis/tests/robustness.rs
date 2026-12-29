//! T1 robustness: readers never panic on arbitrary input; canonical operand text round-trips; the
//! optional run over a local directory of real exports (`TIA_ANALYSIS_EXT_SAMPLES`).

use proptest::prelude::*;
use tia_analysis::body::{Analyzer, Mode};
use tia_analysis::lex::tokenize;
use tia_analysis::model::Location;
use tia_analysis::{Analysis, LintConfig, Loader, SourceFormat, parse_document};

fn base() -> Location {
    Location {
        file: "f".into(),
        unit: "u".into(),
        network: Some(1),
        line: None,
        part: None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn readers_never_panic(s in "\\PC{0,400}") {
        let _ = tokenize(&s);
        for f in [SourceFormat::Scl, SourceFormat::Sd, SourceFormat::Xml, SourceFormat::TagsJson] {
            let _ = parse_document(f, &s, "x");
        }
        let lx = tokenize(&s);
        let _ = Analyzer::new(&s, &lx.toks, Mode::Scl, base()).run_all();
        let _ = Analyzer::new(&s, &lx.toks, Mode::SdLad, base()).run_all();
    }

    #[test]
    fn scl_like_noise_never_panics(parts in proptest::collection::vec(
        prop_oneof![
            Just("#a"), Just("\"G\""), Just(":="), Just("=>"), Just("("), Just(")"), Just("["), Just("]"),
            Just("."), Just(","), Just(";"), Just("IF"), Just("THEN"), Just("END_IF"), Just("CASE"), Just("OF"),
            Just("1:"), Just("FUNCTION_BLOCK"), Just("VAR"), Just("END_VAR"), Just("BEGIN"), Just("NETWORK"),
            Just("END_NETWORK"), Just("{ S7_Language := \"LAD\" }"), Just("Contact("), Just("x"), Just(":"),
            Just("T#5s"), Just("wire#w1"), Just("STRUCT"), Just("END_STRUCT"), Just("DATA_BLOCK"), Just("TYPE"),
        ],
        0..60,
    )) {
        let s = parts.join(" ");
        for f in [SourceFormat::Scl, SourceFormat::Sd] {
            if let Ok(units) = parse_document(f, &s, "x") {
                let files = vec![("x.scl".to_string(), s.clone())];
                let p = Loader::new().load_files(&files);
                let a = Analysis::new(&p);
                let _ = (a.call_graph(), a.rw_map(), a.unused(), a.metrics(), a.lint(&LintConfig::default()));
                prop_assert!(!units.is_empty());
            }
        }
    }

    #[test]
    fn canonical_operand_text_round_trips(
        local in proptest::bool::ANY,
        comps in proptest::collection::vec("[A-Za-z_][A-Za-z0-9_]{0,6}|[A-Za-z][A-Za-z0-9 ]{0,6}", 1..4),
        idx in proptest::option::of(0u32..100),
    ) {
        let comps: Vec<String> = comps.into_iter().filter(|c| !c.trim().is_empty() && c.trim() == c).collect();
        prop_assume!(!comps.is_empty());
        prop_assume!(comps.iter().all(|c| !tia_analysis::body::is_keyword(c)));
        let op = tia_analysis::model::Operand {
            scope: if local { tia_analysis::model::Scope::Local } else { tia_analysis::model::Scope::Global },
            components: comps
                .iter()
                .enumerate()
                .map(|(i, c)| tia_analysis::model::Component {
                    name: c.clone(),
                    index: if i == 0 { idx.map(|x| x.to_string()) } else { None },
                    span: None,
                })
                .collect(),
        };
        let text = op.text();
        let lx = tokenize(&text);
        let an = Analyzer::new(&text, &lx.toks, Mode::Scl, base());
        let (parsed, end) = an.path(0, lx.toks.len(), false).expect("path");
        prop_assert_eq!(end, lx.toks.len());
        prop_assert_eq!(parsed.text(), text);
    }
}

/// Runs every analysis over a local directory of real exports. Customer data: the directory is
/// never committed and nothing from it is printed except counts.
#[test]
#[ignore = "needs TIA_ANALYSIS_EXT_SAMPLES (local real exports, never committed)"]
fn external_samples() {
    let Ok(dir) = std::env::var("TIA_ANALYSIS_EXT_SAMPLES") else {
        eprintln!("TIA_ANALYSIS_EXT_SAMPLES not set");
        return;
    };
    let p = Loader::new().load_dir(std::path::Path::new(&dir)).expect("load");
    let a = Analysis::new(&p);
    let cg = a.call_graph();
    let rw = a.rw_map();
    let u = a.unused();
    let d = a.duplicates(3);
    let f = a.lint(&LintConfig::default());
    let schema = tia_analysis::explain_schema();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for b in &p.blocks {
        let dig = a.explain(&b.name).unwrap();
        assert!(validator.is_valid(&serde_json::to_value(&dig).unwrap()));
    }
    let unverified = p
        .blocks
        .iter()
        .flat_map(|b| &b.networks)
        .filter(|n| n.unverified)
        .count();
    eprintln!(
        "files={} blocks={} udts={} tables={} diagnostics={} edges={} cycles={} max_depth={} globals={} unused_blocks={} unused_tags={} dup_groups={} findings={} unverified_networks={}",
        p.files.len(),
        p.blocks.len(),
        p.udts.len(),
        p.tag_tables.len(),
        p.diagnostics.len(),
        cg.edges.len(),
        cg.cycles.len(),
        cg.max_depth,
        rw.globals.len(),
        u.blocks.len(),
        u.tags.len(),
        d.len(),
        f.len(),
        unverified
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Line matching (ADR-0014 amendment 2026-12-15 b): never panics on any text; a name without
    /// wildcards matches itself; `*name*` matches any name holding it; replacing a token by itself
    /// changes nothing but case; a token framed by `_` is always found and replaced.
    #[test]
    fn line_matchers_are_total_and_consistent(name in "\\PC{0,40}", tok in "[A-Za-z][A-Za-z0-9]{0,6}",
                                              pre in "[A-Za-z0-9]{0,5}", post in "[A-Za-z0-9]{0,5}") {
        use tia_analysis::lines::{Address, AddressRange, glob_match, has_token, replace_token};
        let _ = has_token(&name, &tok);
        let _ = Address::parse(&name);
        let _ = AddressRange::parse(&name);
        if !name.contains(['*', '?']) {
            prop_assert!(glob_match(&name, &name));
            let (pat, holder) = (format!("*{name}*"), format!("{pre}{name}{post}"));
            prop_assert!(glob_match(&pat, &holder));
        }
        prop_assert!(replace_token(&name, &tok, &tok).eq_ignore_ascii_case(&name));
        let (lp, lq, lt) = (pre.to_ascii_lowercase(), post.to_ascii_lowercase(), tok.to_ascii_lowercase());
        prop_assume!(!lp.contains(&lt) && !lq.contains(&lt));
        let framed = format!("{pre}_{tok}_{post}");
        prop_assert!(has_token(&framed, &tok));
        let want = format!("{pre}_@_{post}");
        prop_assert_eq!(replace_token(&framed, &tok, "@"), want);
    }
}
