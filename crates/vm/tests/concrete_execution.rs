//! Concrete execution must retain the behavior of the public step-by-step API.

use alloy::primitives::U256;
use heimdall_vm::core::{hardfork::HardFork, log::Log, vm::VM};

fn new_vm(bytecode: &str) -> VM {
    assert_eq!(bytecode.len() % 2, 0);
    let bytes: Vec<_> = bytecode
        .as_bytes()
        .chunks_exact(2)
        .map(|digits| u8::from_str_radix(std::str::from_utf8(digits).unwrap(), 16).unwrap())
        .collect();
    VM::new(&bytes, &[], Default::default(), Default::default(), Default::default(), 0, 1_021_000)
        .with_hardfork(HardFork::Cancun)
}

#[test]
fn execute_matches_step_reference_without_discarded_snapshots() {
    let effects_and_return = concat!(
        "602a600155",     // storage[1] = 42
        "603360025d",     // transient[2] = 51
        "60015460025c01", // Read both values, including a warm storage access.
        "5f52",           // memory[0:32] = 93
        "6060602053",     // memory[32] = 96, expanding memory
        "60ab60405fa1",   // LOG1(topic=0xab, memory[0:64])
        "60405ff3",       // RETURN memory[0:64]
        "6001600355",     // Unreachable write after termination.
    );
    for (name, bytecode, gas, exitcode, error) in [
        ("return", effects_and_return, 1_000_000, 0, false),
        ("revert", "602a5f5260205ffd6001600355", 1_000_000, 1, false),
        ("stop", "60015f01006002600355", 1_000_000, 10, false),
        ("invalid", "6001fe6002600355", 1_000_000, 1, false),
        ("out of gas", "6001600255600300", 5, 9, false),
        ("underflow", "600101", 1_000_000, 255, true),
    ] {
        let mut actual = new_vm(bytecode);
        actual.gas_remaining = gas;
        let mut reference = actual.clone();
        let reference_result = (|| -> Result<(), String> {
            while reference.bytecode.len() >= reference.instruction as usize {
                reference.step().map_err(|error| error.to_string())?;
                if reference.exitcode != 255 || !reference.returndata.is_empty() {
                    break;
                }
            }
            Ok(())
        })();
        let result = actual.execute();
        assert_eq!(result.is_err(), error, "{name}");
        assert_eq!(
            result.as_ref().err().map(ToString::to_string),
            reference_result.as_ref().err().map(ToString::to_string),
            "{name}",
        );
        assert_eq!(actual.exitcode, exitcode, "{name}");
        assert_eq!(actual.stack, reference.stack, "{name}");
        assert_eq!(actual.memory.memory, reference.memory.memory, "{name}");
        assert_eq!(actual.storage.storage, reference.storage.storage, "{name}");
        assert_eq!(actual.storage.transient, reference.storage.transient, "{name}");
        assert_eq!(actual.address_access_set, reference.address_access_set, "{name}");
        assert_eq!(actual.returndata, reference.returndata, "{name}");
        assert_eq!(
            (actual.gas_used, actual.gas_remaining, actual.exitcode, actual.instruction),
            (
                reference.gas_used,
                reference.gas_remaining,
                reference.exitcode,
                reference.instruction
            ),
            "{name}",
        );
        let events = |logs: &[Log]| {
            logs.iter()
                .map(|log| (log.index, log.topics.clone(), log.data.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(events(&actual.events), events(&reference.events), "{name}");
        for key in [1u8, 2, 3] {
            assert_eq!(
                actual.storage.access_cost(U256::from(key)),
                reference.storage.access_cost(U256::from(key)),
                "{name}"
            );
        }
        #[cfg(feature = "experimental")]
        assert_eq!(actual.memory.bytes, reference.memory.bytes, "{name}");
        #[cfg(feature = "step-tracing")]
        assert_eq!(actual.operation_count, reference.operation_count, "{name}");

        if let Ok(result) = result {
            assert_eq!(
                (result.gas_used, result.gas_remaining, result.exitcode, result.instruction),
                (
                    reference.gas_used,
                    reference.gas_remaining,
                    reference.exitcode,
                    reference.instruction
                ),
                "{name}",
            );
            assert_eq!(result.returndata, reference.returndata, "{name}");
            assert_eq!(events(&result.events), events(&reference.events), "{name}");
        }
        assert!(!actual.storage.storage.keys().any(|key| key.to::<u64>() == 3), "{name}");
        if name == "return" {
            assert_eq!(actual.storage.load(U256::from(1)).to::<u64>(), 42);
            assert_eq!(actual.storage.tload(U256::from(2)).to::<u64>(), 51);
            assert_eq!(actual.returndata.len(), 64);
            assert_eq!((actual.returndata[31], actual.returndata[32]), (93, 96));
            assert_eq!(actual.events.len(), 1);
            assert_eq!(actual.events[0].topics.len(), 1);
            assert_eq!(actual.events[0].topics[0].to::<u64>(), 0xab);
            assert_eq!(actual.events[0].data, actual.returndata);
        }
    }
}
