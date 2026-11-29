//! The check of an answer of the worker against its job (`logic_opt::answer`): the answer is
//! the first circuit of the check and the job the second; Equal and Differs never contradict
//! between the two orders.
//!
//! Mutations run on this file (the tests that fail for each):
//! - `can_differ` of `sc-check` asks only that the first circuit is 1 where the second is 0:
//!   `a_difference_only_the_solver_finds_is_reported_with_its_witness` and
//!   `the_verdict_is_the_same_in_either_order` (the strict implication);
//! - the witness of `decide` read negated: the same two tests (the counterexample text, and the
//!   replay of a witness that does not hold);
//! - an exhausted call read as proved in `decide`: `an_exhausted_budget_is_undecided`;
//! - the outputs read in reverse order in `compare_answer`:
//!   `several_differences_name_the_first_in_output_order` and `an_exhausted_budget_is_undecided`.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; the adder fixtures name operands by letter"
)]

use sc_bit::aiger::{Aig, AigAnd};
use sc_kernel::Job;
use sc_synth::logic_opt::answer::{Compared, compare_answer};
use sc_synth::logic_opt::{AnswerCheck, LogicOptOpts};

/// A builder of AIGs without folding, so that the gates are those that the test writes.
struct B {
    aig: Aig,
}

impl B {
    fn new(inputs: u32) -> B {
        B {
            aig: Aig {
                max_var: inputs,
                inputs: (1..=inputs).map(|v| 2 * v).collect(),
                ..Aig::default()
            },
        }
    }

    fn input(&self, k: u32) -> u32 {
        self.aig.inputs[k as usize]
    }

    fn and(&mut self, a: u32, b: u32) -> u32 {
        self.aig.max_var += 1;
        let lhs = 2 * self.aig.max_var;
        let (rhs0, rhs1) = (a.max(b), a.min(b));
        self.aig.ands.push(AigAnd { lhs, rhs0, rhs1 });
        lhs
    }

    fn xor(&mut self, a: u32, b: u32) -> u32 {
        let x = self.and(a, b ^ 1);
        let y = self.and(a ^ 1, b);
        self.and(x ^ 1, y ^ 1) ^ 1
    }

    fn out(&mut self, l: u32) {
        self.aig.outputs.push(l);
    }
}

fn opts(conflicts: u64) -> LogicOptOpts {
    LogicOptOpts {
        recipes: 1,
        accept_gain: 0.001,
        region_cuts: true,
        keep_mux: true,
        check: AnswerCheck::Prove,
        sim_words: 4,
        conflicts,
        seed: 7,
        reuse: true,
        engine: sc_synth::Engine::Worker,
    }
}

fn run(job: &Aig, answer: &Aig, conflicts: u64) -> Compared {
    compare_answer(job, answer, &opts(conflicts), 5, &Job::default()).unwrap()
}

/// Six independent groups of three inputs: the job `(a & b) & c` and the answer `a & (b & c)`,
/// except that the answer of each group in `wrong` is `(a & b) & !c`.
fn groups(wrong: &[u32]) -> (Aig, Aig) {
    let (mut job, mut ans) = (B::new(18), B::new(18));
    for g in 0..6u32 {
        let (a, b, c) = (job.input(3 * g), job.input(3 * g + 1), job.input(3 * g + 2));
        let ab = job.and(a, b);
        let o = job.and(ab, c);
        job.out(o);
        let o = if wrong.contains(&g) {
            let ab = ans.and(a, b);
            ans.and(ab, c ^ 1)
        } else {
            let bc = ans.and(b, c);
            ans.and(a, bc)
        };
        ans.out(o);
    }
    (job.aig, ans.aig)
}

/// An unsigned `n` by `n` multiplier on inputs `base..base + 2n`: the partial products added row
/// by row in the order `rows`, each row by a ripple adder. The same function in either order, so
/// the two circuits need the solver.
fn multiplier(b: &mut B, (base, n): (u32, u32), rows: &[u32]) -> Vec<u32> {
    let width = 2 * n;
    let mut acc: Vec<Option<u32>> = vec![None; width as usize];
    for &i in rows {
        let mut carry: Option<u32> = None;
        for k in i..width {
            let j = k - i;
            let pp = (j < n).then(|| {
                let (x, y) = (b.input(base + i), b.input(base + n + j));
                b.and(x, y)
            });
            let cell = &mut acc[k as usize];
            let (sum, c) = add3(b, *cell, pp, carry);
            *cell = sum;
            carry = c;
        }
    }
    acc.into_iter().map(|l| l.unwrap_or(0)).collect()
}

/// A full adder over the operands that exist.
fn add3(b: &mut B, x: Option<u32>, y: Option<u32>, z: Option<u32>) -> (Option<u32>, Option<u32>) {
    match (x, y, z) {
        (None, None, None) => (None, None),
        (Some(p), None, None) | (None, Some(p), None) | (None, None, Some(p)) => (Some(p), None),
        (Some(p), Some(q), None) | (Some(p), None, Some(q)) | (None, Some(p), Some(q)) => {
            (Some(b.xor(p, q)), Some(b.and(p, q)))
        }
        (Some(p), Some(q), Some(r)) => {
            let t = b.xor(p, q);
            let s = b.xor(t, r);
            let c1 = b.and(p, q);
            let c2 = b.and(t, r);
            (Some(s), Some(b.and(c1 ^ 1, c2 ^ 1) ^ 1))
        }
    }
}

/// A 5 by 5 multiplier with the rows added in order (the job) and in the other order (the
/// answer).
fn two_multipliers() -> (Aig, Aig) {
    let n = 5;
    let (mut job, mut ans) = (B::new(2 * n), B::new(2 * n));
    for l in multiplier(&mut job, (0, n), &[0, 1, 2, 3, 4]) {
        job.out(l);
    }
    for l in multiplier(&mut ans, (0, n), &[4, 3, 2, 1, 0]) {
        ans.out(l);
    }
    (job.aig, ans.aig)
}

/// The outputs `o<k>` that a verdict names.
fn named(c: &Compared) -> &str {
    match c {
        Compared::Differs(m) | Compared::Undecided(m) | Compared::Shape(m) => m,
        Compared::Equal | Compared::Simulated | Compared::Unchecked => "",
    }
}

#[test]
fn a_restructured_answer_is_equal() {
    let (job, ans) = groups(&[]);
    assert_eq!(run(&job, &ans, 1000), Compared::Equal);
}

#[test]
fn a_planted_difference_is_named_by_its_output() {
    let (job, ans) = groups(&[3]);
    let c = run(&job, &ans, 1000);
    assert!(matches!(c, Compared::Differs(_)), "{c:?}");
    assert!(named(&c).contains("`o3[0]`"), "{c:?}");
}

#[test]
fn several_differences_name_the_first_in_output_order() {
    let (job, ans) = groups(&[4, 1]);
    let c = run(&job, &ans, 1000);
    assert!(matches!(c, Compared::Differs(_)), "{c:?}");
    assert!(named(&c).contains("`o1[0]`"), "{c:?}");
}

/// The AND of 20 inputs in the job and 0 in the answer: the answer implies the job, not the other
/// way round, and no pattern shows the difference.
fn and_against_zero() -> (Aig, Aig) {
    let (mut job, mut ans) = (B::new(20), B::new(20));
    let mut acc = job.input(0);
    for k in 1..20 {
        let x = job.input(k);
        acc = job.and(acc, x);
    }
    job.out(acc);
    // The answer reads an input too, so the circuits have the same shape.
    let x = ans.input(0);
    let y = ans.and(x, 0);
    ans.out(y);
    (job.aig, ans.aig)
}

/// The solver finds the difference, and the witness is the one assignment that sets every input:
/// the counterexample text holds each input at 1, so a witness read wrongly shows in it (a
/// witness that does not replay would be `CHK0003`).
#[test]
fn a_difference_only_the_solver_finds_is_reported_with_its_witness() {
    let (job, ans) = and_against_zero();
    let c = run(&job, &ans, 1000);
    let Compared::Differs(m) = &c else {
        panic!("{c:?}");
    };
    assert!(m.contains("`o0[0]`"), "{m}");
    // The first 16 of the 20 inputs are listed, all at 1.
    assert_eq!(m.matches("[0]=1").count(), 16, "{m}");
    assert!(!m.contains("=0") && m.contains("and 4 more"), "{m}");
}

#[test]
fn an_exhausted_budget_is_undecided() {
    let (job, ans) = two_multipliers();
    // No conflict is allowed: the solver decides nothing that unit propagation does not.
    let c = run(&job, &ans, 0);
    assert!(matches!(c, Compared::Undecided(_)), "{c:?}");
    // With a budget the same pair is proved equal.
    assert_eq!(run(&job, &ans, 1_000_000), Compared::Equal);
}

/// Equal and Differs do not contradict between the two orders, and a difference names the same
/// output. Which outputs stay open within the budget can differ, so at a budget that leaves
/// something open only decided verdicts are compared. The strict implication (the AND of 20
/// inputs against 0) differs in one direction only, so a check that asks one direction fails it
/// in one order.
#[test]
fn the_verdict_is_the_same_in_either_order() {
    let fixtures = [
        (groups(&[]), true),
        (groups(&[3]), true),
        (groups(&[4, 1]), true),
        (and_against_zero(), true),
        (two_multipliers(), false),
    ];
    for ((job, ans), decided_at_1000) in &fixtures {
        for conflicts in [0, 1000] {
            let a = run(job, ans, conflicts);
            let b = run(ans, job, conflicts);
            let open = |c: &Compared| matches!(c, Compared::Undecided(_));
            if conflicts == 1000 && *decided_at_1000 {
                assert!(!open(&a) && !open(&b), "{a:?} against {b:?}");
            }
            if open(&a) || open(&b) {
                continue;
            }
            assert_eq!(
                std::mem::discriminant(&a),
                std::mem::discriminant(&b),
                "{conflicts}: {a:?} against {b:?}"
            );
            if let Compared::Differs(_) = a {
                // The same output is named (the text of the counterexample is not compared).
                let out = |c: &Compared| named(c).split('`').nth(1).map(str::to_owned);
                assert_eq!(out(&a), out(&b));
            }
        }
    }
}

fn run_with(check: AnswerCheck, job: &Aig, answer: &Aig, conflicts: u64) -> Compared {
    let o = LogicOptOpts {
        check,
        ..opts(conflicts)
    };
    compare_answer(job, answer, &o, 5, &Job::default()).unwrap()
}

#[test]
fn simulate_decides_nothing_the_patterns_do_not_show() {
    // The solver proves the multipliers equal at a large budget; simulation only fails to find
    // a difference, so the verdict is `Simulated` and never `Equal`, at any budget.
    let (job, ans) = two_multipliers();
    for conflicts in [0, 1_000_000] {
        assert_eq!(
            run_with(AnswerCheck::Simulate, &job, &ans, conflicts),
            Compared::Simulated
        );
    }
    assert_eq!(
        run_with(AnswerCheck::Prove, &job, &ans, 1_000_000),
        Compared::Equal
    );
}

#[test]
fn simulate_names_a_difference_the_patterns_show_and_misses_one_they_do_not() {
    let (job, ans) = groups(&[4, 1]);
    let c = run_with(AnswerCheck::Simulate, &job, &ans, 0);
    assert!(matches!(c, Compared::Differs(_)), "{c:?}");
    assert!(named(&c).contains("`o1[0]`"), "{c:?}");
    // The AND of 20 inputs against 0 differs on one pattern in 2^20: 256 patterns do not show
    // it, the solver does.
    let (job, ans) = and_against_zero();
    assert_eq!(
        run_with(AnswerCheck::Simulate, &job, &ans, 0),
        Compared::Simulated
    );
    assert!(matches!(
        run_with(AnswerCheck::Prove, &job, &ans, 1000),
        Compared::Differs(_)
    ));
}

#[test]
fn off_does_not_compare() {
    let (job, ans) = groups(&[3]);
    assert_eq!(
        run_with(AnswerCheck::Off, &job, &ans, 1000),
        Compared::Unchecked
    );
}

/// Outputs 0 to 9 are a 5 by 5 multiplier built two ways (open at a small budget); output 10 is
/// the AND of 20 more inputs in the job and 0 in the answer, which no pattern shows.
fn open_then_wrong() -> (Aig, Aig) {
    let (mut job, mut ans) = (B::new(30), B::new(30));
    for l in multiplier(&mut job, (0, 5), &[0, 1, 2, 3, 4]) {
        job.out(l);
    }
    for l in multiplier(&mut ans, (0, 5), &[4, 3, 2, 1, 0]) {
        ans.out(l);
    }
    let mut acc = job.input(10);
    for k in 11..30 {
        let x = job.input(k);
        acc = job.and(acc, x);
    }
    job.out(acc);
    let x = ans.input(10);
    let y = ans.and(x, 0);
    ans.out(y);
    (job.aig, ans.aig)
}

/// Mutation: the proof stops at its first open output (`Stop { first_undecided: true }`): the
/// wrong last output is then not asked and the answer is `Undecided`, not `Differs`.
#[test]
fn a_wrong_output_after_an_open_one_is_refused() {
    let (job, ans) = open_then_wrong();
    // The multiplier part alone is open at this budget.
    let (mjob, mans) = two_multipliers();
    let c = run_with(AnswerCheck::Prove, &mjob, &mans, 20);
    assert!(matches!(c, Compared::Undecided(_)), "{c:?}");
    let c = run_with(AnswerCheck::Prove, &job, &ans, 20);
    assert!(matches!(c, Compared::Differs(_)), "{c:?}");
    assert!(named(&c).contains("`o10[0]`"), "{c:?}");
}
