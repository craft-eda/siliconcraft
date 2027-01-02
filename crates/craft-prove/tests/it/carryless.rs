//! Carry-less products: a chain of conditional XORs against a tree over the products.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use craft_kernel::Job;
use craft_prove::{
    Cone, Goal, Lit, MEMBER_TRIES, Outcome, ProveOpts, Rule, SharedOpts, Task, Verdict, prove,
    prove_shared,
};
use craft_sat::{BatSolver, Budget};

use crate::gen_cones::{Rng, all_values, fails, rewritten};
use crate::steps::check;

/// An error in the second circuit.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    None,
    /// The product at this number reads the next bit of `a`.
    Product(usize),
    /// The product at this number is not in the tree.
    Dropped(usize),
    /// One result bit is complemented.
    Flipped,
    /// The product at this number is wrong under one assignment of the leaves.
    Minterm(usize),
}

/// The carry-less product of two words of `n` bits: on the first side a chain
/// `r = b_i ? r ^ (a << i) : r`, on the second a balanced tree over the products, with
/// some of the XORs rewritten, and `odds` in 100 of the products.
fn product(n: usize, r: &mut Rng, (odds, fault): (usize, Fault)) -> (Cone, Vec<Goal>) {
    let mut c = Cone::new(u32::try_from(2 * n).unwrap(), 0);
    let x: Vec<Lit> = (0..2 * n)
        .map(|i| c.leaf(u32::try_from(i).unwrap()).unwrap())
        .collect();
    let (a, b) = x.split_at(n);
    let mut p = vec![Lit::FALSE; 2 * n - 1];
    for (i, &s) in b.iter().enumerate() {
        for (j, &y) in a.iter().enumerate() {
            let q = p[i + j];
            let d = match r.below(3) {
                0 => c.xor(q, y).unwrap(),
                1 => !c.xor(q, !y).unwrap(),
                _ => c.xor(!y, !q).unwrap(),
            };
            let (on, off) = (c.and(s, d).unwrap(), c.and(!s, q).unwrap());
            p[i + j] = !c.and(!on, !off).unwrap();
        }
    }
    c.second_side();
    let mut k = 0;
    let mut goals = Vec::new();
    for (w, &p) in p.iter().enumerate() {
        let mut t = Vec::new();
        for (i, &s) in b.iter().enumerate() {
            let Some(j) = w.checked_sub(i).filter(|j| *j < n) else {
                continue;
            };
            let at = if fault == Fault::Product(k) {
                (j + 1) % n
            } else {
                j
            };
            let mut l = if r.below(100) < odds {
                rewritten(&mut c, r, false, a[at], s)
            } else {
                c.and(a[at], s).unwrap()
            };
            if fault == Fault::Minterm(k) {
                let all = x.iter().fold(Lit::TRUE, |m, y| {
                    let y = y.flip(r.flip());
                    c.and(m, y).unwrap()
                });
                l = c.xor(l, all).unwrap();
            }
            if fault != Fault::Dropped(k) {
                t.push(l);
            }
            k += 1;
        }
        t.reverse();
        while t.len() > 1 {
            t = t
                .chunks(2)
                .map(|y| match *y {
                    [x, y] if r.below(3) == 0 => rewritten(&mut c, r, true, x, y),
                    [x, y] => c.xor(x, y).unwrap(),
                    _ => y[0],
                })
                .collect();
        }
        let flip = fault == Fault::Flipped && w == n;
        goals.push(Goal::Equal(
            p,
            t.first().map_or(Lit::FALSE, |&l| l.flip(flip)),
        ));
    }
    (c, goals)
}

fn opts(budget: u64) -> ProveOpts {
    ProveOpts {
        sim_words: 4,
        budget: Budget::conflicts(budget),
        escalation: 0,
        members: MEMBER_TRIES,
        local: true,
        seed: 1,
    }
}

/// The answers of the two sweeps, and the work of each.
fn both(cone: &Cone, goals: &[Goal], opts: &ProveOpts) -> [(Outcome, u64); 2] {
    let task = Task {
        cone,
        goals,
        hints: &[],
        opts,
        stop_at_open: false,
        words: &[],
    };
    let (one, many) = (Job::default(), Job::default());
    [
        (
            prove(&task, &mut BatSolver::new(), &one).unwrap(),
            one.progress().done,
        ),
        (
            prove_shared(&task, &SharedOpts::default(), &many).unwrap(),
            many.progress().done,
        ),
    ]
}

#[test]
fn every_small_product_is_proved_with_steps_that_repeat() {
    for n in 2..=6 {
        for seed in 0..6 {
            let (cone, goals) = product(n, &mut Rng(seed), (30, Fault::None));
            for (out, _) in both(&cone, &goals, &opts(1000)) {
                check(&cone, &goals, &out);
                assert!(!out.verdicts.iter().any(Verdict::is_open));
            }
        }
    }
}

#[test]
fn an_error_in_a_small_product_is_never_proved() {
    let mut wrong = 0;
    for k in 0..25 {
        for fault in [
            Fault::Product(k),
            Fault::Dropped(k),
            Fault::Minterm(k),
            Fault::Flipped,
        ] {
            let (cone, goals) = product(5, &mut Rng(k as u64), (30, fault));
            let v = all_values(&cone);
            for (out, _) in both(&cone, &goals, &opts(1000)) {
                check(&cone, &goals, &out);
                for (g, d) in goals.iter().zip(&out.verdicts) {
                    let fails = fails(&v, *g).is_some();
                    assert_eq!(matches!(d, Verdict::Refuted(_)), fails, "{fault:?}");
                    wrong += usize::from(fails);
                }
            }
        }
    }
    assert!(wrong >= 2 * 4 * 25, "{wrong}");
}

/// A solver needs a number of conflicts that grows exponentially with the terms of a parity; the
/// equations need none.
#[test]
fn a_wide_product_needs_no_search() {
    for n in [32, 64] {
        let (cone, goals) = product(n, &mut Rng(7), (0, Fault::None));
        for (out, work) in both(&cone, &goals, &opts(100)) {
            assert!(!out.verdicts.iter().any(Verdict::is_open), "{n}");
            let steps = &out.proof.steps;
            let parity = steps.iter().filter(|s| matches!(s.by, Rule::Parity(_)));
            assert!(parity.count() >= n, "{n}");
            assert!(work < 40 * (n * n) as u64, "{n}: {work}");
        }
    }
}

/// The products of the second circuit are other logic than those of the first, which has no gate
/// for them: the solver is asked about the few terms that are left, not about the parities.
#[test]
fn a_rest_of_a_few_terms_goes_to_the_solver() {
    let mut rests = 0;
    for seed in 0..8 {
        let (cone, goals) = product(8, &mut Rng(seed), (30, Fault::None));
        for (out, _) in both(&cone, &goals, &opts(1000)) {
            let rest = out.proof.parities.iter().filter(|p| !p.rest.is_empty());
            rests += rest.count();
        }
    }
    assert!(rests > 8, "{rests}");
}
