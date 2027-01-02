//! Tests of `prove` and `simulate`.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use craft_kernel::Job;
use craft_prove::{
    Cause, Cone, Goal, Hint, Lit, MEMBER_TRIES, Outcome, ProveOpts, Rule, Task, Verdict, prove,
    simulate,
};
use craft_sat::{BatSolver, Budget};

use crate::gen_cones::{all_values, fails, nands, random};
use crate::steps::check;

fn opts(local: bool) -> ProveOpts {
    ProveOpts {
        sim_words: 1,
        budget: Budget::conflicts(1000),
        escalation: 100_000,
        members: if local { MEMBER_TRIES } else { 1 },
        local,
        seed: 1,
    }
}

fn task<'a>(cone: &'a Cone, goals: &'a [Goal], opts: &'a ProveOpts) -> Task<'a> {
    Task {
        cone,
        goals,
        hints: &[],
        opts,
        stop_at_open: false,
        words: &[],
    }
}

fn run(t: &Task<'_>) -> Outcome {
    prove(t, &mut BatSolver::new(), &Job::default()).unwrap()
}

#[test]
fn the_steps_prove_every_goal_and_every_verdict_is_right() {
    let mut rules = std::collections::HashSet::new();
    for seed in 0..60 {
        let wrong: &[usize] = if seed % 3 == 0 { &[30, 55] } else { &[] };
        let (cone, goals) = random(seed, 8, (70, 40), wrong);
        let v = all_values(&cone);
        for local in [false, true] {
            let out = run(&task(&cone, &goals, &opts(local)));
            check(&cone, &goals, &out);
            assert!(!out.verdicts.iter().any(Verdict::is_open), "{seed}");
            for (g, d) in goals.iter().zip(&out.verdicts) {
                let refuted = matches!(d, Verdict::Refuted(_));
                assert_eq!(refuted, fails(&v, *g).is_some(), "{seed} {g:?}");
            }
            rules.extend(out.proof.steps.iter().map(|s| s.by));
        }
    }
    let some = |f: fn(&Rule) -> bool| rules.iter().any(f);
    assert!(some(|r| matches!(r, Rule::Hash(_))));
    assert!(some(|r| matches!(r, Rule::Table(_))));
    assert!(some(|r| *r == Rule::Sat));
}

#[test]
fn hints_are_asked_first_and_never_believed() {
    let (mut proved, mut refuted) = (0, 0);
    for seed in 100..130 {
        let (cone, goals) = random(seed, 8, (70, 30), &[40]);
        // Each goal as a hint, and the same literal against the partner of the next goal.
        let pairs: Vec<[Lit; 2]> = goals.iter().map(|g| g.lits()).collect();
        let hints: Vec<Hint> = pairs
            .iter()
            .zip(pairs.iter().cycle().skip(1))
            .flat_map(|(p, q)| [Hint { a: q[0], b: p[1] }, Hint { a: p[0], b: p[1] }])
            .collect();
        let o = opts(seed % 2 == 0);
        let t = Task {
            hints: &hints,
            ..task(&cone, &goals, &o)
        };
        let out = run(&t);
        check(&cone, &goals, &out);
        assert!(!out.verdicts.iter().any(Verdict::is_open));
        let h = out.stats.hints;
        proved += h.proved_table + h.proved_sat;
        refuted += h.refuted;
    }
    assert!(proved > 0 && refuted > 0, "{proved} {refuted}");
}

/// The parity of the leaves as a chain up and, of ANDs, as a chain down: a goal that needs
/// conflicts.
fn parity(n: u32) -> (Cone, Vec<Goal>) {
    let mut c = Cone::new(n, 0);
    let x: Vec<Lit> = (0..n).map(|i| c.leaf(i).unwrap()).collect();
    let up = x[1..].iter().fold(x[0], |a, &l| c.xor(a, l).unwrap());
    c.second_side();
    let down = x
        .iter()
        .rev()
        .skip(1)
        .fold(*x.last().unwrap(), |a, &l| !nands(&mut c, a, l));
    (c, vec![Goal::Equal(up, down), Goal::Equal(x[0], x[0])])
}

#[test]
fn a_spent_budget_leaves_a_goal_open_and_the_allowance_decides_it() {
    let (cone, goals) = parity(10);
    let mut o = opts(false);
    o.budget = Budget::conflicts(0);
    o.escalation = 0;
    let out = run(&task(&cone, &goals, &o));
    let none = Verdict::Proved { steps: 0 };
    assert_eq!(out.verdicts, [Verdict::Open(Cause::Budget), none.clone()]);
    assert!(out.stats.exhausted && !out.stats.stopped);
    // A caller that refuses an open goal is not kept waiting for the rest.
    let stop = Task {
        stop_at_open: true,
        words: &[],
        ..task(&cone, &goals, &o)
    };
    let out = run(&stop);
    assert_eq!(out.verdicts[1], Verdict::Open(Cause::NotAsked));
    assert_eq!((out.stats.stopped, out.stats.asked), (true, 1));
    o.escalation = 1_000_000;
    let out = run(&task(&cone, &goals, &o));
    check(&cone, &goals, &out);
    assert!(matches!(out.verdicts[0], Verdict::Proved { steps } if steps > 0));
}

#[test]
fn a_hint_that_the_budget_leaves_open_is_asked_again_by_the_escalation() {
    let (cone, goals) = parity(10);
    let [a, b] = goals[0].lits();
    let hints = [Hint { a, b }];
    let mut o = opts(false);
    o.budget = Budget::conflicts(0);
    let t = Task {
        hints: &hints,
        ..task(&cone, &goals, &o)
    };
    let out = run(&t);
    check(&cone, &goals, &out);
    assert_eq!((out.stats.hints.given, out.stats.hints.open), (1, 1));
    assert!(matches!(out.verdicts[0], Verdict::Proved { .. }));
    // With a budget the hint is proved by its own call.
    o.budget = Budget::conflicts(100_000);
    let t = Task {
        hints: &hints,
        ..task(&cone, &goals, &o)
    };
    let h = run(&t).stats.hints;
    assert_eq!((h.proved_sat, h.proved_table, h.open), (1, 0, 0));
}

#[test]
fn both_zero_asks_whether_either_literal_can_be_1() {
    let mut c = Cone::new(2, 4);
    let (x, y) = (c.leaf(0).unwrap(), c.leaf(1).unwrap());
    let p = c.and(x, y).unwrap();
    let never = c.and(p, !x).unwrap();
    c.second_side();
    let q = c.and(!x, !y).unwrap();
    let nor = c.and(q, y).unwrap();
    // Equal functions, but both can be 1: not what is asked.
    let goals = [
        Goal::BothZero(never, nor),
        Goal::BothZero(never, q),
        Goal::BothZero(p, p),
    ];
    let o = opts(true);
    let t = task(&c, &goals, &o);
    let out = run(&t);
    check(&c, &goals, &out);
    assert!(matches!(out.verdicts[0], Verdict::Proved { steps: 2.. }));
    assert_eq!(
        out.verdicts[1],
        Verdict::Refuted([false; 2].into_iter().collect())
    );
    assert_eq!(
        out.verdicts[2],
        Verdict::Refuted([true; 2].into_iter().collect())
    );
    // Patterns alone do not answer it.
    let sim = simulate(&t).unwrap();
    assert!(
        sim.verdicts
            .iter()
            .all(|v| *v == Verdict::Open(Cause::NotAsked))
    );
}

#[test]
fn patterns_alone_refute_and_never_prove() {
    let (cone, goals) = random(3, 8, (70, 40), &[30]);
    let v = all_values(&cone);
    let o = opts(false);
    let out = simulate(&task(&cone, &goals, &o)).unwrap();
    check(&cone, &goals, &out);
    let refuted = out.verdicts.iter().filter(|d| !d.is_open()).count();
    assert!(refuted > 0);
    assert!(refuted <= goals.iter().filter(|g| fails(&v, **g).is_some()).count());
    assert_eq!(out.proof.steps, []);
}
