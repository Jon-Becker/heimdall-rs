//! Resolved-signature regressions for arrays and tuples spanning multiple calldata head words.

use alloy_dyn_abi::DynSolType;
use alloy_json_abi::{JsonAbi, StateMutability};
use heimdall_cache::{read_cache, store_cache};
use heimdall_common::ether::signatures::ResolvedFunction;
use heimdall_decompiler::{decompile, DecompilerArgsBuilder, HardFork};
use serde::Serialize;

const RUNTIME: &str =
    include_str!("testdata/static-array-compatibility/StaticArrayCompatibility.hex");
const ABI: &str =
    include_str!("testdata/static-array-compatibility/StaticArrayCompatibility.abi.json");
// ResolvedFunction's custom JSON serializer does not match its derived binary
// deserializer. Seed the existing read format directly so this regression stays offline
// without changing that unrelated cache serialization behavior.
#[derive(Serialize)]
struct CachedSignature {
    name: String,
    signature: String,
    inputs: Vec<String>,
}

fn function_body<'a>(source: &'a str, name: &str) -> &'a str {
    let (_, suffix) = source
        .split_once(&format!("function {name}("))
        .unwrap_or_else(|| panic!("missing function {name}:\n{source}"));
    let start = suffix.find('{').expect("missing function body");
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
    panic!("unclosed function {name}")
}

#[tokio::test]
async fn resolved_signatures_preserve_static_array_layout_and_unused_elements() {
    let expected = JsonAbi::from_json_str(ABI).unwrap();

    // Seed and verify every selector from the compiler ABI before enabling resolution.
    // The fixture has no events, custom errors, arithmetic panics, or external calls.
    for function in expected.functions() {
        let selector = function.selector().to_string();
        let key = format!("selector.{}", selector.trim_start_matches("0x"));
        store_cache(
            &key,
            Some(vec![CachedSignature {
                name: function.name.clone(),
                signature: function.signature(),
                inputs: function.inputs.iter().map(|input| input.ty.clone()).collect(),
            }]),
            None,
        )
        .expect("failed to seed local signature cache");
        let cached = read_cache::<Option<Vec<ResolvedFunction>>>(&key)
            .expect("failed to read local signature cache")
            .expect("fixture selector was not cached")
            .expect("fixture selector has no candidates");
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].signature, function.signature());
    }

    let mut expected_signatures: Vec<_> = expected.functions().map(|f| f.signature()).collect();
    expected_signatures.sort();

    for include_solidity in [false, true] {
        let result = decompile(
            DecompilerArgsBuilder::new()
                .target(RUNTIME.trim().to_owned())
                .skip_resolving(false)
                .include_solidity(include_solidity)
                .hardfork(HardFork::Cancun)
                .build()
                .unwrap(),
        )
        .await
        .expect("failed to decompile static-array compatibility fixture");

        let mut actual_signatures: Vec<_> = result.abi.functions().map(|f| f.signature()).collect();
        actual_signatures.sort();
        assert_eq!(
            actual_signatures, expected_signatures,
            "resolved signatures changed (include_solidity={include_solidity})"
        );
        assert_eq!(
            result
                .abi
                .functions()
                .find(|function| function.name == "unalignedWord")
                .unwrap()
                .state_mutability,
            StateMutability::Pure,
            "reading calldata does not make a function impure"
        );
        if include_solidity {
            let source = result.source.expect("missing Solidity source");
            for function in expected.functions() {
                let signature = function.signature();
                let DynSolType::Tuple(inputs) =
                    DynSolType::parse(&signature[signature.find('(').unwrap()..]).unwrap()
                else {
                    panic!("expected canonical function parameters");
                };
                let parameters = inputs
                    .iter()
                    .enumerate()
                    .map(|(index, parameter)| format!("{parameter} arg{index}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let header = format!("function {}({parameters})", function.name);
                assert!(source.contains(&header), "missing resolved header {header}:\n{source}");
            }

            // Resolved headers group physical head words into logical parameters. Body
            // references must use the same grouping instead of undeclared arg2/arg3 names.
            for (name, references, unexpected) in [
                ("f", vec!["arg0[0]"], "arg1"),
                ("firstAddress", vec!["arg0[0]"], "arg1"),
                ("firstBool", vec!["arg0[0]"], "arg1"),
                ("firstSigned", vec!["arg0[0]"], "arg1"),
                ("cast", vec!["arg0"], "arg0["),
                ("unalignedWord", vec!["msg.data[0x05]"], "arg"),
                ("firstFunction", vec!["arg0[0]"], "arg1"),
                ("bothWords", vec!["arg0[0]", "arg0[0x01]"], "arg1"),
                ("followingScalar", vec!["arg0[0]", "arg1"], "arg2"),
                ("leadingScalar", vec!["arg0", "arg1[0x01]"], "arg2"),
                ("lastNested", vec!["arg0[0x01][0x01]"], "arg3"),
                ("tupleComponents", vec!["arg0.component0", "arg0.component1"], "arg1"),
                ("lastTuple", vec!["arg0[0x02][0x01].component1"], "arg11"),
                ("dynamicTuple", vec!["arg0"], "arg1"),
                ("tupleArrayLength", vec!["arg0"], "arg1"),
                ("nestedTupleArrayLength", vec!["arg0"], "arg1"),
            ] {
                let body = function_body(&source, name);
                for reference in references {
                    assert!(body.contains(reference), "missing {reference} in {name}:\n{body}");
                }
                assert!(
                    !body.contains(unexpected),
                    "unexpected physical-slot reference {unexpected} in {name}:\n{body}"
                );
            }
        }
    }
}
