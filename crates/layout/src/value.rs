//! Abstract stack values. Keep only facts that can affect control flow or a storage access.

use crate::{
    fields::{Fields, Part},
    StorageKind,
};
use alloy::primitives::{Selector, U256};
use heimdall_vm::core::opcodes::*;

/// A single storage word or an affine series of words in a fixed array.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Slots {
    pub start: U256,
    pub count: u16,
    pub stride: u16,
}

impl Slots {
    fn div(self, id: usize, d: u16) -> Value {
        if !self.stride.is_multiple_of(d) {
            return Unknown;
        }
        Range(id, Slots { start: self.start / U256::from(d), stride: self.stride / d, ..self })
    }

    fn scale(self, id: usize, factor: u16) -> Value {
        let Some(stride) = self.stride.checked_mul(factor) else { return Unknown };
        Range(id, Slots { start: self.start.wrapping_mul(U256::from(factor)), stride, ..self })
    }

    pub(super) fn values(self) -> impl Iterator<Item = U256> {
        (0..self.count).map(move |i| {
            self.start.wrapping_add(U256::from(u32::from(i) * u32::from(self.stride)))
        })
    }

    pub(super) fn one(start: U256) -> Self {
        Self { start, count: 1, stride: 1 }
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
    /// An instruction producing an index, so DUPs share subsequent bounds checks.
    Symbol(usize),
    // A relative address, such as the free-memory pointer after a call.
    Pointer(usize, usize),
    /// Index, exclusive upper bound and branch on which the check holds.
    Bound(usize, u16, bool),
    Range(usize, Slots),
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

impl Value {
    // Splitting by the number of elements per word preserves the correlation
    // between a packed index's quotient (word) and remainder (byte offset).
    pub(super) fn partition(
        op: u8,
        operands: &[Self],
    ) -> Option<(Self, impl Iterator<Item = Self>)> {
        let &[b, a] = operands else {
            return None;
        };
        let (index, n) = match (op, a, b) {
            (DIV | MOD, v @ Range(..), Constant(n)) if n <= U256::from(32) => (v, n.to::<u16>()),
            (SHR, Constant(n), v @ Range(..)) if n <= U256::from(5) => (v, 1u16 << n.to::<u16>()),
            (AND, Constant(n), v @ Range(..)) | (AND, v @ Range(..), Constant(n))
                if n < U256::from(32) =>
            {
                (v, 1u16 << n.bit_len())
            }
            _ => return None,
        };
        let Range(symbol, slots) = index else {
            return None;
        };
        if n <= 1 || slots.stride.is_multiple_of(n) {
            return None;
        }
        let factor = if n.is_multiple_of(slots.stride) { n / slots.stride } else { n };
        let stride = slots.stride.checked_mul(factor)?;
        let variants = (0..factor.min(slots.count)).map(move |i| {
            let start = slots.start.wrapping_add(U256::from(i * slots.stride));
            let count = (slots.count - i).div_ceil(factor);
            if count == 1 {
                Constant(start)
            } else {
                Range(symbol, Slots { start, count, stride })
            }
        });
        Some((index, variants))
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
            Range(_, slots) => Some((slots, StorageKind::Scalar)),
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
            (LT, Symbol(arg) | Range(arg, _), Constant(n)) |
            (GT, Constant(n), Symbol(arg) | Range(arg, _))
                if n <= U256::from(u16::MAX) =>
            {
                Bound(arg, n.to::<u16>(), true)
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
