//! A number in the text must not make the reader allocate by it. A counting allocator
//! records the largest single allocation of a read.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use craft_alloc_probe::Counting;
use craft_bit::text::parse;
use craft_db::Db;

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// The largest single allocation of `parse(text)`, and whether it read.
fn largest(text: &str) -> (usize, bool) {
    let mut db = Db::new();
    let mut t = db.begin();
    ALLOC.reset();
    let ok = parse(text, "t", &mut t).is_ok();
    (ALLOC.largest(), ok)
}

/// One test function, so that no other thread allocates while a read is measured.
#[test]
fn huge_numbers_no_allocation() {
    const KIB: usize = 1 << 10;
    let module = |body: &str| format!("sc.bit 1\nmodule \"m\" {{\n{body}}}\n");
    // A text of a few hundred bytes with the largest numbers of every field.
    let cases = [
        module("  %1 = input \"a\" 4294967295\n"),
        module("  %1 = fixed lib 4294967295 \"f\" (65535 %0) -> (65534)\n"),
        module("  output \"y\" 4294967295 %4294967295\n"),
        module("  %1 = and %4294967295, ~%4294967295\n"),
        module("  %1 = dff \"q\" clk %0 d %4294967295 en ~%4294967294\n"),
        module("  inst \"m\" \"u\" (%4294967295)\n"),
        module("  %1 = full_adder lib 4294967295 (%0, %0, %0)\n"),
        module("  tri \"t\" 4294967295 en %0 data %0 lib 4294967295\n"),
        "sc.bit 1\ndp_region #4294967295 \"r\"\nmodule \"m\" {\n  %1 = input \"a\" 0 #4294967295\n}\n"
            .to_owned(),
        // Out-of-range numbers are refused.
        module("  %1 = input \"a\" 4294967296\n"),
        module("  %4294967295 = input \"a\" 0\n"),
        module("  fixed lib 0 \"f\" (4294967295 %0) -> ()\n"),
    ];
    for text in &cases {
        let (max, _) = largest(text);
        assert!(max < 64 * KIB, "largest allocation {max} for {text}");
    }
    // A number is stored as it is: it reads when the rows exist, and nothing sizes by it.
    let (max, ok) = largest(&module("  %1 = input \"a\" 4294967295\n"));
    assert!(ok);
    assert!(max < 64 * KIB, "largest allocation {max}");
    let (_, ok) = largest(&module("  output \"y\" 0 %4294967295\n"));
    assert!(!ok);
}
