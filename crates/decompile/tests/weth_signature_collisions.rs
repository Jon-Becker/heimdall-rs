//! Offline regressions for real WETH selector collisions reported by the AI evaluation.

use alloy::primitives::keccak256;
use alloy_dyn_abi::DynSolType;
use heimdall_cache::{read_cache, store_cache};
use heimdall_common::ether::{
    signatures::{ResolvedFunction, ResolvedLog},
    types::to_abi_string,
};
use heimdall_decompiler::{decompile, DecompilerArgsBuilder, HardFork};
use serde::Serialize;
use std::collections::BTreeSet;

const RUNTIME: &str = include_str!("../../core/tests/testdata/vm/weth9.hex");
const FUNCTIONS: &[&str] = &[
    "name()",
    "approve(address,uint256)",
    "totalSupply()",
    "transferFrom(address,address,uint256)",
    "withdraw(uint256)",
    "decimals()",
    "balanceOf(address)",
    "symbol()",
    "transfer(address,uint256)",
    "deposit()",
    "allowance(address,address)",
];
const EVENTS: &[&str] = &[
    "Approval(address,address,uint256)",
    "Transfer(address,address,uint256)",
    "Deposit(address,uint256)",
    "Withdrawal(address,uint256)",
];
const TOTAL_SUPPLY_COLLISION: &str = "voting_var(address,uint256,int128,int128)";
const TRANSFER_FROM_COLLISION: &str =
    "func_chVsN(address,address,uint256,address,uint256,uint256,uint256,bytes)";

// Seed the existing binary read format, as in static_array_compatibility.rs.
// The custom JSON signature serializer does not round-trip through the binary cache.
#[derive(Serialize)]
struct CachedSignature {
    name: String,
    signature: String,
    inputs: Vec<String>,
}

impl CachedSignature {
    fn new(signature: &str) -> Self {
        let start = signature.find('(').unwrap();
        let DynSolType::Tuple(inputs) = DynSolType::parse(&signature[start..]).unwrap() else {
            panic!("expected canonical signature parameters");
        };
        Self {
            name: signature[..start].to_owned(),
            signature: signature.to_owned(),
            inputs: inputs.iter().map(to_abi_string).collect(),
        }
    }
}

fn selector(signature: &str) -> String {
    keccak256(signature.as_bytes())[..4].iter().map(|byte| format!("{byte:02x}")).collect()
}

fn seed_functions(signatures: &[&str]) {
    let selector_hex = selector(signatures[0]);
    for signature in signatures {
        assert_eq!(selector(signature), selector_hex, "not a real selector collision");
    }
    let key = format!("selector.{selector_hex}");
    let values: Vec<_> =
        signatures.iter().map(|signature| CachedSignature::new(signature)).collect();
    store_cache(&key, Some(values), None).unwrap();
    let cached = read_cache::<Option<Vec<ResolvedFunction>>>(&key).unwrap().unwrap().unwrap();
    assert_eq!(cached.iter().map(|value| value.signature.as_str()).collect::<Vec<_>>(), signatures);
}

fn seed_events() {
    for signature in EVENTS {
        let topic = keccak256(signature.as_bytes()).to_string();
        let key = format!("selector.{}", topic.trim_start_matches("0x"));
        store_cache(&key, Some(vec![CachedSignature::new(signature)]), None).unwrap();
        let cached = read_cache::<Option<Vec<ResolvedLog>>>(&key).unwrap().unwrap().unwrap();
        assert_eq!(cached[0].signature, *signature);
    }
}

fn function_body<'a>(source: &'a str, header: &str) -> &'a str {
    let (_, suffix) =
        source.split_once(header).unwrap_or_else(|| panic!("missing {header}:\n{source}"));
    let start = suffix.find('{').unwrap();
    let mut depth = 0;
    for (index, character) in suffix.char_indices().skip_while(|(index, _)| *index < start) {
        match character {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &suffix[start + 1..index];
                }
            }
            _ => {}
        }
    }
    panic!("unclosed function body: {header}");
}

fn assert_argument_references(body: &str, expected: &[usize]) {
    let actual: BTreeSet<usize> = body
        .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .filter_map(|token| token.strip_prefix("arg")?.parse().ok())
        .collect();
    assert_eq!(actual, expected.iter().copied().collect(), "incorrect body arguments:\n{body}");
}

#[tokio::test]
async fn weth_prefers_observed_arity_over_longer_selector_collisions() {
    assert_eq!(selector("totalSupply()"), "18160ddd");
    assert_eq!(selector("transferFrom(address,address,uint256)"), "23b872dd");
    let mut expected = FUNCTIONS.to_vec();
    expected.sort();

    for collision_first in [true, false] {
        // Seed every function and event so enabled resolution needs no signature service.
        for signature in FUNCTIONS {
            seed_functions(&[signature]);
        }
        seed_events();
        for (correct, collision) in [
            ("totalSupply()", TOTAL_SUPPLY_COLLISION),
            ("transferFrom(address,address,uint256)", TRANSFER_FROM_COLLISION),
        ] {
            let candidates =
                if collision_first { [collision, correct] } else { [correct, collision] };
            seed_functions(&candidates);
        }

        for include_solidity in [false, true] {
            let result = decompile(
                DecompilerArgsBuilder::new()
                    .target(RUNTIME.trim().to_owned())
                    .skip_resolving(false)
                    .include_solidity(include_solidity)
                    .hardfork(HardFork::Cancun)
                    .timeout(5000)
                    .build()
                    .unwrap(),
            )
            .await
            .expect("failed to decompile WETH with cached collision candidates");
            let mut actual: Vec<_> =
                result.abi.functions().map(|function| function.signature()).collect();
            actual.sort();
            assert_eq!(
                actual, expected,
                "collision_first={collision_first}, include_solidity={include_solidity}"
            );

            if let Some(source) = result.source {
                assert!(!source.contains("voting_var"), "{source}");
                assert!(!source.contains("func_chVsN"), "{source}");
                let supply = function_body(&source, "function totalSupply()");
                assert!(supply.contains("address(this).balance"), "{supply}");
                assert_argument_references(supply, &[]);
                let transfer = function_body(
                    &source,
                    "function transferFrom(address arg0, address arg1, uint256 arg2)",
                );
                assert_argument_references(transfer, &[0, 1, 2]);
                let withdraw = function_body(&source, "function withdraw(uint256 arg0)");
                assert!(
                    withdraw.contains("payable(address(msg.sender)).transfer(arg0);"),
                    "{withdraw}"
                );
                assert_argument_references(withdraw, &[0]);
            } else {
                assert!(!include_solidity, "requested Solidity source is missing");
            }
        }
    }
}
