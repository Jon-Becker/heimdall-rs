//! Sparse memory for ABI words used to derive storage keys.

use crate::{
    fields::{array_base, mapping_base, Fields},
    value::Value::{self, *},
    StorageKind,
};
use alloy::primitives::U256;

// Track scratch space and recent ABI words without allocating up to a bytecode-supplied address.
const MAX_WORDS: usize = 8;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Address {
    // The instruction that loaded a symbolic free memory pointer, if any.
    base: Option<usize>,
    offset: usize,
}

impl Address {
    fn new(value: Value) -> Option<Self> {
        match value {
            Pointer(pc, offset) => Some(Self { base: Some(pc), offset }),
            _ => Some(Self { base: None, offset: value.index()? }),
        }
    }
}

#[derive(Clone, Default, Hash)]
pub(super) struct Memory {
    words: Vec<(Address, Value)>,
    tail: Option<Value>,
}

impl Memory {
    fn word(&self, address: Address) -> Value {
        self.words.iter().find(|(key, _)| *key == address).map_or(Unknown, |(_, v)| *v)
    }

    pub(super) fn load(&self, address: Value) -> Value {
        Address::new(address).map_or(Unknown, |addr| self.word(addr))
    }

    pub(super) fn store(&mut self, address: Value, value: Value, size: usize) {
        if size == 0 {
            return;
        }
        self.tail = (size == 32 && address.index().is_none() && value.location().is_some())
            .then_some(value);
        let Some(start) = Address::new(address) else {
            self.words.clear();
            return;
        };
        let end = start.offset.saturating_add(size);
        self.words.retain(|(key, _)| {
            key.base != start.base ||
                key.offset >= end ||
                key.offset.saturating_add(32) <= start.offset
        });
        if size == 32 && value != Unknown {
            if self.words.len() == MAX_WORDS {
                self.words.remove(0);
            }
            self.words.push((start, value));
        }
    }

    pub(super) fn invalidate(&mut self, address: Value, size: Value) {
        self.store(address, Unknown, size.index().unwrap_or(usize::MAX));
    }

    // Keep only words known to agree across both incoming paths.
    pub(super) fn intersect(&mut self, other: &Self) -> bool {
        let changed = self.tail.is_some() && self.tail != other.tail;
        if changed {
            self.tail = None;
        }
        let size = self.words.len();
        self.words.retain(|pair| other.words.contains(pair));
        changed || self.words.len() != size
    }

    // Solidity sometimes folds a storage hash but leaves the inputs in scratch memory.
    // Require an exact preimage match before interpreting a literal as a container.
    pub(super) fn literal(&self, n: U256, fields: &Fields) -> Value {
        if n.bit_len() > 128 {
            if let Some(root) = fields.array_root(&n) {
                return Key(root, StorageKind::DynamicArray);
            }
            if let Constant(first) = self.word(Address { base: None, offset: 0 }) {
                if array_base(first) == n {
                    return Key(first, StorageKind::DynamicArray);
                }
                if let Constant(root) = self.word(Address { base: None, offset: 32 }) {
                    if mapping_base(first, root) == n {
                        return Key(root, StorageKind::Mapping);
                    }
                }
            }
        }
        Constant(n)
    }

    pub(super) fn hash(&self, address: Value, len: Value) -> Value {
        let (root, kind) = match len.index() {
            Some(32) => (self.load(address), StorageKind::DynamicArray),
            Some(64) => {
                let Some(mut last) = Address::new(address) else { return Unknown };
                last.offset = last.offset.saturating_add(32);
                (self.word(last), StorageKind::Mapping)
            }
            // Dynamic mapping keys are concatenated without padding. The last
            // word written after the variable-length payload carries the root.
            None if !matches!(len, Constant(_)) => {
                (self.tail.unwrap_or(Unknown), StorageKind::Mapping)
            }
            _ => return Unknown,
        };
        match root {
            Constant(slot) => Key(slot, kind),
            parent @ Key(..) => parent,
            _ => Unknown,
        }
    }
}
