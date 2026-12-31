//! Abstract stack values. Keep only facts that can affect control flow or a storage access.

use crate::{
    fields::{Fields, Part},
    StorageKind,
};
use alloy::primitives::{Selector, U256};
use heimdall_vm::core::opcodes::*;

/// Identify a known calldata word by offset, even inside a shared decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Index {
    Calldata(u32),
    Instruction(u32),
}

impl Index {
    // A fixed calldata word is immutable, so two series with the same domain
    // can be paired by position. A computed value may change on each visit to
    // its instruction. For those, keep only the existing exact-copy relation.
    fn aligned(self, a: Slots, b: Slots) -> bool {
        match self {
            Self::Calldata(_) => a.count == b.count,
            Self::Instruction(_) => a == b,
        }
    }
}

/// A series of storage words, optionally repeated across rows of a fixed array.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Slots {
    pub start: U256,
    pub count: u16,
    stride: u16,
    rows: u16,
    row_stride: u16,
}

impl Slots {
    // Canonicalize ADD so both operand orders share one expansion budget entry.
    // Keep the strides separate since the last word of each row can be partial.
    fn grid(a: Self, b: Self) -> Self {
        let (inner, outer) =
            if (a.stride, a.count) <= (b.stride, b.count) { (a, b) } else { (b, a) };
        Self {
            start: inner.start.wrapping_add(outer.start),
            rows: outer.count,
            row_stride: outer.stride,
            ..inner
        }
    }

    fn div(self, id: Index, d: u16) -> Value {
        if !self.stride.is_multiple_of(d) {
            return Unknown;
        }
        Range(id, Slots { start: self.start / U256::from(d), stride: self.stride / d, ..self })
    }

    fn scale(self, id: Index, factor: u16) -> Value {
        let Some(stride) = self.stride.checked_mul(factor) else { return Unknown };
        Range(id, Slots { start: self.start.wrapping_mul(U256::from(factor)), stride, ..self })
    }

    pub(super) fn values(self) -> impl Iterator<Item = U256> {
        (0..self.rows).flat_map(move |r| {
            let row = u64::from(r) * u64::from(self.row_stride);
            (0..self.count).map(move |i| {
                self.start.wrapping_add(U256::from(row + u64::from(i) * u64::from(self.stride)))
            })
        })
    }

    pub(super) fn one(start: U256) -> Self {
        Self { start, count: 1, stride: 1, rows: 1, row_stride: 0 }
    }

    pub(super) fn bounded(count: u16) -> Self {
        Self { count, ..Self::one(U256::ZERO) }
    }

    pub(super) fn is_single(self) -> bool {
        self.count == 1 && self.rows == 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Load {
    pub slot: Slots,
    pub pc: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Value {
    Unknown,
    Constant(U256),
    Calldata,
    Signature,
    /// Copies of an index share subsequent bounds checks.
    Symbol(Index),
    // A relative address, such as the free-memory pointer after a call.
    Pointer(usize, usize),
    /// Index, number of possible values and branch on which the check holds.
    Bound(Index, u16, bool),
    Range(Index, Slots),
    /// A slot address formed from two independently bounded indices.
    Grid(Slots),
    /// Whether the true or false successor enters this function.
    Dispatch(Selector, bool),
    /// A hash-derived address retains the outermost container.
    Key(U256, StorageKind),
    /// The originating load and the signed byte displacement of the low bit.
    Word(Load, i8),
    /// The original word with this byte range cleared for a possible packed write.
    Update(Load, Part),
}

use Value::*;

/// One residue class of a packed index. All expressions derived from the
/// same index must select the same positions, even after scaling or adding a base.
pub(super) struct Partition {
    index: Index,
    input: Slots,
    offset: u16,
    step: u16,
}

impl Partition {
    pub(super) fn apply(&self, word: &mut Value) {
        let Range(id, slots) = *word else { return };
        if id != self.index || !id.aligned(slots, self.input) {
            return;
        }
        let offset = u32::from(self.offset) * u32::from(slots.stride);
        let start = slots.start.wrapping_add(U256::from(offset));
        let count = (slots.count - self.offset).div_ceil(self.step);
        *word = if count == 1 {
            Constant(start)
        } else {
            slots
                .stride
                .checked_mul(self.step)
                .map_or(Unknown, |stride| Range(id, Slots { start, count, stride, ..slots }))
        };
    }
}

impl Value {
    pub(super) fn symbol(pc: usize, calldata_offset: Option<usize>) -> Self {
        let id = match calldata_offset {
            Some(0) => return Calldata,
            Some(offset) => u32::try_from(offset).map(Index::Calldata),
            None => u32::try_from(pc).map(Index::Instruction),
        };
        id.map_or(Unknown, Symbol)
    }

    // Splitting by the number of elements per word preserves the correlation
    // between a packed index's quotient (word) and remainder (byte offset).
    pub(super) fn partitions(op: u8, operands: &[Self]) -> Option<impl Iterator<Item = Partition>> {
        let &[b, a] = operands else {
            return None;
        };
        let (index, input, n) = match (op, a, b) {
            (DIV | MOD, Range(id, slots), Constant(n)) if n <= U256::from(32) => {
                (id, slots, n.to::<u16>())
            }
            (SHR, Constant(n), Range(id, slots)) if n <= U256::from(5) => {
                (id, slots, 1u16 << n.to::<u16>())
            }
            (AND, Constant(n), Range(id, slots)) | (AND, Range(id, slots), Constant(n))
                if n < U256::from(32) =>
            {
                (id, slots, 1u16 << n.bit_len())
            }
            _ => return None,
        };
        if n <= 1 || input.stride.is_multiple_of(n) {
            return None;
        }
        let step = if n.is_multiple_of(input.stride) { n / input.stride } else { n };
        Some((0..step.min(input.count)).map(move |offset| Partition { index, input, offset, step }))
    }

    pub(super) fn index(self) -> Option<usize> {
        if let Constant(n) = self {
            n.try_into().ok()
        } else {
            None
        }
    }

    pub(super) fn location(self) -> Option<(Slots, StorageKind)> {
        match self {
            Constant(slot) => Some((Slots::one(slot), StorageKind::Scalar)),
            Range(_, slots) | Grid(slots) => Some((slots, StorageKind::Scalar)),
            Key(slot, kind) => Some((Slots::one(slot), kind)),
            _ => None,
        }
    }

    pub(super) fn is_zero(self) -> Self {
        match self {
            Constant(n) => Constant(U256::from(n.is_zero())),
            Dispatch(sel, jump) => Dispatch(sel, !jump),
            Bound(idx, n, jump) => Bound(idx, n, !jump),
            Signature => Dispatch(Selector::ZERO, true),
            _ => Unknown,
        }
    }

    fn shift(self, bits: usize, fields: &mut Fields, selector: Option<Selector>) -> Self {
        match self {
            Calldata if bits == 224 => Signature,
            Word(load, 0) if bits == 1 => {
                fields.length(load.slot);
                Unknown
            }
            Word(load, offset) if bits < 256 && bits.is_multiple_of(8) => {
                let offset = offset + (bits / 8) as i8;
                if offset >= 32 {
                    return Constant(U256::ZERO)
                }
                let start = offset.max(0) as u8;
                let part = Part { offset: start, width: 32 - start };
                fields.read(load.slot, StorageKind::Scalar, part, (load.pc, selector));
                Word(load, offset)
            }
            _ if bits == 0 => self,
            _ => Unknown,
        }
    }

    fn mask(self, mask: U256, fields: &mut Fields, selector: Option<Selector>) -> Self {
        if mask == U256::MAX {
            return self;
        }
        if let Key(root, StorageKind::DynamicArray) = self {
            // ERC-7201 namespace alignment masks a hash before using it as a base.
            if mask == !U256::from(255) {
                return Constant(crate::fields::array_base(root) & mask);
            }
        }
        if self == Signature && mask == U256::from(u32::MAX) {
            return self;
        }
        let Word(load, offset) = self else { return Unknown };
        let site = (load.pc, selector);
        if mask == U256::from(1) && offset == 0 {
            fields.marker(load.slot);
        } else if let Some(mut range) = Part::from_mask(mask) {
            let Some(start) = range.offset.checked_add_signed(offset) else {
                return Unknown;
            };
            range.offset = start;
            if range.offset + range.width <= 32 {
                fields.read(load.slot, StorageKind::Scalar, range, site);
            }
        }
        if offset == 0 {
            if let Some(cleared) = Part::from_mask(!mask) {
                return Update(load, cleared);
            }
        }
        Unknown
    }

    pub(super) fn binary(
        self,
        op: u8,
        b: Self,
        fields: &mut Fields,
        selector: Option<Selector>,
    ) -> Self {
        match (op, self, b) {
            (_, Constant(a), Constant(b)) => fold(op, a, b),
            (LT, value, Constant(n)) | (GT, Constant(n), value) if n <= U256::from(u16::MAX) => {
                // Only the compared expression is constrained by n. Other copies of
                // this index may already be scaled by a row stride or include a base.
                match value {
                    Symbol(id) => Bound(id, n.to::<u16>(), true),
                    Range(id, slots) => {
                        let left = n.saturating_sub(slots.start).to::<u16>();
                        Bound(id, slots.count.min(left.div_ceil(slots.stride)), true)
                    }
                    _ => Unknown,
                }
            }
            (EQ | XOR | SUB, Signature, Constant(n)) | (EQ | XOR | SUB, Constant(n), Signature)
                if n.bit_len() <= 32 =>
            {
                Dispatch(Selector::from(n.to::<u32>().to_be_bytes()), op == EQ)
            }
            (LT, Symbol(_), Word(load, 0)) | (GT, Word(load, 0), Symbol(_)) => {
                fields.indexed(load.slot);
                Unknown
            }
            (SHL, Constant(n), Word(load, offset))
                if n < U256::from(256) && n.to::<u8>().is_multiple_of(8) && offset >= 0 =>
            {
                let bytes = n.to::<u8>() / 8;
                let part = Part { offset: offset as u8, width: 32 - bytes.max(offset as u8) };
                fields.read(load.slot, StorageKind::Scalar, part, (load.pc, selector));
                Word(load, offset - bytes as i8)
            }
            (SHR, Constant(shift), Range(id, slots)) if shift < U256::from(16) => {
                let divisor = 1u16 << shift.to::<u16>();
                slots.div(id, divisor)
            }
            (DIV, Range(id, slots), Constant(n)) if n > U256::ZERO && n <= U256::from(u16::MAX) => {
                slots.div(id, n.to::<u16>())
            }
            (MOD, Range(_, slots), Constant(n))
                if n > U256::ZERO && (U256::from(slots.stride) % n).is_zero() =>
            {
                Constant(slots.start % n)
            }
            (AND, Range(_, slots), Constant(mask)) | (AND, Constant(mask), Range(_, slots))
                if mask.bit_len() <= slots.stride.trailing_zeros() as usize =>
            {
                Constant(slots.start & mask)
            }
            (SHR, Constant(n), value) => value.shift(n.saturating_to(), fields, selector),
            (DIV, value, Constant(d)) if d.is_power_of_two() => {
                value.shift(d.trailing_zeros(), fields, selector)
            }
            (AND, Constant(mask), value) | (AND, value, Constant(mask)) => {
                value.mask(mask, fields, selector)
            }
            // BYTE numbers bytes from the most significant end. Solidity
            // layout offsets count from the least significant end.
            (BYTE, Constant(n), Word(load, shift)) if n < U256::from(32) => {
                let Some(offset) =
                    (31 - n.to::<u8>()).checked_add_signed(shift).filter(|&i| i < 32)
                else {
                    return Constant(U256::ZERO)
                };
                fields.read(
                    load.slot,
                    StorageKind::Scalar,
                    Part { offset, width: 1 },
                    (load.pc, selector),
                );
                Unknown
            }
            // shl followed by sar extracts a signed field without a mask.
            (SAR, Constant(n), Word(load, shift))
                if shift <= 0 && n < U256::from(256) && n.to::<u8>().is_multiple_of(8) =>
            {
                let bytes = n.to::<u8>() / 8;
                if let Some(offset) = bytes.checked_add_signed(shift) {
                    fields.read(
                        load.slot,
                        StorageKind::Scalar,
                        Part { offset, width: 32 - bytes },
                        (load.pc, selector),
                    );
                }
                Unknown
            }
            (SIGNEXTEND, Constant(n), Word(load, offset))
                if offset >= 0 && n < U256::from(32 - offset as u8) =>
            {
                fields.read(
                    load.slot,
                    StorageKind::Scalar,
                    Part { offset: offset as u8, width: n.to::<u8>() + 1 },
                    (load.pc, selector),
                );
                Unknown
            }
            (OR, Update(..), value @ Update(_, Part { offset: 0, .. })) => value,
            (OR, value @ Update(..), _) | (OR, _, value @ Update(..)) => value,
            (ADD, Pointer(ptr, i), Constant(n)) | (ADD, Constant(n), Pointer(ptr, i)) => n
                .try_into()
                .ok()
                .and_then(|n| i.checked_add(n))
                .map_or(Unknown, |next| Pointer(ptr, next)),
            (LT | GT | SUB | EQ, Pointer(x, a), Pointer(y, b)) if x == y => {
                fold(op, U256::from(a), U256::from(b))
            }
            (ADD, key @ Key(..), _) | (ADD, _, key @ Key(..)) => key,
            // a[i][i] walks a single series, advancing both dimensions together.
            (ADD, Range(x, a), Range(y, b)) if x == y => {
                if !x.aligned(a, b) {
                    return Unknown;
                }
                let Some(stride) = a.stride.checked_add(b.stride) else { return Unknown };
                let start = a.start.wrapping_add(b.start);
                Range(x, Slots { start, stride, ..a })
            }
            (ADD, Range(_, a), Range(_, b)) => Grid(Slots::grid(a, b)),
            (ADD, Grid(mut slots), Constant(n)) | (ADD, Constant(n), Grid(mut slots)) => {
                slots.start = slots.start.wrapping_add(n);
                Grid(slots)
            }
            (ADD, Range(id, mut slots), Constant(n)) | (ADD, Constant(n), Range(id, mut slots)) => {
                slots.start = slots.start.wrapping_add(n);
                Range(id, slots)
            }
            (SHL, Constant(n), Range(id, slots)) if n < U256::from(16) => {
                slots.scale(id, 1u16 << n.to::<u16>())
            }
            (MUL, Range(id, slots), Constant(n)) | (MUL, Constant(n), Range(id, slots))
                if n > U256::ZERO && n <= U256::from(u16::MAX) =>
            {
                slots.scale(id, n.to::<u16>())
            }
            _ => Unknown,
        }
    }
}

fn fold(op: u8, a: U256, b: U256) -> Value {
    Constant(match op {
        ADD => a.wrapping_add(b),
        MUL => a.wrapping_mul(b),
        SUB => a.wrapping_sub(b),
        DIV => a.checked_div(b).unwrap_or_default(),
        MOD => a.checked_rem(b).unwrap_or_default(),
        EXP => a.overflowing_pow(b).0,
        LT => U256::from(a < b),
        GT => U256::from(a > b),
        // A full-width immutable can select between inline data and a storage
        // fallback. Retain both paths when inferring the contract's layout.
        EQ if a.bit_len() <= 128 && b.bit_len() <= 128 => U256::from(a == b),
        BYTE if a < U256::from(32) => U256::from(b.to_be_bytes::<32>()[a.to::<usize>()]),
        BYTE => U256::ZERO,
        AND => a & b,
        OR => a | b,
        XOR => a ^ b,
        SHL => b.overflowing_shl(a.saturating_to()).0,
        SHR => b.overflowing_shr(a.saturating_to()).0,
        _ => return Unknown,
    })
}
