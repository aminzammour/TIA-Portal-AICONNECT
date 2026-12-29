//! Structured IR edit loop (AC-041 T3, AC-043 FBD): start block (golden export or project
//! block) → typed `EditOp`s in `tia_ir::xml` → validate → write SimaticML →
//! `blocks.import_xml overwrite:true` → `plc.compile` → `blocks.export` (xml) → compare with the
//! edited IR modulo TIA's normalisation ([`normalize`]) → golden.
//!
//! Binary: `cargo run -p tia-verify --bin ir-loop -- --help`. Cases: `tests/ir/cases/` (ops) and
//! `tests/fbd/cases/` (FBD instructions built through the IR); format in [`case`]. Goldens and
//! ledgers: `tests/golden/ir/`, `tests/golden/fbd/`; DB/UDT views: `tests/golden/views/`.

pub mod case;
pub mod doc;
pub mod normalize;
pub mod runner;

pub use case::{Built, Expect, IrCase, IrExpected, Start};
pub use runner::{IrCaseResult, IrLoopConfig, IrSummary, evaluate, recompare, run_ir_loop};
