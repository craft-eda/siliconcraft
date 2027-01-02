//! `reconv_cut` is generic over [`FaninView`]: over the session (`BitNet`) and over the
//! read-only `BitView` of a Bit IR it gives the same cut on an AND-only module, and the view
//! expands an XOR node, which the session treats as a leaf.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::DpRegionId;
use craft_logic::cut::reconv_cut;
use craft_logic::prelude::*;
use craft_logic::{BitNet, BitView};

/// A module of 8 inputs and 40 ANDs over earlier literals, picked by a fixed generator, so
/// that the cones reconverge. Returns the roots (the AND nodes).
fn sample() -> (BitIr, BModuleId, Vec<u32>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut pool: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut roots = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut state = 0x2545_f491_u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    while roots.len() < 40 {
        let a = pool[next() as usize % pool.len()];
        let b = pool[next() as usize % pool.len()];
        let (a, b) = (
            if next() & 1 == 1 { a.not() } else { a },
            if next() & 1 == 1 { b.not() } else { b },
        );
        // distinct operand nodes and a new pair, so that the open of the session merges nothing
        let key = (
            a.node().raw().min(b.node().raw()),
            a.node().raw().max(b.node().raw()),
        );
        if a.node() == b.node() || !seen.insert(key) {
            continue;
        }
        let g = ir.and(m, a, b, None).unwrap();
        if g.node().raw() != 0 && !pool.iter().any(|p| p.node() == g.node()) {
            roots.push(g.node().raw());
            pool.push(g);
        }
    }
    ir.add_output(m, "o", 0, *pool.last().unwrap()).unwrap();
    (ir, m, roots)
}

#[test]
fn the_view_gives_the_cut_of_the_session() {
    let (mut ir, m, roots) = sample();
    let mut want: Vec<(u32, usize, Option<Vec<u32>>)> = Vec::new();
    let level: Vec<u32>;
    {
        let (net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
        level = (0..net.num_ids()).map(|n| net.level(n)).collect();
        for &r in &roots {
            for size in [3, 6, 10] {
                want.push((r, size, reconv_cut(&net, r, size, usize::MAX / 2)));
            }
        }
    }
    let view = BitView::new(&ir, |n| level[n as usize]);
    let mut nontrivial = 0;
    for (r, size, expect) in want {
        let got = reconv_cut(&view, r, size, usize::MAX / 2);
        assert_eq!(got, expect, "cut of node {r} at size {size}");
        nontrivial += usize::from(got.is_some_and(|l| l.len() > 2));
    }
    assert!(nontrivial > 20, "the sample has cuts past the fanins");
}

#[test]
fn the_view_expands_an_xor_node() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let x = ir.xor(m, a, b, None).unwrap();
    let g = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "o", 0, g).unwrap();
    let view = BitView::new(&ir, |_| 0);
    let mut leaves = reconv_cut(&view, g.node().raw(), 8, 100).unwrap();
    leaves.sort_unstable();
    let mut want = vec![a.node().raw(), b.node().raw(), c.node().raw()];
    want.sort_unstable();
    assert_eq!(leaves, want, "the cut goes through the XOR to its operands");
    assert!(
        reconv_cut(&view, a.node().raw(), 8, 100).is_none(),
        "an input is not a root"
    );
}

#[test]
fn the_view_stops_at_a_datapath_region() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let r = ir.and(m, a, b, Some(DpRegionId::new(0))).unwrap();
    let h = ir.and(m, r, c, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    let view = BitView::new(&ir, |_| 0);
    let mut leaves = reconv_cut(&view, h.node().raw(), 8, 100).unwrap();
    leaves.sort_unstable();
    let mut want = vec![r.node().raw(), c.node().raw()];
    want.sort_unstable();
    assert_eq!(leaves, want, "the region node is a leaf of the cut");
    assert!(
        reconv_cut(&view, r.node().raw(), 8, 100).is_none(),
        "a region node is not a root"
    );
}
