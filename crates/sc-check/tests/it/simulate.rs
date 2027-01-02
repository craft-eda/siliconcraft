//! `simulate` against a scalar reference on modules of both sizes of the kernel graph (in
//! order, by level), and with no words.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::verbose_bit_mask,
    reason = "tests: a failed unwrap is a failed test, and a seeded generator with small numbers"
)]

use craft_bit::{BModuleId, BitIr, Lit};
use sc_check::{comb_cut, patterns, simulate};

/// `n` inputs, then `gates` gates over the last 8 nodes (deep), as `(is xor, fanin, fanin)`
/// with the fanins as indexes into the nodes and a complement flag.
type Gate = (bool, (usize, bool), (usize, bool));

fn module(n: usize, gates: usize) -> (BitIr, BModuleId, Vec<Lit>, Vec<Gate>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut all: Vec<Lit> = (0..n)
        .map(|i| ir.add_input(m, "x", i as u32).unwrap())
        .collect();
    let mut list = Vec::new();
    let mut s = 99u64;
    for _ in 0..gates {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let back = |k: u32| (s >> k) as usize % all.len().min(8);
        let (ia, ib) = (all.len() - 1 - back(8), all.len() - 1 - back(30));
        let (na, nb) = ((s >> 28) & 1 == 1, (s >> 29) & 1 == 1);
        let (a, b) = (
            if na { all[ia].not() } else { all[ia] },
            if nb { all[ib].not() } else { all[ib] },
        );
        let xor = (s >> 50) & 3 == 0;
        let g = if xor {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        all.push(g);
        list.push((xor, (ia, na), (ib, nb)));
    }
    let last = *all.last().unwrap();
    ir.add_output(m, "y", 0, last).unwrap();
    (ir, m, all, list)
}

#[test]
fn simulation_matches_the_scalar_value_of_every_gate_in_small_and_large_modules() {
    for (n, gates) in [(6, 50), (6, 400), (40, 2500), (40, 30_000)] {
        let (ir, m, all, list) = module(n, gates);
        let cut = comb_cut(&ir, m);
        let pats = patterns(5, u32::try_from(n).unwrap(), 5);
        let v = simulate(&ir, m, &cut, &pats).unwrap();
        for p in [0u32, 1, 63, 64, 129, 300, 319] {
            let mut val: Vec<bool> = (0..n).map(|i| pats.bit(i as u32, p)).collect();
            for &(xor, (a, na), (b, nb)) in &list {
                let (x, y) = (val[a] ^ na, val[b] ^ nb);
                val.push(if xor { x ^ y } else { x & y });
            }
            for (i, l) in all.iter().enumerate() {
                assert_eq!(
                    v.bit(*l, p),
                    Some(val[i]),
                    "{gates} gates node {i} pattern {p}"
                );
            }
        }
    }
}

#[test]
fn zero_words_give_rows_of_no_words() {
    // Patterns of no words fit a cut of no inputs; the rows are empty and nothing fails.
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let cut = comb_cut(&ir, m);
    assert_eq!(cut.inputs.len(), 0);
    let v = simulate(&ir, m, &cut, &patterns(1, 0, 0)).unwrap();
    assert_eq!(v.words(), 0);
    assert_eq!(v.node(craft_bit::NodeId::new(0)), Some(&[][..]));
}
