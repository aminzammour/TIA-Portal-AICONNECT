//! `xml-roundtrip <dir> [--validate]`: round-trips every `*.xml` SimaticML block document below
//! `<dir>` and reports byte-exact / semantic / fail counts. Exit code 1 if anything failed.
//! With `--validate`, also prints validation errors (code and logical path) per file.
//! Output contains file paths and logical paths only (local diagnostics; never commit it).

use std::path::{Path, PathBuf};

use tia_ir::xml::{RoundTrip, Severity, SimaticDocument, roundtrip};

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("xml")) {
            out.push(p);
        }
    }
}

fn main() {
    let Some(dir) = std::env::args_os().nth(1) else {
        eprintln!("usage: xml-roundtrip <dir> [--validate]");
        std::process::exit(2);
    };
    let check = std::env::args().any(|a| a == "--validate");
    let mut files = Vec::new();
    collect(Path::new(&dir), &mut files);
    files.sort();
    let (mut exact, mut semantic, mut fail, mut skipped, mut invalid) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    for f in &files {
        let src = match std::fs::read(f).map(String::from_utf8) {
            Ok(Ok(s)) => s,
            _ => {
                println!("FAIL     {} (not UTF-8)", f.display());
                fail += 1;
                continue;
            }
        };
        if !src.contains("<Document") {
            skipped += 1;
            continue;
        }
        match roundtrip(&src) {
            (RoundTrip::ByteExact, _) => exact += 1,
            (RoundTrip::Semantic, _) => {
                println!("SEMANTIC {}", f.display());
                semantic += 1;
            }
            (RoundTrip::Fail, why) => {
                println!("FAIL     {} ({})", f.display(), why.unwrap_or_default());
                fail += 1;
            }
        }
        if check && let Ok(d) = SimaticDocument::parse(&src) {
            let errs: Vec<_> = d
                .validate()
                .into_iter()
                .filter(|i| i.severity == Severity::Error)
                .collect();
            if !errs.is_empty() {
                invalid += 1;
                println!("INVALID  {}", f.display());
                for i in errs {
                    println!("         {} {}: {}", i.code, i.path, i.message);
                }
            }
        }
    }
    println!(
        "files={} byte_exact={exact} semantic={semantic} fail={fail} invalid={invalid} skipped_non_simaticml={skipped}",
        files.len()
    );
    if fail > 0 || invalid > 0 {
        std::process::exit(1);
    }
}
