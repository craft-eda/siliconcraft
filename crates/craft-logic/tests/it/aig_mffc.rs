//! The read-only cone walks of the Aig package (`AigMffc`) against the walks that run on the
//! network itself (`aig_mffc_label`, `aig_mffc_supp`): the same size, the same labelled set under
//! both rules and the same support in the same order, on random sessions with region tags, roles
//! (pinned nodes), XOR rows, frozen nodes and buffers, with a cut, a level limit and without.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_bit::BitIr;
use craft_bit::flat::Serial;
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_logic::algo::aigmffc::AigMffc;
use craft_logic::frozen::{ACTIVE_EDIT, EDIT};
use craft_logic::prelude::*;
use craft_logic::strash::StrashKey;
use craft_logic::{BitNet, Faults, LocalLit, Reader, Special};

use super::apply::Rng;
use super::rewrite_session::net;

type Session<'a> = BitNet<&'a mut BitIr>;

/// Puts a buffer between the node `x` and its first reader that is an AND gate: a fresh node
/// (a gate of two inputs that no gate has) becomes `buf(x)` and the reader reads it. `true` when
/// one was made.
fn insert_buffer(s: &mut Session<'_>, x: u32, rng: &mut Rng) -> bool {
    let Some(r) = s.fanouts(x).iter().find_map(|f| match f {
        Reader::Gate(g) if s.is_and(g) => Some(g),
        _ => None,
    }) else {
        return false;
    };
    let Some(fan) = s.and_fanins(r) else {
        return false;
    };
    let ins: Vec<u32> = (0..s.num_inputs()).map(|i| s.input_node(i)).collect();
    let tag = s.tag(r);
    let start = rng.below(ins.len());
    let mut fresh = None;
    'find: for i in 0..ins.len() {
        for j in 0..i {
            let a = LocalLit::new(ins[(i + start) % ins.len()], false);
            let b = LocalLit::new(ins[(j + start) % ins.len()], false);
            if s.and_lookup_in(a, b, tag).is_none() {
                fresh = Some((a, b));
                break 'find;
            }
        }
    }
    let Some((a, b)) = fresh else {
        return false;
    };
    let prov = s.prov(r);
    let made = s.and_prov(a, b, prov).node();
    // the fresh gate leaves the table and the lists of its operands and becomes a buffer of x
    let key = StrashKey::and(a, b, s.tag(made));
    s.hash_remove(&key);
    s.fanout_remove(a.node(), Reader::Gate(made));
    s.fanout_remove(b.node(), Reader::Gate(made));
    let xl = LocalLit::new(x, false);
    s.set_state(made, Special::Buf(xl));
    s.fanout_push(x, Reader::Gate(made));
    // the reader reads the buffer in place of x
    let mut f = fan;
    for l in &mut f {
        if l.node() == x {
            *l = LocalLit::new(made, l.is_compl());
        }
    }
    s.fanout_remove(x, Reader::Gate(r));
    s.set_gate(r, f);
    s.fanout_push(made, Reader::Gate(r));
    true
}

/// What one case compared.
#[derive(Default, Debug)]
struct Tally {
    label_cones: usize,
    label_big: usize,
    supp_cones: usize,
    supp_extra_marks: usize,
    cut_limited: usize,
    buffers_in_marks: usize,
    buffers_made: usize,
}

fn compare(s: &mut Session<'_>, tally: &mut Tally, rng: &mut Rng) {
    let n = s.num_ids();
    let ands: Vec<u32> = (0..n).filter(|&i| s.is_and(i)).collect();
    let mut mine = AigMffc::new();
    for &root in &ands {
        // the walk on the support, with and without the level limit
        let lv = s.level(root);
        for level_min in [0, lv.saturating_sub(10), lv / 2] {
            let (c0, supp0) = mine.supp(&*s, root, level_min);
            let marked0: Vec<u32> = (0..n).filter(|&i| mine.contains(i)).collect();
            let (c1, supp1) = s.aig_mffc_supp(root, level_min);
            let marked1: Vec<u32> = (0..n).filter(|&i| s.is_trav_current(i)).collect();
            assert_eq!(c0, c1, "supp size, root {root}, level_min {level_min}");
            assert_eq!(
                supp0, supp1,
                "supp order, root {root}, level_min {level_min}"
            );
            assert_eq!(
                marked0, marked1,
                "supp marks, root {root}, level_min {level_min}"
            );
            tally.supp_cones += 1;
            tally.cut_limited += usize::from(level_min > 0);
            tally.supp_extra_marks += marked1.len() - c1 as usize;
            tally.buffers_in_marks += marked1.iter().filter(|&&i| s.is_buf(i)).count();
        }
        // the walk above a cut: the support of the root, some other nodes below it, and none
        let (_, supp) = s.aig_mffc_supp(root, 0);
        let mut cuts: Vec<Vec<u32>> = vec![Vec::new(), supp];
        let below: Vec<u32> = ands.iter().copied().filter(|&i| i < root).collect();
        if !below.is_empty() {
            let k = 1 + rng.below(4.min(below.len()));
            cuts.push((0..k).map(|_| below[rng.below(below.len())]).collect());
        }
        for cut in cuts {
            let c0 = mine.label(&*s, root, &cut);
            let marked0: Vec<u32> = (0..n).filter(|&i| mine.contains(i)).collect();
            let c1 = s.aig_mffc_label(root, &cut);
            let marked1: Vec<u32> = (0..n).filter(|&i| s.is_trav_current(i)).collect();
            assert_eq!(c0, c1, "label size, root {root}, cut {cut:?}");
            assert_eq!(marked0, marked1, "label marks, root {root}, cut {cut:?}");
            tally.label_cones += 1;
            tally.label_big += usize::from(c1 > 2);
        }
    }
}

fn case(seed: u64, faults: Faults, freeze: bool, buffers: usize, tally: &mut Tally) {
    let mut n = net(seed * 6007 + 1, 6, 120, 6, !seed.is_multiple_of(3));
    let (mut s, _) = BitNet::open_with(&mut n.ir, n.m, &Serial, faults).unwrap();
    let mut rng = Rng(seed | 1);
    let ids = s.num_ids();
    if freeze {
        s.set_frozen_active(ACTIVE_EDIT);
        for i in 0..ids {
            if s.is_and(i) && rng.below(9) == 0 {
                s.freeze(i, EDIT);
            }
        }
    }
    // buffers go below a gate that is its only reader, so they sit inside cones
    let singles: Vec<u32> = (0..ids)
        .filter(|&i| {
            s.is_and(i)
                && s.fanouts(i).len() == 1
                && s.fanouts(i)
                    .iter()
                    .all(|f| matches!(f, Reader::Gate(g) if s.is_and(g)))
        })
        .collect();
    for _ in 0..buffers {
        if !singles.is_empty() {
            let x = singles[rng.below(singles.len())];
            tally.buffers_made += usize::from(insert_buffer(&mut s, x, &mut rng));
        }
    }
    compare(&mut s, tally, &mut rng);
}

#[test]
fn the_read_only_walks_equal_the_walks_of_the_package_on_random_sessions() {
    let mut tally = Tally::default();
    for seed in 0..24 {
        case(seed, Faults::default(), false, 0, &mut tally);
    }
    assert!(tally.label_big > 30, "{tally:?}");
    // the support rule labels more than the cone: its support nodes
    assert!(tally.supp_extra_marks > 100, "{tally:?}");
    assert!(tally.cut_limited > 100, "{tally:?}");
}

#[test]
fn the_read_only_walks_equal_the_walks_of_the_package_with_frozen_nodes() {
    let mut tally = Tally::default();
    for seed in 0..16 {
        case(seed, Faults::default(), true, 0, &mut tally);
    }
    assert!(tally.label_big > 15, "{tally:?}");
}

#[test]
fn the_read_only_walks_equal_the_walks_of_the_package_with_buffers() {
    let mut tally = Tally::default();
    for seed in 0..16 {
        case(
            seed,
            Faults::default(),
            seed.is_multiple_of(2),
            3,
            &mut tally,
        );
    }
    assert!(
        tally.buffers_made > 20 && tally.buffers_in_marks > 20,
        "{tally:?}"
    );
}

/// `g = a & b`, `h = g & c` read by an output; the cone of `h` above no cut, as `AigMffc` and the
/// reference walk label it. `g` is in region 0 and `h` in region 1 with `regions`, holds a role
/// with `pinned` and is frozen with `freeze`.
fn marked(regions: bool, pinned: bool, freeze: bool, f: Faults) -> Vec<u32> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let (rg, rh) = if regions {
        (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)))
    } else {
        (None, None)
    };
    let g = ir.and(m, a, b, rg).unwrap();
    let h = ir.and(m, g, c, rh).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    if pinned {
        ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), g)]);
    }
    let (mut s, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    if freeze {
        s.set_frozen_active(ACTIVE_EDIT);
        s.freeze(g.node().raw(), EDIT);
    }
    let h = h.node().raw();
    let mut w = AigMffc::new();
    let size = w.label(&s, h, &[]);
    let mine: Vec<u32> = (0..s.num_ids()).filter(|&i| w.contains(i)).collect();
    // the reference walk on the network itself marks the same nodes
    assert_eq!(size, s.aig_mffc_label(h, &[]));
    let reference: Vec<u32> = (0..s.num_ids()).filter(|&i| s.is_trav_current(i)).collect();
    assert_eq!(mine, reference);
    mine
}

/// Each fault of the walks changes the marked set of a built case, and the walk still equals the
/// reference under it.
#[test]
fn each_fault_of_the_walks_changes_the_marked_set() {
    let off = Faults::default();
    let cases = [
        (
            (false, true, false),
            Faults {
                mffc_through_pins: true,
                ..off
            },
        ),
        (
            (true, false, false),
            Faults {
                mffc_across_tags: true,
                ..off
            },
        ),
        (
            (false, false, true),
            Faults {
                frozen_mffc_label_through: true,
                ..off
            },
        ),
    ];
    for ((regions, pinned, freeze), f) in cases {
        let stops = marked(regions, pinned, freeze, off);
        let through = marked(regions, pinned, freeze, f);
        assert_eq!(stops.len() + 1, through.len(), "{f:?}");
        assert!(stops.iter().all(|i| through.contains(i)), "{f:?}");
    }
    // nothing held, tagged or frozen: the cone holds both gates
    assert_eq!(marked(false, false, false, off).len(), 2);
}

/// `y = x & c`, `x = a & b`: the cone of `y` holds `x`; the support rule labels the inputs it
/// visits too and the cone rule does not.
#[test]
fn the_two_rules_label_different_sets() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let x = ir.and(m, a, b, None).unwrap();
    let y = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    let (s, _) = BitNet::open_with(&mut ir, m, &Serial, Faults::default()).unwrap();
    let y = y.node().raw();
    let x = x.node().raw();
    let mut w = AigMffc::new();
    assert_eq!(w.label(&s, y, &[]), 2);
    assert!(w.contains(y) && w.contains(x));
    assert!(!w.contains(a.node().raw()));
    let (size, supp) = w.supp(&s, y, 0);
    assert_eq!(size, 2);
    assert_eq!(supp.len(), 3);
    assert!(w.contains(a.node().raw()) && w.contains(c.node().raw()));
}

/// A chain of 300000 gates, all in the cone of the last one: the walks use no recursion, so a
/// thread with a small stack does not overflow.
#[test]
fn a_deep_cone_is_walked_on_a_small_stack() {
    let size = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut g = craft_logic::inc::IncAig::new(2);
            let (a, b) = (g.input(0), g.input(1));
            let mut x = g.and(a, b);
            let n = 300_000;
            for i in 0..n {
                x = g.and(x, if i % 2 == 0 { a } else { b.not() });
            }
            g.add_output(x);
            let mut w = AigMffc::new();
            let size = w.label(&g, x.node(), &[]);
            let (size2, _) = w.supp(&g, x.node(), 0);
            (size, size2)
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(size.0 > 1000 && size.0 == size.1, "{size:?}");
}
