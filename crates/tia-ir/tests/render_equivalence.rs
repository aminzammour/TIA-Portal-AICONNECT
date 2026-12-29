//! T1 equivalence (ADR-0025): tia-mcp's rendering of a SimaticML block must match TIA's own SIMATIC SD
//! export of the same block (real V21 pairs in `tests/golden/lad` and `tests/golden/sd`, written by
//! the LAD loop on real TIA), after `sd::normalize`. Titles / comments are text ids in SD (`MLC_..`)
//! and resolved texts in the rendering, so they are compared separately (`texts_resolved`).

use std::path::{Path, PathBuf};

use tia_ir::render::{NetFormat, render_block};
use tia_ir::sd::{self, NormalizeOptions, SdDocument};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn pairs() -> Vec<(String, PathBuf, PathBuf)> {
    let mut out = Vec::new();
    for dir in ["tests/golden/lad", "tests/golden/sd"] {
        let d = root().join(dir);
        let mut entries: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "xml"))
            .collect();
        entries.sort();
        for x in entries {
            let s = x.with_extension("s7dcl");
            if s.exists() {
                let id = format!("{dir}/{}", x.file_stem().unwrap().to_string_lossy());
                out.push((id, x, s));
            }
        }
    }
    out
}

fn strip_texts(d: &SdDocument) -> SdDocument {
    let mut d = d.clone();
    if let Some(p) = &mut d.header_pragmas {
        p.remove("S7_BlockTitle");
        p.remove("S7_BlockComment");
    }
    for n in &mut d.block.networks {
        if let Some(p) = &mut n.pragmas {
            p.remove("S7_NetworkTitle");
            p.remove("S7_NetworkComment");
        }
    }
    d
}

fn networks_only(d: &SdDocument) -> SdDocument {
    let mut d = strip_texts(d);
    d.header_pragmas = None;
    d.block.sections.clear();
    d
}

const OPTS: NormalizeOptions = NormalizeOptions {
    ignore_network_titles: true,
    ignore_comments: true,
    case_sensitive: false,
};

#[test]
fn rendering_matches_tia_sd_export_on_every_golden_pair() {
    let mut total = 0;
    let mut net_ok = 0;
    let mut doc_ok = 0;
    let mut failures = Vec::new();
    for (id, xml, s7) in pairs() {
        total += 1;
        let xml = std::fs::read_to_string(&xml).unwrap();
        let golden = sd::parse(&std::fs::read_to_string(&s7).unwrap()).unwrap();
        let r = render_block(&xml).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(r.unsupported_total(), 0, "{id}: unsupported constructs");
        match sd::semantic_eq_with(&networks_only(&golden), &networks_only(&r.sd), OPTS) {
            Ok(()) => net_ok += 1,
            Err(d) => failures.push(format!(
                "{id} (networks):\n  {}\n--- rendered:\n{}",
                d.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n  "),
                r.text()
            )),
        }
        match sd::semantic_eq_with(&strip_texts(&golden), &strip_texts(&r.sd), OPTS) {
            Ok(()) => doc_ok += 1,
            Err(d) => failures.push(format!(
                "{id} (document):\n  {}",
                d.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n  ")
            )),
        }
    }
    println!(
        "render equivalence: {net_ok}/{total} blocks with equal networks, {doc_ok}/{total} equal documents"
    );
    assert!(total >= 82, "golden pairs missing ({total})");
    assert!(
        failures.is_empty(),
        "{} difference(s):\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

#[test]
fn titles_and_comments_are_resolved_texts() {
    let xml = std::fs::read_to_string(root().join("tests/golden/sd/T3P_Texts.xml")).unwrap();
    let r = render_block(&xml).unwrap();
    assert!(!r.title.is_empty(), "block title");
    assert!(r.networks.iter().any(|n| !n.title.is_empty()), "network title");
    for (i, n) in r.networks.iter().enumerate() {
        assert_eq!(n.number, i + 1);
        assert_eq!(n.language, "LAD");
        assert_eq!(n.format, NetFormat::SimaticSd);
        assert!(n.text.contains(&format!("// Network {} [LAD]", i + 1)));
    }
}

#[test]
fn stl_network_is_rendered_as_stl_text() {
    let xml = std::fs::read_to_string(root().join("tests/golden/ir/16_stl_network_survives.xml")).unwrap();
    let r = render_block(&xml).unwrap();
    let stl: Vec<_> = r.networks.iter().filter(|n| n.format == NetFormat::Stl).collect();
    assert!(!stl.is_empty(), "no STL network");
    let t = &stl[0].text;
    assert!(t.contains("A #a"), "{t}");
    assert!(t.contains("= #q"), "{t}");
    assert_eq!(r.unsupported_total(), 0);
}

#[test]
fn fbd_networks_use_the_explicit_box_form() {
    let d = root().join("tests/golden/fbd");
    let mut n = 0;
    for e in std::fs::read_dir(d).unwrap().filter_map(Result::ok) {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "xml") {
            continue;
        }
        let r = render_block(&std::fs::read_to_string(&p).unwrap()).unwrap();
        for net in &r.networks {
            assert_eq!(net.format, NetFormat::Boxes, "{}", p.display());
            assert!(!net.empty, "{}", p.display());
            n += 1;
        }
        assert_eq!(r.unsupported_total(), 0, "{}", p.display());
    }
    assert!(n >= 12);
}

/// Corpus check, run by hand on an export folder (e.g. an export set of a real project; nothing is
/// written): `TIA_RENDER_DIR=<dir> cargo test -p tia-ir --test render_equivalence corpus -- --ignored
/// --nocapture`. Prints totals, unsupported constructs and unverified instructions; with
/// `TIA_RENDER_SD_DIR` set, `<name>.s7dcl` files there are compared with the rendering; with
/// `TIA_RENDER_OUT` set, every rendering is written there as `<name>.txt`.
#[test]
#[ignore = "needs TIA_RENDER_DIR"]
fn corpus() {
    let Ok(dir) = std::env::var("TIA_RENDER_DIR") else {
        return;
    };
    let sd_dir = std::env::var("TIA_RENDER_SD_DIR").ok().map(PathBuf::from);
    let mut files = Vec::new();
    let mut stack = vec![PathBuf::from(dir)];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().filter_map(Result::ok) {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "xml") {
                files.push(p);
            }
        }
    }
    files.sort();
    let (mut blocks, mut nets, mut errors) = (0, 0, 0);
    let mut by_format = std::collections::BTreeMap::<&str, usize>::new();
    let mut unsupported = std::collections::BTreeMap::<String, usize>::new();
    let mut unverified = std::collections::BTreeMap::<String, usize>::new();
    let (mut cmp, mut eq) = (0, 0);
    for f in &files {
        let Ok(x) = std::fs::read_to_string(f) else {
            continue;
        };
        if !x.contains("<SW.Blocks.") {
            continue;
        }
        match render_block(&x) {
            Ok(r) => {
                if let Ok(o) = std::env::var("TIA_RENDER_OUT") {
                    let _ = std::fs::write(Path::new(&o).join(format!("{}.txt", r.name)), r.text());
                }
                blocks += 1;
                for n in &r.networks {
                    nets += 1;
                    *by_format.entry(n.format.as_str()).or_default() += 1;
                    for u in &n.unsupported {
                        *unsupported.entry(u.clone()).or_default() += 1;
                    }
                    for u in &n.unverified_instructions {
                        *unverified.entry(u.clone()).or_default() += 1;
                    }
                }
                if let Some(sdd) = &sd_dir {
                    let s = sdd.join(format!("{}.s7dcl", r.name));
                    if let Ok(t) = std::fs::read_to_string(&s)
                        && let Ok(g) = sd::parse(&t)
                    {
                        cmp += 1;
                        match sd::semantic_eq_with(&networks_only(&g), &networks_only(&r.sd), OPTS) {
                            Ok(()) => eq += 1,
                            Err(d) => println!(
                                "DIFF {}: {}",
                                r.name,
                                d.iter()
                                    .take(
                                        std::env::var("TIA_RENDER_DIFFS")
                                            .ok()
                                            .and_then(|v| v.parse().ok())
                                            .unwrap_or(3)
                                    )
                                    .map(ToString::to_string)
                                    .collect::<Vec<_>>()
                                    .join(" | ")
                            ),
                        }
                    }
                }
            }
            Err(e) => {
                errors += 1;
                println!("ERROR {}: {e}", f.display());
            }
        }
    }
    println!("blocks {blocks}, networks {nets}, errors {errors}, formats {by_format:?}");
    println!("unsupported {unsupported:?}");
    println!("unverified instructions {unverified:?}");
    if sd_dir.is_some() {
        println!("SD comparison: {eq}/{cmp} blocks with equal networks");
    }
}

/// T3 check of a lad-loop run folder (real TIA): every case with `export.xml` and `reexport.s7dcl`
/// (TIA's own SimaticML and SD exports of the same block, also for cases whose intent TIA changed)
/// is rendered and compared. `TIA_RENDER_RUN=artifacts/lad/<run id> cargo test -p tia-ir --test
/// render_equivalence lad_loop_run -- --ignored --nocapture`.
#[test]
#[ignore = "needs TIA_RENDER_RUN"]
fn lad_loop_run() {
    let Ok(run) = std::env::var("TIA_RENDER_RUN") else {
        return;
    };
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&run)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.join("export.xml").exists() && p.join("reexport.s7dcl").exists())
        .collect();
    dirs.sort();
    let (mut total, mut eq) = (0, 0);
    for d in &dirs {
        total += 1;
        let r = render_block(&std::fs::read_to_string(d.join("export.xml")).unwrap()).unwrap();
        let g = sd::parse(&std::fs::read_to_string(d.join("reexport.s7dcl")).unwrap()).unwrap();
        match sd::semantic_eq_with(&networks_only(&g), &networks_only(&r.sd), OPTS) {
            Ok(()) => {
                eq += 1;
                println!("EQUAL {}", d.display());
            }
            Err(diffs) => println!(
                "DIFF  {}:\n  {}\n{}",
                d.display(),
                diffs
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n  "),
                r.text()
            ),
        }
    }
    println!("lad-loop run {run}: {eq}/{total} renderings equal to TIA's SD export");
    assert_eq!(eq, total);
}
