#![no_main]

libfuzzer_sys::fuzz_target!(|d: &[u8]| sc_rcx_rules::fuzz::rules(d));
