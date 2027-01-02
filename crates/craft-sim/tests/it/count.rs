//! Ones and toggles, and the carry of the last lane across blocks.

use craft_sim::{Builder, Counts, Values};

use crate::common::Rng;

/// A graph of one input, so that a row is a stream of cycles.
fn one_row(w: usize) -> (craft_sim::Graph, Values) {
    let mut b = Builder::new();
    b.input().unwrap();
    let g = b.build();
    let v = Values::new(&g, w).unwrap();
    (g, v)
}

/// The counts of a whole stream of cycles, cycle after cycle.
fn naive(bits: &[bool]) -> (u64, u64) {
    let ones = bits.iter().filter(|&&b| b).count() as u64;
    let toggles = bits.windows(2).filter(|p| p[0] != p[1]).count() as u64;
    (ones, toggles)
}

/// Feeds the stream in blocks of `block` cycles into a row of `w` words.
fn blocks(bits: &[bool], w: usize, block: usize) -> craft_sim::RowCount {
    assert!(block <= w * 64);
    let (_, mut v) = one_row(w);
    let mut counts = Counts::new(1);
    for chunk in bits.chunks(block) {
        let row = v.row_mut(0);
        row.fill(u64::MAX); // lanes above `valid` hold garbage on purpose
        for (i, &b) in chunk.iter().enumerate() {
            if b {
                row[i / 64] |= 1 << (i % 64);
            } else {
                row[i / 64] &= !(1 << (i % 64));
            }
        }
        counts.add(&v, chunk.len());
    }
    counts.row(0)
}

#[test]
fn a_toggle_between_the_last_cycle_of_a_block_and_the_first_of_the_next_is_counted() {
    // 64 zeros then 64 ones: one toggle, exactly at the boundary of two one-word blocks.
    let bits: Vec<bool> = (0..128).map(|i| i >= 64).collect();
    let c = blocks(&bits, 1, 64);
    assert_eq!((c.ones, c.toggles), (64, 1));
    // The same with the boundary inside a word of a short block.
    let c = blocks(&bits, 1, 32);
    assert_eq!((c.ones, c.toggles), (64, 1));
}

#[test]
fn the_first_cycle_has_no_cycle_before_it() {
    let c = blocks(&[true, true, false], 1, 64);
    assert_eq!((c.ones, c.toggles), (2, 1));
    let c = blocks(&[true], 1, 64);
    assert_eq!((c.ones, c.toggles), (1, 0));
}

#[test]
fn any_split_into_blocks_counts_like_the_whole_stream() {
    let mut rng = Rng(77);
    for len in [1usize, 2, 63, 64, 65, 127, 128, 129, 500, 1000] {
        // A stream with runs, so that toggles are not about half the cycles.
        let mut bits = Vec::new();
        let mut cur = rng.below(2) == 0;
        while bits.len() < len {
            for _ in 0..=rng.below(5) {
                bits.push(cur);
            }
            cur = !cur;
        }
        bits.truncate(len);
        let want = naive(&bits);
        for (w, block) in [
            (1, 64),
            (1, 1),
            (1, 37),
            (4, 256),
            (4, 100),
            (8, 512),
            (16, 1024),
            (16, 65),
        ] {
            let c = blocks(&bits, w, block);
            assert_eq!((c.ones, c.toggles), want, "len {len} w {w} block {block}");
        }
    }
}

#[test]
fn rows_are_counted_apart_and_a_block_of_no_lanes_changes_nothing() {
    let mut b = Builder::new();
    b.input().unwrap();
    b.input().unwrap();
    let g = b.build();
    let mut v = Values::new(&g, 2).unwrap();
    v.row_mut(0).copy_from_slice(&[0b0110, 0]);
    v.row_mut(1).copy_from_slice(&[u64::MAX, u64::MAX]);
    let mut c = Counts::new(2);
    c.add(&v, 0);
    assert_eq!((c.row(0).ones, c.row(0).toggles), (0, 0));
    c.add(&v, 128);
    assert_eq!((c.row(0).ones, c.row(0).toggles), (2, 2));
    assert_eq!((c.row(1).ones, c.row(1).toggles), (128, 0));
    assert_eq!(c.len(), 2);
}

#[test]
fn a_toggle_at_a_word_edge_inside_a_block_is_counted() {
    // Bit 63 of word 0 differs from bit 0 of word 1.
    let (_, mut v) = one_row(2);
    v.row_mut(0).copy_from_slice(&[1u64 << 63, 0]);
    let mut c = Counts::new(1);
    c.add(&v, 128);
    // 0..62 zero, 63 one, 64.. zero: two toggles.
    assert_eq!((c.row(0).ones, c.row(0).toggles), (1, 2));
}
