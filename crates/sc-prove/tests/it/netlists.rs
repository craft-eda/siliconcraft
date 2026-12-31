//! Multipliers as synthesis gives them: the netlist uses the range of the products, so carries agree with
//! their own inputs and top bits with each other, and the last adder is made in stages.
//!
//! `tests/cones/*.txt` are questions of the equivalence check: `leaf <node> <number>`,
//! `and|xor <node> <a> <b> <side>` with a minus for a complement, and `root <a>` for the two literals of
//! each goal. The sources are next to them.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x name literals"
)]

use std::collections::BTreeMap;

use sc_kernel::{Job, map_range, run_at};
use sc_prove::{
    Cone, Goal, Lit, MEMBER_TRIES, Outcome, ProveOpts, SharedOpts, Task, Verdict, prove_shared,
};
use sc_sat::Budget;

use crate::gen_cones::Rng;
use crate::gen_words::rare_value;
use crate::steps::check_on;

const MAC4: &str = include_str!("../cones/mac4.txt");
const MUL8X8: &str = include_str!("../cones/mul8x8.txt");
const MUL8X7: &str = include_str!("../cones/mul8x7.txt");
const MUL9X5: &str = include_str!("../cones/mul9x5.txt");

const DIV32: &str = include_str!("../cones/div32.txt");

/// An error in the gate of this number of the netlist.
#[derive(Clone, Copy, Debug)]
enum Fault {
    None,
    /// An operand is complemented.
    Flip(usize),
    /// The gate is 0: a carry or a product that is dropped.
    Zero(usize),
    /// The gate is wrong under one assignment of the leaves ([`rare_value`]).
    Rare(usize),
}

/// The question in `text`, and the number of gates of the netlist.
fn question(text: &str, fault: Fault) -> (Cone, Vec<Goal>, usize) {
    let rows: Vec<Vec<&str>> = text.lines().map(|l| l.split(' ').collect()).collect();
    let leaves = rows.iter().filter(|r| r[0] == "leaf").count();
    let mut c = Cone::new(u32::try_from(leaves).unwrap(), rows.len());
    let x: Vec<Lit> = (0..u32::try_from(leaves).unwrap())
        .map(|i| c.leaf(i).unwrap())
        .collect();
    let mut at: BTreeMap<&str, Lit> = BTreeMap::new();
    let get = |at: &BTreeMap<&str, Lit>, s: &str| {
        let n = s.trim_start_matches('-');
        at[n].flip(s != n)
    };
    let mut roots = Vec::new();
    let mut gates = 0;
    for r in &rows {
        if r[0] == "root" {
            roots.push(get(&at, r[1]));
            continue;
        }
        if r[0] == "leaf" {
            at.insert(r[1], x[r[2].parse::<usize>().unwrap()]);
            continue;
        }
        let of_netlist = r[4] == "1";
        if of_netlist {
            if gates == 0 {
                c.second_side();
            }
            gates += 1;
        }
        let is = |k: usize| of_netlist && gates == k;
        let flip = matches!(fault, Fault::Flip(k) if is(k));
        let (a, b) = (get(&at, r[2]).flip(flip), get(&at, r[3]));
        let mut l = if r[0] == "xor" {
            c.xor(a, b).unwrap()
        } else {
            c.and(a, b).unwrap()
        };
        match fault {
            Fault::Zero(k) if is(k) => l = Lit::FALSE,
            Fault::Rare(k) if is(k) => {
                let all = x.iter().enumerate().fold(Lit::TRUE, |m, (i, x)| {
                    c.and(m, x.flip(!rare_value(i))).unwrap()
                });
                l = c.xor(l, all).unwrap();
            }
            _ => {}
        }
        at.insert(r[1], l);
    }
    let goals = roots.chunks(2).map(|r| Goal::Equal(r[0], r[1])).collect();
    (c, goals, gates)
}

/// The outcome with `escalation` conflicts for the pairs that a first call leaves open.
fn run(cone: &Cone, goals: &[Goal], escalation: u64, job: &Job) -> Outcome {
    let opts = ProveOpts {
        sim_words: 16,
        budget: Budget::conflicts(1000),
        escalation,
        members: MEMBER_TRIES,
        local: true,
        seed: 1,
    };
    let task = Task {
        cone,
        goals,
        hints: &[],
        opts: &opts,
        stop_at_open: false,
    };
    prove_shared(&task, &SharedOpts::default(), job).unwrap()
}

fn ones(l: Lit) -> u64 {
    if l.is_compl() { u64::MAX } else { 0 }
}

/// The values of each node under 64 assignments: random ones, and first that of [`rare_value`] in round 0.
fn values(c: &Cone, r: &mut Rng, round: usize) -> Vec<u64> {
    let mut v = vec![0u64; c.len()];
    for n in 1..c.len() {
        let k = u32::try_from(n).unwrap();
        v[n] = if let Some(i) = c.leaf_of(k) {
            let x = [33, 11, 0]
                .iter()
                .fold(0, |x, s| x ^ (r.below(1 << 31) as u64) << s);
            let rare = u64::from(rare_value(i as usize));
            if round == 0 { x & !1 | rare } else { x }
        } else {
            let [a, b] = c.fanins(k).map(|l| v[l.node() as usize] ^ ones(l));
            if c.is_xor(k) { a ^ b } else { a & b }
        };
    }
    v
}

/// Whether each goal fails under one of many assignments.
fn fails(c: &Cone, goals: &[Goal]) -> Vec<bool> {
    let mut wrong = vec![false; goals.len()];
    let mut r = Rng(7);
    for round in 0..256 {
        let v = values(c, &mut r, round);
        for (w, g) in wrong.iter_mut().zip(goals) {
            let [a, b] = g.lits().map(|l| v[l.node() as usize] ^ ones(l));
            *w |= a != b;
        }
    }
    wrong
}

/// Repeats the steps of `out` with the values of 512 assignments.
fn repeat(c: &Cone, goals: &[Goal], out: &Outcome) {
    let mut r = Rng(11);
    let rounds: Vec<Vec<u64>> = (0..8).map(|k| values(c, &mut r, k)).collect();
    let bits = |n: usize| {
        let all = rounds.iter().map(move |v| v[n]);
        all.flat_map(|w| (0..64).map(move |i| w >> i & 1 == 1))
            .collect()
    };
    let v: Vec<Vec<bool>> = (0..c.len()).map(bits).collect();
    check_on(c, goals, out, &v);
}

/// Every bit is proved, with steps that repeat.
#[test]
fn multipliers_that_use_the_range_of_their_products_are_proved() {
    let all = [MAC4, MUL8X8, MUL8X7, MUL9X5];
    let open = map_range(all.len(), |i| {
        let (cone, goals, _) = question(all[i], Fault::None);
        assert!(!fails(&cone, &goals).contains(&true));
        let out = run(&cone, &goals, 0, &Job::default());
        repeat(&cone, &goals, &out);
        let proved = |v: &Verdict| matches!(v, Verdict::Proved { .. });
        goals.len() - out.verdicts.iter().filter(|v| proved(v)).count()
    });
    assert_eq!(open, [0; 4]);
}

/// The top bits of the sums of a step of a divider. The netlist makes each sum from the one before, so a
/// sum that is merged with that of the source is a row of the next, and the common sign of the rows is
/// not in all gates of the sums.
#[test]
fn sums_that_read_each_other_with_a_common_sign_are_proved() {
    let (cone, goals, _) = question(DIV32, Fault::None);
    assert!(!fails(&cone, &goals).contains(&true));
    let out = run(&cone, &goals, 0, &Job::default());
    repeat(&cone, &goals, &out);
    let open: Vec<usize> = { out.verdicts.iter().enumerate() }
        .filter(|(_, v)| !matches!(v, Verdict::Proved { .. }))
        .map(|(k, _)| k)
        .collect();
    assert_eq!(open, [0usize; 0]);
}

#[test]
fn the_outcome_of_a_multiplier_is_the_same_at_any_thread_count() {
    let (cone, goals, _) = question(MAC4, Fault::None);
    let at = |threads| {
        let job = Job::default();
        let out = run_at(threads, || run(&cone, &goals, 0, &job)).unwrap();
        (out, job.progress().done)
    };
    assert_eq!(at(1), at(4));
}

/// The words prove the bits, and then nothing reads the first stages of the last adder. Their pairs are hard and
/// still open, and take nothing of an allowance.
#[test]
fn pairs_that_no_open_goal_reads_take_no_conflicts() {
    let (cone, goals, _) = question(MAC4, Fault::None);
    let [none, some] = [0, 100_000].map(|escalation| {
        let job = Job::default();
        run(&cone, &goals, escalation, &job);
        job.progress().done
    });
    assert_eq!(none, some);
}

/// A job can have done much before a question: the other questions of a check, and work that was discarded.
/// How far a hard pair is tried before the words depends on the work of the question itself.
#[test]
fn the_work_of_a_job_before_a_question_changes_nothing() {
    let (cone, goals, _) = question(MAC4, Fault::None);
    let after = |before: u64| {
        let job = Job::default();
        job.charge(before).unwrap();
        let out = run(&cone, &goals, 100_000, &job);
        (out, job.progress().done - before)
    };
    assert_eq!(after(0), after(100_000_000));
}

/// An error in each gate of the netlist, the three kinds in turn: a goal that it changes is never proved.
#[test]
fn an_error_in_a_multiplier_is_never_proved() {
    let (_, _, gates) = question(MAC4, Fault::None);
    let kinds = [Fault::Flip, Fault::Zero, Fault::Rare];
    let cases: Vec<Fault> = (1..=gates).map(|k| kinds[k % 3](k)).collect();
    let caught = map_range(cases.len(), |i| {
        let (cone, goals, _) = question(MAC4, cases[i]);
        let out = run(&cone, &goals, 0, &Job::default());
        repeat(&cone, &goals, &out);
        let wrong = fails(&cone, &goals);
        for ((g, d), &w) in goals.iter().zip(&out.verdicts).zip(&wrong) {
            let proved = matches!(d, Verdict::Proved { .. });
            assert!(!(w && proved), "{:?}: {g:?} is proved", cases[i]);
        }
        (wrong.contains(&true), !out.proof.words.is_empty())
    });
    let wrong = caught.iter().filter(|c| c.0).count();
    assert!(wrong * 2 > cases.len(), "{wrong} of {}", cases.len());
    // Words are found in the wrong netlists too, below the error.
    let words = caught.iter().filter(|c| c.0 && c.1).count();
    assert!(words * 16 > cases.len(), "{words} of {}", cases.len());
}
