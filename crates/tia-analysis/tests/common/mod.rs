//! Shared helpers: a fixture-like export set built from the repo's fixture inputs
//! (`tests/fixtures/sample.v21.json`, `tests/fixtures/scl/*.scl`) and real V21 LAD goldens.
#![allow(dead_code)]

use std::path::PathBuf;

use tia_analysis::{Loader, Project};

pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn read(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// `Default tag table.tags.json` in the `tags.list_tags` shape, from the fixture spec.
pub fn fixture_tags_json() -> String {
    let spec: serde_json::Value = serde_json::from_str(&read("tests/fixtures/sample.v21.json")).unwrap();
    let tt = &spec["tag_table"];
    serde_json::json!({"name": tt["expected_name"], "tags": tt["tags"]}).to_string()
}

/// The fixture project as `make-fixtures.ps1` builds it: the SCL sources, the default tag table and
/// the empty `Main` OB TIA creates.
pub fn fixture_as_built() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = ["UDT_Motor", "FB_Motor", "DB_Motor1", "FC_Scale", "DB_Global"]
        .iter()
        .map(|n| (format!("{n}.scl"), read(&format!("tests/fixtures/scl/{n}.scl"))))
        .collect();
    v.push(("Default tag table.tags.json".into(), fixture_tags_json()));
    v.push(("Main.scl".into(), "ORGANIZATION_BLOCK \"Main\"\n{ S7_Optimized_Access := 'TRUE' }\nVERSION : 0.1\nBEGIN\nEND_ORGANIZATION_BLOCK\n".into()));
    v
}

/// `Main` OB with a program (line numbers are relied on by the tests).
pub const MAIN_WITH_PROGRAM: &str = "ORGANIZATION_BLOCK \"Main\"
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

/// Fixture plus a program: `Main` (SCL) calls the FB through its instance DB, the FC, and two LAD
/// blocks (real goldens: `45_fixture_tags` as SimaticML, `44_call_fc` as SIMATIC SD).
pub fn fixture_with_program() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = fixture_as_built()
        .into_iter()
        .filter(|(n, _)| n != "Main.scl")
        .collect();
    v.push(("Main.scl".into(), MAIN_WITH_PROGRAM.into()));
    v.push((
        "lad/T_LAD_45_fixture_tags.xml".into(),
        read("tests/golden/lad/45_fixture_tags.xml"),
    ));
    v.push((
        "lad/T_LAD_44_call_fc.s7dcl".into(),
        read("tests/golden/lad/44_call_fc.s7dcl"),
    ));
    v
}

pub fn load(files: &[(String, String)]) -> Project {
    let p = Loader::new().load_files(files);
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    p
}

/// Writes files into a fresh temp dir.
pub fn write_dir(files: &[(String, String)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (n, t) in files {
        let p = d.path().join(n);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    d
}
