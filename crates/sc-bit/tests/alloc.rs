//! A header must not make the reader allocate by its counts. A counting allocator records the
//! largest single allocation of a read.

use sc_alloc_probe::Counting;
use sc_bit::aiger::read;

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// The largest single allocation of `read(data)`.
fn largest(data: &[u8]) -> (usize, bool) {
    ALLOC.reset();
    let ok = read(data, "t").is_ok();
    (ALLOC.largest(), ok)
}

/// One test function, so that no other thread allocates while a read is measured.
#[test]
fn huge_max_var_no_allocation() {
    const MIB: usize = 1 << 20;
    // The largest M the reader accepts, with nothing defined.
    let (max, ok) = largest(b"aag 2147483647 0 0 0 0\n");
    assert!(ok);
    assert!(max < MIB, "largest allocation {max}");
    let a = read(b"aag 2147483647 0 0 0 0\n", "t").unwrap();
    assert_eq!(a.max_var, 2_147_483_647);
    assert!(a.inputs.is_empty() && a.latches.is_empty());
    assert!(a.outputs.is_empty() && a.ands.is_empty());
    // Huge counts in a tiny file, ASCII and binary: refused, without a large allocation.
    for data in [
        &b"aag 2147483647 2147483647 0 0 0\n"[..],
        b"aag 2147483647 0 2147483647 2147483647 0\n",
        b"aig 2147483647 2147483647 0 0 0\n",
        b"aig 2147483647 0 0 0 2147483647\n",
        b"aag 0 0 0 0 0 0 0 4294967295 0\n",
    ] {
        let (max, ok) = largest(data);
        assert!(!ok);
        assert!(max < MIB, "largest allocation {max} for {data:?}");
    }
}
