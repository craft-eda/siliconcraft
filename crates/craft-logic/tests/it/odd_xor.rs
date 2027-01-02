//! XOR rows with an odd number of complements are normalised at the open of a session
//! (`craft_bit::BitBody::open`): the function of the module is the same after the commit. The
//! functions are compared by `craft-sim` (`IncAig::simulate`, over the AIG of the module), not by an
//! evaluator of the test.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use craft_bit::aiger::module_to_aig;
use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitBody, BitIr, Lit, NodeKind};
use craft_logic::BitNet;
use craft_logic::net::from_aig;

const INPUTS: u32 = 8;

/// A module of `INPUTS` inputs and random AND and XOR rows. A third of the XOR operands get a
/// complement, and a few rows read the same node twice.
fn random_module(seed: u64, gates: usize) -> (BitIr, BModuleId) {
    let mut s = seed | 1;
    let mut next = move |n: usize| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        usize::try_from(s >> 11).unwrap() % n
    };
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut lits: Vec<Lit> = (0..INPUTS)
        .map(|i| ir.add_input(m, "i", i).unwrap())
        .collect();
    for _ in 0..gates {
        let a = lits[next(lits.len())];
        let b = lits[next(lits.len())];
        let g = if next(5) < 3 {
            let x = ir.xor(m, a, b, None).unwrap();
            let f = ir.fanins(x.node());
            for (k, l) in f.into_iter().enumerate() {
                if next(3) == 0 {
                    ir.set_fanin(x.node(), k, l.not()).unwrap();
                }
            }
            x
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        lits.push(g);
    }
    for (k, l) in lits.iter().rev().take(12).enumerate() {
        let l = if next(2) == 0 { *l } else { l.not() };
        ir.add_output(m, "o", u32::try_from(k).unwrap(), l).unwrap();
    }
    (ir, m)
}

/// The values of every output over every assignment of the inputs (`INPUTS` of them: 4 words).
fn function(ir: &BitIr, m: BModuleId) -> Vec<Vec<u64>> {
    let xag = from_aig(&module_to_aig(ir, m).unwrap()).unwrap();
    let words = (1usize << INPUTS).div_ceil(64);
    let rows: Vec<Vec<u64>> = (0..INPUTS)
        .map(|i| {
            (0..words)
                .map(|w| {
                    (0..64).fold(0u64, |acc, b| {
                        let pattern = w * 64 + b;
                        acc | (((pattern >> i) & 1) as u64) << b
                    })
                })
                .collect()
        })
        .collect();
    xag.simulate(&rows)
}

/// Whether a live XOR row of `m` has an odd number of complements.
fn has_odd_row(ir: &BitIr, m: BModuleId) -> bool {
    ir.nodes_of(m).iter().any(|&n| {
        let f = ir.fanins(n);
        ir.node_kind(n) == NodeKind::Xor && (f[0].raw() ^ f[1].raw()) & 1 == 1
    })
}

#[test]
fn the_function_of_the_module_is_the_same_after_the_commit_of_a_session() {
    let mut odd = 0;
    for seed in 1..=40u64 {
        let (mut ir, m) = random_module(seed, 90);
        let want = function(&ir, m);
        odd += usize::from(has_odd_row(&ir, m));
        let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        body.commit().unwrap();
        assert_eq!(function(&ir, m), want, "seed {seed}");
        assert!(!has_odd_row(&ir, m), "seed {seed}: no odd row is left");
    }
    assert!(odd > 30, "most modules have an odd XOR row: {odd}");
}

#[test]
fn the_function_is_the_same_after_a_net_that_merges_and_commits() {
    for seed in 1..=40u64 {
        let (mut ir, m) = random_module(seed ^ 0x9e37, 90);
        let want = function(&ir, m);
        let (net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
        net.commit().unwrap();
        assert_eq!(function(&ir, m), want, "seed {seed}");
    }
}
