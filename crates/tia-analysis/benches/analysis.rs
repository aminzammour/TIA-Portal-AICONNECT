//! T5 benchmarks (AC-096, SPEC 7.7): load + analyse a synthetic ~570-block export set.
//!
//! The set is built once in a temp dir (outside the timed loop) from the repo's own inputs only:
//! the fixture SCL sources (`tests/fixtures/scl`), the fixture `Main` program used by the tests,
//! the fixture tag table and the 68 real V21 LAD goldens (SimaticML). The SCL units are copied
//! [`GROUPS`] times with their quoted block names suffixed (`"FB_Motor"` -> `"FB_Motor_007"`), so
//! every copy is a distinct, fully resolvable block: 5 blocks per group (FB, instance DB, FC, global
//! DB, OB) = 500 SCL blocks + 68 LAD blocks, plus 100 UDTs.

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use tia_analysis::{Analysis, LintConfig, Loader};

const GROUPS: usize = 100;
const SCL_NAMES: [&str; 5] = ["UDT_Motor", "FB_Motor", "DB_Motor1", "FC_Scale", "DB_Global"];

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// Same `Main` program as `tests/common/mod.rs` (`MAIN_WITH_PROGRAM`). Every copy also calls the
/// two LAD goldens `T_LAD_45_fixture_tags` / `T_LAD_44_call_fc`, which are loaded once.
const MAIN_WITH_PROGRAM: &str = "ORGANIZATION_BLOCK \"Main\"
{ S7_Optimized_Access := 'TRUE' }
VERSION : 0.1
   VAR_TEMP
      m : \"UDT_Motor\";
      speed : Real;
   END_VAR

BEGIN
\t\"DB_Motor1\"(Start := \"Start\",
\t            Stop := \"Stop\",
\t            Running => \"MotorOn\");
\t\"FC_Scale\"(Raw := #m.Speed, Factor := 2.5, Scaled => #speed);
\t\"DB_Global\".Cycles := \"DB_Global\".Cycles + 1;
\t#m.Running := \"DB_Motor1\".Running;
\t\"T_LAD_45_fixture_tags\"();
\t\"T_LAD_44_call_fc\"(raw := #speed, factor := 1.0, scaled => #speed);
END_ORGANIZATION_BLOCK
";

/// Suffixes every quoted fixture name (and `"Main"`) with `_<i>`.
fn rename(text: &str, i: usize) -> String {
    let mut t = text.to_owned();
    for n in SCL_NAMES.iter().chain(&["Main"]) {
        t = t.replace(&format!("\"{n}\""), &format!("\"{n}_{i:03}\""));
    }
    t
}

fn export_set() -> Vec<(String, String)> {
    let scl: Vec<(&str, String)> = SCL_NAMES
        .iter()
        .map(|n| (*n, read(&format!("tests/fixtures/scl/{n}.scl"))))
        .collect();
    let mut files = Vec::new();
    for i in 0..GROUPS {
        for (n, text) in &scl {
            files.push((format!("g{i:03}/{n}_{i:03}.scl"), rename(text, i)));
        }
        files.push((format!("g{i:03}/Main_{i:03}.scl"), rename(MAIN_WITH_PROGRAM, i)));
    }
    let spec: serde_json::Value = serde_json::from_str(&read("tests/fixtures/sample.v21.json")).unwrap();
    let tt = &spec["tag_table"];
    files.push((
        "Default tag table.tags.json".into(),
        serde_json::json!({"name": tt["expected_name"], "tags": tt["tags"]}).to_string(),
    ));
    let lad = repo().join("tests/golden/lad");
    let mut xml: Vec<PathBuf> = std::fs::read_dir(&lad)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "xml"))
        .collect();
    xml.sort();
    for p in xml {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        files.push((format!("lad/{name}"), std::fs::read_to_string(&p).unwrap()));
    }
    files
}

fn write_dir(files: &[(String, String)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (n, t) in files {
        let p = d.path().join(n);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    d
}

fn load(dir: &Path) -> tia_analysis::Project {
    // A fresh loader each time: no content-hash cache hits, every file is parsed.
    Loader::new().load_dir(dir).expect("load_dir")
}

fn analyse(p: &tia_analysis::Project, cfg: &LintConfig) -> usize {
    let a = Analysis::new(p);
    let cg = a.call_graph();
    let rw = a.rw_map();
    let un = a.unused();
    let m = a.metrics();
    let l = a.lint(cfg);
    black_box((&cg, &rw, &un));
    m.len() + l.len()
}

fn config() -> Criterion {
    Criterion::default()
        .sample_size(10)
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(3))
}

fn bench(c: &mut Criterion) {
    let dir = write_dir(&export_set());
    let project = load(dir.path());
    assert!(project.diagnostics.is_empty(), "{:?}", project.diagnostics);
    let blocks = project.blocks.len();
    assert!(blocks >= 500 + 68, "expected >= 568 blocks, found {blocks}");
    assert_eq!(project.udts.len(), GROUPS);
    let cfg = LintConfig::default();

    c.bench_function("analysis/load_570_blocks", |b| {
        b.iter(|| black_box(load(dir.path())))
    });
    c.bench_function("analysis/analyse_570_blocks", |b| {
        b.iter(|| black_box(analyse(black_box(&project), &cfg)))
    });
    c.bench_function("analysis/load_and_analyse_570_blocks", |b| {
        b.iter(|| {
            let p = load(dir.path());
            black_box(analyse(&p, &cfg))
        })
    });
}

criterion_group! {
    name = benches;
    config = config();
    targets = bench
}
criterion_main!(benches);
