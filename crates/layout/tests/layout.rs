//! Bytecode-level regressions for storage layout inference.

use alloy::primitives::{keccak256, Selector, B256, U256};
use heimdall_layout::{analyze, layout, Error, LayoutArgsBuilder, LayoutResult, StorageKind::*};

fn infer(hex: &str) -> LayoutResult {
    analyze(&alloy::hex::decode(hex.replace(' ', "")).unwrap())
}

#[test]
fn packed_reads_keep_the_original_byte_offsets() {
    // div(word, 1) & address_mask, (word >> 160) & 0xffff, signextend(2, word >> 176)
    let result = infer(concat!(
        "600854 60019004 73ffffffffffffffffffffffffffffffffffffffff 1650 ",
        "600854 60a01c 61ffff 1650 ",
        "600854 60b01c 60020b",
    ));
    let parts: Vec<_> = result.variables.iter().map(|v| (v.offset, v.width)).collect();
    assert_eq!(parts, [(0, 20), (20, 2), (22, 3)]);
    assert!(result.variables.iter().all(|v| v.slot == B256::from(U256::from(8))));
    // Fixed-size bytes are left-aligned when returned by the ABI.
    let field = &infer("5f54 60181b 67ffffffffffffffff 60c01b 16").variables[0];
    assert_eq!((field.offset, field.width), (21, 8));
}

#[test]
fn translates_big_endian_byte_and_signed_shift_offsets() {
    let byte = &infer("5f54 60021a").variables[0];
    assert_eq!((byte.offset, byte.width), (29, 1));
    let signed = &infer("5f54 60501b 60f01d").variables[0];
    assert_eq!((signed.offset, signed.width), (20, 2));
}

#[test]
fn writes_preserve_neighbours_and_keep_whole_word_evidence() {
    // An update preserving the high 31 bytes only writes the low byte.
    let result = infer("5f54 60ff1916 3317 5f55");
    assert_eq!(result.variables.len(), 1);
    let field = &result.variables[0];
    assert_eq!((field.offset, field.width), (0, 1));
    assert!(field.reads.is_empty());
    assert_eq!(field.writes, [9].into());
    // A mask in the middle preserves bytes on both sides.
    let result = infer("5f54 61ffff 60a01b 1916 3317 5f55");
    let field = &result.variables[0];
    assert_eq!((field.offset, field.width), (20, 2));
    assert!(field.reads.is_empty());
    assert_eq!(field.writes.len(), 1);
    // Clearing the whole slot writes both fields.
    let result = infer("5f54 60ff1650 5f54 60081c 60ff1650 5f5f55");
    assert_eq!(result.variables.len(), 2);
    assert!(result.variables.iter().all(|v| v.writes.len() == 1 && v.reads.len() == 1));
}

#[test]
fn nested_mapping_and_array_elements_keep_the_outer_root() {
    let result = infer(concat!(
        "6005 602052 335f52 60405f20 602052 325f52 60405f20 600101 5450 ",
        "60095f52 60205f20 3301 54",
    ));
    assert_eq!(result.variables.len(), 2);
    for (v, (slot, kind)) in result.variables.iter().zip([(5, Mapping), (9, DynamicArray)]) {
        assert_eq!(v.slot, B256::from(U256::from(slot)));
        assert_eq!((v.kind, v.width), (kind, 32));
    }
    assert!(result.unresolved.is_empty());
}

#[test]
fn dynamic_mapping_keys_end_in_a_slot_word() {
    // mstore(0x80 + key.length, 12), then hash key.length + 32 bytes.
    let result = infer("600435 80 608001 600c90 52 602001 608020 54");
    assert_eq!(result.variables[0].kind, Mapping);
    assert_eq!(result.variables[0].slot, B256::from(U256::from(12)));
}

#[test]
fn bytes_require_more_than_a_flag_bit() {
    assert_eq!(infer("600354 600116").variables[0].kind, Scalar);
    assert_eq!(infer("600354 8060011650 60011c").variables[0].kind, Bytes);
}

#[test]
fn recognizes_precomputed_array_bases_and_namespace_alignment() {
    let root = U256::from(3);
    let hash = keccak256(root.to_be_bytes::<32>());
    let result = infer(&format!("60035450 7f{} 330154", alloy::hex::encode(hash)));
    assert_eq!(result.variables.len(), 1);
    assert_eq!(result.variables[0].kind, DynamicArray);
    assert!(result.unresolved.is_empty());
    let namespace = infer("60035f52 60205f20 60ff1916 54");
    let aligned = U256::from_be_bytes(hash.0) & !U256::from(255);
    assert_eq!(namespace.variables[0].slot, B256::from(aligned));
    assert_eq!(namespace.variables[0].kind, Scalar);
}

#[test]
fn codecopy_respects_full_width_literals_and_partial_overwrites() {
    let word = "ab".repeat(32);
    let result = infer(&format!("6020 600a 5f39 5f51 5400 {word}"));
    assert_eq!(result.variables[0].slot, B256::repeat_byte(0xab));
    let overwritten = infer("60045f52 335f53 60205f2054");
    assert!(overwritten.variables.is_empty());
    assert_eq!(overwritten.unresolved.len(), 1);
}

#[test]
fn follows_checked_array_indices_without_guessing_unbounded_slots() {
    let result = infer("600435 60048110 600b5700 5b60060154");
    let slots: Vec<_> = result.variables.iter().map(|v| v.slot.0[31]).collect();
    assert_eq!(slots, [6, 7, 8, 9]);
    assert!(result.unresolved.is_empty());
    let unknown = infer("600435 60060154");
    assert!(unknown.variables.is_empty());
    assert_eq!(unknown.unresolved, [6].into());
    // The mask at pc 4 and the argument at calldata offset 4 are unrelated.
    let masked = infer("33 61ffff16 600435 60028110 60105700 5b5054");
    assert!(masked.variables.is_empty());
    assert_eq!(masked.unresolved, [18].into());
}

#[test]
fn selectors_belong_only_to_the_matched_branch() {
    let result = infer("5f3560e01c 80630000123414 601357 60015400 5b60025400");
    assert!(result.variables[0].readers.is_empty());
    assert_eq!(result.variables[1].readers, [Selector::from([0, 0, 0x12, 0x34])].into());
    assert_eq!(result.variables[1].reads, [22].into());
}

#[test]
fn rejects_invalid_targets_and_ignores_unreachable_or_transient_storage() {
    for code in ["", "00 5f54", "fe 5f54", "54 5f54", "600456 615b00 5f54", "7f54", "5f5c 5f5d"] {
        assert_eq!(infer(code), LayoutResult::default(), "{code}");
    }
    let result = infer("3354503356");
    assert!(result.variables.is_empty());
    assert_eq!(result.unresolved, [1, 4].into());
    assert!(!result.truncated);
}

#[test]
fn cycles_converge_and_large_expansions_are_reported() {
    assert_eq!(infer("5b5f56"), LayoutResult::default());
    let large = infer("600435 61ffff 8110 600c5700 5b54");
    assert!(large.truncated);
    assert!(!large.variables.is_empty() && large.variables.len() < 65535);
    // Two 16-bit bounds must not materialize their entire product.
    let nested = infer("600435 61ffff8110 600c5700 5b61ffff02 602435 61ffff8110 601d5700 5b0154");
    assert!(nested.truncated);
    assert_eq!(nested.variables.len(), large.variables.len());
}

#[test]
fn packed_array_keeps_the_remainder_of_the_final_word() {
    // uint80[41] at slot 7. Extract (slot[7 + i / 3] >> (80 * (i % 3))) & uint80.max.
    let code = "600435 6029 8110 600b5700 5b 60038104 60070154 90 60039006 605002 1c 69ffffffffffffffffffff 16";
    let result = infer(code);
    assert_eq!(result.variables.len(), 41);
    for (i, v) in result.variables.iter().enumerate() {
        assert_eq!(v.slot, B256::from(U256::from(7 + i / 3)));
        assert_eq!((v.offset, v.width), ((i % 3) as u8 * 10, 10));
    }
    assert!(result.unresolved.is_empty());
    assert_eq!(result, infer(code));
}

#[test]
fn shared_decoder_keeps_nested_array_indices_distinct() {
    // Both indices pass through the CALLDATALOAD at pc 12. Read uint8[2][2]
    // as (sload(row) >> ((column & 31) * 8)) & 0xff.
    let fields = |column| {
        let result = infer(&format!(
            "6007 6004 600b56 5b600f56 5b359056 5b6017 60{column:02x} 600b56 \
             5b60028210 60205700 5b60028110 60295700 5b601f16 600802 9054901c 60ff16"
        ));
        assert!(result.unresolved.is_empty());
        assert!(!result.truncated);
        assert!(result.variables.iter().all(|v| v.reads == [49].into() && v.width == 1));
        result.variables.iter().map(|v| (v.slot.0[31], v.offset)).collect::<Vec<_>>()
    };
    assert_eq!(fields(36), [(0, 0), (0, 1), (1, 0), (1, 1)]);
    // Reading the same calldata word twice really does select only the diagonal.
    assert_eq!(fields(4), [(0, 0), (1, 1)]);
}

#[test]
fn nested_array_preserves_the_partial_word_in_each_row() {
    // uint64[9][2] at slot 7. Each row spans three words with one element in the last.
    let result = infer(concat!(
        "600435 60028110 600b5700 5b 600302 600701 ",
        "602435 60098110 601d5700 5b 8060021c 90910154 ",
        "90 600316 604002 1c 67ffffffffffffffff 16",
    ));
    assert!(result.unresolved.is_empty());
    assert!(!result.truncated);
    assert_eq!(result.variables.len(), 18);
    for (i, v) in result.variables.iter().enumerate() {
        let (row, column) = (i / 9, i % 9);
        assert_eq!(v.slot, B256::from(U256::from(7 + 3 * row + column / 4)));
        assert_eq!((v.offset, v.width), ((column % 4) as u8 * 8, 8));
    }
}

#[test]
fn nested_array_reuses_the_same_index_across_words() {
    // uint64[9][9] at slot 7, reading only a[i][i]. The second bounds check
    // happens after the row address has already been scaled and shifted.
    let result = infer(concat!(
        "600435 60098110 600b5700 5b 80 600302 600701 90 ",
        "60098110 601c5700 5b 8060021c 90910154 ",
        "90 600316 604002 1c 67ffffffffffffffff 16",
    ));
    assert!(result.unresolved.is_empty());
    assert!(!result.truncated);
    assert_eq!(result.variables.len(), 9);
    for (i, v) in result.variables.iter().enumerate() {
        assert_eq!(v.slot, B256::from(U256::from(7 + 3 * i + i / 4)));
        assert_eq!((v.offset, v.width), ((i % 4) as u8 * 8, 8));
    }
}

#[test]
fn reloading_a_nested_array_index_keeps_the_tighter_bound() {
    // uint8[4][2] at slot 7. Reload i from calldata after checking i < 2
    // and computing the row address. Checking i < 4 cannot widen it.
    let result = infer(concat!(
        "600435 60028110 600b5700 5b 600701 ",
        "600435 60048110 601a5700 5b 601f16 600802 9054901c 60ff16",
    ));
    let fields: Vec<_> =
        result.variables.iter().map(|v| (v.slot.0[31], v.offset, v.width)).collect();
    assert_eq!(fields, [(7, 0, 1), (8, 1, 1)]);
    assert!(result.unresolved.is_empty());
    assert!(!result.truncated);
}

#[test]
fn nested_array_writes_require_both_bounds() {
    // sstore(7 + (row * 3 + column), 0)
    let result =
        infer("5f 600435 60028110 600c5700 5b600302 602435 60038110 601b5700 5b0160070155");
    assert!(result.unresolved.is_empty());
    assert_eq!(result.variables.len(), 6);
    for (i, v) in result.variables.iter().enumerate() {
        assert_eq!(v.slot, B256::from(U256::from(7 + i)));
        assert_eq!(v.writes, [32].into());
        assert!(v.reads.is_empty());
    }
    let unbounded = infer("5f 600435 60028110 600c5700 5b600302 602435 0160070155");
    assert!(unbounded.variables.is_empty());
    assert_eq!(unbounded.unresolved, [23].into());
}

#[test]
fn nested_array_operand_order_does_not_double_the_expansion() {
    // Read the same 100 x 100 words as row + column and column + row.
    let result = infer(concat!(
        "600435 60648110 600b5700 5b606402 602435 60648110 601a5700 ",
        "5b 8181015450 900154",
    ));
    assert!(!result.truncated);
    assert_eq!(result.variables.len(), 10_000);
    assert!(result.variables.iter().all(|v| v.reads.len() == 2));
}

#[test]
fn memory_writes_invalidate_only_overlapping_scratch_words() {
    let copied = infer("60095f52 60205f60405e 602060402054");
    assert_eq!(copied.variables[0].slot, B256::from(U256::from(9)));
    assert_eq!(copied.variables[0].kind, DynamicArray);
    let intact = infer("6009602052 60205f604037 60405f2054");
    assert_eq!(intact.variables[0].kind, Mapping);
    let overlap = infer("6009602052 60205f601f37 60405f2054");
    assert!(overlap.variables.is_empty());
    assert_eq!(overlap.unresolved.len(), 1);
}

#[test]
fn shared_blocks_keep_different_incoming_roots() {
    let result = infer("33 600b57 60015f52 601056 5b60025f52 5b60205f2054");
    let roots: Vec<_> = result.variables.iter().map(|v| v.slot.0[31]).collect();
    assert_eq!(roots, [1, 2]);
    assert!(result.variables.iter().all(|v| v.kind == DynamicArray));
}

#[tokio::test]
async fn loading_distinguishes_raw_code_addresses_and_errors() {
    let args = |target: &str| LayoutArgsBuilder::new().target(target.to_owned()).build().unwrap();
    assert_eq!(layout(args("0x600154")).await.unwrap(), infer("600154"));
    assert!(matches!(layout(args("0x")).await, Err(Error::EmptyBytecode)));
    assert!(matches!(layout(args("0xabc")).await, Err(Error::Load(_))));
    assert!(matches!(layout(args(&"00".repeat(20))).await, Err(Error::MissingRpc)));
}
