//! `sd-stats <dir> [--diff]`: statistics over every `.s7dcl` file below `<dir>`.
//!
//! Prints the frequency of LAD instruction names and pragma keys, round-trip status and
//! fallbacks. Calls are classified as: instruction name (`Contact`, `Move`, ...), method on an
//! instance (`TON` in `#T.TON(...)`, reported as `<inst>.TON`), direct instance call
//! (`<FB call>`), call by quoted block name (`<FC/FB call by name>`).
//! With `--diff`, prints the first line where the canonical rendering differs from the source
//! (local diagnostics only: the output contains source text).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use tia_ir::sd::{Element, NetworkBody, Pragma, SdDocument, VarSection, parse};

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

#[derive(Default)]
struct Stats {
    files: usize,
    parse_errors: usize,
    not_exact: usize,
    not_canonical: usize,
    networks: BTreeMap<String, usize>,
    rungs: usize,
    wires: usize,
    raw_elements: usize,
    instructions: BTreeMap<String, usize>,
    pragmas: BTreeMap<String, usize>,
    templates: BTreeMap<String, usize>,
    fallbacks: BTreeMap<String, usize>,
}

fn count(m: &mut BTreeMap<String, usize>, k: impl Into<String>) {
    *m.entry(k.into()).or_default() += 1;
}

fn pragma_keys(s: &mut Stats, where_: &str, p: &Option<Pragma>) {
    if let Some(p) = p {
        for e in &p.entries {
            count(&mut s.pragmas, format!("{where_}: {}", e.key));
        }
    }
}

fn members(s: &mut Stats, ms: &[tia_ir::sd::Member]) {
    for m in ms {
        pragma_keys(s, "member", &m.pragma);
        if let Some(c) = &m.children {
            members(s, c);
        }
    }
}

fn analyse(s: &mut Stats, doc: &SdDocument) {
    pragma_keys(s, "block", &doc.header_pragmas);
    for sec in &doc.block.sections {
        if let VarSection::Vars { members: m, .. } | VarSection::TypeBody { members: m, .. } = sec {
            members(s, m);
        }
    }
    for n in &doc.block.networks {
        pragma_keys(s, "network", &n.pragmas);
        let lang = n.language().unwrap_or("(none)").to_string();
        match &n.body {
            NetworkBody::Raw(_) => count(&mut s.networks, format!("{lang} (raw)")),
            NetworkBody::Lad(rungs) => {
                count(&mut s.networks, format!("{lang} (rungs)"));
                s.rungs += rungs.len();
                for r in rungs {
                    for e in &r.elements {
                        match e {
                            Element::Wire(_) => s.wires += 1,
                            Element::Raw(_) => s.raw_elements += 1,
                            Element::Call(c) => {
                                pragma_keys(s, "element", &c.pragma);
                                if let Some(t) = c.pragma.as_ref().and_then(|p| p.get("S7_Templates")) {
                                    count(&mut s.templates, t);
                                }
                                let k = match (&c.instance, c.name.as_str()) {
                                    (Some(_), "") => "<FB call>".to_string(),
                                    (Some(_), n) => format!("<inst>.{n}"),
                                    (None, n) if n.starts_with('"') => "<FC/FB call by name>".to_string(),
                                    (None, n) => n.to_string(),
                                };
                                count(&mut s.instructions, k);
                            }
                        }
                    }
                }
            }
        }
    }
    for f in doc.fallbacks() {
        // Strip the location, keep the kind.
        let kind = f.rsplit(": ").next().unwrap_or(&f).to_string();
        count(&mut s.fallbacks, kind);
    }
}

fn first_diff(a: &str, b: &str) -> Option<(usize, String, String)> {
    let (la, lb): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    for i in 0..la.len().max(lb.len()) {
        let (x, y) = (la.get(i).copied(), lb.get(i).copied());
        if x != y {
            return Some((
                i + 1,
                format!("{:?}", x.unwrap_or("<eof>")),
                format!("{:?}", y.unwrap_or("<eof>")),
            ));
        }
    }
    None
}

fn print_table(title: &str, m: &BTreeMap<String, usize>) {
    println!("\n## {title}");
    let mut v: Vec<_> = m.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    for (k, n) in v {
        println!("{n:>8}  {k}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dir) = args.iter().find(|a| !a.starts_with("--")) else {
        eprintln!("usage: sd-stats <dir> [--diff]");
        std::process::exit(2);
    };
    let diff = args.iter().any(|a| a == "--diff");
    let mut files = Vec::new();
    collect(Path::new(dir), &mut files);
    files.sort();
    let mut s = Stats::default();
    for f in &files {
        s.files += 1;
        let Ok(src) = std::fs::read_to_string(f) else {
            s.parse_errors += 1;
            continue;
        };
        let doc = match parse(&src) {
            Ok(d) => d,
            Err(e) => {
                s.parse_errors += 1;
                if diff {
                    println!("{}: parse error {e}", f.display());
                }
                continue;
            }
        };
        if doc.print() != src {
            s.not_exact += 1;
        }
        let canon = doc.print_canonical();
        if canon != src {
            s.not_canonical += 1;
            if diff && let Some((line, exp, got)) = first_diff(&src, &canon) {
                println!("{}:{line}\n  source:    {exp}\n  canonical: {got}", f.display());
            }
        }
        if diff {
            for fb in doc.fallbacks() {
                println!("{}: fallback {fb}", f.display());
            }
        }
        analyse(&mut s, &doc);
    }
    println!("# sd-stats");
    println!(
        "files {}  parse errors {}  not byte-exact {}  canonical differs {}",
        s.files, s.parse_errors, s.not_exact, s.not_canonical
    );
    println!(
        "rungs {}  branch wires {}  raw elements {}",
        s.rungs, s.wires, s.raw_elements
    );
    print_table("networks by language", &s.networks);
    print_table("instructions", &s.instructions);
    print_table("S7_Templates values", &s.templates);
    print_table("pragma keys", &s.pragmas);
    print_table("fallbacks", &s.fallbacks);
}
