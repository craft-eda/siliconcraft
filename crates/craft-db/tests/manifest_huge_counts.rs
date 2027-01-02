//! A manifest with a hostile count must fail with `Malformed` and must not request memory by
//! that count. The largest single allocation is the deterministic stand-in for "decoding
//! stays fast": a decode that sized a vector by the count would ask for gigabytes.

use craft_alloc_probe::Counting;
use craft_db::checkpoint::{CHUNK_ROWS, CheckpointError, ElemKind, Manifest};

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// No decode of a hostile manifest may request more than this in one allocation.
const LIMIT: usize = 1 << 20;

/// Manifest prefix up to and including the section count: hash, empty tool version, the
/// fifteen high-water marks, chunk size, facts.
fn prefix(count: u32) -> Vec<u8> {
    let mut b = vec![0u8; 32];
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&[0u8; 15 * 4]);
    b.extend_from_slice(&CHUNK_ROWS.to_le_bytes());
    b.extend_from_slice(&0u64.to_le_bytes());
    b.extend_from_slice(&count.to_le_bytes());
    b
}

fn malformed(r: &Result<Manifest, CheckpointError>) {
    assert!(matches!(r, Err(CheckpointError::Malformed { .. })), "{r:?}");
}

/// One test function, so that no other thread allocates while a decode is measured.
#[test]
fn huge_counts_are_rejected_without_large_allocations() {
    // Section count u32::MAX.
    let a = prefix(u32::MAX);
    // One section with rows = u64::MAX.
    let mut b = prefix(1);
    b.extend_from_slice(&1u16.to_le_bytes());
    b.push(b'a');
    b.push(ElemKind::U8 as u8);
    b.extend_from_slice(&u64::MAX.to_le_bytes());
    b.extend_from_slice(&64u64.to_le_bytes());
    // Name length 65535 with 3 bytes left.
    let mut c = vec![0u8; 32];
    c.extend_from_slice(&u16::MAX.to_le_bytes());
    c.extend_from_slice(&[b'a'; 3]);

    for (what, bytes) in [("section count", a), ("rows", b), ("name length", c)] {
        ALLOC.reset();
        let r = Manifest::decode(&bytes);
        let largest = ALLOC.largest();
        malformed(&r);
        assert!(largest < LIMIT, "{what}: one allocation of {largest} bytes");
    }
}
