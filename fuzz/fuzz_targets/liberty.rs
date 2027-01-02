#![no_main]

libfuzzer_sys::fuzz_target!(|d: &[u8]| craft_liberty::fuzz::liberty(d));
