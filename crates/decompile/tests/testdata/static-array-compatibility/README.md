# Resolved signature compatibility fixtures

Compiled with solc `0.8.30+commit.73712a01`, optimizer enabled with 200 runs,
Cancun, and CBOR metadata disabled. The 1735-byte deployed runtime has SHA-256
`7080e5185dcaea44d326bbe005dae72f0edfce044976ea9621c90df0b9705cd2`.
The compiler ABI supplies known signatures to the local selector cache; these tests
need no RPC or signature service. Resolution remains enabled to exercise matching
and output construction. A test-only serializer seeds the binary format expected
by `ResolvedFunction` because its current custom JSON serialization does not round
trip through the binary cache. Testing that independent serialization issue is
outside this fixture's scope.

| Function | Observed head slots | Compatibility requirement |
| --- | --- | --- |
| `f(uint256[2])` | 0 | An unused array element does not invalidate its known signature. |
| `firstAddress(address[2])` | 0 | The observed address mask applies to the array element. |
| `firstBool(bool[2])` | 0 | Boolean cleanup uses `ISZERO` rather than a narrowing mask. |
| `firstSigned(int8[2])` | 0 | `SIGNEXTEND` permits the signed element's one-byte type without excluding wider input types. |
| `cast(int256)` | 0 | A narrowing cast in the body does not narrow the function's input type. |
| `unalignedWord()` | No ABI head; reads byte offset 5 | A raw calldata read neither invents an argument nor becomes a constant from zero-filled execution calldata. |
| `firstFunction(function[2])` | 0 | An external function pointer occupies the same ABI word as `bytes24`. |
| `bothWords(uint256[2])` | 0, 1 | Two observed words belong to one static-array parameter. |
| `followingScalar(uint256[2],uint256)` | 0, 2 | The scalar follows both words of the array. |
| `leadingScalar(uint256,uint256[2])` | 0, 2 | An array's unused first element may leave a gap between observed words. |
| `lastNested(uint256[2][2])` | 3 | Nested static arrays occupy four head words even when only the last is read. |
| `bytesLength(bytes)` | 0 plus its tail | A proven byte-length tail still matches `bytes`. |
| `arrayLength(uint256[])` | 0 plus its tail | A proven word-length tail still matches a dynamic word array. |
| `tupleComponents((uint256,address))` | 0, 1 | ABI `tuple` metadata resolves through canonical component types and body references use component paths. |
| `lastTuple((uint256,address)[2][3])` | 11 | Both static tuple-array dimensions survive matching, ABI emission, and body normalization. |
| `dynamicTuple((uint256,bytes))` | 0 plus its tail | A dynamic tuple consumes one top-level offset rather than inline component words. |
| `tupleArrayLength((uint256,address)[2][])` | 0 plus its tail | A dynamic array of static tuple arrays preserves both array dimensions. |
| `nestedTupleArrayLength((uint256,bytes)[][])` | 0 plus its tail | A dynamic array of dynamic tuple arrays preserves nested dimensions and component metadata. |

To regenerate with native solc 0.8.30, run from this directory:

```sh
solc --base-path . --standard-json < input.json > /tmp/static-array-output.json
python3 - <<'PY'
import json
from pathlib import Path

output = json.loads(Path('/tmp/static-array-output.json').read_text())
assert not any(e['severity'] == 'error' for e in output.get('errors', []))
contract = output['contracts']['StaticArrayCompatibility.sol']['StaticArrayCompatibility']
Path('StaticArrayCompatibility.hex').write_text(contract['evm']['deployedBytecode']['object'] + '\n')
Path('StaticArrayCompatibility.abi.json').write_text(
    '[\n' + ',\n'.join('  ' + json.dumps(entry, separators=(',', ':')) for entry in contract['abi']) + '\n]\n'
)
PY
```
