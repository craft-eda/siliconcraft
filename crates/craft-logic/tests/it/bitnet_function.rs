//! `BitNet::open` keeps the function of the module: ties and duplicates are replaced by what they
//! are, and the written module computes what the module computed before. The reference is the
//! AIGER conversion and `from_aig`, simulated by `IncAig::simulate`.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_bit::aiger::module_to_aig;
use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Lit, NodeKind};
use craft_logic::prelude::*;
use craft_logic::{BitNet, from_aig};

use super::apply::Rng;

fn module(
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

/// The output rows of the module over fixed random patterns.
fn rows(ir: &BitIr, m: BModuleId) -> Vec<Vec<u64>> {
    let x = from_aig(&module_to_aig(ir, m).unwrap()).unwrap();
    let mut s = 0x9E37_79B9_7F4A_7C15_u64;
    let patterns: Vec<Vec<u64>> = (0..x.num_inputs())
        .map(|_| {
            (0..4)
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 7;
                    s ^= s << 17;
                    s
                })
                .collect()
        })
        .collect();
    x.simulate(&patterns)
}

/// The module after `BitNet::open` and the write back.
fn opened(ir: &BitIr, m: BModuleId) -> BitIr {
    let mut copy = ir.clone();
    let (net, _) = BitNet::open(&mut copy, m, &Serial).unwrap();
    net.commit().unwrap();
    copy
}

/// Gates over a window of earlier signals, with ties (equal operands), duplicates and XORs.
fn shape_net(seed: u64, inputs: u32, gates: usize, outputs: usize) -> (BitIr, BModuleId) {
    module(inputs, |ir, m, ins| {
        let mut rng = Rng(seed | 1);
        let mut sig: Vec<Lit> = ins.to_vec();
        for _ in 0..gates {
            let lo = sig.len().saturating_sub(16);
            let pick = |rng: &mut Rng, sig: &[Lit]| {
                let l = sig[lo + rng.below(sig.len() - lo)];
                Lit::from_raw(l.raw() ^ rng.below(2) as u32)
            };
            let (a, b) = (pick(&mut rng, &sig), pick(&mut rng, &sig));
            let g = match rng.below(6) {
                0 | 1 if a.node() != b.node() => {
                    let p = ir.and(m, a, b, None).unwrap();
                    let q = ir.and(m, a.not(), b.not(), None).unwrap();
                    ir.and(m, p.not(), q.not(), None).unwrap()
                }
                2 | 3 => ir.xor(m, a, b, None).unwrap(),
                _ => ir.and(m, a, b, None).unwrap(),
            };
            sig.push(g);
        }
        (0..outputs)
            .map(|_| sig[ins.len() + rng.below(gates)])
            .collect()
    })
}

#[test]
fn an_and_tie_an_xor_tie_and_a_duplicate_pair_keep_their_function_through_the_open() {
    let (ir, m) = shape_net(1696 * 6007, 4, 6, 3);
    assert_eq!(rows(&opened(&ir, m), m), rows(&ir, m));
}

#[test]
fn open_keeps_the_function_of_random_small_nets_with_ties_and_duplicates() {
    for seed in 1..=3000_u64 {
        let gates = 2 + (seed % 14) as usize;
        let (ir, m) = shape_net(seed * 6007, 2 + (seed % 4) as u32, gates, 3);
        assert_eq!(rows(&opened(&ir, m), m), rows(&ir, m), "seed {seed}");
    }
}

/// A tie over a row (`!x & !x`) reads the XOR `x` twice while `x` is replaced in the cascade of an
/// earlier tie: the cascade must replace both operands of the tie (the net is seed 220 of the
/// random test).
#[test]
fn a_tie_that_reads_a_replaced_row_twice_is_replaced_in_the_cascade() {
    let (ir, m) = shape_net(220 * 6007, 2, 12, 3);
    assert_eq!(rows(&opened(&ir, m), m), rows(&ir, m));
}

/// The unread tie `t = g1 ^ g1` is removed and frees `g1 = a & b`, the holder of the key of the
/// read duplicate `g2`: the duplicate takes the key and is not merged into the freed row.
#[test]
fn a_duplicate_whose_holder_is_freed_by_a_tie_removal_keeps_its_function() {
    let (ir, m) = module(2, |ir, m, i| {
        let g1 = ir.and(m, i[0], i[1], None).unwrap();
        let g2 = ir.and(m, i[0], i[1], None).unwrap();
        let _t = ir.xor(m, g1, g1, None).unwrap();
        vec![g2]
    });
    assert_eq!(rows(&opened(&ir, m), m), rows(&ir, m));
}

/// The same net with the duplicate unread: it is removed and counted, and no unread gate is left.
#[test]
fn an_unread_duplicate_of_a_freed_holder_is_removed_and_counted() {
    let (ir, m) = module(3, |ir, m, i| {
        let g1 = ir.and(m, i[0], i[1], None).unwrap();
        let _g2 = ir.and(m, i[0], i[1], None).unwrap();
        let _t = ir.xor(m, g1, g1, None).unwrap();
        vec![i[2]]
    });
    let mut copy = ir.clone();
    let (net, rep) = BitNet::open(&mut copy, m, &Serial).unwrap();
    assert_eq!(rep.duplicates, rep.merged + rep.kept, "{rep:?}");
    for id in 1..net.num_ids() {
        assert!(
            net.gate_of(id).is_none() || !net.is_live(id) || net.num_fanouts(id) > 0,
            "gate {id} is live and unread"
        );
    }
    net.commit().unwrap();
    assert_eq!(rows(&copy, m), rows(&ir, m));
}

/// `x = t0 ^ b` is replaced by `!h` when the tie `t0 = !a & !a` is replaced, and the tie
/// `t2 = x ^ x` reads it twice: both operands are replaced and it folds to the constant, which
/// its reader folds in turn. No tie and no gate over the constant is committed.
#[test]
fn an_xor_tie_over_a_replaced_row_folds_to_the_constant() {
    let (ir, m) = module(3, |ir, m, i| {
        let h = ir.xor(m, i[0], i[1], None).unwrap();
        let t0 = ir.and(m, i[0].not(), i[0].not(), None).unwrap();
        let x = ir.xor(m, t0, i[1], None).unwrap();
        let t2 = ir.xor(m, x, x, None).unwrap();
        let out = ir.and(m, t2.not(), i[2], None).unwrap();
        vec![out, h]
    });
    let mut copy = ir.clone();
    let (net, _) = BitNet::open(&mut copy, m, &Serial).unwrap();
    net.commit().unwrap();
    for n in copy.nodes_of(m) {
        if !copy.is_alive(n) || !matches!(copy.node_kind(n), NodeKind::And | NodeKind::Xor) {
            continue;
        }
        let f = copy.fanins(n);
        assert_ne!(f[0].node(), f[1].node(), "a tie is left at {n:?}");
        assert!(f.iter().all(|l| l.raw() > 1), "a constant operand at {n:?}");
    }
    assert_eq!(rows(&copy, m), rows(&ir, m));
}
