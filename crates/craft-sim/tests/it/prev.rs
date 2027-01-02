//! The `prev` node: the value of a node in the cycle before, with the last cycle of the block
//! before as the carry.

use craft_sim::{Builder, Counts, Edge, Graph, Id, Spec, Values};

use crate::common::Rng;

/// The nodes of the test: the input `x`, `prev(x)`, the toggle `x ^ prev(x)`, the rise
/// `x & !prev(x)` and `prev(!x)`.
struct Net {
    g: Graph,
    x: Id,
    p: Id,
    toggle: Id,
    rise: Id,
    pn: Id,
}

fn by_builder() -> Net {
    let mut b = Builder::new();
    let x = b.input().unwrap();
    let ex = Edge::new(x, false);
    let p = b.prev(ex).unwrap();
    let toggle = b.xor(ex, Edge::new(p, false)).unwrap();
    let rise = b.and(ex, Edge::new(p, true)).unwrap();
    let pn = b.prev(Edge::new(x, true)).unwrap();
    let g = b.build();
    Net {
        g,
        x,
        p,
        toggle,
        rise,
        pn,
    }
}

/// The same nodes placed by level: the input, then the three nodes on level 1, then the two on
/// level 2.
fn by_placement() -> Net {
    let e = |s: usize, inv: bool| Edge::new(Id::of_slot(s), inv);
    let spec = |s: usize| match s {
        0 => Spec::Input,
        1 => Spec::Prev(e(0, false)),
        2 => Spec::Prev(e(0, true)),
        3 => Spec::Xor(e(0, false), e(1, false)),
        _ => Spec::And(e(0, false), e(1, true)),
    };
    let g = Graph::placed(&[1, 2, 2], spec).unwrap();
    Net {
        g,
        x: Id::of_slot(0),
        p: Id::of_slot(1),
        pn: Id::of_slot(2),
        toggle: Id::of_slot(3),
        rise: Id::of_slot(4),
    }
}

fn stream(rng: &mut Rng, len: usize) -> Vec<bool> {
    let mut bits = Vec::new();
    let mut cur = rng.below(2) == 0;
    while bits.len() < len {
        for _ in 0..=rng.below(4) {
            bits.push(cur);
        }
        cur = !cur;
    }
    bits.truncate(len);
    bits
}

/// Runs the stream in blocks of `block` cycles and returns the counts of the five nodes.
fn run(net: &Net, bits: &[bool], w: usize, block: usize) -> Vec<craft_sim::RowCount> {
    let mut v = Values::new(&net.g, w).unwrap();
    let mut counts = Counts::new(net.g.len());
    for chunk in bits.chunks(block) {
        let row = v.row_mut(net.g.slot(net.x));
        row.fill(u64::MAX); // lanes above the block hold garbage on purpose
        for (i, &b) in chunk.iter().enumerate() {
            if b {
                row[i / 64] |= 1 << (i % 64);
            } else {
                row[i / 64] &= !(1 << (i % 64));
            }
        }
        net.g.evaluate(&mut v);
        counts.add(&v, chunk.len());
        v.finish_block(chunk.len());
    }
    [net.x, net.p, net.toggle, net.rise, net.pn]
        .iter()
        .map(|&id| counts.row(net.g.slot(id)))
        .collect()
}

/// What a scalar loop over the cycles counts for the same nodes.
fn scalar(bits: &[bool]) -> [u64; 5] {
    let prev = |l: usize| if l == 0 { bits[0] } else { bits[l - 1] };
    let n = bits.len();
    [
        (0..n).filter(|&l| bits[l]).count() as u64,
        (0..n).filter(|&l| prev(l)).count() as u64,
        (0..n).filter(|&l| bits[l] != prev(l)).count() as u64,
        (0..n).filter(|&l| bits[l] && !prev(l)).count() as u64,
        (0..n).filter(|&l| !prev(l)).count() as u64,
    ]
}

fn check(net: &Net, bits: &[bool], w: usize, block: usize) {
    let c = run(net, bits, w, block);
    let want = scalar(bits);
    let got: Vec<u64> = c.iter().map(|r| r.ones).collect();
    assert_eq!(got, want, "len {} w {w} block {block}", bits.len());
    // The toggles of `x` are the ones of `x ^ prev(x)`.
    assert_eq!(c[0].toggles, want[2]);
}

#[test]
fn prev_is_the_value_of_the_cycle_before_for_any_split_into_blocks() {
    let mut rng = Rng(11);
    for len in [2usize, 63, 64, 65, 128, 129, 400] {
        let bits = stream(&mut rng, len);
        for net in [by_builder(), by_placement()] {
            for (w, block) in [(1, 64), (1, 1), (1, 37), (3, 100), (16, 1024), (16, 70)] {
                check(&net, &bits, w, block);
            }
        }
    }
}

#[test]
fn the_cycle_before_a_block_boundary_is_the_last_cycle_of_the_block_before() {
    // 64 zeros then 64 ones: the rise is at the first lane of the second block of one word, and
    // `prev` of that lane is the last lane of the first block.
    let bits: Vec<bool> = (0..128).map(|i| i >= 64).collect();
    for net in [by_builder(), by_placement()] {
        let c = run(&net, &bits, 1, 64);
        assert_eq!(c[3].ones, 1, "one rise");
        assert_eq!(c[2].ones, 1, "one toggle");
        // And inside a word of a short block.
        let c = run(&net, &bits, 1, 32);
        assert_eq!((c[3].ones, c[2].ones), (1, 1));
    }
}

#[test]
fn the_first_cycle_reads_its_own_value_so_it_is_no_toggle_and_no_rise() {
    for net in [by_builder(), by_placement()] {
        let c = run(&net, &[true, true, false, true], 1, 64);
        assert_eq!(c[2].ones, 2, "toggles at lanes 2 and 3 only");
        assert_eq!(c[3].ones, 1, "the rise at lane 3, none at lane 0");
        let c = run(&net, &[true], 1, 64);
        assert_eq!((c[2].ones, c[3].ones), (0, 0));
    }
}

#[test]
fn the_values_are_the_same_at_one_and_eight_threads() {
    let mut rng = Rng(5);
    let bits = stream(&mut rng, 900);
    let net = by_placement();
    let a = craft_kernel::run_at(1, || run(&net, &bits, 4, 200));
    let b = craft_kernel::run_at(8, || run(&net, &bits, 4, 200));
    assert_eq!(a, b);
}
