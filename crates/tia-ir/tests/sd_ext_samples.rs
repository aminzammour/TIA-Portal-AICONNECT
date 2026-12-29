//! Local-only: byte-exact round trip on real `.s7dcl` exports kept outside the repository.
//!
//! Run with `TIA_IR_EXT_SAMPLES=<dir> cargo test -p tia-ir --test sd_ext_samples -- --ignored`.
//! Without the variable the test is reported as ignored (never as passed).

use std::path::{Path, PathBuf};

use tia_ir::sd::{NetworkBody, parse};

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("s7dcl")) {
            out.push(p);
        }
    }
}

#[test]
#[ignore = "local-only: needs TIA_IR_EXT_SAMPLES=<dir with .s7dcl files>; run with --ignored"]
fn ext_samples_round_trip_byte_exact() {
    let dir = std::env::var_os("TIA_IR_EXT_SAMPLES")
        .expect("TIA_IR_EXT_SAMPLES is not set: this run cannot test real samples (not a pass)");
    let mut files = Vec::new();
    collect(Path::new(&dir), &mut files);
    files.sort();
    assert!(!files.is_empty(), "no .s7dcl files under {dir:?}");
    let mut failures = Vec::new();
    let (mut rungs, mut lad_networks) = (0usize, 0usize);
    for f in &files {
        let src = std::fs::read_to_string(f).expect("utf-8 file");
        let doc = match parse(&src) {
            Ok(d) => d,
            Err(e) => {
                failures.push(format!("{}: parse error {e}", f.display()));
                continue;
            }
        };
        if doc.print() != src {
            failures.push(format!("{}: print(parse(x)) != x", f.display()));
        }
        if doc.print_canonical() != src {
            failures.push(format!("{}: canonical print differs", f.display()));
        }
        let fb = doc.fallbacks();
        if !fb.is_empty() {
            failures.push(format!("{}: fallbacks {fb:?}", f.display()));
        }
        for n in &doc.block.networks {
            if let NetworkBody::Lad(r) = &n.body {
                lad_networks += 1;
                rungs += r.len();
            }
        }
    }
    eprintln!(
        "{} files, {lad_networks} LAD networks, {rungs} rungs",
        files.len()
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
