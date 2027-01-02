//! Cost of `csr_from_pairs` at a netlist-sized input.
#![allow(clippy::unwrap_used)] // A bench may unwrap, like a test.

use craft_kernel::csr_from_pairs;
use divan::Bencher;

const ROWS: usize = 1_000_000;
const PAIRS: u32 = 4_000_000;

fn main() {
    divan::main();
}

/// A fixed pseudo-random pair list: `PAIRS` pairs over `ROWS` rows.
fn pairs() -> Vec<(u32, u32)> {
    let mut s = 0x9E37_79B9_7F4A_7C15_u64;
    (0..PAIRS)
        .map(|i| {
            s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            #[allow(clippy::cast_possible_truncation)]
            let row = ((s >> 33) % ROWS as u64) as u32;
            (row, i)
        })
        .collect()
}

#[divan::bench]
fn build(bencher: Bencher) {
    let pairs = pairs();
    bencher.bench(|| csr_from_pairs(ROWS, &pairs).unwrap());
}
