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

/// The root rule of `darLib.c:961` at the price: a subgraph whose root is the root itself is no
/// replacement. `r = (a & b) & y` is priced over its own leaves with the zero gain taken: with the
/// rule no subgraph of the class is `r` itself, with the fault (`dar_root_rule_skipped`) the
/// subgraph that is `r` is priced, with gain 0, and taken.
#[test]
fn the_root_rule_refuses_a_subgraph_that_is_the_root() {
    let build = |fault: bool| {
        let mut g = IncAig::new(3);
        let (a, b, y) = (g.input(0), g.input(1), g.input(2));
        let p = g.and(a, b);
        let r = g.and(p, y);
        g.add_output(r);
        g.aux_mut().faults.dar_root_rule_skipped = fault;
        (g, r.node(), [a.node(), b.node(), y.node(), 0])
    };
    let priced = |fault: bool| {
        let (g, root, leaves) = build(fault);
        let q = Query {
            root,
            leaves,
            // a & b & y over the variables of the leaves in this order
            truth: 0xAAAA & 0xCCCC & 0xF0F0,
            required: 10_000,
            use_zeros: true,
        };
        let (mut eval, mut mffc) = (Eval::new(), AigMffc::new());
        (0..4000u32)
            .filter(|&out| eval.price(&g, &mut mffc, &q, out).is_some())
            .count()
    };
    let (kept, faulty) = (priced(false), priced(true));
    assert_eq!(faulty, kept + 1, "the subgraph that is the root is priced");
}

/// A subgraph with a node over the root itself is never priced, so a replacement of the root never
/// reads it (no loop through a library node that hashes to the root). `r = a & b` is priced over
/// the leaves `a`, `b`, `y` with the table `a & b & y` (a table that does not hold for `r`, as
/// after an edit of the wave), and `t = r & y` exists, a reader of `r`. The subgraph `(a & b) & y`
/// has the node `a & b`, which is `r`; the rule of `assign_nums` (`darLib.c:848`) does not look up
/// a node that has the root as an operand, so the output is not found as `t` (which would price
/// the replacement of `r` by its own reader, gain 1 or more, a loop). The output is a new gate
/// over `r`, and `r` is in its own MFFC, so it counts as new too: the gain is -1 or lower
/// whatever the shape, because every node of the MFFC the subgraph reaches is counted on both
/// sides and the output is added.
#[test]
fn a_subgraph_over_the_root_is_never_priced() {
    let setup = || {
        let mut g = IncAig::new(3);
        let (a, b, y) = (g.input(0), g.input(1), g.input(2));
        let r = g.and(a, b);
        g.add_output(r);
        let t = g.and(r, y);
        g.add_output(t);
        (g, r.node(), [a.node(), b.node(), y.node(), 0])
    };
    let priced = |g: &IncAig, q: &Query| {
        let (mut eval, mut mffc) = (Eval::new(), AigMffc::new());
        let n = (0..4000u32)
            .filter(|&out| eval.price(g, &mut mffc, q, out).is_some())
            .count();
        let mut best = Best::new(0);
        eval.eval(g, &mut mffc, q, &mut best);
        (n, best.gain)
    };
    let (g, root, leaves) = setup();
    let q = Query {
        root,
        leaves,
        truth: 0xAAAA & 0xCCCC & 0xF0F0,
        required: 10_000,
        use_zeros: true,
    };
    let (n, gain) = priced(&g, &q);
    assert_eq!(n, 0, "no subgraph over the root is priced");
    assert!(gain < 0, "gain {gain}");
    // positive control: over the table `a & b` a node of the class does hash to `r`, and the rule
    // of the subgraph root (`darLib.c:961`) is what refuses it; with the fault it is priced
    let control = Query {
        truth: 0xAAAA & 0xCCCC,
        ..q
    };
    assert_eq!(
        priced(&g, &control).0,
        0,
        "the subgraph that is the root is refused"
    );
    let (mut faulty, ..) = setup();
    faulty.aux_mut().faults.dar_root_rule_skipped = true;
    assert!(
        priced(&faulty, &control).0 > 0,
        "a node of the class hashes to the root"
    );
}
