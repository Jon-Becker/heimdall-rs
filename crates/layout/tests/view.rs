//! Bytecode-level regressions for the optional field view.

use alloy::primitives::{keccak256, B256, U256};
use heimdall_layout::{analyze, LayoutResult, SlotEvidence::*, StorageKind};

fn infer(code: &str) -> LayoutResult {
    analyze(&alloy::hex::decode(code.replace(' ', "")).unwrap())
}

// Derive keys independently from the ERC-1967 and ERC-7201 identifiers.
fn root(name: &str) -> U256 {
    U256::from_be_bytes(keccak256(name).0) - U256::from(1)
}

fn namespace(name: &str) -> U256 {
    let key = root(&format!("openzeppelin.storage.{name}"));
    U256::from_be_bytes(keccak256(key.to_be_bytes::<32>()).0) & !U256::from(255)
}

#[test]
fn proxy_words_keep_their_width_and_access_evidence() {
    for (name, width, role) in [
        ("implementation", 20, "erc1967.implementation"),
        ("admin", 20, "erc1967.admin"),
        ("beacon", 20, "erc1967.beacon"),
        ("rollback", 1, "openzeppelin.rollback"),
    ] {
        let key = root(&format!("eip1967.proxy.{name}"));
        let mask = format!("{:02x}{}16", 0x5f + width, "ff".repeat(width));
        for (size, suffix) in [(32, ""), (width, mask.as_str())] {
            let result = infer(&format!("5f5450 7f{key:064x}54 {suffix}"));
            let view = result.fields();
            assert_eq!(view.variables, [&result.variables[0]]);
            assert_eq!(view.auxiliary, [&result.variables[1]]);
            assert_eq!(view.auxiliary[0].reads, [36].into());
            let tag = &view.slot_roles[0];
            assert_eq!((tag.slot, tag.offset, tag.width), (key.into(), 0, size as u8));
            assert_eq!(tag.role, role);
            assert_eq!(tag.evidence, KnownProxyWord);
            assert!(tag.likely_auxiliary);
        }
    }
}

#[test]
fn incompatible_fields_and_unrelated_keys_stay_in_variables() {
    let key = root("eip1967.proxy.implementation");
    let other = key ^ (U256::from(1) << 255usize);
    let guard = namespace("ReentrancyGuard");
    for code in [
        format!("7f{key:064x}54 60081c 73{}16", "ff".repeat(20)),
        format!("7f{key:064x}54 61ffff16"),
        format!("7f{key:064x}602052 335f52 60405f20 54"),
        format!("7f{other:064x}54"),
        format!("7f{guard:064x}54 60ff16"),
    ] {
        let result = infer(&code);
        let view = result.fields();
        assert_eq!(view.variables.len(), 1, "{code}");
        assert!(view.auxiliary.is_empty() && view.slot_roles.is_empty(), "{code}");
    }
}

#[test]
fn a_proxy_word_does_not_hide_a_packed_neighbour() {
    let key = root("eip1967.proxy.implementation");
    // Read the address and then a flag immediately above it.
    let result = infer(&format!("7f{key:064x}8054 73{}1650 5460a01c60ff16", "ff".repeat(20)));
    let view = result.fields();
    assert_eq!(view.variables, [&result.variables[1]]);
    assert_eq!((view.variables[0].offset, view.variables[0].width), (20, 1));
    assert_eq!(view.auxiliary, [&result.variables[0]]);
    assert_eq!(view.slot_roles.len(), 1);
    assert_eq!(view.slot_roles[0].width, 20);
}

#[test]
fn an_unused_constant_creates_no_roles() {
    let key = root("eip1967.proxy.admin");
    let result = infer(&format!("7f{key:064x}5000"));
    let view = result.fields();
    assert!(view.variables.is_empty() && view.auxiliary.is_empty() && view.slot_roles.is_empty());
    assert_eq!(view.to_string(), result.to_string());
}

// Selector 0x12345678 reads and writes the same key.
fn lock(tail: &str) -> LayoutResult {
    let key = namespace("ReentrancyGuard");
    infer(&format!("5f3560e01c 631234567814 600f5700 5b7f{key:064x}80545060029055 {tail}"))
}

#[test]
fn guard_partition_preserves_selectors_sites_and_diagnostics() {
    let result = lock("5f5450 3354");
    let original = serde_json::to_value(&result).unwrap();
    let view = result.fields();
    assert_eq!(view.variables, [&result.variables[0]]);
    assert_eq!(view.auxiliary, [&result.variables[1]]);
    let guard = view.auxiliary[0];
    assert_eq!(guard.kind, StorageKind::Scalar);
    assert_eq!(guard.reads, [50].into());
    assert_eq!(guard.writes, [55].into());
    assert_eq!(guard.writers, guard.readers);
    assert_eq!(guard.writers.len(), 1);
    assert_eq!(view.slot_roles[0].evidence, EachKnownWriterAlsoReads);
    assert_eq!(view.unresolved, &[60].into());
    assert!(view.to_string().contains("Unresolved instructions 0x3c"));
    let json = serde_json::to_value(&view).unwrap();
    assert_eq!(json["auxiliary"][0], original["variables"][1]);
    assert_eq!(json["slot_roles"][0]["evidence"], "each_known_writer_also_reads");
    assert_eq!(serde_json::to_value(&result).unwrap(), original);
}

#[test]
fn initializer_and_other_separate_writers_keep_the_guard() {
    // The second selector sets the guard without reading it.
    let guard = namespace("ReentrancyGuard");
    let init = namespace("Initializable");
    for (tail, evidence) in
        [(String::new(), SeparateWriter), (format!("60017f{init:064x}55"), SharesInitializerWriter)]
    {
        let result = infer(&format!(
            "5f3560e01c 80631234567814 601957 638129fc1c14 60435700 \
             5b7f{guard:064x}8054506002905500 5b60017f{guard:064x}55 {tail}"
        ));
        let view = result.fields();
        assert!(view.auxiliary.is_empty());
        assert_eq!(view.variables.len(), result.variables.len());
        assert_eq!(view.slot_roles[0].evidence, evidence);
        assert!(!view.slot_roles[0].likely_auxiliary);
    }
}

#[test]
fn missing_selectors_and_truncation_keep_the_guard() {
    let guard = namespace("ReentrancyGuard");
    let mut truncated = lock("00");
    truncated.truncated = true;
    assert!(truncated.fields().to_string().contains("Analysis truncated"));
    for result in [
        truncated,
        infer(&format!("7f{guard:064x}80545060029055")),
        infer(&format!("5f3560e01c 631234567814 600f5700 5b7f{guard:064x}54")),
    ] {
        let view = result.fields();
        assert!(view.auxiliary.is_empty());
        assert_eq!(view.variables, [&result.variables[0]]);
        assert_eq!(view.truncated, result.truncated);
        assert_eq!(view.slot_roles[0].evidence, IncompleteEvidence);
    }
}

#[test]
fn a_single_other_namespace_is_enough_to_keep_the_guard() {
    let key = namespace("ERC20");
    let result = lock(&format!("7f{key:064x}54"));
    let view = result.fields();
    assert_eq!(view.variables.len(), 2);
    assert!(view.auxiliary.is_empty());
    assert_eq!(view.slot_roles[0].evidence, PossibleNamespacedStorage);
    for slot in [U256::from(256), key + U256::from(1)] {
        let result = lock(&format!("7f{slot:064x}54"));
        let view = result.fields();
        assert_eq!(view.variables[0].slot, B256::from(slot));
        assert_eq!(view.auxiliary.len(), 1);
    }
}
