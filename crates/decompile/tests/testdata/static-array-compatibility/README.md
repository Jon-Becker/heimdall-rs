# Resolved signature compatibility fixtures

Compiled with solc `0.8.30+commit.73712a01`, optimizer enabled with 200 runs,
Cancun, and CBOR metadata disabled. The 801-byte deployed runtime has SHA-256
`02d59237e4cadfb55067c202f6a9b7a0cfb876e76cecda802b4ee462041f59cf`.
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
| `bothWords(uint256[2])` | 0, 1 | Two observed words belong to one static-array parameter. |
| `followingScalar(uint256[2],uint256)` | 0, 2 | The scalar follows both words of the array. |
| `leadingScalar(uint256,uint256[2])` | 0, 2 | An array's unused first element may leave a gap between observed words. |
| `lastNested(uint256[2][2])` | 3 | Nested static arrays occupy four head words even when only the last is read. |
| `bytesLength(bytes)` | 0 plus its tail | A proven byte-length tail still matches `bytes`. |
| `arrayLength(uint256[])` | 0 plus its tail | A proven word-length tail still matches a dynamic word array. |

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
