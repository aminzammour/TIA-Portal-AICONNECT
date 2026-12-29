#![allow(clippy::disallowed_methods)] // test harness: console children of the console test runner (ADR-0027)
mod common;

use std::path::Path;
use std::process::{Command, Output};

use common::{TempDir, inventory, member};
use tia_coverage::inventory::MemberKind::*;
use tia_coverage::ledger::{CoverageClass, Ledger};

fn run(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tia-coverage"))
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn check_passes_without_ledgers() {
    let dir = TempDir::new();
    let o = run(dir.path(), &["check"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(stdout(&o).contains("no ledgers yet (seed with Worker.Inspect)"));
    std::fs::create_dir(dir.path().join("coverage")).unwrap();
    std::fs::write(dir.path().join("coverage/rules.toml"), "").unwrap();
    let o = run(dir.path(), &["check"]);
    assert_eq!(o.status.code(), Some(0));
}

#[test]
fn seed_check_report_diff_end_to_end() {
    let dir = TempDir::new();
    let cov = dir.path().join("coverage");
    std::fs::create_dir_all(cov.join("raw")).unwrap();
    std::fs::write(cov.join("domains.toml"), common::DOMAINS).unwrap();
    std::fs::write(cov.join("rules.toml"), common::RULES).unwrap();
    let foo = "Siemens.Engineering.Sample.SW.Foo";
    let inv = inventory(
        "V21",
        vec![member(Property, foo, "Name", ""), member(Method, foo, "Run", "")],
    );
    std::fs::write(
        cov.join("raw/V21.inventory.json"),
        serde_json::to_string(&inv).unwrap(),
    )
    .unwrap();

    let o = run(
        dir.path(),
        &["seed", "--inventory", "coverage/raw/V21.inventory.json"],
    );
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(stdout(&o).contains("2 added"));
    let ledger_path = cov.join("V21.json");
    let l = Ledger::load(&ledger_path).unwrap();
    assert_eq!(
        l.entries["M:Siemens.Engineering.Sample.SW.Foo.Run()"].class,
        CoverageClass::Todo
    );

    // todo -> check fails with exit 1.
    let o = run(dir.path(), &["check"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stdout(&o).contains("unclassified (todo)"));

    // Classify the method in the policy file, reseed -> generic, check passes.
    std::fs::create_dir_all(dir.path().join("policy")).unwrap();
    std::fs::write(
        dir.path().join("policy/method-classes.toml"),
        "[[method]]\nid = \"M:Siemens.Engineering.Sample.SW.Foo.Run()\"\nclass = \"R\"\n",
    )
    .unwrap();
    let o = run(
        dir.path(),
        &["seed", "--inventory", "coverage/raw/V21.inventory.json"],
    );
    assert!(stdout(&o).contains("1 reclassified"), "{}", stdout(&o));
    let o = run(dir.path(), &["check"]);
    assert_eq!(o.status.code(), Some(0), "{}", stdout(&o));
    assert!(stdout(&o).contains("plc_software"));

    // Tests index: typed entry referencing a missing test fails.
    let mut l = Ledger::load(&ledger_path).unwrap();
    let e = l
        .entries
        .get_mut("P:Siemens.Engineering.Sample.SW.Foo.Name")
        .unwrap();
    e.class = CoverageClass::Typed;
    e.tool = Some("tia_blocks.list".into());
    e.tests = vec!["t2::blocks::list".into()];
    e.auto = false;
    l.save(&ledger_path).unwrap();
    std::fs::write(dir.path().join("tests.json"), r#"["t2::other"]"#).unwrap();
    let o = run(dir.path(), &["check", "--tests-index", "tests.json"]);
    assert_eq!(o.status.code(), Some(1));
    std::fs::write(dir.path().join("tests.json"), r#"["t2::blocks::list"]"#).unwrap();
    let o = run(dir.path(), &["check", "--tests-index", "tests.json"]);
    assert_eq!(o.status.code(), Some(0), "{}", stdout(&o));

    // Report formats.
    let o = run(dir.path(), &["report", "--format", "json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["ledgers"][0]["total"]["total"], 2);
    let doc = dir.path().join("coverage.md");
    std::fs::write(
        &doc,
        "# x\n<!-- tia-coverage:report:begin -->\n<!-- tia-coverage:report:end -->\n",
    )
    .unwrap();
    let o = run(dir.path(), &["report", "--format", "md", "--out", "coverage.md"]);
    assert_eq!(o.status.code(), Some(0));
    let md = std::fs::read_to_string(&doc).unwrap();
    assert!(
        md.starts_with("# x\n") && md.contains("| plc_software | 2 | 1 | 1 | 0 | 0 | 100.0% |"),
        "{md}"
    );

    // Diff against a later inventory.
    let inv2 = inventory(
        "V21",
        vec![
            member(Property, foo, "Name", ""),
            member(Property, foo, "Extra", ""),
        ],
    );
    std::fs::write(cov.join("raw/next.json"), serde_json::to_string(&inv2).unwrap()).unwrap();
    let o = run(
        dir.path(),
        &[
            "seed",
            "--inventory",
            "coverage/raw/next.json",
            "--ledger",
            "next.json",
        ],
    );
    assert_eq!(o.status.code(), Some(0));
    let o = run(dir.path(), &["diff", "coverage/V21.json", "next.json"]);
    let s = stdout(&o);
    assert!(s.contains("1 added, 1 removed"), "{s}");
    assert!(s.contains("+ P:Siemens.Engineering.Sample.SW.Foo.Extra"));
    assert!(s.contains("- M:Siemens.Engineering.Sample.SW.Foo.Run()"));

    // Bad input -> exit 2.
    let o = run(dir.path(), &["seed", "--inventory", "missing.json"]);
    assert_eq!(o.status.code(), Some(2));
}
