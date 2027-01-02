//! Tests of `prove_shared`: right, with steps that repeat, and the same at any thread count.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use std::collections::HashSet;

use craft_kernel::{Job, run_at};
use craft_prove::{
    Carries, Cause, Cone, Goal, Hint, Lit, MEMBER_TRIES, Outcome, ProveOpts, Rule, SharedOpts,
    Spent, Task, Verdict, prove_shared,
};
use craft_sat::Budget;

use crate::gen_cones::{all_values, fails, nands, random};
use crate::steps::check;

/// Tasks of a few pairs, so that a small cone takes many tasks and rounds.
const SMALL: SharedOpts = SharedOpts {
    pairs: 4,
    conflicts: 100,
    carries: Carries::None,
    refuted: u64::MAX,
    copied: false,
    small: 0,
    alone: 5,
};

fn opts(local: bool) -> ProveOpts {
    ProveOpts {
        sim_words: 1,
        budget: Budget::conflicts(1000),
        escalation: 1_000_000,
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

fn run(t: &Task<'_>, shared: &SharedOpts) -> Outcome {
    prove_shared(t, shared, &Job::default()).unwrap()
}

/// Every verdict is that of all assignments, and the steps prove what is proved.
fn right(cone: &Cone, goals: &[Goal], out: &Outcome) {
    check(cone, goals, out);
    let v = all_values(cone);
    for (g, d) in goals.iter().zip(&out.verdicts) {
        assert!(!d.is_open(), "{g:?}");
        assert_eq!(matches!(d, Verdict::Refuted(_)), fails(&v, *g).is_some());
    }
}

/// The words of a memory that keep their value or take the input: `hit ? d : q` against `hit & (d ^ q) ^ q`,
/// with an address of `bits` bits. `wrong` words take the complement of the input. After the goals of the words
/// come `large` goals that read all of them: a sum of products modulo 2.
fn memory(bits: u32, wrong: &[usize], large: usize) -> (Cone, Vec<Goal>) {
    let words = 1usize << bits;
    let mut c = Cone::new(bits + 1 + u32::try_from(words).unwrap(), 0);
    let l: Vec<Lit> = (0..c.leaves()).map(|k| c.leaf(k).unwrap()).collect();
    let (address, rest) = l.split_at(bits as usize);
    let (d, q) = (rest[0], &rest[1..]);
    let hit = |c: &mut Cone, k: usize| {
        let bits = { address.iter().enumerate() }.map(|(i, a)| a.flip(k >> i & 1 == 0));
        bits.fold(Lit::TRUE, |all, a| c.and(all, a).unwrap())
    };
    let mut first: Vec<Lit> = { q.iter().enumerate() }
        .map(|(k, q)| {
            let hit = hit(&mut c, k);
            let (new, old) = (c.and(hit, d).unwrap(), c.and(!hit, *q).unwrap());
            !c.and(!new, !old).unwrap()
        })
        .collect();
    let products = |c: &mut Cone, j: usize, and: fn(&mut Cone, Lit, Lit) -> Lit| {
        let with = q.iter().cycle().skip(j + 1);
        q.iter().zip(with).fold(Lit::FALSE, |sum, (a, b)| {
            let both = and(c, *a, *b);
            c.xor(sum, both).unwrap()
        })
    };
    first.extend((0..large).map(|j| products(&mut c, j, |c, a, b| c.and(a, b).unwrap())));
    c.second_side();
    let mut second: Vec<Lit> = { q.iter().enumerate() }
        .map(|(k, q)| {
            let hit = hit(&mut c, k);
            let new = c.xor(d.flip(wrong.contains(&k)), *q).unwrap();
            let new = c.and(hit, new).unwrap();
            c.xor(new, *q).unwrap()
        })
        .collect();
    // `a b` as `b ^ (b & !a)`.
    let other = |c: &mut Cone, a: Lit, b: Lit| {
        let rest = c.and(b, !a).unwrap();
        c.xor(b, rest).unwrap()
    };
    second.extend((0..large).map(|j| products(&mut c, j, other)));
    let goals = first
        .iter()
        .zip(&second)
        .map(|(a, b)| Goal::Equal(*a, *b))
        .collect();
    (c, goals)
}

/// The goals of a memory are small, so each is asked by itself and no pair of its gates is.
#[test]
fn small_goals_are_asked_before_any_pair() {
    let small = SharedOpts {
        small: 64,
        ..SharedOpts::default()
    };
    let (cone, goals) = memory(9, &[], 0);
    let opts = opts(true);
    let task = task(&cone, &goals, &opts);
    let [none, all] = [SharedOpts::default(), small].map(|s| run(&task, &s));
    for out in [&none, &all] {
        assert!(
            out.verdicts
                .iter()
                .all(|v| matches!(v, Verdict::Proved { .. }))
        );
    }
    assert!(none.stats.rounds > 0);
    assert_eq!(all.stats.rounds, 0);
    // One word more than the limit is not asked first.
    let less = SharedOpts { small: 4, ..small };
    assert!(run(&task, &less).stats.rounds > 0);
}

/// Small goals that are the lesser part of the logic change nothing: the pairs, the patterns and the merges
/// are those of a run without the option. A hard goal beside them can hang on that.
#[test]
fn a_few_small_goals_leave_the_sweep_as_it_is() {
    let small = SharedOpts {
        small: 64,
        ..SharedOpts::default()
    };
    let (cone, goals) = memory(5, &[], 12);
    let opts = opts(true);
    let task = task(&cone, &goals, &opts);
    let [without, with] = [SharedOpts::default(), small].map(|s| run(&task, &s));
    assert!(without.stats.rounds > 0);
    assert_eq!(with.stats, without.stats);
    assert_eq!(with.proof.steps, without.proof.steps);
    assert_eq!(with.verdicts, without.verdicts);
}

/// A small goal that fails is refuted, and the others are proved, at any thread count.
#[test]
fn a_small_goal_that_fails_is_refuted() {
    let small = SharedOpts {
        small: 64,
        ..SharedOpts::default()
    };
    let (cone, goals) = memory(3, &[2, 7], 0);
    let opts = opts(true);
    let task = task(&cone, &goals, &opts);
    let out = run(&task, &small);
    right(&cone, &goals, &out);
    let refuted = |v: &Verdict| matches!(v, Verdict::Refuted(_));
    let which: Vec<usize> = (0..8).filter(|k| refuted(&out.verdicts[*k])).collect();
    assert_eq!(which, [2, 7]);
    for threads in [1, 2, 8] {
        let again = run_at(threads, || run(&task, &small)).unwrap();
        assert_eq!(
            (&again.verdicts, &again.proof.steps),
            (&out.verdicts, &out.proof.steps)
        );
    }
}

#[test]
fn the_steps_of_many_tasks_prove_every_goal() {
    let mut rules = HashSet::new();
    for seed in 0..60 {
        let wrong: &[usize] = if seed % 3 == 0 { &[30, 110] } else { &[] };
        let (cone, goals) = random(seed, 8, (150, 90), wrong);
        for local in [false, true] {
            for shared in [SMALL, SharedOpts::default()] {
                let out = run(&task(&cone, &goals, &opts(local)), &shared);
                right(&cone, &goals, &out);
                rules.extend(out.proof.steps.iter().map(|s| s.by));
            }
        }
    }
    let some = |f: fn(&Rule) -> bool| rules.iter().any(f);
    assert!(some(|r| matches!(r, Rule::Hash(_))));
    assert!(some(|r| matches!(r, Rule::Table(_))));
    assert!(some(|r| *r == Rule::Sat));
}

#[test]
fn hints_are_asked_in_tasks_and_never_believed() {
    let (mut proved, mut refuted) = (0, 0);
    for seed in 200..230 {
        let (cone, goals) = random(seed, 8, (120, 60), &[40]);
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
        let out = run(&t, &SMALL);
        right(&cone, &goals, &out);
        proved += out.stats.hints.proved_table + out.stats.hints.proved_sat;
        refuted += out.stats.hints.refuted;
    }
    // Half of the hints name the partner of another goal: the patterns refute nearly all of them.
    assert!(proved > 0 && refuted > 600, "{proved} {refuted}");
}

/// `lanes` parities of `n` leaves, as chains up and, of ANDs, down. Each has the complement of another of its
/// leaves, so none is a copy of another one.
fn parities(lanes: u32, n: u32) -> (Cone, Vec<Goal>) {
    let mut c = Cone::new(lanes * n, 0);
    let x: Vec<Lit> = (0..lanes * n).map(|i| c.leaf(i).unwrap()).collect();
    let lanes: Vec<Vec<Lit>> = { x.chunks(n as usize).zip(1..) }
        .map(|(x, k)| (0..).zip(x).map(|(i, l)| l.flip(i == k)).collect())
        .collect();
    let up: Vec<Lit> = lanes
        .iter()
        .map(|x| x[1..].iter().fold(x[0], |a, &l| c.xor(a, l).unwrap()))
        .collect();
    c.second_side();
    let down: Vec<Lit> = lanes
        .iter()
        .map(|x| {
            x[..x.len() - 1]
                .iter()
                .rev()
                .fold(x[x.len() - 1], |a, &l| !nands(&mut c, a, l))
        })
        .collect();
    let goals = up.iter().zip(down).map(|(&a, b)| Goal::Equal(a, b));
    let goals = goals.collect();
    (c, goals)
}

#[test]
fn the_allowance_is_one_for_the_whole_cone() {
    let (cone, goals) = parities(6, 10);
    let mut o = opts(true);
    o.budget = Budget::conflicts(1);
    let open = |o: &ProveOpts| {
        let out = run(&task(&cone, &goals, o), &SMALL);
        let open = out.verdicts.iter().filter(|v| v.is_open()).count();
        (open, out.stats)
    };
    o.escalation = 0;
    let (none, stats) = open(&o);
    assert_eq!((none, stats.exhausted, stats.second_skipped), (6, true, 0));
    o.escalation = 4000;
    let (some, _) = open(&o);
    assert!(
        0 < some && some < 6,
        "{some} open: enough for some, not for all"
    );
    o.escalation = 1_000_000;
    assert_eq!(open(&o).0, 0);
    // A caller that refuses an open goal gets no escalation.
    let stop = Task {
        stop_at_open: true,
        words: &[],
        ..task(&cone, &goals, &o)
    };
    let out = run(&stop, &SMALL);
    assert!(out.stats.stopped && out.verdicts.contains(&Verdict::Open(Cause::Budget)));
}

#[test]
fn the_outcome_is_the_same_at_any_thread_count() {
    let (cone, goals) = random(7, 24, (6000, 3000), &[3000]);
    let mut o = opts(true);
    o.budget = Budget::conflicts(20);
    let shared = SharedOpts {
        pairs: 32,
        conflicts: 500,
        carries: Carries::None,
        refuted: u64::MAX,
        copied: false,
        small: 0,
        alone: 5,
    };
    let at = |threads: usize| {
        let job = Job::default();
        let t = task(&cone, &goals, &o);
        let out = run_at(threads, || prove_shared(&t, &shared, &job)).unwrap();
        (out.unwrap(), job.progress().done)
    };
    let one = at(1);
    assert!(one.0.stats.merged > 500, "{:?}", one.0.stats);
    for threads in [2, 8] {
        assert!(one == at(threads), "{threads} threads");
    }
}

/// A hard goal beside a wrong one gets the calls that the option allows, and all of them without a wrong one.
#[test]
fn a_refuted_goal_ends_the_long_search_for_the_others() {
    let (cone, goals) = parities(2, 10);
    let mut o = opts(false);
    o.budget = Budget::conflicts(10);
    o.escalation = 10_000_000;
    let few = SharedOpts {
        refuted: 20,
        ..SharedOpts::default()
    };
    let wrong = {
        let [a, b] = goals[0].lits();
        vec![Goal::Equal(a, !b), goals[1]]
    };
    let ends = |goals: &[Goal], shared: &SharedOpts| {
        let out = run(&task(&cone, goals, &o), shared);
        check(&cone, goals, &out);
        out.verdicts
            .iter()
            .map(Verdict::is_open)
            .collect::<Vec<bool>>()
    };
    assert_eq!(ends(&goals, &few), [false, false]);
    assert_eq!(ends(&wrong, &SharedOpts::default()), [false, false]);
    assert_eq!(ends(&wrong, &few), [false, true]);
}

#[test]
fn a_job_that_runs_out_of_work_stops_the_run() {
    let (cone, goals) = parities(4, 10);
    let o = opts(true);
    let job = Job::new(Some(3));
    let e = prove_shared(&task(&cone, &goals, &o), &SMALL, &job).unwrap_err();
    let craft_prove::ProveError::Job(d) = e else {
        panic!("{e:?}");
    };
    assert_eq!(d.code().as_str(), "KRN0002");
}

/// The parity of ten leaves as `up` and `down` (see [`parities`]), and `n` goals over it, each with
/// a leaf of its own.
fn over_a_hard_pair(n: u32) -> (Cone, Vec<Goal>) {
    let mut c = Cone::new(10 + 2 * n, 0);
    let x: Vec<Lit> = (0..10 + 2 * n).map(|i| c.leaf(i).unwrap()).collect();
    let (x, y) = x.split_at(10);
    let up = x[1..].iter().fold(x[0], |a, &l| c.xor(a, l).unwrap());
    let a: Vec<Lit> = y
        .chunks(2)
        .map(|y| {
            let t = c.and(up, y[0]).unwrap();
            c.and(t, y[1]).unwrap()
        })
        .collect();
    c.second_side();
    let down = x[..9].iter().rev().fold(x[9], |a, &l| !nands(&mut c, a, l));
    let goals = y
        .chunks(2)
        .zip(a)
        .map(|(y, a)| {
            let t = c.and(y[1], y[0]).unwrap();
            Goal::Equal(a, c.and(t, down).unwrap())
        })
        .collect();
    (c, goals)
}

#[test]
fn a_hard_pair_gets_more_effort_before_what_is_over_it() {
    let (cone, goals) = over_a_hard_pair(200);
    let mut o = opts(true);
    o.budget = Budget::conflicts(100);
    let job = Job::default();
    let out = prove_shared(&task(&cone, &goals, &o), &SMALL, &job).unwrap();
    assert!(
        out.verdicts
            .iter()
            .all(|v| matches!(v, Verdict::Proved { .. }))
    );
    // Each goal asked with the hard pair open would take the whole budget of a call.
    let work = job.progress().done;
    assert!(work < 200 * 100, "{work}");
}

/// The counts say what took the conflicts, whether they were taken from the allowance, and how many open
/// pairs everything else waited for.
#[test]
fn the_conflicts_are_counted_by_step() {
    let (cone, goals) = over_a_hard_pair(200);
    let mut o = opts(true);
    o.budget = Budget::conflicts(100);
    let at = |escalation: u64| {
        let o = ProveOpts { escalation, ..o };
        let job = Job::default();
        let stats = prove_shared(&task(&cone, &goals, &o), &SMALL, &job)
            .unwrap()
            .stats;
        let c = stats.conflicts;
        let all: u64 = Spent::ALL.iter().map(|s| c.of(*s)).sum();
        assert_eq!(all, c.sum(true) + c.sum(false));
        // The rest of the work is one unit for each pair.
        assert!(all > 0 && all <= job.progress().done);
        stats
    };
    let some = at(1_000_000);
    assert_eq!(some.spots, [1, 0]);
    assert!(some.conflicts.of(Spent::Roots) > 100, "{some:?}");
    assert_eq!(some.conflicts.sum(true), some.conflicts.of(Spent::Roots));
    let none = at(0);
    assert_eq!(none.spots, [1, 1]);
    assert_eq!(none.conflicts.sum(true), 0);
    assert!(none.conflicts.of(Spent::Waiting) > 0, "{none:?}");
}

/// Whether at least half of `x` are 1, from a table of the literals so far and how many of them are.
fn half(c: &mut Cone, x: &[Lit]) -> Lit {
    let mut least = vec![Lit::FALSE; x.len() / 2 + 1];
    least[0] = Lit::TRUE;
    for &l in x {
        for k in (1..least.len()).rev() {
            let one = c.and(l, least[k - 1]).unwrap();
            least[k] = !c.and(!one, !least[k]).unwrap();
        }
    }
    least[x.len() / 2]
}

/// `stages` calls of [`half`], each over the result of the one before and seven leaves of its own from
/// leaf 1 on, which it takes backwards with `back`.
fn halves(c: &mut Cone, x: &[Lit], back: bool) -> Lit {
    x[1..].chunks(7).fold(x[0], |before, x| {
        let mut x: Vec<Lit> = std::iter::once(before).chain(x.iter().copied()).collect();
        if back {
            x.reverse();
        }
        half(c, &x)
    })
}

/// A first side that reads the logic of the second: `u ? down : up` against `down`, as when an undefined
/// bit of one circuit has the value of a signal of the other. Hashing merges all of the second side, so
/// what is left is the equality of two nodes of the first.
#[test]
fn equal_nodes_of_the_first_side_are_merged_when_the_second_side_is_merged_already() {
    const STAGES: u32 = 16;
    let n = 2 + 7 * STAGES;
    let mut c = Cone::new(n, 0);
    let x: Vec<Lit> = (0..n).map(|i| c.leaf(i).unwrap()).collect();
    let (u, x) = (x[0], &x[1..]);
    let up = halves(&mut c, x, false);
    let down = halves(&mut c, x, true);
    let (on, off) = (c.and(u, down).unwrap(), c.and(!u, up).unwrap());
    let a = !c.and(!on, !off).unwrap();
    c.second_side();
    let b = halves(&mut c, x, true);
    // A stage takes fewer conflicts than a call has, and the goal alone more.
    let o = ProveOpts {
        budget: Budget::conflicts(200),
        escalation: 0,
        ..opts(true)
    };
    let goals = [Goal::Equal(a, b)];
    let ask = |copied: bool| {
        let shared = SharedOpts {
            copied,
            ..SharedOpts::default()
        };
        run(&task(&c, &goals, &o), &shared)
    };
    assert!(ask(false).verdicts[0].is_open());
    let out = ask(true);
    let v = &out.verdicts[0];
    assert!(matches!(v, Verdict::Proved { .. }), "{v:?}");
    // The stages one after the other, not the goal in one call.
    let calls = out.proof.steps.iter().filter(|s| s.by == Rule::Sat);
    assert!(calls.count() > STAGES as usize);
}

/// `n` gates `x_k & (r & s)` against `(x_k & r) & s`, with `r` and `s` each 1 only when eight
/// leaves are: every gate is 0 on nearly every pattern, so all of them are in one class. With
/// `tree` the second side builds `r` and `s` as trees, which only the solver proves.
fn rare(n: u32, tree: bool) -> (Cone, Vec<Goal>) {
    let mut c = Cone::new(16 + n, 0);
    let x: Vec<Lit> = (0..16 + n).map(|i| c.leaf(i).unwrap()).collect();
    let chain = |c: &mut Cone, x: &[Lit]| x[1..].iter().fold(x[0], |a, &l| c.and(a, l).unwrap());
    let (mut r, mut s) = (chain(&mut c, &x[..8]), chain(&mut c, &x[8..16]));
    let rs = c.and(r, s).unwrap();
    let a: Vec<Lit> = x[16..].iter().map(|&l| c.and(l, rs).unwrap()).collect();
    c.second_side();
    if tree {
        let halves = |c: &mut Cone, x: &[Lit]| {
            let (p, q) = (
                chain(c, &[x[1], x[3], x[5], x[7]]),
                chain(c, &[x[0], x[2], x[4], x[6]]),
            );
            c.and(p, q).unwrap()
        };
        (r, s) = (halves(&mut c, &x[..8]), halves(&mut c, &x[8..16]));
    }
    let goals = x[16..]
        .iter()
        .zip(a)
        .map(|(&l, a)| {
            let t = c.and(l, r).unwrap();
            Goal::Equal(a, c.and(t, s).unwrap())
        })
        .collect();
    (c, goals)
}

#[test]
fn a_gate_is_matched_by_its_place_where_the_patterns_do_not_tell_nodes_apart() {
    // Without the match over the whole first side the class search asks the solver about each
    // gate; `r` and `s` themselves are a few calls.
    for (tree, most) in [(false, 90), (true, 30)] {
        let (cone, goals) = rare(100, tree);
        let o = opts(true);
        let job = Job::default();
        let out = prove_shared(&task(&cone, &goals, &o), &SMALL, &job).unwrap();
        assert!(
            out.verdicts
                .iter()
                .all(|v| matches!(v, Verdict::Proved { .. }))
        );
        let table = out
            .proof
            .steps
            .iter()
            .filter(|s| matches!(s.by, Rule::Table(_)))
            .count();
        assert!(table >= 100, "{table} matches");
        let work = job.progress().done;
        assert!(work <= most, "tree {tree}: {work} calls and conflicts");
    }
}

#[test]
fn a_task_without_conflicts_still_asks_one_pair() {
    let (cone, goals) = parities(3, 6);
    let pairs = goals.iter().map(|g| g.lits());
    let hints: Vec<Hint> = pairs.map(|[a, b]| Hint { a, b }).collect();
    let o = opts(false);
    let shared = SharedOpts {
        pairs: 4,
        conflicts: 0,
        carries: Carries::None,
        refuted: u64::MAX,
        copied: false,
        small: 0,
        alone: 5,
    };
    for hints in [&[][..], &hints] {
        let t = Task {
            hints,
            ..task(&cone, &goals, &o)
        };
        let out = run(&t, &shared);
        right(&cone, &goals, &out);
        let h = out.stats.hints;
        assert_eq!(h.proved_sat + h.proved_table, hints.len() as u64);
    }
}

#[test]
fn a_task_stops_at_the_work_that_is_left() {
    // Eight goals of thousands of conflicts each, one task for each at least.
    let (cone, goals) = parities(8, 12);
    let mut o = opts(false);
    o.budget = Budget::conflicts(1_000_000);
    let shared = SharedOpts::default();
    let done = |threads| {
        let job = Job::new(Some(200));
        let t = task(&cone, &goals, &o);
        let out = run_at(threads, || prove_shared(&t, &shared, &job)).unwrap();
        assert!(matches!(out, Err(craft_prove::ProveError::Job(_))));
        job.progress().done
    };
    let one = done(1);
    assert!((200..=402).contains(&one), "{one}");
    assert_eq!(done(4), one);
}

#[test]
fn the_gates_above_a_match_are_hashed() {
    let mut c = Cone::new(22, 0);
    let x: Vec<Lit> = (0..22).map(|i| c.leaf(i).unwrap()).collect();
    // A chain over a gate, each gate with a leaf of its own: too wide for a truth table.
    let chain = |c: &mut Cone, a: Lit| {
        x[2..].chunks(2).fold(a, |a, y| {
            let t = c.and(a, y[0]).unwrap();
            c.xor(t, y[1]).unwrap()
        })
    };
    let a = c.xor(x[0], x[1]).unwrap();
    let a = chain(&mut c, a);
    c.second_side();
    let (p, q) = (c.and(x[0], !x[1]).unwrap(), c.and(!x[0], x[1]).unwrap());
    let b = !c.and(!p, !q).unwrap();
    let b = chain(&mut c, b);
    let goals = [Goal::Equal(a, b)];
    let out = run(&task(&c, &goals, &opts(true)), &SMALL);
    assert!(matches!(out.verdicts[..], [Verdict::Proved { .. }]));
    let hashed = out
        .proof
        .steps
        .iter()
        .filter(|s| matches!(s.by, Rule::Hash(_)))
        .count();
    assert!(hashed >= 10, "{:?}", out.proof.steps);
}
