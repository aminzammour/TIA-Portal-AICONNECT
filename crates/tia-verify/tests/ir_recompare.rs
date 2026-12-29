//! T1: the IR loop's offline re-comparison over the committed real-TIA goldens
//! (`tests/golden/ir`, `tests/golden/fbd`): every case the ledger records as passed on real TIA
//! must still be equal (current IR ops + normalisation vs. TIA's re-export), refused cases must
//! still be refused, and a tampered re-export must be detected.

use std::path::PathBuf;

use tia_verify::ir::case::ALL_OP_KINDS;
use tia_verify::ir::runner::Recompared;
use tia_verify::ir::{Built, IrCase, evaluate, recompare};
use tia_verify::lad::Ledger;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Returns the number of cases verified on real TIA.
fn check(cases_dir: &str, golden_dir: &str, prefix: &str) -> usize {
    let root = root();
    let cases = IrCase::load_dir(&root.join(cases_dir)).expect("cases load");
    let ledger = Ledger::load(&root.join(golden_dir).join("verified.json")).unwrap();
    let results = recompare(&root.join(golden_dir), &cases, &root.join("tests/golden"), prefix);
    let mut verified = 0;
    let mut failures = Vec::new();
    for (c, (id, r)) in cases.iter().zip(&results) {
        let passed_on_tia = ledger.cases.get(id).is_some_and(|e| e.status == "pass");
        match (c.expected, r) {
            (tia_verify::ir::IrExpected::Refused, Recompared::Refused(_)) => {}
            (tia_verify::ir::IrExpected::Refused, other) => {
                failures.push(format!("{id}: not refused: {other:?}"))
            }
            (_, Recompared::Equal { .. }) if passed_on_tia => verified += 1,
            (_, Recompared::Missing) if !passed_on_tia => {}
            (_, Recompared::Equal { .. }) => {
                failures.push(format!("{id}: golden present but not in the ledger as pass"))
            }
            (_, other) => {
                if passed_on_tia {
                    failures.push(format!("{id}: {other:?}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    verified
}

#[test]
fn ir_op_goldens_recompare_equal() {
    let n = check("tests/ir/cases", "tests/golden/ir", "T_IR_");
    assert!(n >= 13, "only {n} IR op cases verified on real TIA");
}

#[test]
fn fbd_goldens_recompare_equal() {
    let n = check("tests/fbd/cases", "tests/golden/fbd", "T_FBD_");
    assert!(n >= 1, "no FBD case verified on real TIA");
}

#[test]
fn every_op_kind_has_a_case_verified_on_tia() {
    let root = root();
    let cases = IrCase::load_dir(&root.join("tests/ir/cases")).unwrap();
    let ledger = Ledger::load(&root.join("tests/golden/ir/verified.json")).unwrap();
    for k in ALL_OP_KINDS {
        assert!(
            cases.iter().any(|c| {
                c.expected != tia_verify::ir::IrExpected::Refused
                    && c.op_kinds().iter().any(|o| o == k)
                    && ledger.cases.get(&c.id).is_some_and(|e| e.status == "pass")
            }),
            "op {k}: no case passed on real TIA"
        );
    }
    assert!(
        cases
            .iter()
            .any(|c| c.expected == tia_verify::ir::IrExpected::Refused),
        "a negative (refused) case is required"
    );
}

#[test]
fn a_tampered_reexport_is_detected() {
    let root = root();
    let cases = IrCase::load_dir(&root.join("tests/ir/cases")).unwrap();
    let c = cases.iter().find(|c| c.id == "07_replace_instruction").unwrap();
    let start = std::fs::read_to_string(c.start_golden(&root.join("tests/golden")).unwrap()).unwrap();
    let Built::Ok { doc, .. } = c.build(&start, &c.block_name("T_IR_")).unwrap() else {
        panic!("case 07 must build");
    };
    let golden = std::fs::read_to_string(root.join("tests/golden/ir/07_replace_instruction.xml")).unwrap();
    assert!(evaluate(c, &doc, &golden).unwrap().ok());
    let tampered = golden.replace("Name=\"RCoil\"", "Name=\"SCoil\"");
    assert_ne!(tampered, golden);
    let ev = evaluate(c, &doc, &tampered).unwrap();
    assert!(!ev.ok());
    assert!(ev.diffs.iter().any(|d| d.contains("RCoil")), "{:?}", ev.diffs);
}
