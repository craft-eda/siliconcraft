//! `decoders::dense_gates` against the public cost functions `plain_cost` and `split_cost` over
//! the explicit list of positions.

use craft_word::decoders::{best_split, dense_gates, plain_cost, split_cost};

/// The gates of the cheapest form of the explicit positions `0..n` of `l` bits, by the public
/// cost functions.
fn explicit(l: u32, n: u64) -> u64 {
    let list: Vec<u64> = (0..n).collect();
    let split = best_split(l, &list);
    if split.is_empty() {
        plain_cost(l, n)
    } else {
        split_cost(&split, &list)
    }
}

#[test]
fn dense_gates_equals_the_split_cost_of_the_explicit_list() {
    // Every n of every width up to 8 bits: the explicit list is at most 256 positions, so the
    // test runs in seconds in a debug build.
    for l in 1..=8u32 {
        let lo = if l == 1 { 2 } else { (1u64 << (l - 1)) + 1 };
        for n in lo..=(1u64 << l) {
            assert_eq!(dense_gates(n), explicit(l, n), "l = {l}, n = {n}");
        }
    }
}

#[test]
fn dense_gates_equals_the_explicit_list_on_samples_of_wider_ranges() {
    for l in 9..=12u32 {
        let top = 1u64 << l;
        for n in [(top >> 1) + 1, (top >> 1) + 2, top - top / 3, top - 1, top] {
            assert_eq!(dense_gates(n), explicit(l, n), "l = {l}, n = {n}");
        }
    }
}

#[test]
fn dense_gates_pinned_values() {
    for (n, gates) in [(3, 3), (4, 4), (8, 12), (17, 31), (18, 32), (32, 52)] {
        assert_eq!(dense_gates(n), gates, "n = {n}");
    }
}

#[test]
fn a_range_of_one_position_costs_nothing() {
    assert_eq!(dense_gates(0), 0);
    assert_eq!(dense_gates(1), 0);
}
