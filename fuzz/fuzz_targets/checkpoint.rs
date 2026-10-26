#![no_main]

use sc_alloc_probe::Counting;

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// No input may make the reader request this much in one allocation.
const LIMIT: usize = 1 << 20;

libfuzzer_sys::fuzz_target!(|d: &[u8]| {
    ALLOC.reset();
    sc_db::fuzz::checkpoint(d);
    let largest = ALLOC.largest();
    assert!(largest < LIMIT, "one allocation of {largest} bytes");
});
