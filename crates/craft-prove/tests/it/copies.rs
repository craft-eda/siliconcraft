//! Questions with equal units: each is searched once, and every step of every unit is in the proof.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use craft_kernel::{Job, map_range, run_at};
use craft_prove::{
    Carries, Cone, Goal, Lit, MEMBER_TRIES, Outcome, ProveOpts, SharedOpts, Step, Task, Verdict,
    prove_shared,
};
use craft_sat::Budget;

use crate::fuzz::configs;
use crate::gen_cones::{Rng, all_values, nands, random};
use crate::gen_words::{Fault, Shape, arch, pair};
use crate::steps::{check, check_on};

/// A copy of a cone: what stands for each leaf, a leaf of the whole or a constant, and the gate whose first
/// operand is complemented.
pub(crate) struct Unit {
    leaves: Vec<Lit>,
    wrong: Option<u32>,
}

/// The first leaves of a cone of its own for unit `k`, a leaf of unit `k` each.
pub(crate) fn own(k: u32, leaves: u32) -> Unit {
    Unit {
        leaves: (0..leaves).map(|i| leaf(k * leaves + i)).collect(),
        wrong: None,
    }
}

/// The literal of leaf `i` in the cones of [`units`].
fn leaf(i: u32) -> Lit {
    Lit::new(i + 1, false)
}

/// Copies of `base` and its goals over `leaves` leaves: all first sides and then all second ones.
pub(crate) fn units(base: &(Cone, Vec<Goal>), leaves: u32, units: Vec<Unit>) -> (Cone, Vec<Goal>) {
    let all: Vec<_> = units.into_iter().map(|u| (base, u)).collect();
    mixed(&all, leaves)
}

/// The same with a base for each unit.
fn mixed(units: &[(&(Cone, Vec<Goal>), Unit)], leaves: u32) -> (Cone, Vec<Goal>) {
    let mut c = Cone::new(leaves, 0);
    for i in 0..leaves {
        c.leaf(i).unwrap();
    }
    let mut at: Vec<_> = { units.iter() }
        .map(|(b, _)| vec![Lit::FALSE; b.0.len()])
        .collect();
    for second in [false, true] {
        for (((of, _), u), at) in units.iter().zip(&mut at) {
            let end = u32::try_from(of.len()).unwrap();
            for n in (1..end).filter(|&n| (n >= of.split()) == second) {
                at[n as usize] = if let Some(i) = of.leaf_of(n) {
                    u.leaves[i as usize]
                } else {
                    let [a, b] = of
                        .fanins(n)
                        .map(|l| at[l.node() as usize].flip(l.is_compl()));
                    let a = a.flip(u.wrong == Some(n));
                    if of.is_xor(n) {
                        c.xor(a, b)
                    } else {
                        c.and(a, b)
                    }
                    .unwrap()
                };
            }
        }
        c.second_side();
    }
    let goals = units.iter().zip(&at).flat_map(|(((_, goals), _), at)| {
        let lit = |l: Lit| at[l.node() as usize].flip(l.is_compl());
        goals.iter().map(move |g| match *g {
            Goal::Equal(a, b) => Goal::Equal(lit(a), lit(b)),
            Goal::BothZero(a, b) => Goal::BothZero(lit(a), lit(b)),
        })
    });
    let goals = goals.collect();
    (c, goals)
}

fn opts() -> ProveOpts {
    ProveOpts {
        sim_words: 4,
        budget: Budget::conflicts(1000),
        escalation: 1_000_000,
        members: MEMBER_TRIES,
        local: true,
        seed: 1,
    }
}

fn run(cone: &Cone, goals: &[Goal], words: &[u32]) -> Outcome {
    let task = Task {
        cone,
        goals,
        hints: &[],
        opts: &opts(),
        stop_at_open: false,
        words,
    };
    let shared = SharedOpts {
        carries: Carries::Read,
        ..SharedOpts::default()
    };
    prove_shared(&task, &shared, &Job::default()).unwrap()
}

fn conflicts(out: &Outcome) -> u64 {
    out.stats.conflicts.sum(true) + out.stats.conflicts.sum(false)
}

fn is_proved(v: &Verdict) -> bool {
    matches!(v, Verdict::Proved { .. })
}

/// The values of each node under some assignments.
pub(crate) fn sampled(c: &Cone) -> Vec<Vec<bool>> {
    const ROWS: usize = 64;
    let mut r = Rng(3);
    let mut v: Vec<Vec<bool>> = vec![vec![false; ROWS]];
    for n in 1..u32::try_from(c.len()).unwrap() {
        let row = (0..ROWS).map(|k| {
            if c.leaf_of(n).is_some() {
                return r.flip();
            }
            let [a, b] = c.fanins(n).map(|l| v[l.node() as usize][k] ^ l.is_compl());
            if c.is_xor(n) { a ^ b } else { a & b }
        });
        let row = row.collect();
        v.push(row);
    }
    v
}

/// A multiply-add with its addend in the tree on one side and behind an adder on the other.
fn multiply_add() -> (Cone, Vec<Goal>) {
    let shape = Shape {
        n: 5,
        w: 11,
        c: 10,
        signed: false,
    };
    let (cone, goals, _) = pair(shape, [arch("adbnf"), arch("bwkns")], Fault::None);
    (cone, goals)
}

#[test]
fn many_equal_units_take_the_conflicts_of_one() {
    let base = multiply_add();
    let n = base.0.leaves();
    let of = |count: u32| {
        let all: Vec<Unit> = (0..count).map(|k| own(k, n)).collect();
        let (c, goals) = units(&base, count * n, all);
        let words: Vec<u32> = (0..count)
            .flat_map(|k| base.1.iter().map(move |_| k))
            .collect();
        let out = run(&c, &goals, &words);
        assert!(out.verdicts.iter().all(is_proved));
        let words = out.proof.words.len();
        assert!(words > 0 && words.is_multiple_of(count as usize), "{words}");
        if count < 64 {
            check_on(&c, &goals, &out, &sampled(&c));
        }
        assert_eq!(out.stats.copies as usize, goals.len() - base.1.len());
        assert_eq!(out.stats.asked as usize, goals.len());
        // A checker asks a solver about neighbours together, so the steps of a unit are not spread over the proof.
        let (first, second) = (
            base.0.split() - n - 1,
            u32::try_from(base.0.len()).unwrap() - base.0.split(),
        );
        let unit = |s: &Step| {
            let gate = s.a.node().max(s.b.node()) - count * n - 1;
            let gates = count * first;
            if gate < gates {
                gate / first
            } else {
                (gate - gates) / second
            }
        };
        let moves = out
            .proof
            .steps
            .windows(2)
            .filter(|w| unit(&w[0]) != unit(&w[1]));
        let moves = moves.count();
        assert!(
            moves <= 8 * count as usize,
            "{moves} of {}",
            out.proof.steps.len()
        );
        (conflicts(&out), out.proof.steps.len())
    };
    let (one, steps) = of(1);
    assert!(one > 100, "{one} conflicts");
    for count in [16, 64] {
        assert_eq!(of(count), (one, count as usize * steps), "{count} units");
    }
}

/// Four units that share leaves, all but one with the same logic. The one with another gate is asked by itself.
#[test]
fn a_unit_with_one_other_gate_is_no_copy() {
    let base = random(5, 6, (30, 30), &[]);
    let end = u32::try_from(base.0.len()).unwrap();
    let mut refuted = 0;
    for wrong in (base.0.split()..end).step_by(3) {
        for place in 0..4 {
            let of = |k: u32| Unit {
                leaves: (0..6).map(|i| leaf((2 * k + i) % 12)).collect(),
                wrong: (k == place).then_some(wrong),
            };
            let all: Vec<Unit> = (0..4).map(of).collect();
            let (c, goals) = units(&base, 12, all);
            let out = run(&c, &goals, &[]);
            check(&c, &goals, &out);
            assert!(out.verdicts.iter().all(|v| !v.is_open()));
            let own = place as usize * base.1.len()..(place as usize + 1) * base.1.len();
            for (k, v) in out.verdicts.iter().enumerate() {
                let is_refuted = matches!(v, Verdict::Refuted(_));
                assert!(!is_refuted || own.contains(&k));
                refuted += usize::from(is_refuted);
            }
            assert_ne!(out.stats.copies, 0);
        }
    }
    assert!(refuted > 30, "{refuted}");
}

/// A wrong gate that shows only when a leaf is 1. In the first unit this leaf is the constant 0, so its claim
/// holds, and that says nothing about the units in which the leaf is free or 1.
#[test]
fn a_proof_for_a_constant_leaf_is_none_for_a_free_one() {
    let mut c = Cone::new(4, 0);
    let x: Vec<Lit> = (0..4).map(|i| c.leaf(i).unwrap()).collect();
    let a = nands(&mut c, x[0], x[1]);
    c.second_side();
    let b = nands(&mut c, x[1], x[0]);
    let wrong = c.and(x[2], x[3]).unwrap();
    let b = c.xor(b, wrong).unwrap();
    let base = (c, vec![Goal::Equal(a, b)]);
    let (zero, one) = (Lit::FALSE, Lit::TRUE);
    for (stuck, holds) in [
        ([zero, leaf(4), leaf(5)], [true, false, false]),
        ([zero, one, leaf(4)], [true, false, false]),
        ([leaf(4), zero, zero], [false, true, true]),
    ] {
        let of = |(k, s): (u32, &Lit)| Unit {
            leaves: [leaf(k), leaf(k + 1), leaf(k + 6), *s].to_vec(),
            wrong: None,
        };
        let all: Vec<Unit> = (0..).zip(&stuck).map(of).collect();
        let (c, goals) = units(&base, 9, all);
        let out = run(&c, &goals, &[]);
        check(&c, &goals, &out);
        let proved: Vec<bool> = out.verdicts.iter().map(is_proved).collect();
        assert_eq!(proved, holds);
    }
}

/// Every gate looks like the one of the first unit, but two leaves are one in one unit only.
#[test]
fn units_that_join_other_leaves_are_no_copies() {
    let mut c = Cone::new(2, 0);
    let x: Vec<Lit> = (0..2).map(|i| c.leaf(i).unwrap()).collect();
    c.second_side();
    // `x ^ y`, which is 0 for one leaf.
    let b = !nands(&mut c, x[0], x[1]);
    let base = (c, vec![Goal::Equal(Lit::FALSE, b)]);
    let of = |[i, j]: [u32; 2]| Unit {
        leaves: vec![leaf(i), leaf(j)],
        wrong: None,
    };
    for (pairs, holds) in [
        ([[0, 0], [1, 2], [3, 3], [4, 4]], [true, false, true, true]),
        (
            [[0, 1], [2, 2], [3, 4], [5, 4]],
            [false, true, false, false],
        ),
    ] {
        let (c, goals) = units(&base, 6, pairs.map(of).into());
        let out = run(&c, &goals, &[]);
        check(&c, &goals, &out);
        assert_eq!(out.stats.copies, 2);
        let proved: Vec<bool> = out.verdicts.iter().map(is_proved).collect();
        assert_eq!(proved, holds);
    }
}

/// Two goals of a unit read `x` and `y`, which are equal because both are equal to `o`, and only the first of them
/// reads `o`. In the first unit all goals read one select, in the others the first one has its own, so its copy is
/// apart from the others. The copy of the other goal has `x` and `y` but not `o`: its steps rest on those of a copy
/// that was found later than the one it belongs to.
#[test]
fn a_copy_can_rest_on_the_steps_of_another_one() {
    const UNITS: u32 = 5;
    // The last ones are in a chain over `x` and `y`, which has too many for a truth table.
    const LEAVES: usize = 15;
    let leaves = UNITS * u32::try_from(LEAVES).unwrap();
    let mut c = Cone::new(leaves, 0);
    let l: Vec<Lit> = (0..leaves).map(|i| c.leaf(i).unwrap()).collect();
    let and = |c: &mut Cone, a, b| c.and(a, b).unwrap();
    let chain = |c: &mut Cone, x: Lit, l: &[Lit]| {
        l.chunks(2).fold(x, |x, l| {
            let x = c.xor(x, l[0]).unwrap();
            c.and(x, l[1]).unwrap()
        })
    };
    let selects = |k: usize, l: &[Lit]| [l[3], if k == 0 { l[3] } else { l[4] }];
    let mut sides = Vec::new();
    // The node `y` and the gate of the chain that reads it, after those of the first side.
    let mut over = Vec::new();
    for second in [false, true] {
        let mut goals = Vec::new();
        for (k, l) in l.chunks(LEAVES).enumerate() {
            let [s, t] = selects(k, l);
            let (o, x) = if second {
                let ac = and(&mut c, l[2], l[0]);
                let y = and(&mut c, ac, l[1]);
                (y, y)
            } else {
                let bc = and(&mut c, l[1], l[2]);
                let ab = and(&mut c, l[0], l[1]);
                (and(&mut c, l[0], bc), and(&mut c, ab, l[2]))
            };
            let shared = if second {
                !nands(&mut c, s, l[5])
            } else {
                c.xor(s, l[5]).unwrap()
            };
            let both = and(&mut c, o, t);
            let first = c.xor(both, x).unwrap();
            let y = x;
            let x = c.xor(x, shared).unwrap();
            over.push([y, x]);
            goals.extend([shared, first, chain(&mut c, x, &l[5..])]);
        }
        c.second_side();
        sides.push(goals);
    }
    let pairs = sides[0].iter().zip(&sides[1]);
    let goals: Vec<Goal> = pairs.map(|(a, b)| Goal::Equal(*a, *b)).collect();
    let out = run(&c, &goals, &[]);
    check_on(&c, &goals, &out, &sampled(&c));
    assert!(out.verdicts.iter().all(is_proved));
    assert_eq!(out.stats.copies, 3 * (UNITS - 1));
    let step = |l: Lit| out.proof.steps.iter().position(|s| s.a.node() == l.node());
    for [y, reads] in &over[UNITS as usize..] {
        assert!(step(*y).unwrap() < step(*reads).unwrap(), "{y:?}");
    }
}

/// A question in which less than half of the logic repeats is asked as it is: what a question asks decides its
/// patterns and so what it proves near the end of a budget.
#[test]
fn a_few_copies_change_nothing() {
    let (small, large) = (random(1, 4, (10, 4), &[]), random(2, 4, (60, 30), &[]));
    let joined = |count: u32| {
        // The large part once, and the small one `count` times.
        let mut all = vec![(&large, own(0, 4))];
        all.extend((1..=count).map(|k| (&small, own(k, 4))));
        mixed(&all, 4 * (count + 1))
    };
    let (c, goals) = joined(2);
    assert_eq!(run(&c, &goals, &[]).stats.copies, 0);
    let (c, goals) = joined(40);
    assert_ne!(run(&c, &goals, &[]).stats.copies, 0);
}

/// Small questions of random units under any budget: some copies of one, some with an error, a constant leaf or
/// joined leaves. Every verdict and step is checked against all assignments, at two thread counts.
#[test]
fn random_units_are_right_and_the_same_under_any_budget() {
    const CASES: usize = 2000;
    const LEAVES: u32 = 10;
    let all = map_range(CASES, |seed| {
        let mut r = Rng(seed as u64);
        let n = 3 + r.below(4);
        let gates = 5 + r.below(40);
        let wrong: Vec<usize> = (0..r.below(2)).map(|_| r.below(gates)).collect();
        let size = (gates, 1 + r.below(12));
        let base = random(seed as u64, u32::try_from(n).unwrap(), size, &wrong);
        let end = base.0.len();
        let is_near = r.flip();
        let of: Vec<Unit> = (0..2 + r.below(6))
            .map(|_| {
                // A random choice of leaves, without a repeat.
                let mut from: Vec<u32> = (0..LEAVES).collect();
                let mut leaves: Vec<Lit> = (0..n)
                    .map(|_| leaf(from.swap_remove(r.below(from.len()))))
                    .collect();
                // Or those of the first unit but for two: such units share logic.
                if is_near {
                    let fixed = (0..).take(n - 2).map(leaf);
                    leaves.splice(..n - 2, fixed);
                    for l in &mut leaves[n - 2..] {
                        let n = u32::try_from(n).unwrap();
                        *l = leaf(n - 2 + u32::try_from(r.below((LEAVES - n) as usize)).unwrap());
                    }
                }
                let other = r.below(n);
                match r.below(6) {
                    0 => leaves[other] = Lit::FALSE.flip(r.flip()),
                    1 => leaves[other] = leaves[0],
                    _ => {}
                }
                let wrong = (r.below(5) == 0).then(|| u32::try_from(1 + r.below(end - 1)).unwrap());
                Unit { leaves, wrong }
            })
            .collect();
        let (cone, goals) = units(&base, LEAVES, of);
        let (opts, shared) = configs(&mut r);
        let bits = 1 + r.below(6);
        let words: Vec<u32> = (0..goals.len())
            .map(|k| u32::try_from(k / bits).unwrap())
            .collect();
        let task = Task {
            cone: &cone,
            goals: &goals,
            hints: &[],
            opts: &opts,
            stop_at_open: false,
            words: if r.flip() { &words } else { &[] },
        };
        let at = |threads| {
            let run = || {
                run_at(threads, || {
                    prove_shared(&task, &shared, &Job::default()).unwrap()
                })
            };
            #[allow(clippy::disallowed_methods, reason = "one thread, joined at once")]
            let out = std::thread::scope(|s| s.spawn(run).join().unwrap());
            out.unwrap()
        };
        let out = at(1);
        assert!(out == at(3), "seed {seed}");
        check_on(&cone, &goals, &out, &all_values(&cone));
        let ample = opts.escalation == 1_000_000 && shared.refuted == u64::MAX;
        assert!(
            !ample || out.verdicts.iter().all(|v| !v.is_open()),
            "seed {seed}"
        );
        let copied = out.stats.copies as usize;
        let of = |f: fn(&Verdict) -> bool| out.verdicts.iter().filter(|v| f(v)).count();
        let is_refuted = |v: &Verdict| matches!(v, Verdict::Refuted(_));
        [
            copied,
            usize::from(copied > 0),
            of(is_proved),
            of(is_refuted),
        ]
    });
    let sum = [0, 1, 2, 3].map(|k| all.iter().map(|n| n[k]).sum::<usize>());
    assert!(
        sum[1] > CASES / 3 && sum[2] > CASES && sum[3] > CASES,
        "copies, cases with copies, proved, refuted: {sum:?}"
    );
}
