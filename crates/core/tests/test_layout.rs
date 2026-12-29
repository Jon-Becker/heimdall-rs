//! Exercise the public layout API against WETH9's legacy Solidity dispatcher.

use heimdall_core::heimdall_layout::{layout, LayoutArgsBuilder, StorageKind::*};

#[tokio::test]
async fn weth9_storage_and_selectors() {
    let args = LayoutArgsBuilder::new()
        .target(include_str!("testdata/vm/weth9.hex").trim().to_owned())
        .build()
        .unwrap();
    let result = layout(args).await.unwrap();
    assert!(!result.truncated);
    assert!(result.unresolved.is_empty());

    let fields: Vec<_> =
        result.variables.iter().map(|v| (v.slot.0[31], v.offset, v.width, v.kind)).collect();
    assert_eq!(
        fields,
        [
            (0, 0, 32, Bytes),
            (1, 0, 32, Bytes),
            (2, 0, 1, Scalar),
            (3, 0, 32, Mapping),
            (4, 0, 32, Mapping),
        ]
    );
    let balances = &result.variables[3];
    let allowances = &result.variables[4];
    assert!(balances.readers.iter().any(|sel| sel.to_string() == "0x70a08231"));
    assert!(balances.writers.iter().any(|sel| sel.to_string() == "0xa9059cbb"));
    assert!(allowances.readers.iter().any(|sel| sel.to_string() == "0xdd62ed3e"));
    assert!(allowances.writers.iter().any(|sel| sel.to_string() == "0x095ea7b3"));
}
