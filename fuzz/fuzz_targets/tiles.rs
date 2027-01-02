#![no_main]

use craft_alloc_probe::Counting;
use sc_tiles::{Limits, decode, decode_raw};

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// No input may make a decoder request this much in one allocation.
const LIMIT: usize = 1 << 20;

const TIGHT: Limits = Limits {
    max_decompressed: 1 << 16,
    max_features: 1 << 10,
};

libfuzzer_sys::fuzz_target!(|d: &[u8]| {
    ALLOC.reset();
    let _ = decode(d, &TIGHT);
    let _ = decode_raw(d, &TIGHT);
    let largest = ALLOC.largest();
    assert!(largest < LIMIT, "one allocation of {largest} bytes");
});
