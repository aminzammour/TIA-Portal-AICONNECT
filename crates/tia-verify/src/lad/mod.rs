//! Autonomous LAD write loop (AC-043): case file → SIMATIC SD → `blocks.import_sd` →
//! `plc.compile` → `blocks.export` (SD + SimaticML) → `semantic_eq` → golden → cleanup.
//!
//! Binary: `cargo run -p tia-verify --bin lad-loop -- --help`. Cases: `tests/lad/cases/`
//! (format in [`case`]). Goldens and the real-TIA ledger: `tests/golden/lad/`. Generated page:
//! `docs/lad-instructions.md`.

pub mod case;
pub mod guide;
pub mod ledger;
pub mod runner;
pub mod unzip;
pub mod worker;

pub use case::{CaseBlock, Expected, FixtureNames, LadCase};
pub use ledger::{Ledger, LedgerEntry, render_doc};
pub use runner::{CaseResult, GoldenOutcome, LoopConfig, Summary, run_loop};
pub use worker::{FakeBackend, LadWorker, ProcessBackend, WorkerInfo};
