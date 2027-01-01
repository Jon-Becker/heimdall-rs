//! Reconcile observations from different paths and function selectors.

use crate::{value::Slots, StorageKind, StorageVariable};
use alloy::primitives::{keccak256, Selector, U256};
use std::collections::{BTreeMap, BTreeSet};

// Bound expansion from encoded array lengths and from pairs of literal mapping inputs.
const MAX_EXPANDED_SLOTS: usize = 16_384;
const MAX_EXPANDED_ACCESSES: usize = 262_144;
const MAX_LITERAL_KEYS: usize = 128;
const MAX_MAPPING_ROOTS: usize = 64;

pub(super) fn array_base(root: U256) -> U256 {
    U256::from_be_bytes(keccak256(root.to_be_bytes::<32>()).0)
}

pub(super) fn mapping_base(key: U256, root: U256) -> U256 {
    let mut words = [0; 64];
    words[..32].copy_from_slice(&key.to_be_bytes::<32>());
    words[32..].copy_from_slice(&root.to_be_bytes::<32>());
    U256::from_be_bytes(keccak256(words).0)
}

/// A byte range in a word, counted from the least significant end.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Part {
    pub offset: u8,
    pub width: u8,
}

impl Part {
    pub(super) const WORD: Self = Self { offset: 0, width: 32 };

    pub(super) fn from_mask(mask: U256) -> Option<Self> {
        let start = mask.trailing_zeros();
        let len = mask.count_ones();
        if len == 0 ||
            !start.is_multiple_of(8) ||
            !len.is_multiple_of(8) ||
            start + len != mask.bit_len()
        {
            return None;
        }
        Some(Self { offset: (start / 8) as u8, width: (len / 8) as u8 })
    }

    fn contains(self, other: Self) -> bool {
        self.offset <= other.offset && other.offset + other.width <= self.offset + self.width
    }
}

pub(super) type Site = (usize, Option<Selector>);

#[derive(Default)]
struct Accesses {
    reads: BTreeSet<Site>,
    writes: BTreeSet<Site>,
}

impl Accesses {
    fn merge(&mut self, other: Self) {
        self.reads.extend(other.reads);
        self.writes.extend(other.writes);
    }

    fn variable(self, slot: U256, part: Part, kind: StorageKind) -> StorageVariable {
        StorageVariable {
            slot: slot.into(),
            offset: part.offset,
            width: part.width,
            kind,
            readers: self.reads.iter().filter_map(|s| s.1).collect(),
            writers: self.writes.iter().filter_map(|s| s.1).collect(),
            reads: self.reads.into_iter().map(|s| s.0).collect(),
            writes: self.writes.into_iter().map(|s| s.0).collect(),
        }
    }
}

#[derive(Default)]
pub(super) struct Fields {
    slots: BTreeMap<U256, Slot>,
    arrays: BTreeMap<Slots, Slot>,
    keys: BTreeSet<U256>,
    array_roots: BTreeMap<U256, U256>,
}

#[derive(Default)]
struct Slot {
    marker: bool,
    indexed: bool,
    length: bool,
    indirect: Option<StorageKind>,
    parts: BTreeMap<Part, Accesses>,
    preserve: BTreeSet<(Site, Part)>,
}

impl Slot {
    fn accesses(&mut self, kind: StorageKind, part: Part) -> &mut Accesses {
        // A mapping or array of structs is one container, even when its elements are packed.
        match kind {
            StorageKind::Mapping => self.indirect = Some(kind),
            StorageKind::DynamicArray => {
                self.indirect.get_or_insert(kind);
            }
            _ => {}
        }
        self.parts.entry(part).or_default()
    }

    fn all(self) -> Accesses {
        let mut all = Accesses::default();
        for access in self.parts.into_values() {
            all.merge(access);
        }
        all
    }

    fn emit(mut self, slot: U256, output: &mut Vec<StorageVariable>) {
        // A packed array index can use the same low bit and shift as a
        // bytes length. A direct bounds check against the word distinguishes it.
        if !self.indexed &&
            self.marker &&
            (self.length || self.indirect == Some(StorageKind::DynamicArray)) &&
            self.indirect != Some(StorageKind::Mapping)
        {
            self.indirect = Some(StorageKind::Bytes);
        }
        if let Some(kind) = self.indirect {
            output.push(self.all().variable(slot, Part::WORD, kind));
            return;
        }
        // Discard provisional reads that only preserve a packed neighbour.
        for (site, kept) in self.preserve {
            for part in [Part::WORD, kept] {
                if let Some(uses) = self.parts.get_mut(&part) {
                    uses.reads.remove(&site);
                }
            }
        }
        self.parts.retain(|_, uses| !uses.reads.is_empty() || !uses.writes.is_empty());

        // Each SLOAD starts as a whole word. Keep only the most precise range
        // observed at each read site, then distribute whole-word operations
        // (for example, deleting a struct) to the fields they cover.
        if self.parts.len() == 1 {
            if let Some((part, uses)) = self.parts.pop_first() {
                output.push(uses.variable(slot, part, StorageKind::Scalar));
            }
            return;
        }
        let mut ranges: Vec<_> = self.parts.keys().copied().collect();
        ranges.sort_unstable_by_key(|p| std::cmp::Reverse(p.width));
        let mut broad = Vec::new();
        for &part in &ranges {
            if ranges.iter().any(|&other| part != other && part.contains(other)) {
                if let Some(mut uses) = self.parts.remove(&part) {
                    uses.reads.retain(|site| {
                        !self.parts.iter().any(|(other, access)| {
                            part.contains(*other) && access.reads.contains(site)
                        })
                    });
                    broad.push((part, uses));
                }
            }
        }
        for (part, mut uses) in self.parts {
            for (parent, access) in &broad {
                if parent.contains(part) {
                    uses.reads.extend(&access.reads);
                    uses.writes.extend(&access.writes);
                }
            }
            output.push(uses.variable(slot, part, StorageKind::Scalar));
        }
    }
}

impl Fields {
    pub(super) fn array_root(&self, data: &U256) -> Option<U256> {
        self.array_roots.get(data).copied()
    }

    pub(super) fn literal(&mut self, key: U256) {
        if self.keys.len() < MAX_LITERAL_KEYS {
            self.keys.insert(key);
        }
    }

    // Fold consecutive data words into a container only when its root and
    // the exact precomputed start of its data were both observed.
    fn merge_data(slots: &mut BTreeMap<U256, Slot>, root: U256, mut word: U256, kind: StorageKind) {
        while word != root {
            if kind == StorageKind::DynamicArray &&
                slots.get(&word).is_some_and(|s| s.indirect.is_some())
            {
                break;
            }
            let Some(data) = slots.remove(&word) else {
                break;
            };
            slots.entry(root).or_default().accesses(kind, Part::WORD).merge(data.all());
            word = word.wrapping_add(U256::from(1));
        }
    }

    fn merge_literals(&mut self) {
        if self.slots.keys().next_back().is_none_or(|key| key.bit_len() <= 128) {
            return;
        }
        for (&data, &root) in &self.array_roots {
            if self.slots.get(&root).is_some_and(|s| s.indirect != Some(StorageKind::Mapping)) {
                Self::merge_data(&mut self.slots, root, data, StorageKind::DynamicArray);
            }
        }
        let roots: Vec<_> = self
            .slots
            .iter()
            .filter_map(|(&root, s)| (s.indirect == Some(StorageKind::Mapping)).then_some(root))
            .take(MAX_MAPPING_ROOTS)
            .collect();
        for root in roots {
            if self.slots.contains_key(&root) {
                for key in &self.keys {
                    Self::merge_data(
                        &mut self.slots,
                        root,
                        mapping_base(*key, root),
                        StorageKind::Mapping,
                    );
                }
            }
        }
    }

    fn entry(&mut self, slot: Slots) -> &mut Slot {
        if slot.is_single() {
            self.slots.entry(slot.start).or_insert_with(|| {
                self.array_roots.insert(array_base(slot.start), slot.start);
                Slot::default()
            })
        } else {
            self.arrays.entry(slot).or_default()
        }
    }

    pub(super) fn indexed(&mut self, slot: Slots) {
        self.entry(slot).indexed = true;
    }

    pub(super) fn marker(&mut self, slot: Slots) {
        self.entry(slot).marker = true;
    }

    pub(super) fn length(&mut self, slot: Slots) {
        self.entry(slot).length = true;
    }

    pub(super) fn read(&mut self, slot: Slots, kind: StorageKind, part: Part, site: Site) {
        self.entry(slot).accesses(kind, part).reads.insert(site);
    }

    pub(super) fn write(&mut self, slot: Slots, kind: StorageKind, part: Part, site: Site) {
        self.entry(slot).accesses(kind, part).writes.insert(site);
    }

    pub(super) fn preserve(&mut self, slot: Slots, site: Site, written: Part) {
        let keep = if written.offset == 0 {
            Part { offset: written.width, width: 32 - written.width }
        } else if written.offset + written.width == 32 {
            Part { offset: 0, width: written.offset }
        } else {
            Part::WORD
        };
        self.entry(slot).preserve.insert((site, keep));
    }

    // Expand fixed arrays once, after deduplicating observations. Cap both
    // materialized slots and access records regardless of the encoded bound.
    fn expand(&mut self, truncated: &mut bool) {
        let mut budget = MAX_EXPANDED_ACCESSES;
        let mut remaining = MAX_EXPANDED_SLOTS;
        for (range, evidence) in std::mem::take(&mut self.arrays) {
            let cost: usize = evidence.parts.values().map(|a| a.reads.len() + a.writes.len()).sum();
            for slot in range.values() {
                if remaining == 0 || budget < cost {
                    *truncated = true;
                    return;
                }
                budget -= cost;
                remaining -= 1;
                let dst = self.slots.entry(slot).or_default();
                dst.marker |= evidence.marker;
                dst.indexed |= evidence.indexed;
                dst.length |= evidence.length;
                dst.preserve.extend(&evidence.preserve);
                for (part, uses) in &evidence.parts {
                    let access = dst.parts.entry(*part).or_default();
                    access.reads.extend(&uses.reads);
                    access.writes.extend(&uses.writes);
                }
            }
        }
    }

    pub(super) fn finish(mut self, truncated: &mut bool) -> Vec<StorageVariable> {
        self.expand(truncated);
        self.merge_literals();
        let mut output = Vec::with_capacity(self.slots.len());
        for (slot, evidence) in self.slots {
            evidence.emit(slot, &mut output);
        }
        output
    }
}
