# heimdall-layout

Infer persistent storage fields and the function selectors that access them from EVM **runtime bytecode**.

## Rust API

```rust
use heimdall_layout::{analyze, StorageKind};

let result = analyze(&[0x60, 0x08, 0x54, 0x00]);
assert_eq!(result.variables[0].kind, StorageKind::Scalar);
```

For batches, `cargo run --release -p heimdall-layout --example stream` accepts one hex runtime per line and emits one JSON object per line.

## JSON output

`variables` is ordered by slot and byte offset. Each entry includes

- `slot`, the full 32-byte root as hex, and `offset` and `width` in bytes counted from the least significant end.
- `kind`, one of `scalar`, `mapping`, `dynamic_array` or `bytes`. Strings share the `bytes` encoding. Nested containers are grouped under their outermost root. Fixed arrays can yield multiple fields.
- `readers` and `writers`, sorted four-byte selectors. `reads` and `writes` are byte offsets of the contributing `SLOAD` and `SSTORE` instructions, including accesses without a selector.

`unresolved` lists instruction offsets where a storage key or jump target was unknown on at least one path. `truncated` indicates that a work, queue or array expansion limit was reached. Both can accompany useful partial results.

## Limits

The analyzer follows reachable control flow and recognizes common Solidity storage patterns. Casts can look like packed fields. Hardcoded slots in assembly can appear alongside declared fields. Unused declarations, opaque jumps, unusual dispatchers and computed keys can leave gaps. A proxy's runtime only describes its own accesses. Analyze the implementation separately. The analyzer does not execute calls, query storage values or include transient storage.
