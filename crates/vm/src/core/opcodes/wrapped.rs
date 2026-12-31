use std::{num::NonZeroU32, sync::Arc};

use alloy::primitives::U256;
use once_cell::sync::OnceCell;

use crate::core::opcodes::{opcode_name, PUSH32};

/// A [`WrappedInput`] can contain either a raw [`U256`] value or a [`WrappedOpcode`].
///
/// This enum is used to represent inputs to EVM opcodes, allowing inputs to be
/// either constant values or the results of previous operations in the execution flow.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WrappedInput {
    /// A raw value input (typically from a PUSH instruction)
    Raw(U256),
    /// An opcode result as input (indicating data dependency)
    ///
    /// Uses Arc for cheap cloning and shared ownership, preventing exponential
    /// memory growth in deeply nested operation trees.
    Opcode(Arc<WrappedOpcode>),
}

/// A [`WrappedOpcode`] is an EVM opcode with its inputs wrapped in a [`WrappedInput`].
///
/// This structure is used to represent opcodes and their arguments in a way
/// that can capture the relationships between operations, allowing for analysis
/// of execution flow and dependencies.
///
/// The structure uses Arc-wrapped inputs to enable O(1) cloning and shared memory,
/// preventing exponential slowdown in deeply nested expression trees common in
/// cryptographic operations like MULMOD.
#[derive(Debug)]
pub struct WrappedOpcode {
    /// The opcode value as a byte.
    ///
    /// This corresponds to the actual EVM opcode (e.g., 0x01 for ADD).
    pub opcode: u8,

    /// The inputs for this opcode, wrapped to preserve their source context.
    ///
    /// For example, an ADD opcode would typically have two inputs, which could be
    /// either raw values or the results of other operations.
    pub inputs: Vec<WrappedInput>,

    /// One-based instruction that produced this folded literal; absent for actual PUSHes.
    /// Origins beyond u32::MAX share a conservative identity rather than wrapping.
    constant_folded_origin: Option<NonZeroU32>,

    /// Cached depth value, computed once on first access.
    ///
    /// This prevents repeated O(n) tree traversals, making depth() O(1) after
    /// first access instead of O(2^depth).
    cached_depth: OnceCell<u32>,
}

impl WrappedOpcode {
    /// Creates a new WrappedOpcode with the given opcode and inputs.
    pub fn new(opcode: u8, inputs: Vec<WrappedInput>) -> Self {
        Self { opcode, inputs, constant_folded_origin: None, cached_depth: OnceCell::new() }
    }

    /// Stores a folded expression as a literal while retaining its computed origin.
    pub(crate) fn folded_literal(value: U256, instruction: u128) -> Self {
        let origin = u32::try_from(instruction).unwrap_or(u32::MAX).max(1);
        Self {
            constant_folded_origin: NonZeroU32::new(origin),
            ..Self::new(PUSH32, vec![value.into()])
        }
    }

    /// The producing instruction for a folded literal, rather than its changing value.
    pub(crate) fn constant_folded_origin(&self) -> Option<NonZeroU32> {
        self.constant_folded_origin
    }

    /// Returns the maximum recursion depth of its inputs.
    ///
    /// The depth is calculated as the maximum depth of any input plus 1.
    /// A depth of 1 means the opcode has only raw inputs (or no inputs).
    /// Greater depths indicate a chain of operations.
    ///
    /// This method is memoized - the depth is computed once and cached for O(1)
    /// subsequent accesses.
    pub fn depth(&self) -> u32 {
        *self
            .cached_depth
            .get_or_init(|| self.inputs.iter().map(|x| x.depth()).max().unwrap_or(0) + 1)
    }
}

impl Clone for WrappedOpcode {
    fn clone(&self) -> Self {
        Self {
            opcode: self.opcode,
            inputs: self.inputs.clone(),
            constant_folded_origin: self.constant_folded_origin,
            // Don't clone the cached depth - let it be recomputed if needed
            cached_depth: OnceCell::new(),
        }
    }
}

impl PartialEq for WrappedOpcode {
    fn eq(&self, other: &Self) -> bool {
        // Provenance affects execution heuristics, not the represented expression.
        self.opcode == other.opcode && self.inputs == other.inputs
    }
}

impl Eq for WrappedOpcode {}

impl std::hash::Hash for WrappedOpcode {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.opcode.hash(state);
        self.inputs.hash(state);
    }
}

impl Default for WrappedOpcode {
    fn default() -> Self {
        Self::new(0, Vec::new())
    }
}

impl std::fmt::Display for WrappedOpcode {
    /// Formats the [`WrappedOpcode`] as a string.
    ///
    /// The format is: `OPCODENAME(input1, input2, ...)` where each input is
    /// formatted according to its own [`Display`] implementation.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}({})",
            opcode_name(self.opcode),
            self.inputs.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", ")
        )
    }
}

impl WrappedInput {
    /// Returns the depth of the input.
    ///
    /// - 0 for a raw [`U256`] value
    /// - The depth of the contained [`WrappedOpcode`] for an opcode input
    ///
    /// This method is used to calculate the recursive depth of operations
    /// for analysis and optimization purposes.
    pub fn depth(&self) -> u32 {
        match self {
            WrappedInput::Raw(_) => 0,
            WrappedInput::Opcode(opcode) => opcode.depth(),
        }
    }
}

impl std::fmt::Display for WrappedInput {
    /// Formats the [`WrappedInput`] as a string.
    ///
    /// - For [`Raw`] inputs, displays the contained [`U256`] value.
    /// - For [`Opcode`] inputs, recursively formats the contained [`WrappedOpcode`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WrappedInput::Raw(u256) => write!(f, "{u256}"),
            WrappedInput::Opcode(opcode) => write!(f, "{opcode}"),
        }
    }
}

impl From<U256> for WrappedInput {
    /// Converts a [`U256`] value into a [`WrappedInput::Raw`].
    ///
    /// This implementation allows for more ergonomic code when creating
    /// [`WrappedInput`]s from raw values.
    fn from(val: U256) -> Self {
        WrappedInput::Raw(val)
    }
}

impl From<WrappedOpcode> for WrappedInput {
    /// Converts a [`WrappedOpcode`] into a [`WrappedInput::Opcode`].
    ///
    /// This implementation allows for more ergonomic code when creating
    /// [`WrappedInput`]s from operations. The opcode is automatically wrapped
    /// in an Arc for efficient sharing.
    fn from(val: WrappedOpcode) -> Self {
        WrappedInput::Opcode(Arc::new(val))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::hash_map::DefaultHasher,
        hash::{Hash, Hasher},
        mem::size_of,
    };

    use super::*;

    #[test]
    fn constant_provenance_preserves_layout_and_expression_identity() {
        // Keep the pre-provenance layout as the comparison so this remains portable.
        #[allow(dead_code)]
        struct OriginalLayout {
            opcode: u8,
            inputs: Vec<WrappedInput>,
            cached_depth: OnceCell<u32>,
        }
        eprintln!(
            "WrappedOpcode bytes: before={}, after={}",
            size_of::<OriginalLayout>(),
            size_of::<WrappedOpcode>(),
        );
        assert_eq!(size_of::<WrappedOpcode>(), size_of::<OriginalLayout>());

        let literal = WrappedOpcode::new(PUSH32, vec![U256::from(36).into()]);
        let folded = WrappedOpcode::folded_literal(U256::from(36), 12);
        assert_eq!(literal.constant_folded_origin(), None);
        assert_eq!(folded.constant_folded_origin().map(NonZeroU32::get), Some(12));
        assert_eq!(folded.clone().constant_folded_origin(), folded.constant_folded_origin());
        assert_eq!(literal, folded);
        assert_eq!(literal.depth(), folded.depth());
        let hash = |operation: &WrappedOpcode| {
            let mut hasher = DefaultHasher::new();
            operation.hash(&mut hasher);
            hasher.finish()
        };
        assert_eq!(hash(&literal), hash(&folded));
        let different_origin = WrappedOpcode::folded_literal(U256::from(36), 13);
        assert_eq!(folded, different_origin);
        assert_eq!(hash(&folded), hash(&different_origin));
    }

    #[test]
    fn folded_instruction_identity_saturates_without_aliasing_literal_pushes() {
        for instruction in [u128::from(u32::MAX), u128::from(u32::MAX) + 1, u128::MAX] {
            let operation = WrappedOpcode::folded_literal(U256::ZERO, instruction);
            assert_eq!(operation.constant_folded_origin().map(NonZeroU32::get), Some(u32::MAX));
        }
    }
}
