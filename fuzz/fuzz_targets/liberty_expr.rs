#![no_main]

libfuzzer_sys::fuzz_target!(|d: &[u8]| sc_io::fuzz::liberty_expr(d));
