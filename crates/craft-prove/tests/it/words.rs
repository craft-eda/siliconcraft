//! Sums of products: words of two architectures that are one integer.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use craft_kernel::{Job, map_range, run_at};
use craft_prove::{
    Carries, Cone, Goal, Lit, MEMBER_TRIES, Outcome, Output, ProveOpts, Rule, SharedOpts, Task,
    Verdict, WordProof, prove_shared,
};
use craft_sat::Budget;

use crate::gen_cones::{Rng, all_values, fails};
use crate::gen_words::{Arch, Fault, Shape, arch, mul_add, pair, rare_value};
use crate::steps::check;

fn opts(budget: u64, escalation: u64) -> ProveOpts {
    ProveOpts {
        sim_words: 4,
        budget: Budget::conflicts(budget),
        escalation,
        members: MEMBER_TRIES,
        local: true,
        seed: 1,
    }
}

fn run(cone: &Cone, goals: &[Goal], opts: &ProveOpts, job: &Job) -> Outcome {
    let task = Task {
        cone,
        goals,
        hints: &[],
        opts,
        stop_at_open: false,
        words: &[],
    };
    prove_shared(&task, &SharedOpts::default(), job).unwrap()
}

fn shape(n: usize, w: usize, c: usize, signed: bool) -> Shape {
    Shape { n, w, c, signed }
}

/// The steps that are proved as the bits of a word.
fn bits(out: &Outcome) -> usize {
    let steps = out.proof.steps.iter();
    steps.filter(|s| matches!(s.by, Rule::Word(_))).count()
}

/// The second circuits that the first, AND rows with a Dadda tree and a Brent-Kung adder, is
/// compared with.
const OTHERS: [&str; 9] = [
    "adkns", "awkos", "aarns", "bwkns", "bdbos", "basns", "bwkof", "awrnf", "aasof",
];

fn golden() -> Arch {
    arch("adbns")
}

/// Shapes with at most 12 operand bits: products, sums of products, signed, narrower than the
/// product and wider.
fn small_shapes() -> Vec<Shape> {
    let mut out = Vec::new();
    for signed in [false, true] {
        out.extend([
            shape(4, 8, 0, signed),
            shape(5, 10, 0, signed),
            shape(6, 12, 0, signed),
            shape(5, 6, 0, signed),
            shape(6, 7, 0, signed),
            shape(5, 13, 0, signed),
            shape(4, 8, 4, signed),
            shape(3, 9, 6, signed),
            shape(4, 6, 4, signed),
            shape(4, 11, 3, signed),
        ]);
    }
    out
}

/// Every verdict is that of all assignments and every step repeats. Gives the bits proved as
/// words.
fn exact(cone: &Cone, goals: &[Goal], out: &Outcome) -> usize {
    check(cone, goals, out);
    bits(out)
}

#[test]
fn small_products_are_proved_with_steps_that_repeat() {
    let cases: Vec<(Shape, &str)> = small_shapes()
        .into_iter()
        .flat_map(|s| OTHERS.map(|o| (s, o)))
        .collect();
    let bits = map_range(cases.len(), |i| {
        let (s, other) = cases[i];
        let (cone, goals, _) = pair(s, [golden(), arch(other)], Fault::None);
        // With hardly a conflict for a call the words do the work.
        let mut bits = 0;
        let out = run(&cone, &goals, &opts(1, 0), &Job::default());
        bits += exact(&cone, &goals, &out);
        let out = run(&cone, &goals, &opts(100, 10_000_000), &Job::default());
        bits += exact(&cone, &goals, &out);
        assert!(!out.verdicts.iter().any(Verdict::is_open), "{s:?} {other}");
        bits
    });
    let some = bits.iter().filter(|&&b| b > 0).count();
    assert!(
        some * 2 > cases.len(),
        "{some} of {} have a word",
        cases.len()
    );
}

/// The kinds of errors, at the place `k`.
fn faults(k: usize) -> [Fault; 7] {
    [
        Fault::Product(k),
        Fault::Flip(k),
        Fault::LostCarry(k),
        Fault::Prefix(k),
        Fault::RareProduct(k),
        Fault::RareCarry(k),
        Fault::RarePrefix(k),
    ]
}

#[test]
fn an_error_in_a_small_product_is_never_proved() {
    let shapes = [
        shape(5, 10, 0, false),
        shape(5, 10, 0, true),
        shape(4, 8, 4, false),
        shape(5, 7, 0, false),
    ];
    let mut cases = Vec::new();
    for s in shapes {
        for other in ["awkos", "bwkns", "aarns"] {
            for i in 0..12 {
                let mut r = Rng(i);
                for f in faults(1 + r.below(24)) {
                    cases.push((s, other, f));
                }
            }
        }
    }
    let wrong = map_range(cases.len(), |i| {
        let (s, other, fault) = cases[i];
        let (cone, goals, _) = pair(s, [golden(), arch(other)], fault);
        let v = all_values(&cone);
        let mut words = 0;
        for budget in [1, 200] {
            let out = run(&cone, &goals, &opts(budget, 0), &Job::default());
            words += exact(&cone, &goals, &out);
        }
        (goals.iter().any(|g| fails(&v, *g).is_some()), words)
    });
    let failing = wrong.iter().filter(|w| w.0).count();
    assert!(failing * 2 > cases.len(), "{failing} of {}", cases.len());
    // The words below the error are still proved.
    let below = wrong.iter().filter(|w| w.0 && w.1 > 0).count();
    assert!(below > cases.len() / 8, "{below} of {}", cases.len());
}

/// An error under one of 2^32 assignments: no pattern shows it, so only the proof of the adders
/// and of the sum can.
#[test]
fn an_error_of_one_assignment_in_a_wide_product_is_never_proved() {
    let s = shape(16, 32, 0, false);
    let archs = [golden(), arch("bwkns")];
    let (_, _, places) = pair(s, archs, Fault::None);
    let cases: Vec<Fault> = (0..18)
        .map(|i| {
            let at = |k: usize| 1 + Rng(i).below(places[k]);
            match i % 3 {
                0 => Fault::RareProduct(at(0)),
                1 => Fault::RareCarry(at(1)),
                _ => Fault::RarePrefix(at(2)),
            }
        })
        .collect();
    let caught = map_range(cases.len(), |i| {
        let (cone, goals, _) = pair(s, archs, cases[i]);
        let out = run(&cone, &goals, &opts(50, 0), &Job::default());
        let v = value_at(&cone, rare_value);
        let mut wrong = 0;
        for (g, d) in goals.iter().zip(&out.verdicts) {
            let [a, b] = g.lits().map(|l| v[l.node() as usize] ^ l.is_compl());
            assert!(
                a == b || !matches!(d, Verdict::Proved { .. }),
                "{:?}: {g:?} is proved",
                cases[i]
            );
            wrong += usize::from(a != b);
        }
        wrong
    });
    assert!(
        caught.iter().filter(|&&n| n > 0).count() >= 15,
        "{caught:?}"
    );
}

/// `(x + y) + z` against `(y + z) + x`, where a carry of the second is wrong under one assignment.
/// With hardly a conflict and one word of patterns nothing shows the error before the words are
/// looked for: the solver has to refuse the adder.
#[test]
fn a_carry_that_nothing_has_refuted_is_refused_when_the_words_are_proved() {
    let mut words = 0;
    for seed in 0..24 {
        let mut r = Rng(seed);
        let w = [12, 16, 24, 40][r.below(4)];
        let (at, first) = (1 + r.below(w - 2), r.flip());
        let mut c = Cone::new(u32::try_from(3 * w).unwrap(), 0);
        let l: Vec<Lit> = (0..3 * w)
            .map(|i| c.leaf(u32::try_from(i).unwrap()).unwrap())
            .collect();
        let (x, y, z) = (&l[..w], &l[w..2 * w], &l[2 * w..]);
        let s = ripple(&mut c, x, y, false);
        let a = ripple(&mut c, &s, z, false);
        c.second_side();
        let all = l.iter().enumerate().fold(Lit::TRUE, |m, (i, &l)| {
            c.and(m, l.flip(!rare_value(i))).unwrap()
        });
        let s = adder(&mut c, y, z, true, first.then_some((at, all)));
        let b = adder(&mut c, &s, x, true, (!first).then_some((at, all)));
        let goals: Vec<Goal> = a.iter().zip(&b).map(|(&a, &b)| Goal::Equal(a, b)).collect();
        for budget in [0, 1, 3] {
            let o = ProveOpts {
                sim_words: 1,
                members: 2,
                seed,
                ..opts(budget, 0)
            };
            let out = run(&c, &goals, &o, &Job::default());
            let v = value_at(&c, rare_value);
            for s in &out.proof.steps {
                let [a, b] = [s.a, s.b].map(|l| v[l.node() as usize] ^ l.is_compl());
                assert_eq!(a, b, "{seed}: {s:?}");
            }
            words += out.proof.words.len();
        }
    }
    assert!(words > 24, "{words}");
}

/// The value of every node when leaf `i` has the value `leaf(i)`.
fn value_at(c: &Cone, leaf: impl Fn(usize) -> bool) -> Vec<bool> {
    let mut v = vec![false; c.len()];
    for n in 1..u32::try_from(c.len()).unwrap() {
        v[n as usize] = if let Some(i) = c.leaf_of(n) {
            leaf(i as usize)
        } else {
            let [a, b] = c.fanins(n).map(|l| v[l.node() as usize] ^ l.is_compl());
            if c.is_xor(n) { a ^ b } else { a & b }
        };
    }
    v
}

#[test]
fn wide_products_are_proved_and_the_outcome_is_the_same_at_any_thread_count() {
    for (s, other) in [
        (shape(16, 32, 0, false), "bwkns"),
        (shape(16, 32, 0, false), "awkos"),
        (shape(16, 32, 32, false), "bwkof"),
        (shape(16, 32, 0, true), "bwkns"),
        (shape(16, 16, 0, false), "bdbos"),
    ] {
        let (cone, goals, _) = pair(s, [golden(), arch(other)], Fault::None);
        let at = |threads| {
            let job = Job::default();
            let out = run_at(threads, || run(&cone, &goals, &opts(50, 0), &job)).unwrap();
            (out, job.progress().done)
        };
        let one = at(1);
        assert!(bits(&one.0) > 8);
        assert!(
            !one.0.verdicts.iter().any(Verdict::is_open),
            "{s:?} {other}"
        );
        assert!(one == at(4), "{s:?} {other}");
    }
}

/// An unsigned and a signed product with a common factor, and a parity over all operands: each
/// word is a proof of its own, and the parity is none.
#[test]
fn words_of_different_blocks_are_proved_apart() {
    let (s, t) = (shape(12, 24, 0, false), shape(12, 24, 0, true));
    let mut c = Cone::new(36, 0);
    let x: Vec<Lit> = (0..36).map(|i| c.leaf(i).unwrap()).collect();
    let make = |c: &mut Cone, arch: Arch| {
        let (mut r, _) = mul_add(c, &x[..24], s, arch, Fault::None);
        r.extend(mul_add(c, &x[12..], t, arch, Fault::None).0);
        r
    };
    let xor = |c: &mut Cone, x: &[Lit]| x.iter().fold(Lit::FALSE, |a, &l| c.xor(a, l).unwrap());
    let mut a = make(&mut c, golden());
    a.push(xor(&mut c, &x));
    c.second_side();
    let mut b = make(&mut c, arch("bwkns"));
    let halves = [xor(&mut c, &x[18..]), xor(&mut c, &x[..18])];
    b.push(c.xor(halves[0], halves[1]).unwrap());
    let goals: Vec<Goal> = a
        .iter()
        .zip(&b)
        .map(|(&a, &b)| Goal::Equal(!a, !b))
        .collect();
    let out = run(&c, &goals, &opts(50, 0), &Job::default());
    assert!(!out.verdicts.iter().any(Verdict::is_open));
    assert!(out.proof.words.len() >= 2);
    for w in &out.proof.words {
        assert!(w.bits.len() <= 24);
        for o in [Output::Sum, Output::Carry] {
            assert!(w.adders.iter().any(|a| a.output == o));
        }
    }
}

/// A block that fails costs a bounded number of conflicts, and the sweep goes on without it: the
/// goals beside it are decided as they are without the words.
#[test]
fn a_block_that_fails_is_bounded_and_leaves_the_rest_alone() {
    let s = shape(12, 24, 24, false);
    let archs = [golden(), arch("bwkof")];
    let (_, _, places) = pair(s, archs, Fault::None);
    for i in 0..4 {
        let fault = Fault::RareCarry(1 + Rng(i).below(places[1]));
        let (cone, goals, _) = pair(s, archs, fault);
        let job = Job::default();
        let out = run(&cone, &goals, &opts(50, 1000), &job);
        let v = value_at(&cone, rare_value);
        for (g, d) in goals.iter().zip(&out.verdicts) {
            let [a, b] = g.lits().map(|l| v[l.node() as usize] ^ l.is_compl());
            assert!(a == b || !matches!(d, Verdict::Proved { .. }));
        }
        let work = job.progress().done;
        assert!(work < 400_000, "{fault:?}: {work}");
    }
}

/// A sum with rows that a proof must not mix up: an operand twice, its complement, and a constant.
#[test]
fn repeated_and_complemented_rows_are_counted() {
    for seed in 0..40 {
        let mut r = Rng(seed);
        let n = 5;
        let mut c = Cone::new(10, 0);
        let x: Vec<Lit> = (0..10).map(|i| c.leaf(i).unwrap()).collect();
        let (a, b) = x.split_at(n);
        // Rows of `a`, `b`, their complements and constants, the same for both sides.
        let rows: Vec<Vec<Lit>> = (0..4)
            .map(|_| {
                let (of, flip) = ([a, b][r.below(2)], r.flip());
                let k = r.below(8);
                let bit = |i: usize| if i == k { Lit::TRUE } else { of[i].flip(flip) };
                (0..n).map(bit).collect()
            })
            .collect();
        let mut goals = Vec::new();
        let mut sums = Vec::new();
        for side in 0..2 {
            let mut order = rows.clone();
            if side == 1 {
                c.second_side();
                order.rotate_left(1 + r.below(3));
            }
            let wrong = side == 1 && seed % 4 == 3;
            let sum = order[1..].iter().fold(order[0].clone(), |s, row| {
                ripple(&mut c, &s, row, side == 1)
            });
            sums.push(sum);
            if wrong {
                sums[1][n - 1] = !sums[1][n - 1];
            }
        }
        for (&p, &q) in sums[0].iter().zip(&sums[1]) {
            goals.push(Goal::Equal(p, q));
        }
        for budget in [1, 1000] {
            let out = run(&c, &goals, &opts(budget, 0), &Job::default());
            exact(&c, &goals, &out);
        }
    }
}

/// `r + 2 m`, where `r` and `m` are the sums and the carries of three rows. All rows are 0 without
/// `on`, and `on` is 0 without `part`. The carries of the second side read the third row with `part`
/// alone, which is another function of its own and the same majority: the other two are 0 without `on`.
/// With `wrong` a second row does that too, and then it is another majority. A bit of a row is a small
/// function of six leaves.
fn masked(w: usize, wrong: bool) -> (Cone, Vec<Goal>) {
    let leaves = u32::try_from(18 * w + 2).unwrap();
    let mut c = Cone::new(leaves, 0);
    let l: Vec<Lit> = (0..leaves).map(|i| c.leaf(i).unwrap()).collect();
    let (part, other) = (l[18 * w], l[18 * w + 1]);
    let on = c.and(part, other).unwrap();
    let rows: Vec<Lit> = (0..3 * w)
        .map(|k| {
            let f = &l[6 * k..6 * k + 6];
            let [p, q, r] = [0, 2, 4].map(|i| c.and(f[i], !f[i + 1]).unwrap());
            let p = c.xor(p, q).unwrap();
            c.xor(p, r).unwrap()
        })
        .collect();
    let mut sums = Vec::new();
    for side in 0..2 {
        if side == 1 {
            c.second_side();
        }
        let (mut r, mut m) = (Vec::new(), vec![Lit::FALSE]);
        for i in 0..w {
            let of = [rows[3 * i], rows[3 * i + 1], rows[3 * i + 2]];
            let [x, y, z] = of.map(|l| c.and(l, on).unwrap());
            let p = c.xor(x, y).unwrap();
            r.push(c.xor(p, z).unwrap());
            let (mut y, mut z) = (y, z);
            if side == 1 {
                z = c.and(of[2], part).unwrap();
                if wrong {
                    y = c.and(of[1], part).unwrap();
                }
            }
            let (g, p) = (c.and(x, y).unwrap(), c.xor(x, y).unwrap());
            let t = c.and(p, z).unwrap();
            m.push(!c.and(!g, !t).unwrap());
        }
        m.truncate(w);
        // The second side adds in the other order, with other gates.
        let [a, b] = if side == 0 { [&r, &m] } else { [&m, &r] };
        sums.push(ripple(&mut c, a, b, side == 1));
    }
    let goals = sums[0].iter().zip(&sums[1]);
    let goals = goals.map(|(&a, &b)| Goal::Equal(a, b)).collect();
    (c, goals)
}

/// The two majorities are one function, and every bit is proved.
#[test]
fn a_majority_that_reads_less_is_the_same_one() {
    let (cone, goals) = masked(24, false);
    let out = run(&cone, &goals, &opts(2, 0), &Job::default());
    assert!(!out.verdicts.iter().any(Verdict::is_open));
    let v = value_at(&cone, rare_value);
    for s in &out.proof.steps {
        let [a, b] = [s.a, s.b].map(|l| v[l.node() as usize] ^ l.is_compl());
        assert_eq!(a, b, "{s:?}");
    }
}

/// A goal that no call decides ends after 1024 times the conflicts of a first call, and does not take
/// the allowance.
#[test]
fn a_hard_goal_does_not_take_the_whole_allowance() {
    let (cone, goals, _) = pair(
        shape(16, 32, 0, false),
        [golden(), arch("bwkns")],
        Fault::None,
    );
    let middle = [goals[16]];
    let o = ProveOpts {
        local: false,
        ..opts(4, 50_000_000)
    };
    let job = Job::default();
    let out = run(&cone, &middle, &o, &job);
    assert!(out.verdicts[0].is_open());
    let work = job.progress().done;
    assert!(work < 5_000_000, "{work}");
}

/// A majority that is another one is no part of a proof.
#[test]
fn a_majority_of_another_row_is_refused() {
    for budget in [0, 2, 1000] {
        let (cone, goals) = masked(1, true);
        exact(
            &cone,
            &goals,
            &run(&cone, &goals, &opts(budget, 0), &Job::default()),
        );
        let (cone, goals) = masked(24, true);
        let out = run(&cone, &goals, &opts(budget, 0), &Job::default());
        // All rows are 1 with `part` alone: the second carries are wrong.
        let value = value_at(&cone, |i| i != 18 * 24 + 1 && i % 2 == 0);
        for (g, d) in goals.iter().zip(&out.verdicts) {
            let [a, b] = g.lits().map(|l| value[l.node() as usize] ^ l.is_compl());
            assert!(a == b || !matches!(d, Verdict::Proved { .. }));
        }
    }
}

/// The number of bits that are 1 among one bit of each of many sums. The sums are the same on both
/// sides, so their chains have no open bit and are longer than the chain of the number.
#[test]
fn chains_that_are_merged_do_not_take_the_places_of_the_words() {
    const SUMS: usize = 80;
    const W: usize = 12;
    let leaves = 2 * W * SUMS;
    let mut c = Cone::new(u32::try_from(leaves).unwrap(), 0);
    let l: Vec<Lit> = (0..leaves)
        .map(|i| c.leaf(u32::try_from(i).unwrap()).unwrap())
        .collect();
    let mut numbers = Vec::new();
    for side in 0..2 {
        if side == 1 {
            c.second_side();
        }
        let mut bits: Vec<Lit> = (0..SUMS)
            .map(|k| {
                let (x, y) = l[2 * W * k..2 * W * (k + 1)].split_at(W);
                // Other gates, so that a call merges them and not their structure.
                let sum = ripple(&mut c, x, y, side == 1);
                sum[1..].iter().fold(sum[0], |a, &b| !c.and(a, b).unwrap())
            })
            .collect();
        if side == 1 {
            bits.rotate_left(SUMS / 3);
        }
        numbers.push(count(&mut c, &bits));
    }
    let goals = numbers[0].iter().zip(&numbers[1]);
    let goals: Vec<Goal> = goals.map(|(&a, &b)| Goal::Equal(a, b)).collect();
    let out = run(&c, &goals, &opts(20, 0), &Job::default());
    assert_ne!(out.proof.words.len(), 0);
}

/// The number of literals that are 1, by a tree of adders.
fn count(c: &mut Cone, bits: &[Lit]) -> Vec<Lit> {
    if let [one] = bits {
        return vec![*one];
    }
    let (a, b) = bits.split_at(bits.len() / 2);
    let (mut a, mut b) = (count(c, a), count(c, b));
    let w = a.len().max(b.len()) + 1;
    a.resize(w, Lit::FALSE);
    b.resize(w, Lit::FALSE);
    let mut k = Lit::FALSE;
    let mut out = Vec::new();
    for (a, b) in a.into_iter().zip(b) {
        let p = c.xor(a, b).unwrap();
        out.push(c.xor(p, k).unwrap());
        let (g, t) = (c.and(a, b).unwrap(), c.and(p, k).unwrap());
        k = !c.and(!g, !t).unwrap();
    }
    out
}

/// `x + y`, with the carry as three products when `other` is set.
fn ripple(c: &mut Cone, x: &[Lit], y: &[Lit], other: bool) -> Vec<Lit> {
    adder(c, x, y, other, None)
}

/// [`ripple`], with the carry out of one bit complemented when a literal is 1.
fn adder(c: &mut Cone, x: &[Lit], y: &[Lit], other: bool, wrong: Option<(usize, Lit)>) -> Vec<Lit> {
    let mut k = Lit::FALSE;
    let mut out = Vec::new();
    for (i, (&a, &b)) in x.iter().zip(y).enumerate() {
        let p = c.xor(a, b).unwrap();
        out.push(c.xor(p, k).unwrap());
        let g = c.and(a, b).unwrap();
        let t = if other {
            let (u, v) = (c.and(a, k).unwrap(), c.and(b, k).unwrap());
            !c.and(!u, !v).unwrap()
        } else {
            c.and(p, k).unwrap()
        };
        k = !c.and(!g, !t).unwrap();
        if let Some((_, l)) = wrong.filter(|w| w.0 == i) {
            k = c.xor(k, l).unwrap();
        }
    }
    out
}

/// The carries inside a word are asked only on demand, and each is the top bit of a word of its own.
#[test]
fn the_carries_inside_a_word_are_proved_on_demand() {
    let archs = [arch("adbns"), arch("adkns")];
    let (cone, goals, _) = pair(shape(12, 24, 24, false), archs, Fault::None);
    let opts = opts(10, 2000);
    let words = |goals: &[Goal], carries| {
        let task = Task {
            cone: &cone,
            goals,
            hints: &[],
            opts: &opts,
            stop_at_open: false,
            words: &[],
        };
        let shared = SharedOpts {
            carries,
            ..SharedOpts::default()
        };
        let at = |threads| {
            let job = Job::default();
            let out = run_at(threads, || prove_shared(&task, &shared, &job).unwrap()).unwrap();
            (out, job.progress().done)
        };
        let out = at(1);
        assert!(out == at(4), "carries: {carries:?}");
        assert!(!out.0.verdicts.iter().any(Verdict::is_open));
        out.0.proof.words
    };
    let none = words(&goals, Carries::None);
    let all = words(&goals, Carries::All);
    assert!(all.len() > none.len() + 4);
    // No goal reads a carry by itself, so none is needed.
    assert_eq!(words(&goals, Carries::Read), none);
    // A goal about one carry needs that one, and not all.
    let inner = all.iter().find(|w| !none.contains(w)).unwrap();
    let carry = inner.bits[inner.bits.len() - 1];
    let mut more = goals.clone();
    more.push(Goal::Equal(carry[0], carry[1]));
    let ends_there = |w: &WordProof| w.bits.last() == Some(&carry);
    assert!(!words(&more, Carries::None).iter().any(ends_there));
    let read = words(&more, Carries::Read);
    assert!(read.iter().any(ends_there));
    assert!(read.len() + 4 < all.len(), "{}", read.len());
}
