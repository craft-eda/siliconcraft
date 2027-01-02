//! Interning in an open transaction must not copy a chunk of the name store per name. A
//! counting allocator checks the bytes requested, which is deterministic. The bench
//! `txn_intern` times the same fill.

use craft_alloc_probe::Counting;
use craft_db::db::Db;

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// Adds `n` modules with distinct names in one transaction.
fn fill(n: usize) {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..n {
        t.add_module(&format!("m{i}"));
    }
    drop(t);
}

/// One test function, so that no other thread allocates while a fill is measured.
#[test]
fn interning_does_not_copy_a_chunk_per_name() {
    const N: usize = 5_000;
    fill(10); // warm up
    ALLOC.reset();
    fill(N);
    let total = ALLOC.total();
    // A chunk copy per name would request about N * N / 2 * 16 bytes (200 MB). Linear work
    // stays below a few MiB.
    assert!(total < 16 << 20, "{total} bytes requested for {N} names");
}
