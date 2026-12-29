//! tia-fake-worker — faithful in-memory fake of a TIA Portal Openness worker (SPEC §7.2).
//!
//! Speaks the worker protocol of `docs/worker-protocol.md` over line-delimited JSON-RPC using the
//! types of `tia-protocol`. The model ([`FakeProject`]) is pure and deterministic; the [`Worker`]
//! adds session state, snapshots, exports and the fault flags of §8; [`run`] is the stdin loop.
//!
//! All project content served by this crate is FAKE: type identifiers, exports and sources only
//! exist to exercise the protocol and must never be used against a real TIA Portal.

pub mod error;
pub mod model;
pub mod model_hw;
mod model_m2;
mod model_m6;
pub mod online;
pub mod run;
pub mod scl_source;
mod sd_import;
mod simatic_ml;
pub mod worker;
mod xref;

pub use error::{FakeError, FakeResult};
pub use model::{FakeProject, Node};
pub use run::run;
pub use worker::{Action, FaultConfig, TiaVersion, Worker};
