//! Pair records, groups and the small-cut slot of multi-output matching: full and half adders in
//! several AIG shapes, the cuts that the ranking drops, the overlap rule and the thread count.

#![allow(
    clippy::unwrap_used,
    clippy::assert_is_empty,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c are circuit nodes"
)]

use std::collections::BTreeSet;

use craft_bit::{BModuleId, BitIr, Lit};
use sc_synth::map::multi::{PairRecords, find, groups, select};
use sc_synth::map::{enumerate_priced_nodes, enumerate_slot_nodes};
use sc_synth::{MapOpts, map_design};

use super::map::{libs, match_lib, new_db};

fn inputs(n: u32) -> (BitIr, BModuleId, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ins = (0..n).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    (ir, m, ins)
}

/// The majority of `a`, `b`, `c` as `ab | c(a ^ b)`.
fn maj_xor_shape(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit, c: Lit) -> Lit {
    let ab = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, a, b, None).unwrap();
    let cx = ir.and(m, c, x, None).unwrap();
    ir.and(m, ab.not(), cx.not(), None).unwrap().not()
}

/// The majority as `ab | ac | bc`.
fn maj_sop_shape(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit, c: Lit) -> Lit {
    let ab = ir.and(m, a, b, None).unwrap();
    let ac = ir.and(m, a, c, None).unwrap();
    let bc = ir.and(m, b, c, None).unwrap();
    let t = ir.and(m, ab.not(), ac.not(), None).unwrap();
    ir.and(m, t, bc.not(), None).unwrap().not()
}

fn xor3(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit, c: Lit) -> Lit {
    let x = ir.xor(m, a, b, None).unwrap();
    ir.xor(m, x, c, None).unwrap()
}

/// The cells and sizes of the chosen groups of three leaves (the sum of a full adder also
/// pairs with a half adder of its inner XOR and AND).
fn chosen_cells(ir: &BitIr, m: BModuleId, keep: u16, slot: bool) -> Vec<(String, u8)> {
    let nodes = ir.nodes_of(m);
    let cuts = if slot {
        enumerate_slot_nodes(ir, m, &nodes, 6, keep, match_lib())
    } else {
        enumerate_priced_nodes(ir, m, &nodes, 6, keep, match_lib())
    };
    let (g, _) = find(ir, &cuts, match_lib());
    // One entry for each pair of nodes: the wirings of a pair that tie are one pair.
    let mut seen = BTreeSet::new();
    g.iter()
        .filter(|g| g.size == 3 && seen.insert([g.roots[0].node, g.roots[1].node]))
        .map(|g| (libs().master(g.cell).name.clone(), g.size))
        .collect()
}

#[test]
fn a_full_adder_is_found_in_either_aig_shape() {
    for shape in [maj_xor_shape, maj_sop_shape] {
        let (mut ir, m, i) = inputs(3);
        let s = xor3(&mut ir, m, i[0], i[1], i[2]);
        let c = shape(&mut ir, m, i[0], i[1], i[2]);
        ir.add_output(m, "s", 0, s).unwrap();
        ir.add_output(m, "c", 0, c).unwrap();
        let got = chosen_cells(&ir, m, 8, false);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].0.contains("__fa"), "{got:?}");
        assert_eq!(got[0].1, 3);
    }
}

#[test]
fn a_half_adder_is_found_also_with_both_inputs_negated() {
    for neg in [false, true] {
        let (mut ir, m, i) = inputs(2);
        let (a, b) = if neg {
            (i[0].not(), i[1].not())
        } else {
            (i[0], i[1])
        };
        let s = ir.xor(m, i[0], i[1], None).unwrap();
        let c = ir.and(m, a, b, None).unwrap();
        ir.add_output(m, "s", 0, s).unwrap();
        ir.add_output(m, "c", 0, c).unwrap();
        let nodes = ir.nodes_of(m);
        let cuts = enumerate_priced_nodes(&ir, m, &nodes, 6, 8, match_lib());
        let (g, st) = find(&ir, &cuts, match_lib());
        assert_eq!((st.chosen2, st.chosen3), (1, 0), "neg {neg}");
        assert!(libs().master(g[0].cell).name.contains("__ha"));
    }
}

#[test]
fn the_slot_keeps_the_cuts_that_the_ranking_drops() {
    // With one kept cut per node the 3-leaf cuts of both roots are dropped for the cut of the
    // fanins: without the slot there is no pair, with it there is one.
    let (mut ir, m, i) = inputs(3);
    let s = xor3(&mut ir, m, i[0], i[1], i[2]);
    let c = maj_xor_shape(&mut ir, m, i[0], i[1], i[2]);
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    assert!(chosen_cells(&ir, m, 1, false).is_empty());
    let got = chosen_cells(&ir, m, 1, true);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].0.contains("__fa"));
}

#[test]
fn the_slot_protects_cuts_of_inner_nodes() {
    // The leaves are gates with cuts of their own; with two kept cuts the sum and the carry
    // lose the cut over the three leaves unless the slot keeps it.
    let (mut ir, m, i) = inputs(6);
    let a = ir.and(m, i[0], i[1], None).unwrap();
    let b = ir.xor(m, i[2], i[3], None).unwrap();
    let c = ir.and(m, i[4].not(), i[5], None).unwrap();
    let s = xor3(&mut ir, m, a, b, c);
    let k = maj_xor_shape(&mut ir, m, a, b, c);
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, k).unwrap();
    assert!(chosen_cells(&ir, m, 2, false).is_empty());
    assert_eq!(chosen_cells(&ir, m, 2, true).len(), 1);
}

#[test]
fn the_slot_keeps_no_cut_twice_and_at_most_keep_extra() {
    let (mut ir, m, i) = inputs(6);
    let a = ir.and(m, i[0], i[1], None).unwrap();
    let b = ir.xor(m, i[2], i[3], None).unwrap();
    let c = ir.and(m, i[4].not(), i[5], None).unwrap();
    let s = xor3(&mut ir, m, a, b, c);
    ir.add_output(m, "s", 0, s).unwrap();
    let nodes = ir.nodes_of(m);
    for keep in 1..=3u16 {
        let base = enumerate_priced_nodes(&ir, m, &nodes, 6, keep, match_lib());
        let slot = enumerate_slot_nodes(&ir, m, &nodes, 6, keep, match_lib());
        for n in slot.nodes() {
            let cs = slot.of(n);
            for (x, c) in cs.iter().enumerate() {
                assert!(cs[x + 1..].iter().all(|d| d.leaves() != c.leaves()));
            }
            assert!(cs.len() <= base.of(n).len() + usize::from(keep));
        }
        let recs = PairRecords::build(&ir, &slot);
        assert!(recs.all().windows(2).all(|w| w[0] < w[1]));
    }
}

#[test]
fn the_slot_adds_no_cut_when_every_cut_is_kept() {
    let (mut ir, m, i) = inputs(3);
    let s = xor3(&mut ir, m, i[0], i[1], i[2]);
    ir.add_output(m, "s", 0, s).unwrap();
    let nodes = ir.nodes_of(m);
    let a = enumerate_priced_nodes(&ir, m, &nodes, 6, 8, match_lib());
    let b = enumerate_slot_nodes(&ir, m, &nodes, 6, 8, match_lib());
    assert_eq!(a.total(), b.total());
}

#[test]
fn a_node_is_a_root_of_one_chosen_group() {
    // One XOR3 and two majorities over the same leaves (one with `c` negated): the sum pairs
    // with either majority, only one pair is chosen.
    let (mut ir, m, i) = inputs(3);
    let s = xor3(&mut ir, m, i[0], i[1], i[2]);
    let c1 = maj_sop_shape(&mut ir, m, i[0], i[1], i[2]);
    let c2 = maj_sop_shape(&mut ir, m, i[0], i[1], i[2].not());
    for (k, l) in [s, c1, c2].into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, l).unwrap();
    }
    let nodes = ir.nodes_of(m);
    let cuts = enumerate_slot_nodes(&ir, m, &nodes, 6, 8, match_lib());
    let recs = PairRecords::build(&ir, &cuts);
    let all = groups(&recs, match_lib());
    let roots: BTreeSet<u32> = all
        .iter()
        .filter(|g| g.size == 3)
        .flat_map(|g| g.roots.iter().map(|r| r.node))
        .collect();
    assert!(roots.len() >= 3, "three nodes can be roots: {roots:?}");
    let chosen = select(&all);
    // A node is a root of one pair; the wirings of that pair that tie (the two duals of a full
    // adder) carry different phases of it.
    let mut seen = BTreeSet::new();
    for g in &chosen {
        for r in &g.roots {
            assert!(
                seen.insert((r.node, r.compl)),
                "node {} is a root twice in phase {}",
                r.node,
                r.compl
            );
        }
    }
    let pairs: BTreeSet<[u32; 2]> = chosen
        .iter()
        .filter(|g| g.size == 3)
        .map(|g| [g.roots[0].node, g.roots[1].node])
        .collect();
    assert_eq!(pairs.len(), 1);
}

/// `a ^ b` as it comes back from the stage `logic_opt`: three ANDs and no XOR node.
fn xor_of_ands(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit) -> Lit {
    let x = ir.and(m, a, b.not(), None).unwrap();
    let y = ir.and(m, a.not(), b, None).unwrap();
    ir.and(m, x.not(), y.not(), None).unwrap().not()
}

#[test]
fn a_xor_built_of_ands_pairs_with_the_and_of_the_leaves_not_with_its_inner_and() {
    // The XOR of `a` and `b` has the nodes `a & !b` and `!a & b` inside; both have a cut over
    // `{a, b}`, and the pair of each with the XOR needs a negated input and no second output
    // that anything reads. Only the pair with `a & b` is a group.
    let (mut ir, m, i) = inputs(2);
    let s = xor_of_ands(&mut ir, m, i[0], i[1]);
    let c = ir.and(m, i[0], i[1], None).unwrap();
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    let nodes = ir.nodes_of(m);
    let cuts = enumerate_slot_nodes(&ir, m, &nodes, 6, 8, match_lib());
    let recs = PairRecords::build(&ir, &cuts);
    let before = groups(&recs, match_lib());
    let with = |g: &[sc_synth::map::multi::Group], n: u32| {
        g.iter()
            .filter(|g| g.roots.iter().any(|r| r.node == n))
            .count()
    };
    assert!(
        with(&before, s.node().raw()) > with(&before, c.node().raw()),
        "the XOR also pairs with an inner AND"
    );
    let (chosen, st) = find(&ir, &cuts, match_lib());
    assert_eq!((st.chosen2, st.chosen3), (1, 0));
    let want: BTreeSet<u32> = [s.node().raw(), c.node().raw()].into();
    let got: BTreeSet<u32> = chosen[0].roots.iter().map(|r| r.node).collect();
    assert_eq!(got, want);
}

#[test]
fn a_carry_that_the_xor_of_ands_reads_stays_a_root() {
    // The sum as `!(a & b) & (a | b)` reads the AND of the leaves, which is also the carry. The
    // carry is inside the cone of the sum and something else reads it, so the pair stays.
    let (mut ir, m, i) = inputs(2);
    let g = ir.and(m, i[0], i[1], None).unwrap();
    let nor = ir.and(m, i[0].not(), i[1].not(), None).unwrap();
    let s = ir.and(m, g.not(), nor.not(), None).unwrap();
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, g).unwrap();
    let nodes = ir.nodes_of(m);
    let cuts = enumerate_slot_nodes(&ir, m, &nodes, 6, 8, match_lib());
    let (chosen, st) = find(&ir, &cuts, match_lib());
    assert_eq!((st.chosen2, st.chosen3), (1, 0));
    let want: BTreeSet<u32> = [s.node().raw(), g.node().raw()].into();
    let got: BTreeSet<u32> = chosen[0].roots.iter().map(|r| r.node).collect();
    assert_eq!(got, want);
    // With the carry read by nothing else the pair goes: the AND is then only inside the sum.
    let (mut ir, m, i) = inputs(2);
    let g = ir.and(m, i[0], i[1], None).unwrap();
    let nor = ir.and(m, i[0].not(), i[1].not(), None).unwrap();
    let s = ir.and(m, g.not(), nor.not(), None).unwrap();
    ir.add_output(m, "s", 0, s).unwrap();
    let nodes = ir.nodes_of(m);
    let cuts = enumerate_slot_nodes(&ir, m, &nodes, 6, 8, match_lib());
    let (_, st) = find(&ir, &cuts, match_lib());
    assert_eq!(st.chosen2, 0);
}

#[test]
fn a_pair_takes_the_wiring_that_negates_no_source_leaf() {
    // A full adder is its own dual: the wiring with every input and both outputs negated is
    // another one. Over three inputs, which have no complement for free, the wiring with the
    // inputs plain is the one to take. Built of ANDs, sum and carry are complements of the
    // outputs, so both roots are complemented in it.
    let (mut ir, m, i) = inputs(3);
    let t = xor_of_ands(&mut ir, m, i[0], i[1]);
    let s = xor_of_ands(&mut ir, m, t, i[2]);
    let ab = ir.and(m, i[0], i[1], None).unwrap();
    let aob = ir.and(m, i[0].not(), i[1].not(), None).unwrap().not();
    let tc = ir.and(m, i[2], aob, None).unwrap();
    let c = ir.and(m, ab.not(), tc.not(), None).unwrap().not();
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    let nodes = ir.nodes_of(m);
    let cuts = enumerate_slot_nodes(&ir, m, &nodes, 6, 8, match_lib());
    let recs = PairRecords::build(&ir, &cuts);
    let all = groups(&recs, match_lib());
    let fa = |g: &&sc_synth::map::multi::Group| {
        g.size == 3 && g.roots.iter().any(|r| r.node == s.node().raw())
    };
    assert!(
        all.iter().filter(fa).any(|g| g.in_neg != 0),
        "the pair has a wiring with negated inputs"
    );
    let (chosen, st) = find(&ir, &cuts, match_lib());
    assert_eq!(st.chosen3, 1);
    let g = chosen.iter().find(|g| g.size == 3).unwrap();
    assert_eq!(g.in_neg & 0b111, 0, "{g:?}");
    assert_eq!(g.negated_sources, 0);
}

#[test]
fn records_are_sorted_and_found_by_leaves() {
    let (mut ir, m, i) = inputs(3);
    let s = xor3(&mut ir, m, i[0], i[1], i[2]);
    let c = maj_xor_shape(&mut ir, m, i[0], i[1], i[2]);
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    let nodes = ir.nodes_of(m);
    let cuts = enumerate_slot_nodes(&ir, m, &nodes, 6, 8, match_lib());
    let recs = PairRecords::build(&ir, &cuts);
    assert!(recs.all().windows(2).all(|w| w[0] < w[1]));
    let leaves = [i[0].node().raw(), i[1].node().raw(), i[2].node().raw()];
    let over = recs.over(leaves);
    let nodes: BTreeSet<u32> = over.iter().map(|r| r.node).collect();
    // The inner AND `c & (a ^ b)` has a cut over the three leaves too.
    assert!(nodes.is_superset(&BTreeSet::from([s.node().raw(), c.node().raw()])));
    assert!(over.iter().all(|r| r.leaves == leaves && r.size == 3));
    let sum = over.iter().find(|r| r.node == s.node().raw()).unwrap();
    assert_eq!((sum.tt, sum.size), (0x96, 3));
    assert!(recs.over([1, 2, 99]).is_empty());
}

fn adders_design() -> BitIr {
    let mut ir = BitIr::new();
    for k in 0..6u32 {
        let m = ir.add_module(&format!("m{k}"));
        let i: Vec<Lit> = (0..3 * (k + 1))
            .map(|j| ir.add_input(m, "i", j).unwrap())
            .collect();
        for (n, w) in i.chunks(3).enumerate() {
            let s = xor3(&mut ir, m, w[0], w[1], w[2]);
            let c = maj_sop_shape(&mut ir, m, w[0], w[1], w[2]);
            ir.add_output(m, "s", n as u32, s).unwrap();
            ir.add_output(m, "c", n as u32, c).unwrap();
        }
    }
    ir
}

#[test]
fn pairs_and_netlist_do_not_depend_on_the_thread_count() {
    let ir = adders_design();
    let opts = MapOpts {
        multi_output: true,
        ..MapOpts::default()
    };
    let run = || {
        let mut db = new_db();
        let mut t = db.begin();
        let out = map_design(&ir, match_lib(), libs(), &opts, &mut t).unwrap();
        (out.pairs, out.stats.clone())
    };
    let first = craft_kernel::determinism_check(run);
    assert_eq!(first.0.chosen3, 21, "1 + 2 + .. + 6 adders");
    for threads in [1, 2, 8, 16] {
        assert_eq!(
            craft_kernel::pool(threads).unwrap().install(run),
            first,
            "{threads}"
        );
    }
}

#[test]
fn the_knob_off_finds_nothing() {
    let ir = adders_design();
    let mut db = new_db();
    let mut t = db.begin();
    let off = MapOpts {
        multi_output: false,
        ..MapOpts::default()
    };
    let out = map_design(&ir, match_lib(), libs(), &off, &mut t).unwrap();
    // The memory counts are not pairs: they say the cover ran.
    assert!(out.pairs.cover_nodes > 0 && out.pairs.cover_bytes > 0);
    let pairs = sc_synth::map::multi::PairStats {
        cover_bytes: 0,
        cover_nodes: 0,
        ..out.pairs
    };
    assert_eq!(pairs, sc_synth::map::multi::PairStats::default());
}
