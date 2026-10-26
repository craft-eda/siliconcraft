#![no_main]

// Until the reader exists, the target only links the crate.
use sc_bit as _;

libfuzzer_sys::fuzz_target!(|_d: &[u8]| {});
