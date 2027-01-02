//! `BitNet::open` on a body with many ties and duplicates (an unhashed body): the cost is linear,
//! the opened network computes the function of the input on every output, and it has no more
//! live gates than the cascade of `replace` leaves.
//!
//! The generator is seeded: 12 inputs, AND and XOR gates over a window of the last signals (so
//! ties, duplicates and constants are common), 8 outputs. The probe of the cost is the work the
//! open counts, not time: the reader entries and rows the folding pass touches
//! (`Aux::open_work`) plus the entries the cascade of `replace` pops (`Aux::cascade_pops`; the
//! folding pass pops none, the cascade pops 59362 entries at 1000 gates and 3.9 million at 2500).

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_bit::aiger::module_to_aig;
use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_logic::prelude::*;
use craft_logic::{BitNet, Faults, LocalLit, from_aig};

use super::apply::Rng;

/// A module of `inputs` inputs and `gates` AND and XOR gates over a window of the last `window`
/// signals, and 8 outputs on the last gates.
pub(super) fn dense(seed: u64, inputs: u32, gates: usize, window: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..inputs)
        .map(|i| ir.add_input(m, "i", i).unwrap())
        .collect();
    let mut rng = Rng(seed | 1);
    let mut sig = ins;
    for _ in 0..gates {
        let lo = sig.len().saturating_sub(window);
        let a = sig[lo + rng.below(sig.len() - lo)];
        let b = sig[lo + rng.below(sig.len() - lo)];
        let a = Lit::from_raw(a.raw() ^ rng.below(2) as u32);
        let b = Lit::from_raw(b.raw() ^ rng.below(2) as u32);
        let g = if rng.below(3) == 0 {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        sig.push(g);
    }
    let n = sig.len();
    for k in 0..8 {
        ir.add_output(m, "o", k, sig[n - 1 - k as usize]).unwrap();
    }
    (ir, m)
}

fn faults(open_by_cascade: bool, open_complement_not_folded: bool) -> Faults {
    Faults {
        open_by_cascade,
        open_complement_not_folded,
        ..Faults::default()
    }
}

/// The work of the open of the case: entries touched by the folding pass and entries popped.
fn pops(seed: u64, gates: usize, window: usize, f: Faults) -> u64 {
    let (mut ir, m) = dense(seed, 12, gates, window);
    let (net, _) = BitNet::open_scratch_with(&mut ir, m, &Serial, f).unwrap();
    net.aux().cascade_pops() + net.aux().open_work()
}

/// The most entries the fold touches for each gate: each gate has two operand edges, read when
/// the merged gates leave the reader lists and once more by a delete.
const WORK_PER_GATE: u64 = 10;

/// Whether the work at every size is at most `WORK_PER_GATE` entries for each gate.
fn linear(f: Faults, sizes: &[usize]) -> bool {
    sizes.iter().all(|&n| {
        pops(7, n, 16, f) <= WORK_PER_GATE * n as u64
            && pops(5, n, 4, f) <= WORK_PER_GATE * n as u64
    })
}

#[test]
fn the_open_does_work_in_proportion_to_the_gates() {
    // 40000 gates would not finish by the cascade; the case of 1000 fails it at once
    assert!(linear(Faults::default(), &[1000, 2500, 40_000]));
}

#[test]
fn a_dense_net_of_ties_and_duplicates_costs_a_constant_work_for_each_gate() {
    // a window of 3 signals: nearly every gate is a tie, a duplicate or a constant
    for (seed, n) in [(1, 300), (2, 3000), (3, 30_000)] {
        let p = pops(seed, n, 3, Faults::default());
        assert!(p <= WORK_PER_GATE * n as u64, "{p} for {n} gates");
    }
}

#[test]
fn the_cascade_open_fails_the_bound_that_the_folding_open_meets() {
    // the mutation: no folding pass, every merge through the cascade
    assert!(!linear(faults(true, false), &[1000, 2500]));
}

/// The output rows of the module over the 4096 patterns of its 12 inputs.
fn rows(ir: &BitIr, m: BModuleId) -> Vec<Vec<u64>> {
    let x = from_aig(&module_to_aig(ir, m).unwrap()).unwrap();
    assert_eq!(x.num_inputs(), 12);
    let patterns: Vec<Vec<u64>> = (0..12)
        .map(|i| {
            (0..64_u64)
                .map(|w| {
                    (0..64_u64)
                        .map(|p| (((w * 64 + p) >> i) & 1) << p)
                        .fold(0, |a, b| a | b)
                })
                .collect()
        })
        .collect();
    x.simulate(&patterns)
}

/// The module after the open and the write back.
fn opened(ir: &BitIr, m: BModuleId, f: Faults) -> BitIr {
    let mut copy = ir.clone();
    let (net, _) = BitNet::open_with(&mut copy, m, &Serial, f).unwrap();
    net.commit().unwrap();
    copy
}

/// The cases that the cascade finishes: (seed, gates, window).
const CASES: [(u64, usize, usize); 8] = [
    (1, 200, 8),
    (2, 500, 16),
    (3, 1000, 16),
    (11, 300, 16),
    (7, 1000, 16),
    (7, 2500, 16),
    (9, 800, 12),
    (10, 1200, 16),
];

#[test]
fn the_opened_network_computes_the_function_of_the_input_on_every_output() {
    for (seed, gates, window) in CASES {
        let (ir, m) = dense(seed, 12, gates, window);
        assert_eq!(rows(&opened(&ir, m, Faults::default()), m), rows(&ir, m));
    }
    // windows and sizes that the cascade does not finish
    for (seed, gates, window) in [(4, 1500, 16), (5, 3000, 24), (6, 6000, 40), (8, 12_000, 8)] {
        let (ir, m) = dense(seed, 12, gates, window);
        assert_eq!(rows(&opened(&ir, m, Faults::default()), m), rows(&ir, m));
    }
}

/// The live gates after the open (AND and XOR rows).
fn live_gates(ir: &BitIr, m: BModuleId, f: Faults) -> usize {
    let mut copy = ir.clone();
    let (net, _) = BitNet::open_with(&mut copy, m, &Serial, f).unwrap();
    (0..net.num_ids())
        .filter(|&id| net.is_live(id) && net.gate_of(id).is_some())
        .count()
}

/// The live gates after the open by the folding pass and by the cascade, for each case.
fn live_totals(f: Faults) -> (usize, usize, Vec<(usize, usize)>) {
    let (mut new, mut old, mut each) = (0, 0, Vec::new());
    for (seed, gates, window) in CASES {
        let (ir, m) = dense(seed, 12, gates, window);
        let (a, b) = (
            live_gates(&ir, m, f),
            live_gates(&ir, m, faults(true, false)),
        );
        new += a;
        old += b;
        each.push((a, b));
    }
    (new, old, each)
}

#[test]
fn the_open_leaves_no_more_live_gates_than_the_cascade_on_every_case() {
    let (new, old, each) = live_totals(Faults::default());
    eprintln!("live gates after the open: folding {new}, cascade {old}: {each:?}");
    assert!(each.iter().all(|&(a, b)| a <= b), "{each:?}");
}

#[test]
fn a_gate_of_x_and_not_x_that_stays_leaves_more_live_gates_than_the_cascade() {
    // the mutation: `x & !x` is not folded by the pass
    let (_, _, each) = live_totals(faults(false, true));
    assert!(each.iter().any(|&(a, b)| a > b), "{each:?}");
}

/// Builds the case of `SC_OPEN_GATES` gates and, with `SC_OPEN` set, opens it: the wall time of
/// the process is the measurement (`date` around two runs, one without and one with the open).
#[test]
#[ignore = "measurement: SC_OPEN_GATES, SC_OPEN, SC_OPEN_CASCADE; release build"]
fn open_one_case() {
    let n: usize = std::env::var("SC_OPEN_GATES").unwrap().parse().unwrap();
    let (mut ir, m) = if std::env::var("SC_OPEN_SHARED").is_ok() {
        shared_operand_net(n)
    } else {
        dense(7, 12, n, 16)
    };
    if std::env::var("SC_OPEN").is_ok() {
        let f = faults(std::env::var("SC_OPEN_CASCADE").is_ok(), false);
        let (net, rep) = BitNet::open_scratch_with(&mut ir, m, &Serial, f).unwrap();
        eprintln!("opened {n}: {rep:?}, pops {}", net.aux().cascade_pops());
    }
}

// ---- small cases: each was a wrong result of the folding pass ----

/// `n` gates `g_k = x & y_k` that only `h_k = g_k & !g_k` reads, and one tie: the open merges
/// every `h_k` to 0 and frees every `g_k`, so the list of readers of `x` loses all its entries.
fn shared_operand_net(n: usize) -> (BitIr, BModuleId) {
    small(n as u32 + 1, |ir, m, i| {
        let _tie = ir.and(m, i[1], i[1], None).unwrap();
        for k in 0..n {
            let g = ir.and(m, i[0], i[k + 1], None).unwrap();
            let _h = ir.and(m, g, g.not(), None).unwrap();
        }
        vec![i[0]]
    })
}

#[test]
fn freeing_the_readers_of_a_shared_operand_costs_a_constant_work_for_each_gate() {
    for n in [1000_usize, 20_000] {
        let (mut ir, m) = shared_operand_net(n);
        let (net, _) = BitNet::open_scratch(&mut ir, m, &Serial).unwrap();
        let work = net.aux().open_work() + net.aux().cascade_pops();
        assert!(work <= WORK_PER_GATE * 2 * n as u64, "{work} for {n} pairs");
        assert_eq!(
            (0..net.num_ids())
                .filter(|&id| net.is_live(id) && net.gate_of(id).is_some())
                .count(),
            0
        );
    }
}

#[test]
fn a_loop_through_the_gates_is_the_code_of_a_loop() {
    let (mut ir, m) = small(3, |ir, m, i| {
        let g1 = ir.and(m, i[0], i[1], None).unwrap();
        let g2 = ir.and(m, g1, i[2], None).unwrap();
        ir.set_fanin(g1.node(), 0, g2).unwrap();
        vec![g2]
    });
    let err = BitNet::open(&mut ir, m, &Serial).err().unwrap();
    assert_eq!(err.code(), craft_bit::BIT0103);
}

/// A module of `n` inputs; `build` makes the gates and returns the outputs.
fn small(
    n: u32,
    build: impl FnOnce(&mut BitIr, BModuleId, &[Lit]) -> Vec<Lit>,
) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..n).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let outs = build(&mut ir, m, &ins);
    for (k, o) in outs.into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, o).unwrap();
    }
    (ir, m)
}

/// The output rows over every pattern of the inputs (at most 12).
fn rows_all(ir: &BitIr, m: BModuleId) -> Vec<Vec<u64>> {
    let x = from_aig(&module_to_aig(ir, m).unwrap()).unwrap();
    let n = x.num_inputs();
    assert!(n <= 12);
    let words = ((1_u64 << n) / 64).max(1);
    let patterns: Vec<Vec<u64>> = (0..n)
        .map(|i| {
            (0..words)
                .map(|w| {
                    (0..64_u64)
                        .map(|p| (((w * 64 + p) >> i) & 1) << p)
                        .fold(0, |a, b| a | b)
                })
                .collect()
        })
        .collect();
    x.simulate(&patterns)
}

/// The live gates by the folding open and by the cascade, and the function check of the first.
fn live_pair(ir: &BitIr, m: BModuleId) -> (usize, usize) {
    assert_eq!(
        rows_all(&opened(ir, m, Faults::default()), m),
        rows_all(ir, m)
    );
    (
        live_gates(ir, m, Faults::default()),
        live_gates(ir, m, faults(true, false)),
    )
}

#[test]
fn a_fresh_row_is_final_and_a_later_gate_with_its_key_is_merged_into_it() {
    // g4 = !c ^ d is a fresh row c ^ d, complemented; g5 = c ^ d must be that row
    let (ir, m) = small(2, |ir, m, i| {
        let (c, d) = (i[0], i[1]);
        let g3 = ir.and(m, c.not(), c.not(), None).unwrap();
        let g4 = ir.xor(m, g3, d, None).unwrap();
        let g5 = ir.xor(m, c, d, None).unwrap();
        vec![g4, g5]
    });
    assert_eq!(live_pair(&ir, m), (1, 1));
}

#[test]
fn a_fresh_row_that_nothing_reads_is_deleted() {
    let (ir, m) = small(2, |ir, m, i| {
        let (c, d) = (i[0], i[1]);
        let g3 = ir.and(m, c.not(), c.not(), None).unwrap();
        let _g4 = ir.xor(m, g3, d, None).unwrap();
        vec![g3]
    });
    assert_eq!(live_pair(&ir, m), (0, 0));
}

#[test]
fn a_gate_whose_operand_got_a_lower_level_takes_the_lower_level() {
    // t = x & x is x: o = x & e has level 1 and r = o & f level 2
    let (mut ir, m) = small(3, |ir, m, i| {
        let (x, e, f) = (i[0], i[1], i[2]);
        let t = ir.and(m, x, x, None).unwrap();
        let o = ir.and(m, t, e, None).unwrap();
        vec![ir.and(m, o, f, None).unwrap()]
    });
    let (net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    assert_eq!((net.level(5), net.level(6)), (1, 2));
}

#[test]
fn a_gate_that_folds_to_zero_leaves_no_key_on_its_dead_row() {
    let (ir, m) = small(2, |ir, m, i| {
        let (x, y) = (i[0], i[1]);
        let a = ir.and(m, x, x.not(), None).unwrap();
        let t = ir.and(m, y, y, None).unwrap();
        vec![a, t]
    });
    let mut copy = ir.clone();
    let (net, _) = BitNet::open(&mut copy, m, &Serial).unwrap();
    let (x, nx) = (LocalLit::new(1, false), LocalLit::new(1, true));
    assert_eq!(net.hash_get(craft_logic::Kind::And, [x, nx], 0), None);
    assert_eq!(live_pair(&ir, m).0, 0);
}

#[test]
fn a_body_whose_ids_are_not_in_dependency_order_is_folded_not_cascaded() {
    // g4 = a & b is rewired to read g5 = a & c: a gate reads a gate with a higher id
    let (ir, m) = small(3, |ir, m, i| {
        let (a, b, c) = (i[0], i[1], i[2]);
        let g_a = ir.and(m, a, b, None).unwrap();
        let g_b = ir.and(m, a, c, None).unwrap();
        let t = ir.and(m, g_a, g_a, None).unwrap();
        let h = ir.and(m, t, g_b, None).unwrap();
        ir.replace_uses(b, g_b).unwrap();
        vec![h]
    });
    let mut copy = ir.clone();
    let (net, _) = BitNet::open(&mut copy, m, &Serial).unwrap();
    assert_eq!(net.aux().cascade_pops(), 0);
    let (fold, cascade) = live_pair(&ir, m);
    assert!(
        fold <= cascade,
        "{fold} live gates, the cascade leaves {cascade}"
    );
}

#[test]
fn an_xor_that_reads_an_xor_is_freed_when_nothing_reads_the_top() {
    // m = x1 & !x1 is 0, so x1 = x0 ^ c is unread, and x0 = a ^ b is read by x1 only
    let (ir, m) = small(3, |ir, m, i| {
        let (a, b, c) = (i[0], i[1], i[2]);
        let _tie = ir.and(m, a, a, None).unwrap();
        let x0 = ir.xor(m, a, b, None).unwrap();
        let x1 = ir.xor(m, x0, c, None).unwrap();
        vec![ir.and(m, x1, x1.not(), None).unwrap()]
    });
    assert_eq!(live_pair(&ir, m).0, 0);
}

#[test]
fn the_level_of_every_live_gate_is_one_above_its_operands_after_the_open() {
    for (seed, gates, window) in CASES {
        let (mut ir, m) = dense(seed, 12, gates, window);
        let (net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
        for id in 0..net.num_ids() {
            if !net.is_live(id) {
                continue;
            }
            if let Some(g) = net.gate_of(id) {
                let want = 1 + net
                    .level(g.fanins[0].node())
                    .max(net.level(g.fanins[1].node()));
                assert_eq!(net.level(id), want, "node {id} of seed {seed}");
            }
        }
    }
}
