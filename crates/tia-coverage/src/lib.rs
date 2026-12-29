//! tia-coverage — the API coverage ledger (SPEC.md §5.4, AC-080/AC-082).
//!
//! Workflow: `Worker.Inspect` writes a raw inventory (`coverage/raw/<version>.inventory.json`),
//! `seed` merges it into the committed ledger (`coverage/<version>.json`), humans classify the
//! remaining `todo` entries, `check` gates the build, `report` prints per-domain coverage and
//! `diff` compares two ledgers (the porting to-do list between TIA versions).
//!
//! This crate contains no Siemens-specific data; rules live in `coverage/*.toml` and
//! `policy/method-classes.toml`. The [`method_classes`] module has no dependency on other
//! workspace crates so the policy engine can reuse it.

pub mod check;
pub mod diff;
pub mod domains;
mod error;
pub mod generic_tests;
mod glob;
pub mod inventory;
pub mod ledger;
pub mod method_classes;
pub mod report;
pub mod rules;
pub mod seed;

pub use error::{Error, Result};
pub use glob::glob_match;
