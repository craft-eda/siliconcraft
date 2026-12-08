//! `Eval::price` of the `dar` library against `Eval::eval`: the price of the subgraph that `eval`
//! keeps is its gain, level and MFFC, on every root of random networks, and a leaf that an edit
//! freed gives no price.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use sc_logic::algo::aigmffc::AigMffc;
use sc_logic::dar_lib::{Best, Eval, Priced, Query};
use sc_logic::inc::IncAig;
use sc_logic::prelude::*;
use sc_logic::{LocalLit, Storage};

use super::apply::Rng;

fn random_net(seed: u64) -> IncAig {
    let mut g = IncAig::new(6);
    let mut rng = Rng(seed | 1);
    let mut sig: Vec<LocalLit> = (0..6).map(|i| g.input(i)).collect();
    for _ in 0..60 {
        let lo = sig.len().saturating_sub(14);
        let a = sig[lo + rng.below(sig.len() - lo)].not_if(rng.below(2) == 1);
        let b = sig[lo + rng.below(sig.len() - lo)].not_if(rng.below(2) == 1);
        let x = g.and(a, b);
        if !sig.contains(&x) {
            sig.push(x);
        }
    }
    let n = sig.len();
    for l in sig.iter().skip(n.saturating_sub(5)) {
        g.add_output(*l);
    }
    for _ in 0..3 {
        g.add_output(sig[6 + rng.below(n - 6)]);
    }
    g
}

/// A query on `root` over four other nodes below it.
fn query(root: u32, rng: &mut Rng) -> Query {
    let mut leaves = [0u32; 4];
    for l in &mut leaves {
        *l = 1 + rng.below(root as usize - 1) as u32;
    }
    Query {
        root,
        leaves,
        truth: (rng.below(1 << 16)) as u16,
        required: 10_000,
        use_zeros: rng.below(2) == 1,
    }
}

#[test]
fn the_price_of_the_kept_subgraph_is_what_eval_found() {
    let mut hits = 0;
    let mut mffc = AigMffc::new();
    let mut eval = Eval::new();
    for seed in 0..12 {
        let g = random_net(seed * 977 + 3);
        let mut rng = Rng(seed + 5);
        for root in (0..g.num_ids()).filter(|&i| g.is_and(i) && i > 8) {
            for _ in 0..8 {
                let q = query(root, &mut rng);
                let mut best = Best::new(0);
                eval.eval(&g, &mut mffc, &q, &mut best);
                if best.gain < 0 {
                    continue;
                }
                hits += 1;
                assert_eq!(
                    eval.price(&g, &mut mffc, &q, best.out),
                    Some(Priced {
                        gain: best.gain,
                        level: best.level,
                        mffc: best.mffc,
                    }),
                    "root {root}, query {q:?}"
                );
            }
        }
    }
    assert!(hits > 50, "{hits} kept subgraphs");
}

#[test]
fn a_leaf_that_an_edit_freed_gives_no_price() {
    let mut mffc = AigMffc::new();
    let mut eval = Eval::new();
    let mut checked = 0;
    for seed in 0..12 {
        let mut g = random_net(seed * 977 + 3);
        let mut rng = Rng(seed + 5);
        let roots: Vec<u32> = (0..g.num_ids()).filter(|&i| g.is_and(i) && i > 8).collect();
        for root in roots {
            if !g.is_and(root) {
                continue;
            }
            let q = query(root, &mut rng);
            let mut best = Best::new(0);
            eval.eval(&g, &mut mffc, &q, &mut best);
            if best.gain < 0 {
                continue;
            }
            // the first leaf that is a gate other than the root goes: replaced by an input
            let Some(&leaf) = q.leaves.iter().find(|&&l| g.is_and(l) && l != root) else {
                continue;
            };
            let input = g.input(0);
            if g.fanins(leaf)
                .is_some_and(|f| f.iter().any(|x| x.node() == input.node()))
            {
                continue;
            }
            g.aig_replace(leaf, input, false);
            if g.is_live(leaf) {
                continue;
            }
            assert_eq!(eval.price(&g, &mut mffc, &q, best.out), None, "root {root}");
            checked += 1;
        }
    }
    assert!(checked > 2, "{checked} cases");
}
