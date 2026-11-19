#![no_main]

libfuzzer_sys::fuzz_target!(|d: &[u8]| sc_wave::fuzz::vcd(d));
