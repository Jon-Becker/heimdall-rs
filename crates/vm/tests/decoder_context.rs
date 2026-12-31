//! Decoder continuation provenance must distinguish return addresses from loop counters.

use std::time::{Duration, Instant};

use alloy::primitives::Address;
use heimdall_vm::{
    core::{
        opcodes::{CALLDATALOAD, JUMPDEST, PUSH0, PUSH2, PUSH32, STOP},
        vm::VM,
    },
    ext::exec::VMTrace,
};

fn execute(bytecode: &[u8]) -> (VMTrace, u32) {
    VM::new(bytecode, &[], Address::ZERO, Address::ZERO, Address::ZERO, 0, u128::MAX)
        .symbolic_exec(Instant::now() + Duration::from_secs(5))
        .expect("symbolic execution failed")
}

fn opcodes(trace: &VMTrace) -> Vec<u8> {
    trace
        .operations
        .iter()
        .map(|state| state.last_instruction.opcode)
        .chain(trace.children.iter().flat_map(opcodes))
        .collect()
}

#[test]
fn unreachable_jumpdest_padding_does_not_turn_loop_indices_into_return_addresses() {
    for padding in [0, 2048] {
        // Scan successive calldata heads using one scalar index. Arithmetic folds the
        // index into PUSH32, but it is not a return address even when its value happens
        // to point at one of the unreachable JUMPDESTs after STOP.
        let mut bytecode = vec![
            0x60, 0x04, 0x5b, 0x80, 0x35, 0x60, 0x04, 0x01, 0x36, 0x10, 0x90, 0x60, 0x20, 0x01,
            0x90, 0x60, 0x02, 0x57, 0x00,
        ];
        bytecode.extend(std::iter::repeat_n(JUMPDEST, padding));
        let (trace, branches) = execute(&bytecode);
        let operations = opcodes(&trace);
        eprintln!("padding={padding}, branches={branches}, operations={}", operations.len());
        assert!(branches <= 5, "padding={padding} escaped loop termination: {branches} branches");
        assert!(operations.contains(&CALLDATALOAD), "the scanner must still be explored");
        assert!(operations.contains(&STOP), "the scanner exit must remain reachable");
        assert!(operations.len() < 100, "unreachable padding expanded the executable trace");
    }
}

fn shared_decoder_with_push32_returns(computed: bool) -> Vec<u8> {
    let arguments = 12u16;
    let call_width = if computed { 47u16 } else { 45u16 };
    let helper = arguments * call_width + 1;
    let mut bytecode = Vec::new();
    for index in 0..arguments {
        let return_pc = index * call_width + call_width - 1;
        // A real PUSH32 instruction must remain a continuation, including through
        // stack clones. Rejecting all PUSH32 values would truncate these 12 calls.
        bytecode.push(PUSH32);
        bytecode.extend([0; 30]);
        bytecode.extend(return_pc.to_be_bytes());
        if computed {
            bytecode.extend([PUSH0, 0x01]); // The return address is computed by ADD.
        }
        bytecode.push(PUSH2);
        bytecode.extend((4 + index * 32).to_be_bytes());
        bytecode.extend([CALLDATALOAD, 0x60, 0x04, 0x01, PUSH2]);
        bytecode.extend(helper.to_be_bytes());
        bytecode.extend([0x56, JUMPDEST]);
    }
    let valid = helper + 14;
    bytecode.extend([STOP, JUMPDEST, 0x80, 0x60, 0x1f, 0x01, 0x36, 0x11, PUSH2]);
    bytecode.extend(valid.to_be_bytes());
    bytecode.extend([0x57, PUSH0, PUSH0, 0xfd, JUMPDEST, 0x50, 0x56]);
    bytecode
}

fn assert_all_shared_decoder_calls_reached(bytecode: &[u8]) {
    let (trace, _) = execute(bytecode);
    let operations = opcodes(&trace);
    assert_eq!(operations.iter().filter(|opcode| **opcode == CALLDATALOAD).count(), 12,);
    assert!(operations.contains(&STOP), "function body after all 12 decodes was not reached");
}

#[test]
fn actual_push32_return_addresses_preserve_all_shared_decoder_calls() {
    assert_all_shared_decoder_calls_reached(&shared_decoder_with_push32_returns(false));
}

#[test]
fn computed_return_addresses_preserve_all_shared_decoder_calls() {
    // Computed returns from distinct call sites are not loop iterations. Their ADD
    // origins differ, whereas an incrementing scanner counter has one stable origin.
    assert_all_shared_decoder_calls_reached(&shared_decoder_with_push32_returns(true));
}
