use futures::future::BoxFuture;
use hashbrown::HashSet;

use heimdall_vm::core::{
    opcodes::{opcode_name, CALLDATALOAD, ISZERO},
    types::{byte_size_to_type, convert_bitmask},
    vm::State,
};
use tracing::debug;

use crate::{
    core::{
        analyze::{AnalyzerState, AnalyzerType},
        ir::{Expr, Statement},
        types::SolidityType,
    },
    interfaces::{AnalyzedFunction, CalldataFrame, TypeHeuristic},
    utils::constants::{AND_BITMASK_REGEX, AND_BITMASK_REGEX_2},
    Error,
};

pub(crate) fn argument_heuristic<'a>(
    function: &'a mut AnalyzedFunction,
    state: &'a State,
    analyzer_state: &'a mut AnalyzerState,
) -> BoxFuture<'a, Result<(), Error>> {
    Box::pin(async move {
        super::calldata::infer_dynamic_arguments(function, &state.last_instruction);
        match state.last_instruction.opcode {
            // CALLDATALOAD
            0x35 => {
                function.has_calldata_loads = true;
                // Concrete symbolic-execution calldata is zero-filled. Only a constant,
                // aligned head offset denotes a new argument; tail reads belong to that head.
                if let Some(arg_index) =
                    super::calldata::head_index(&state.last_instruction.input_operations[0])
                {
                    function.arguments.entry(arg_index).or_insert_with(|| CalldataFrame {
                        arg_op: state.last_instruction.input_operations[0].to_string(),
                        mask_size: 32,
                        heuristics: HashSet::new(),
                        dynamic_type: None,
                        resolved_type: None,
                    });
                }
            }

            // AND | OR
            0x16 | 0x17 => {
                // if this is a bitwise mask operation on CALLDATALOAD, we can use it to determine
                // the size (and consequently type) of the variable
                if let Some(calldataload_op) = state
                    .last_instruction
                    .input_operations
                    .iter()
                    .find(|op| op.opcode == CALLDATALOAD)
                {
                    // this is a bitwise mask, we can use it to determine the size of the variable
                    let (mask_size_bytes, _potential_types) =
                        convert_bitmask(&state.last_instruction);

                    // yulify the calldataload operation, and find the associated argument index
                    // this MUST exist, as we have already inserted it in the CALLDATALOAD heuristic
                    let arg_op = calldataload_op.inputs[0].to_string();
                    if let Some((arg_index, frame)) =
                        function.arguments.iter_mut().find(|(_, frame)| frame.arg_op == arg_op)
                    {
                        debug!(
                            "instruction {} ({}) indicates argument {} is masked to {} bytes",
                            state.last_instruction.instruction,
                            opcode_name(state.last_instruction.opcode),
                            arg_index,
                            mask_size_bytes
                        );

                        frame.mask_size = mask_size_bytes;
                    }
                }
            }

            // SIGNEXTEND may clean a decoded signed integer or cast a wider input in the body.
            0x0b => {
                if let Some(calldataload) = state
                    .last_instruction
                    .input_operations
                    .get(1)
                    .filter(|operation| operation.opcode == CALLDATALOAD)
                {
                    if let Some(offset) = calldataload.inputs.first() {
                        let arg_op = offset.to_string();
                        if let Some(frame) =
                            function.arguments.values_mut().find(|frame| frame.arg_op == arg_op)
                        {
                            frame.heuristics.insert(TypeHeuristic::Numeric);
                            if let Some(width) = state
                                .last_instruction
                                .input_operations
                                .first()
                                .and_then(super::calldata::constant_op)
                                .and_then(|width| usize::try_from(width).ok())
                                .filter(|width| *width < 32)
                            {
                                frame
                                    .heuristics
                                    .insert(TypeHeuristic::Signed(((width + 1) * 8) as u16));
                            }
                        }
                    }
                }
            }

            // RETURN
            0xf3 => {
                // Safely convert U256 to usize
                let size: usize = state.last_instruction.inputs[1].try_into().unwrap_or(0);

                let return_memory_operations = function.get_memory_range(
                    state.last_instruction.inputs[0],
                    state.last_instruction.inputs[1],
                );
                let return_memory_operations_solidified = return_memory_operations
                    .iter()
                    .map(|x| x.operation.solidify())
                    .collect::<Vec<String>>()
                    .join(", ");

                // add the return statement to the function logic
                if analyzer_state.analyzer_type == AnalyzerType::Solidity {
                    let value = if return_memory_operations.len() <= 1 {
                        return_memory_operations
                            .first()
                            .map(|frame| Expr::from_opcode(&frame.operation))
                            .unwrap_or(Expr::Empty)
                    } else {
                        Expr::Call {
                            callee: "abi.encodePacked".to_string(),
                            args: return_memory_operations
                                .iter()
                                .map(|frame| Expr::from_opcode(&frame.operation))
                                .collect(),
                        }
                    };
                    function.push_statement(Statement::Return(value));
                } else if analyzer_state.analyzer_type == AnalyzerType::Yul {
                    function.push_statement(Statement::Expression(Expr::Call {
                        callee: "return".to_string(),
                        args: vec![
                            Expr::from_yul_opcode(&state.last_instruction.input_operations[0]),
                            Expr::from_yul_opcode(&state.last_instruction.input_operations[1]),
                        ],
                    }));
                }

                // if we've already determined a return type, we don't want to do it again.
                // we use bytes32 as a default return type
                if function.returns.is_some() &&
                    function.returns.as_ref() != Some(&SolidityType::FixedBytes(32))
                {
                    return Ok(());
                }

                // if the any input op is ISZERO(x), this is a boolean return
                if return_memory_operations.iter().any(|x| x.operation.opcode == ISZERO) {
                    function.returns = Some(SolidityType::Bool);
                }
                // if the input op is any of the following, it is a uint256 return
                // this is because these push numeric values onto the stack
                else if return_memory_operations.iter().any(|x| {
                    [0x31, 0x34, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x58, 0x5a]
                        .contains(&x.operation.opcode)
                }) {
                    function.returns = Some(SolidityType::Uint(256));
                }
                // if the input op is any of the following, it is an address return
                // this is because these push address values onto the stack
                else if return_memory_operations
                    .iter()
                    .any(|x| [0x30, 0x32, 0x33, 0x41].contains(&x.operation.opcode))
                {
                    function.returns = Some(SolidityType::Address);
                }
                // if the size of returndata is > 32, it must be a bytes or string return.
                else if size > 32 {
                    // some hardcoded function selectors where the return type is known to be a
                    // string
                    if ["06fdde03", "95d89b41", "6a98de4c", "9d2b0822", "1a0d4bca"]
                        .contains(&function.selector.as_str())
                    {
                        function.returns = Some(SolidityType::String.in_memory());
                    } else {
                        function.returns = Some(SolidityType::Bytes.in_memory());
                    }
                } else {
                    // attempt to find a return type within the return memory operations
                    let byte_size = match AND_BITMASK_REGEX
                        .find(&return_memory_operations_solidified)
                        .ok()
                        .flatten()
                    {
                        Some(bitmask) => {
                            let cast = bitmask.as_str();

                            cast.matches("ff").count()
                        }
                        None => match AND_BITMASK_REGEX_2
                            .find(&return_memory_operations_solidified)
                            .ok()
                            .flatten()
                        {
                            Some(bitmask) => {
                                let cast = bitmask.as_str();

                                cast.matches("ff").count()
                            }
                            None => 32,
                        },
                    };

                    // convert the cast size to a string
                    let (_, cast_types) = byte_size_to_type(byte_size);
                    function.returns = Some(SolidityType::parse(&cast_types[0]));
                }

                debug!(
                    "return type determined to be '{:?}' from ops '{}'",
                    function.returns, return_memory_operations_solidified
                );
            }

            // integer type heuristics
            0x02 | 0x04 | 0x05 | 0x06 | 0x07 | 0x08 | 0x09 | 0x10 | 0x11 | 0x12 | 0x13 => {
                // check if this instruction is operating on a known argument.
                // if it is, add 'integer' to the list of heuristics
                if let Some((arg_index, frame)) =
                    function.arguments.iter_mut().find(|(_, frame)| {
                        state
                            .last_instruction
                            .output_operations
                            .iter()
                            .any(|operation| operation.to_string().contains(frame.arg_op.as_str()))
                    })
                {
                    debug!(
                        "instruction {} ({}) indicates argument {} may be a numeric type",
                        state.last_instruction.instruction,
                        opcode_name(state.last_instruction.opcode),
                        arg_index
                    );

                    frame.heuristics.insert(TypeHeuristic::Numeric);
                }
            }

            // bytes type heuristics
            0x18 | 0x1a | 0x1b | 0x1c | 0x1d | 0x20 => {
                // check if this instruction is operating on a known argument.
                // if it is, add 'bytes' to the list of heuristics
                if let Some((arg_index, frame)) =
                    function.arguments.iter_mut().find(|(_, frame)| {
                        state
                            .last_instruction
                            .output_operations
                            .iter()
                            .any(|operation| operation.to_string().contains(frame.arg_op.as_str()))
                    })
                {
                    debug!(
                        "instruction {} ({}) indicates argument {} may be a bytes type",
                        state.last_instruction.instruction,
                        opcode_name(state.last_instruction.opcode),
                        arg_index
                    );

                    frame.heuristics.insert(TypeHeuristic::Bytes);
                }
            }

            // boolean type heuristics
            0x15 => {
                // if this is a boolean check on CALLDATALOAD, we can add boolean to the potential
                // types
                if let Some(calldataload_op) = state
                    .last_instruction
                    .input_operations
                    .iter()
                    .find(|op| op.opcode == CALLDATALOAD)
                {
                    // yulify the calldataload operation, and find the associated argument index
                    // this MUST exist, as we have already inserted it in the CALLDATALOAD heuristic
                    let arg_op = calldataload_op.inputs[0].to_string();
                    if let Some((arg_index, frame)) =
                        function.arguments.iter_mut().find(|(_, frame)| frame.arg_op == arg_op)
                    {
                        debug!(
                            "instruction {} ({}) indicates argument {} may be a boolean",
                            state.last_instruction.instruction,
                            opcode_name(state.last_instruction.opcode),
                            arg_index
                        );

                        // NOTE: we don't want to update mask_size here, as we are only adding
                        // potential types
                        frame.heuristics.insert(TypeHeuristic::Boolean);
                    }
                }
            }

            _ => {}
        };

        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::Address;
    use heimdall_vm::core::{opcodes, vm::VM};

    async fn analyze_signextend(width_program: &[u8]) -> AnalyzedFunction {
        let mut bytecode = vec![opcodes::PUSH1, 4, opcodes::CALLDATALOAD];
        bytecode.extend_from_slice(width_program);
        bytecode.extend_from_slice(&[opcodes::SIGNEXTEND, opcodes::STOP]);
        let mut vm =
            VM::new(&bytecode, &[], Address::ZERO, Address::ZERO, Address::ZERO, 0, 1_000_000);
        let mut function = AnalyzedFunction::new("12345678", false);
        let mut analyzer_state = AnalyzerState {
            analyzer_type: AnalyzerType::Abi,
            skip_resolving: true,
            memory_reads: Vec::new(),
        };
        while vm.exitcode == 255 {
            let state = vm.step().unwrap();
            argument_heuristic(&mut function, &state, &mut analyzer_state).await.unwrap();
        }
        function
    }

    #[tokio::test]
    async fn signextend_adds_only_statically_proven_signed_hints() {
        for (index, expected_bits) in [(0, Some(8)), (15, Some(128)), (31, Some(256)), (32, None)] {
            let function = analyze_signextend(&[opcodes::PUSH1, index]).await;
            let frame = &function.arguments[&0];
            assert_eq!(frame.mask_size, 32);
            let signed: Vec<_> =
                frame
                    .heuristics
                    .iter()
                    .filter_map(|hint| {
                        if let TypeHeuristic::Signed(bits) = hint {
                            Some(*bits)
                        } else {
                            None
                        }
                    })
                    .collect();
            assert_eq!(signed, expected_bits.into_iter().collect::<Vec<_>>());
        }
        let function = analyze_signextend(&[opcodes::PUSH0]).await;
        assert_eq!(function.arguments[&0].mask_size, 32);
        assert!(function.arguments[&0].heuristics.contains(&TypeHeuristic::Signed(8)));
        assert!(function.arguments[&0].potential_types().contains(&SolidityType::Int(256)));

        // Empty execution calldata makes the width numerically zero, but it remains symbolic.
        let function = analyze_signextend(&[opcodes::PUSH1, 36, opcodes::CALLDATALOAD]).await;
        assert_eq!(function.arguments[&0].mask_size, 32);
        assert_eq!(function.arguments[&1].mask_size, 32);
        assert!(!function.arguments[&0]
            .heuristics
            .iter()
            .any(|hint| matches!(hint, TypeHeuristic::Signed(_))));
    }
}
