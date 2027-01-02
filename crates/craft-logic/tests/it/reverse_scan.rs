//! The reverse level of a node is one above the highest reverse level of its readers. A node that
//! many gates read must not be scanned again for each splice that changes one reader: the update
//! costs the edit, not the fan-out (`Aux::reverse_scan_work` counts the reader entries read).

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use super::build::Mod;
use craft_logic::prelude::*;
use craft_logic::{Faults, LocalLit};

const READERS: u32 = 1500;
const EDITS: u32 = 200;

/// `big = a & b` read by `READERS` gates `g_k = big & x_k`, each read by `h_k = g_k & y_k` that
/// drives an output; the gates `n_k = big & z_k` are the replacements, read by nothing yet. The
/// second pair is a tall reader of `big` (a chain of four gates): when it goes, the highest
/// reverse level among the readers of `big` falls.
fn module() -> (Mod, Vec<(LocalLit, LocalLit)>) {
    let mut m = Mod::new(2 + 3 * READERS + 5);
    let big = m.and(m.input(0), m.input(1));
    let mut pairs = Vec::new();
    let t = 2 + 3 * READERS;
    let mut tail = m.and(big, m.input(t));
    for j in 1..4 {
        tail = m.and(tail, m.input(t + j));
    }
    m.add_output(tail);
    let first = m.and(big, m.input(t + 4));
    let tall_pair = (tail, first);
    for k in 0..READERS {
        let x = m.input(2 + k);
        let y = m.input(2 + READERS + k);
        let z = m.input(2 + 2 * READERS + k);
        let g = m.and(big, x);
        let h = m.and(g, y);
        m.add_output(h);
        let n = m.and(big, z);
        pairs.push((h, n));
    }
    // the first edit counts the readers of `big`, the second takes the tall one away
    pairs.insert(1, tall_pair);
    (m, pairs)
}

/// Replaces `EDITS` output drivers by the gates over `big`, with the reverse levels kept, and
/// returns the reader entries read to update them and the reverse levels of every gate.
fn run(f: Faults) -> (u64, Vec<u32>) {
    let (m, pairs) = module();
    let (mut net, _) = craft_logic::BitNet::open_scratch_with(
        Box::new((*m.ir).clone()),
        m.m,
        &craft_bit::flat::Serial,
        f,
    )
    .unwrap();
    net.start_reverse_levels();
    let start = net.aux().reverse_scan_work();
    for &(h, n) in pairs.iter().take(EDITS as usize) {
        net.replace(h.node(), n, true);
    }
    let work = net.aux().reverse_scan_work() - start;
    let r = (0..net.num_ids())
        .map(|i| net.aux().reverse_level(i))
        .collect();
    (work, r)
}

#[test]
fn a_splice_next_to_a_node_with_many_readers_does_not_scan_its_readers() {
    let (work, _) = run(Faults::default());
    // one scan to start the count of the big node, then work in proportion to the edits
    assert!(
        work <= u64::from(READERS) * 3 + u64::from(EDITS) * 50,
        "{work} reader entries read for {EDITS} edits next to a node with {READERS} readers"
    );
}

#[test]
fn the_counted_maximum_gives_the_reverse_levels_of_the_scan() {
    let (_, cached) = run(Faults::default());
    let (work, scanned) = run(Faults {
        reader_max_scanned: true,
        ..Faults::default()
    });
    assert!(
        work >= u64::from(READERS) * u64::from(EDITS) / 2,
        "the reference must scan: {work}"
    );
    assert_eq!(cached, scanned);
}

/// The counted maximum of a reader that was removed is stale: the debug check of the count
/// stops it, and without that check the reverse levels differ.
#[test]
fn a_maximum_that_forgets_a_removed_reader_is_caught() {
    let (_, cached) = run(Faults::default());
    let stale = std::panic::catch_unwind(|| {
        run(Faults {
            reader_max_keeps_removed: true,
            ..Faults::default()
        })
    });
    match stale {
        Err(_) => {}
        Ok((_, levels)) => assert_ne!(cached, levels),
    }
}

/// An XOR row that read a node `old` reads `big` after `old` is replaced by it (the row is
/// rewired in place, `replace_in_other`): the counted maximum of `big` follows the row, which is
/// taller than every other reader.
#[test]
fn an_xor_row_that_takes_a_node_with_many_readers_is_counted() {
    let run = |f: Faults| {
        let mut m = Mod::new(2 + 3 * READERS + 12);
        let big = m.and(m.input(0), m.input(1));
        let base = 2 + 3 * READERS;
        let mut news = Vec::new();
        for k in 0..READERS {
            let g = m.and(big, m.input(2 + k));
            let h = m.and(g, m.input(2 + READERS + k));
            m.add_output(h);
            news.push((h, m.and(big, m.input(2 + 2 * READERS + k))));
        }
        let old = m.and(m.input(base), m.input(base + 1));
        let x = m.xor(old, m.input(base + 2));
        let mut top = x;
        for j in 0..4 {
            top = m.and(top, m.input(base + 3 + j));
        }
        m.add_output(top);
        m.add_output(old);
        let (mut net, _) = craft_logic::BitNet::open_scratch_with(
            Box::new((*m.ir).clone()),
            m.m,
            &craft_bit::flat::Serial,
            f,
        )
        .unwrap();
        net.start_reverse_levels();
        // warm the count of `big`, take the tall XOR row to it, then ask `big` again
        net.replace(news[0].0.node(), news[0].1, true);
        net.replace(old.node(), big, true);
        net.replace(news[1].0.node(), news[1].1, true);
        (0..net.num_ids())
            .map(|i| net.aux().reverse_level(i))
            .collect::<Vec<_>>()
    };
    let counted = run(Faults::default());
    let scanned = run(Faults {
        reader_max_scanned: true,
        ..Faults::default()
    });
    assert_eq!(counted, scanned);
}
