//! Infer storage fields and their accessing selectors from EVM runtime bytecode.
//!
//! The analysis walks reachable code without executing external calls or reading chain state.
//! A field describes an observed access pattern. Casts and hand-written assembly can be
//! indistinguishable from packed source declarations.

mod analysis;
mod fields;
mod interfaces;
mod memory;
mod value;

pub use analysis::analyze;
pub use interfaces::{LayoutResult, StorageKind, StorageVariable};
