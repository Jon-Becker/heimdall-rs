use alloy::primitives::{Selector, B256};
use serde::Serialize;
use std::collections::BTreeSet;

/// Shape of the access rooted at a persistent storage slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageKind {
    /// A whole word or a packed field.
    Scalar,
    /// A key and the root slot are hashed together.
    Mapping,
    /// Elements begin at the hash of the length slot.
    DynamicArray,
    /// Solidity bytes or string data with a short/long encoding flag.
    Bytes,
}

/// A storage field inferred from the reachable code.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct StorageVariable {
    /// Root storage slot, including all 32 bytes.
    pub slot: B256,
    /// Byte offset from the least significant end of the slot.
    pub offset: u8,
    /// Number of bytes occupied in the root slot.
    pub width: u8,
    /// Observed storage shape.
    pub kind: StorageKind,
    /// Known selectors reading the field.
    pub readers: BTreeSet<Selector>,
    /// Known selectors writing the field.
    pub writers: BTreeSet<Selector>,
    /// Bytecode offsets of the contributing SLOAD instructions.
    pub reads: BTreeSet<usize>,
    /// Bytecode offsets of the contributing SSTORE instructions.
    pub writes: BTreeSet<usize>,
}

/// Results ordered by slot and byte offset.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct LayoutResult {
    /// Inferred persistent storage fields.
    pub variables: Vec<StorageVariable>,
    /// Bytecode offsets where a storage key or jump target could not be resolved.
    pub unresolved: BTreeSet<usize>,
    /// Whether the traversal reached an analysis limit.
    pub truncated: bool,
}
