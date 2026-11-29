use alloy::primitives::U256;
use hashbrown::HashSet;

use crate::core::opcodes::{WrappedInput, WrappedOpcode, ADD, CALLDATALOAD, CALLDATASIZE};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct JumpFrame {
    pub pc: u128,
    pub jumpdest: U256,
    pub stack_depth: usize,
    pub jump_taken: bool,
    pub calldata_heads: Vec<U256>,
}

impl JumpFrame {
    pub(super) fn new(
        pc: u128,
        jumpdest: U256,
        stack_depth: usize,
        jump_taken: bool,
        condition: Option<&WrappedOpcode>,
    ) -> Self {
        Self {
            pc,
            jumpdest,
            stack_depth,
            jump_taken,
            calldata_heads: condition.map(calldata_heads).unwrap_or_default(),
        }
    }
}

/// Solidity reuses ABI decoder helpers for different arguments. Their bounds checks are not
/// loop iterations when the calldata head supplying the tail pointer has changed. Keep that
/// identity stable as element indices or nested tail offsets change within a single argument.
fn calldata_heads(condition: &WrappedOpcode) -> Vec<U256> {
    // Most branch conditions are small and have no dynamic calldata dependency. Keep their
    // traversal on the stack; large expression DAGs retain the hash-based deduplication below.
    const INLINE_NODES: usize = 32;
    let mut pending = [(condition, false); INLINE_NODES];
    let mut pending_len = 1;
    let mut visited = [(condition as *const WrappedOpcode, false); INLINE_NODES];
    let mut visited_len = 0;
    let mut scan = HeadScan::default();
    while pending_len > 0 {
        pending_len -= 1;
        let (operation, indirect) = pending[pending_len];
        let identity = (operation as *const WrappedOpcode, indirect);
        if visited[..visited_len].contains(&identity) {
            continue;
        }
        if visited_len == INLINE_NODES {
            let mut pending = pending[..pending_len].to_vec();
            pending.push((operation, indirect));
            return scan_large(pending, visited[..visited_len].iter().copied().collect(), scan);
        }
        visited[visited_len] = identity;
        visited_len += 1;
        scan.observe(operation, indirect);
        for (index, input) in operation.inputs.iter().enumerate() {
            if let WrappedInput::Opcode(input) = input {
                // Leaf operations cannot contain a tail pointer. CALLDATASIZE is the
                // only leaf that contributes evidence, so observe it without queuing it.
                if input.inputs.iter().all(|input| matches!(input, WrappedInput::Raw(_))) {
                    scan.checks_calldata_size |= input.opcode == CALLDATASIZE;
                    continue;
                }
                if pending_len == INLINE_NODES {
                    let mut pending = pending[..pending_len].to_vec();
                    pending.extend(operation.inputs[index..].iter().filter_map(
                        |input| match input {
                            WrappedInput::Opcode(input) => {
                                Some((input.as_ref(), indirect || operation.opcode == CALLDATALOAD))
                            }
                            WrappedInput::Raw(_) => None,
                        },
                    ));
                    return scan_large(
                        pending,
                        visited[..visited_len].iter().copied().collect(),
                        scan,
                    );
                }
                pending[pending_len] =
                    (input.as_ref(), indirect || operation.opcode == CALLDATALOAD);
                pending_len += 1;
            }
        }
    }
    scan.finish()
}

fn scan_large(
    mut pending: Vec<(&WrappedOpcode, bool)>,
    mut visited: HashSet<(*const WrappedOpcode, bool)>,
    mut scan: HeadScan,
) -> Vec<U256> {
    while let Some((operation, indirect)) = pending.pop() {
        if !visited.insert((operation as *const WrappedOpcode, indirect)) {
            continue;
        }
        scan.observe(operation, indirect);
        pending.extend(operation.inputs.iter().filter_map(|input| match input {
            WrappedInput::Opcode(input) => {
                Some((input.as_ref(), indirect || operation.opcode == CALLDATALOAD))
            }
            WrappedInput::Raw(_) => None,
        }));
    }
    scan.finish()
}

#[derive(Default)]
struct HeadScan {
    heads: Vec<(U256, bool)>,
    checks_calldata_size: bool,
}

impl HeadScan {
    fn observe(&mut self, operation: &WrappedOpcode, indirect: bool) {
        self.checks_calldata_size |= operation.opcode == CALLDATASIZE;
        if operation.opcode == ADD && operation.inputs.len() == 2 {
            for (base, offset) in [(0, 1), (1, 0)] {
                if constant(&operation.inputs[base]) != Some(U256::from(4)) {
                    continue;
                }
                if let WrappedInput::Opcode(offset) = &operation.inputs[offset] {
                    if offset.opcode == CALLDATALOAD {
                        if let Some(head) = offset.inputs.first().and_then(constant) {
                            if head >= U256::from(4) &&
                                (head - U256::from(4)) % U256::from(32) == U256::ZERO
                            {
                                self.heads.push((head, indirect));
                            }
                        }
                    }
                }
            }
        }
    }

    fn finish(self) -> Vec<U256> {
        // An addition to a scalar argument is not sufficient evidence of a tail pointer.
        let mut heads: Vec<_> = self
            .heads
            .into_iter()
            .filter_map(|(head, indirect)| (self.checks_calldata_size || indirect).then_some(head))
            .collect();
        heads.sort_unstable();
        heads.dedup();
        heads
    }
}

fn constant(input: &WrappedInput) -> Option<U256> {
    match input {
        WrappedInput::Raw(value) => Some(*value),
        WrappedInput::Opcode(operation) if (0x60..=0x7f).contains(&operation.opcode) => {
            match operation.inputs.as_slice() {
                [WrappedInput::Raw(value)] => Some(*value),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::opcodes::{CALLDATASIZE, GT, LT, PUSH1, PUSH32};

    fn literal(value: u64) -> WrappedInput {
        WrappedOpcode::new(PUSH32, vec![U256::from(value).into()]).into()
    }

    fn tail(head: u64) -> WrappedOpcode {
        WrappedOpcode::new(
            ADD,
            vec![literal(4), WrappedOpcode::new(CALLDATALOAD, vec![literal(head)]).into()],
        )
    }

    fn bounds(head: u64, index: u64) -> WrappedOpcode {
        WrappedOpcode::new(
            GT,
            vec![
                WrappedOpcode::new(ADD, vec![tail(head).into(), literal(index)]).into(),
                WrappedOpcode::new(CALLDATASIZE, vec![]).into(),
            ],
        )
    }

    fn frame(condition: &WrappedOpcode) -> JumpFrame {
        JumpFrame::new(100, U256::from(200), 8, false, Some(condition))
    }

    #[test]
    fn decoder_guards_for_distinct_arguments_have_separate_histories() {
        assert_ne!(frame(&bounds(36, 31)), frame(&bounds(68, 31)));
    }

    #[test]
    fn changing_element_offsets_keeps_the_same_loop_history() {
        assert_eq!(frame(&bounds(36, 32)), frame(&bounds(36, 64)));
        let nested = WrappedOpcode::new(
            GT,
            vec![WrappedOpcode::new(CALLDATALOAD, vec![tail(36).into()]).into(), literal(u64::MAX)],
        );
        assert_eq!(frame(&bounds(36, 32)), frame(&nested));
    }

    #[test]
    fn ordinary_calldata_loads_do_not_partition_loop_history() {
        let condition = |head| {
            WrappedOpcode::new(
                LT,
                vec![WrappedOpcode::new(CALLDATALOAD, vec![literal(head)]).into(), literal(100)],
            )
        };
        assert_eq!(frame(&condition(36)), frame(&condition(68)));
        assert!(frame(&tail(36)).calldata_heads.is_empty());
        assert!(frame(&tail(68)).calldata_heads.is_empty());
        assert!(frame(&bounds(0, 31)).calldata_heads.is_empty());
        assert!(frame(&bounds(5, 31)).calldata_heads.is_empty());
    }

    #[test]
    fn head_identity_ignores_push_width_and_add_order() {
        let pointer = WrappedOpcode::new(
            ADD,
            vec![
                WrappedOpcode::new(
                    CALLDATALOAD,
                    vec![WrappedOpcode::new(PUSH1, vec![U256::from(36).into()]).into()],
                )
                .into(),
                U256::from(4).into(),
            ],
        );
        let load = WrappedOpcode::new(CALLDATALOAD, vec![pointer.into()]);
        assert_eq!(frame(&bounds(36, 31)), frame(&load));
    }

    #[test]
    fn small_and_large_shared_conditions_preserve_indirect_head_evidence() {
        for (depth, repeated_children) in [(0, false), (40, false), (40, true)] {
            let pointer = WrappedInput::from(tail(36));
            let load = WrappedOpcode::new(CALLDATALOAD, vec![pointer.clone()]);
            // Visit the shared pointer directly before visiting it through the load.
            // Only the latter provides evidence that this is an ABI tail pointer.
            let mut condition =
                WrappedOpcode::new(crate::core::opcodes::OR, vec![load.into(), pointer]);
            for _ in 0..depth {
                let shared = WrappedInput::from(condition);
                condition = if repeated_children {
                    WrappedOpcode::new(crate::core::opcodes::OR, vec![shared.clone(), shared])
                } else {
                    WrappedOpcode::new(crate::core::opcodes::ISZERO, vec![shared])
                };
            }
            assert_eq!(calldata_heads(&condition), vec![U256::from(36)]);
        }
    }
}
