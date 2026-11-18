#![no_main]

libfuzzer_sys::fuzz_target!(|d: &[u8]| sc_liberty::fuzz::liberty(d));
