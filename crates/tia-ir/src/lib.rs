//! tia-ir — see docs/mcp-design.md.
//!
//! - [`sd`]: SIMATIC SD (`.s7dcl`) text format, LAD first (lossless parse/print, normalize,
//!   semantic diff, builder).
//! - [`xml`]: SimaticML (Openness XML) block documents: lossless IR, typed edit ops,
//!   validation (ADR-0012).
//! - [`render`]: readable text of a SimaticML block (LAD as SIMATIC SD rungs, STL, SCL), ADR-0025.
//! - [`zip`]: reader of the `.s7dcl.zip` SIMATIC SD exports (`.s7dcl` + `.s7res`).

pub mod render;
pub mod sd;
pub mod xml;
pub mod zip;
