use super::{apply_resolved_signature, head_words, match_parameters};
use crate::{
    core::{
        analyze::AnalyzerType,
        ir::{Expr, Statement},
        types::SolidityType,
    },
    interfaces::{AnalyzedFunction, CalldataFrame, TypeHeuristic},
};
use alloy::primitives::U256;
use alloy_dyn_abi::DynSolType;
use hashbrown::HashSet;
use heimdall_common::ether::{signatures::ResolvedFunction, types::to_abi_string};

fn signature(inputs: &[&str]) -> ResolvedFunction {
    named_signature("candidate", inputs)
}

fn named_signature(name: &str, inputs: &[&str]) -> ResolvedFunction {
    ResolvedFunction {
        name: name.to_string(),
        signature: format!("{name}({})", inputs.join(",")),
        // Resolver/cache metadata uses tuple placeholders, as ABI JSON does.
        inputs: inputs
            .iter()
            .map(|input| to_abi_string(&DynSolType::parse(input).unwrap()))
            .collect(),
        decoded_inputs: None,
    }
}

fn observed(slots: &[(usize, usize, Option<SolidityType>)]) -> AnalyzedFunction {
    let mut function = AnalyzedFunction::new("12345678", false);
    function.analyzer_type = AnalyzerType::Solidity;
    for (slot, mask_size, dynamic_type) in slots {
        function.arguments.insert(
            *slot,
            CalldataFrame {
                arg_op: (4 + slot * 32).to_string(),
                mask_size: *mask_size,
                heuristics: HashSet::new(),
                dynamic_type: dynamic_type.clone(),
                resolved_type: None,
            },
        );
    }
    function
}

fn matches(function: &AnalyzedFunction, inputs: &[&str]) -> bool {
    !match_parameters(vec![signature(inputs)], function).is_empty()
}

fn word_array() -> SolidityType {
    SolidityType::Array { element: Box::new(SolidityType::Uint(256)), length: None }
}

#[test]
fn selector_collisions_cannot_append_unobserved_parameters() {
    for (function, expected, collision) in [
        (
            observed(&[]),
            named_signature("totalSupply", &[]),
            named_signature("voting_var", &["address", "uint256", "int128", "int128"]),
        ),
        (
            observed(&[(0, 20, None), (1, 20, None), (2, 32, None)]),
            named_signature("transferFrom", &["address", "address", "uint256"]),
            named_signature(
                "func_chVsN",
                &[
                    "address", "address", "uint256", "address", "uint256", "uint256", "uint256",
                    "bytes",
                ],
            ),
        ),
    ] {
        assert!(match_parameters(vec![collision.clone()], &function).is_empty());
        for candidates in
            [vec![expected.clone(), collision.clone()], vec![collision.clone(), expected.clone()]]
        {
            assert_eq!(match_parameters(candidates, &function), vec![expected.clone()]);
        }
    }
}

#[test]
fn layout_evidence_precedes_name_score_without_rejecting_partial_aggregates() {
    let function = observed(&[(1, 32, None)]);
    let smaller = named_signature("longerName", &["uint256[2]"]);
    let larger = named_signature("x", &["uint256[3]"]);
    let same_width = named_signature("y", &["uint256[2]"]);
    let expected = vec![same_width.clone(), smaller.clone(), larger.clone()];
    for candidates in [
        vec![smaller.clone(), larger.clone(), same_width.clone()],
        vec![same_width, larger, smaller],
    ] {
        assert_eq!(match_parameters(candidates, &function), expected);
    }
    assert!(matches(&function, &["uint256", "uint256"]));
    assert!(!matches(&function, &["uint256[2]", "uint256"]));
}

#[test]
fn partially_read_static_arrays_match_without_inventing_observations() {
    let function = observed(&[(1, 32, None)]);
    assert!(matches(&function, &["uint256[2]"]));
    assert!(matches(&function, &["uint256[3]"]));
    assert!(!matches(&function, &["uint256"]));
    assert!(!matches(&function, &["uint256[1]"]));
    assert!(!matches(&function, &["address[2]"]));
    assert_eq!(function.arguments.len(), 1);
}

#[test]
fn static_array_width_positions_following_parameters() {
    let function = observed(&[(0, 20, None), (2, 32, None), (3, 32, Some(SolidityType::Bytes))]);
    assert!(matches(&function, &["address", "uint256[2]", "bytes"]));
    assert!(!matches(&function, &["address", "uint256", "bytes"]));
    assert!(!matches(&function, &["address", "uint256[3]", "bytes"]));
    assert!(!matches(&function, &["address", "uint256[2]", "uint256[]"]));

    let untouched_array = observed(&[(3, 20, None)]);
    assert!(matches(&untouched_array, &["uint256[3]", "address"]));
    assert!(!matches(&untouched_array, &["uint256[2]", "address"]));
}

#[test]
fn nested_static_arrays_and_tuples_use_leaf_slot_types() {
    let function = observed(&[(3, 20, None), (5, 32, None), (6, 32, Some(SolidityType::Bytes))]);
    assert!(matches(&function, &["(address,uint256[2])[2]", "string"]));
    assert!(!matches(&function, &["(uint256[2],address)[2]", "string"]));
    assert!(!matches(&function, &["(address,uint256)[2]", "string"]));

    let nested_array = observed(&[(5, 20, None)]);
    assert!(matches(&nested_array, &["address[2][3]"]));
    assert!(!matches(&nested_array, &["uint256[2][3]"]));
}

#[test]
fn dynamic_evidence_rejects_incompatible_head_layouts() {
    let bytes = observed(&[(0, 32, Some(SolidityType::Bytes))]);
    for input in ["bytes", "string"] {
        assert!(matches(&bytes, &[input]), "{input}");
    }
    for input in ["uint256", "uint256[]", "bytes[1]", "(bytes,uint256)"] {
        assert!(!matches(&bytes, &[input]), "{input}");
    }

    let words = observed(&[(0, 32, Some(word_array()))]);
    for input in ["uint256[]", "address[]", "uint256[][]", "string[]", "uint256[1][]"] {
        assert!(matches(&words, &[input]), "{input}");
    }
    for input in ["bytes", "string", "uint256", "uint256[2]", "uint256[2][]"] {
        assert!(!matches(&words, &[input]), "{input}");
    }
}

#[test]
fn unknown_words_allow_offsets_but_masked_scalar_words_do_not() {
    let unknown = observed(&[(0, 32, None)]);
    let address = observed(&[(0, 20, None)]);
    for input in ["bytes", "uint256[]", "bytes[2]", "(uint256,bytes)"] {
        assert!(matches(&unknown, &[input]), "{input}");
        assert!(!matches(&address, &[input]), "{input}");
    }
    assert!(matches(&address, &["address"]));
    assert!(matches(&address, &["address[1][1]"]));
    assert!(!matches(&unknown, &["address[1]"]));
}

#[test]
fn head_widths_account_for_dynamic_members_and_overflow() {
    let huge = DynSolType::FixedArray(Box::new(DynSolType::Uint(256)), usize::MAX);
    assert_eq!(head_words(&huge), Some(usize::MAX));
    assert_eq!(head_words(&DynSolType::FixedArray(Box::new(huge.clone()), 2)), None);
    assert_eq!(head_words(&DynSolType::Tuple(vec![huge.clone(), DynSolType::Address])), None);
    assert_eq!(head_words(&DynSolType::Array(Box::new(huge))), Some(1));
    assert_eq!(head_words(&DynSolType::parse("(address,uint256[2])[2]").unwrap()), Some(6));
    assert_eq!(head_words(&DynSolType::parse("(address,bytes)[2]").unwrap()), Some(1));
}

#[test]
fn resolved_signature_rewrites_slots_once_and_fills_parameter_frames() {
    let mut function = observed(&[(1, 32, None), (2, 20, None), (4, 32, None)]);
    function.statements.push(Statement::Return(Expr::Call {
        callee: "consume".to_string(),
        args: vec![Expr::identifier("arg1"), Expr::identifier("arg2"), Expr::identifier("arg4")],
    }));
    let resolved = signature(&["uint256[2]", "address", "uint256[2]"]);
    apply_resolved_signature(&mut function, resolved.clone());

    assert_eq!(function.resolved_function, Some(resolved));
    assert_eq!(function.arguments.len(), 3);
    for (index, ty) in ["uint256[2]", "address", "uint256[2]"].iter().enumerate() {
        assert_eq!(function.arguments[&index].resolved_type, Some(SolidityType::parse(ty)));
        assert_eq!(function.arguments[&index].potential_types(), vec![SolidityType::parse(ty)]);
    }
    assert_eq!(
        function.statements,
        vec![Statement::Return(Expr::Call {
            callee: "consume".to_string(),
            args: vec![
                Expr::Index {
                    base: Box::new(Expr::identifier("arg0")),
                    index: Box::new(Expr::Literal(U256::from(1))),
                },
                Expr::identifier("arg1"),
                Expr::Index {
                    base: Box::new(Expr::identifier("arg2")),
                    index: Box::new(Expr::Literal(U256::from(1))),
                },
            ],
        })]
    );
}

#[test]
fn resolved_tuple_array_slots_keep_nested_component_paths() {
    let mut function = observed(&[(5, 32, None)]);
    function.statements.push(Statement::Return(Expr::identifier("arg5")));
    apply_resolved_signature(&mut function, signature(&["(address,uint256[2])[2]"]));
    let Statement::Return(value) = &function.statements[0] else {
        panic!("expected return statement");
    };
    assert_eq!(value.render(), "arg0[0x01].component1[0x01]");
    assert_eq!(function.arguments.len(), 1);
}

#[test]
fn tuple_placeholders_preserve_canonical_layout_and_output_types() {
    let mut function = observed(&[(11, 20, None), (12, 32, Some(SolidityType::Bytes))]);
    function.statements.push(Statement::Return(Expr::identifier("arg11")));
    let candidate = signature(&["(uint256,address)[2][3]", "bytes"]);
    assert_eq!(candidate.inputs, ["tuple[2][3]", "bytes"]);
    assert_eq!(match_parameters(vec![candidate.clone()], &function), vec![candidate.clone()]);
    apply_resolved_signature(&mut function, candidate);
    assert_eq!(
        function.statements[0],
        Statement::Return(Expr::Member {
            base: Box::new(Expr::Index {
                base: Box::new(Expr::Index {
                    base: Box::new(Expr::identifier("arg0")),
                    index: Box::new(Expr::Literal(U256::from(2))),
                }),
                index: Box::new(Expr::Literal(U256::from(1))),
            }),
            member: "component1".to_string(),
        })
    );
    assert_eq!(
        function.resolved_function.unwrap().inputs(),
        vec![DynSolType::parse("(uint256,address)[2][3]").unwrap(), DynSolType::Bytes]
    );

    let dynamic = observed(&[(0, 32, Some(word_array()))]);
    assert!(matches(&dynamic, &["(address,bytes)[]"]));
    assert!(matches(&dynamic, &["(uint256,address)[][]"]));
    assert!(!matches(&dynamic, &["(uint256,address)[]"]));
}

#[test]
fn canonical_signature_controls_empty_and_malformed_layouts() {
    let empty = observed(&[]);
    assert!(matches(&empty, &[]));
    assert!(!matches(&observed(&[(0, 32, None)]), &[]));
    for malformed in ["candidate", "candidate(", "candidate(uint256", "candidate(uint256))"] {
        let mut candidate = signature(&["uint256"]);
        candidate.signature = malformed.to_string();
        assert!(match_parameters(vec![candidate], &empty).is_empty(), "{malformed}");
    }
}

#[test]
fn scalar_cleanup_evidence_matches_bool_and_function_array_elements() {
    let mut boolean = observed(&[(0, 32, None)]);
    assert!(!matches(&boolean, &["bool[2]"]));
    boolean.arguments.get_mut(&0).unwrap().heuristics.insert(TypeHeuristic::Boolean);
    assert!(matches(&boolean, &["bool[2]"]));
    boolean.arguments.get_mut(&0).unwrap().mask_size = 20;
    assert!(!matches(&boolean, &["bool[2]"]));

    assert!(matches(&observed(&[(0, 24, None)]), &["function[2]"]));
    for width in [1, 20, 32] {
        assert!(!matches(&observed(&[(0, width, None)]), &["function[2]"]));
    }
    for shape in [SolidityType::Bytes, word_array()] {
        let mut dynamic = observed(&[(0, 32, Some(shape))]);
        dynamic.arguments.get_mut(&0).unwrap().heuristics.insert(TypeHeuristic::Boolean);
        assert!(!matches(&dynamic, &["bool[2]"]));
        dynamic.arguments.get_mut(&0).unwrap().mask_size = 24;
        assert!(!matches(&dynamic, &["function[2]"]));
    }
}

#[test]
fn signed_cleanup_hints_preserve_full_width_body_cast_inputs() {
    let mut function = observed(&[(0, 32, None)]);
    function.arguments.get_mut(&0).unwrap().heuristics.insert(TypeHeuristic::Signed(8));
    assert!(matches(&function, &["int8[2]"]));
    assert!(matches(&function, &["int256"]));
    assert!(!matches(&function, &["int16[2]"]));
    function.arguments.get_mut(&0).unwrap().mask_size = 20;
    assert!(!matches(&function, &["int8[2]"]));
    function.arguments.get_mut(&0).unwrap().mask_size = 32;
    function.arguments.get_mut(&0).unwrap().dynamic_type = Some(word_array());
    assert!(!matches(&function, &["int8[2]"]));
}
