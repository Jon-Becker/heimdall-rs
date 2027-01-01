# heimdall layout

Infer persistent storage fields and the function selectors that access them from EVM **runtime bytecode**. Hex and file inputs work offline. An address uses the configured RPC provider to fetch code. Use `heimdall dump` for storage values.

```sh
heimdall layout 0x60085460a01c61ffff1600
heimdall layout runtime.hex --json
heimdall layout 0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2 --rpc-url "$RPC_URL"
heimdall layout runtime.hex --json -o results -n token
```

The first example shifts the word in slot 8 right by 160 bits and masks the low 16 bits.

```text
SLOT  OFFSET  WIDTH  KIND           ACCESS      SELECTOR
0x8       20      2  scalar         read        ?
```

The default table has one row per field and known selector. `?` means the access has no identified selector. The last command writes `results/token-layout.json`. A 20-byte hex target is parsed as an address. Use a hex file for a runtime of exactly that size.

## JSON output

`variables` is ordered by slot and byte offset. Each entry includes

- `slot`, the full 32-byte root as hex, and `offset` and `width` in bytes counted from the least significant end.
- `kind`, one of `scalar`, `mapping`, `dynamic_array` or `bytes`. Strings share the `bytes` encoding. Nested containers are grouped under their outermost root. Fixed arrays can yield multiple fields.
- `readers` and `writers`, sorted four-byte selectors. `reads` and `writes` are byte offsets of the contributing `SLOAD` and `SSTORE` instructions, including accesses without a selector.

`unresolved` lists instruction offsets where a storage key or jump target was unknown on at least one path. `truncated` indicates that a work, queue or array expansion limit was reached. Both can accompany useful partial results.

## Comparing against declared fields

The default `--view observed` includes every inferred access in `variables`. Use `--view fields` to compare likely declarations with a compiler layout. For example, this runtime reads slot 0 and the ERC-1967 implementation word.

```sh
code=0x5f547f360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc5400
heimdall layout "$code" --view fields
heimdall layout "$code" --view fields --json
```

Slot 0 stays in `variables`. The implementation word appears in `auxiliary` with its original selectors and instruction offsets. The table shows both groups. In JSON, the `slot_roles` array identifies each recognized field by `slot`, `offset` and `width`. Each entry records the `role`, the `evidence` for the decision and whether the field is `likely_auxiliary`. Both views preserve `unresolved` and `truncated`.

Only scalars at offset zero qualify. The fields view separates the [ERC-1967](https://eips.ethereum.org/EIPS/eip-1967) implementation, admin and beacon words (20 or 32 bytes) and the legacy OpenZeppelin rollback flag (1 or 32 bytes).

OpenZeppelin's [reentrancy lock](https://github.com/OpenZeppelin/openzeppelin-contracts/blob/v5.5.0/contracts/utils/ReentrancyGuard.sol) and [namespaced guard](https://github.com/OpenZeppelin/openzeppelin-contracts-upgradeable/blob/v5.4.0/contracts/utils/ReentrancyGuardUpgradeable.sol) share a 32-byte key. The fields view separates it only when every known writer also reads it, at least one writer is known, and analysis completed without truncation. Another observed slot with more than 128 significant bits and a 256-word alignment suggests [ERC-7201](https://eips.ethereum.org/EIPS/eip-7201) storage and keeps the guard in `variables`. A separate writer, such as an initializer, also keeps it there.

This classification is a heuristic. Unresolved paths can hide writers and a namespace annotation can leave runtime bytecode unchanged. Use the observed view when auditing accesses.

## Rust API

```rust
use heimdall_layout::{analyze, StorageKind};

let result = analyze(&[0x60, 0x08, 0x54, 0x00]);
assert_eq!(result.variables[0].kind, StorageKind::Scalar);
let fields = result.fields();
assert_eq!(fields.variables, [&result.variables[0]]);
assert!(fields.auxiliary.is_empty());
```

Use `layout(LayoutArgs)` for asynchronous target loading. For batches, `cargo run --release -p heimdall-layout --example stream` accepts one hex runtime per line and emits one JSON object per line. Append `-- --view fields` to use the same partition in a batch.

## Limits

The analyzer follows reachable control flow and recognizes common Solidity storage patterns. Casts can look like packed fields. Hardcoded slots in assembly can appear alongside declared fields. Unused declarations, opaque jumps, unusual dispatchers and computed keys can leave gaps. A proxy's runtime only describes its own accesses. Analyze the implementation separately. The command does not execute calls, query storage values or include transient storage.
