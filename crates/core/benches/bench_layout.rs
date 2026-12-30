//! Measure layout inference on decoded bytes, excluding file and RPC latency.

use criterion::{BenchmarkId, Criterion, Throughput};
use heimdall_common::utils::strings::decode_hex;
use heimdall_layout::analyze;

fn main() {
    let mut c = Criterion::default().configure_from_args();
    let mut group = c.benchmark_group("heimdall_layout");
    for (name, code) in [
        ("weth9", include_str!("../tests/testdata/vm/weth9.hex")),
        ("complex_nft", include_str!("../tests/testdata/bytecode/complex_nft.hex")),
    ] {
        let bytes = decode_hex(code.trim()).unwrap();
        group.throughput(Throughput::Bytes(bytes.len() as u64));
        group.bench_with_input(BenchmarkId::from_parameter(name), &bytes, |b, code| {
            b.iter(|| analyze(code));
        });
    }
    group.finish();
    c.final_summary();
}
