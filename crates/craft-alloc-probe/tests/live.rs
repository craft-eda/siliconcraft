//! `Live` counts the bytes that are alive between `start` and `stop`.

use craft_alloc_probe::Live;

#[global_allocator]
static A: Live = Live::new();

#[test]
fn live_bytes_follow_allocations_and_frees() {
    A.start();
    let before = A.live();
    let v: Vec<u8> = vec![7; 1 << 20];
    let held = A.live() - before;
    assert!(
        (1 << 20..(1 << 20) + 4096).contains(&held),
        "a 1 MiB vector holds {held} bytes"
    );
    assert!(A.peak() >= held);
    drop(v);
    let after = A.live() - before;
    assert!(after < 4096, "freed, {after} bytes left");
    A.stop();
    // Stopped: a further allocation is not counted.
    let w: Vec<u8> = vec![1; 1 << 20];
    assert!(A.live() - before < 4096);
    drop(w);
}

#[test]
fn growth_by_realloc_counts_the_difference() {
    A.start();
    let before = A.live();
    let mut v: Vec<u8> = vec![0; 1024];
    v.reserve_exact(1 << 20);
    let held = A.live() - before;
    assert!(held >= 1 << 20, "{held}");
    assert!(held < (1 << 20) + 4096 + 1024, "{held}");
    drop(v);
    A.stop();
}
