#![no_main]

libfuzzer_sys::fuzz_target!(|d: &[u8]| sc_bookshelf::fuzz::bookshelf(d));
