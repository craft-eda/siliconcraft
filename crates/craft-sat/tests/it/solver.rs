//! Tests of the solver interface through the in-process engine.

#![allow(clippy::unwrap_used)]

use craft_kernel::{Job, determinism_check, try_map};
use craft_sat::benchset::{self, Instance};
use craft_sat::{BatSolver, Budget, Lit, SatResult, SatSolver, Var};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

fn pos(v: u32) -> Lit {
    Lit::pos(Var(v))
}

fn neg(v: u32) -> Lit {
    Lit::neg(Var(v))
}

fn solve(s: &mut BatSolver, assumptions: &[Lit]) -> SatResult {
    s.solve(assumptions, Budget::UNLIMITED, &Job::default())
        .unwrap()
}

#[test]
fn sat_gives_a_model_that_satisfies_the_clauses() {
    let mut s = BatSolver::new();
    let clauses = [
        vec![pos(0), pos(1)],
        vec![neg(0), pos(2)],
        vec![neg(1), neg(2)],
    ];
    for c in &clauses {
        s.add_clause(c);
    }
    let SatResult::Sat(m) = solve(&mut s, &[]) else {
        panic!("expected sat");
    };
    assert_eq!(m.len(), 3);
    for c in &clauses {
        assert!(c.iter().any(|&l| m.lit_value(l)), "{c:?}");
    }
}

#[test]
fn assumptions_are_honoured_in_the_model() {
    let mut s = BatSolver::new();
    s.add_clause(&[pos(0), pos(1)]);
    let SatResult::Sat(m) = solve(&mut s, &[neg(0)]) else {
        panic!("expected sat");
    };
    assert!(!m.value(Var(0)));
    assert!(m.value(Var(1)));
}

#[test]
fn unsat_core_names_the_failing_assumptions() {
    let mut s = BatSolver::new();
    s.add_clause(&[neg(0), neg(1)]);
    s.add_clause(&[pos(2), pos(3)]);
    // Variables 2 and 3 are free assumptions that must stay out of the core.
    let res = solve(&mut s, &[pos(3), pos(1), neg(2), pos(0)]);
    assert_eq!(res, SatResult::Unsat(vec![pos(0), pos(1)]));
    // The solver stays usable: the same clauses are satisfiable without the core.
    assert!(matches!(solve(&mut s, &[pos(0)]), SatResult::Sat(_)));
}

#[test]
fn unsat_without_assumptions_has_an_empty_core() {
    let mut s = BatSolver::new();
    s.add_clause(&[pos(0)]);
    s.add_clause(&[neg(0)]);
    assert_eq!(solve(&mut s, &[]), SatResult::Unsat(Vec::new()));
    assert_eq!(solve(&mut s, &[pos(5)]), SatResult::Unsat(Vec::new()));
}

#[test]
fn assumption_over_a_new_variable_creates_it() {
    let mut s = BatSolver::new();
    s.add_clause(&[pos(0)]);
    let SatResult::Sat(m) = solve(&mut s, &[pos(4)]) else {
        panic!("expected sat");
    };
    assert_eq!(s.num_vars(), 5);
    assert!(m.value(Var(4)));
}

#[test]
fn budget_exhaustion_is_a_result_with_its_own_code() {
    let php = benchset::pigeonhole(8);
    let mut s = BatSolver::new();
    php.load(&mut s);
    let res = s
        .solve(&[], Budget::conflicts(100), &Job::default())
        .unwrap();
    assert_eq!(res, SatResult::Exhausted);
    let used = s.stats().last_conflicts;
    assert!((100..200).contains(&used), "used {used} conflicts");
    let d = SatResult::exhausted_diagnostic("php-8");
    assert_eq!(d.code().as_str(), "SAT0001");
    assert_eq!(d.message, "conflict budget exhausted for php-8");
    // An exhausted call leaves the solver sound: a bigger budget finishes the job.
    let again = s.solve(&[], Budget::UNLIMITED, &Job::default()).unwrap();
    assert_eq!(again, SatResult::Unsat(Vec::new()));
}

#[test]
fn exhaustion_happens_at_the_same_point_every_time() {
    let run = || {
        let mut s = BatSolver::new();
        benchset::pigeonhole(8).load(&mut s);
        let r = s
            .solve(&[], Budget::conflicts(300), &Job::default())
            .unwrap();
        (r, s.stats())
    };
    assert_eq!(run(), run());
}

#[test]
fn the_job_is_charged_conflicts_plus_one_per_call() {
    let php = benchset::pigeonhole(6);
    let mut s = BatSolver::new();
    php.load(&mut s);
    let job = Job::default();
    s.solve(&[], Budget::UNLIMITED, &job).unwrap();
    assert_eq!(job.progress().done, s.stats().conflicts + 1);
    assert!(s.stats().conflicts > 0);
}

#[test]
fn an_unlimited_call_is_bounded_by_the_job() {
    let mut s = BatSolver::new();
    // Unbounded, this takes thousands of conflicts.
    benchset::pigeonhole(8).load(&mut s);
    let job = Job::new(Some(50));
    let err = s.solve(&[], Budget::UNLIMITED, &job).unwrap_err();
    assert_eq!(err.code().as_str(), "KRN0002");
    // The search stopped on the job's units, not after running to the end.
    let used = s.stats().last_conflicts;
    assert!((49..150).contains(&used), "used {used} conflicts");
    assert_eq!(job.progress().done, used + 1);
}

#[test]
fn a_job_with_room_does_not_change_the_answer() {
    let mut s = BatSolver::new();
    benchset::pigeonhole(6).load(&mut s);
    let r = s
        .solve(&[], Budget::UNLIMITED, &Job::new(Some(1_000_000)))
        .unwrap();
    assert_eq!(r, SatResult::Unsat(Vec::new()));
}

#[test]
fn a_cancelled_job_does_not_start_a_search() {
    let mut s = BatSolver::new();
    benchset::pigeonhole(7).load(&mut s);
    let job = Job::default();
    job.cancel();
    let err = s.solve(&[], Budget::UNLIMITED, &job).unwrap_err();
    assert_eq!(err.code().as_str(), "KRN0003");
    assert_eq!(s.stats().calls, 0);
}

fn run_instance(inst: &Instance) -> Vec<SatResult> {
    let mut s = BatSolver::new();
    inst.load(&mut s);
    inst.queries
        .iter()
        .map(|q| {
            s.solve(q, Budget::conflicts(5_000), &Job::default())
                .unwrap()
        })
        .collect()
}

#[test]
fn results_are_identical_at_any_thread_count() {
    // Small on purpose: the whole set runs in seconds.
    let mut set = Vec::new();
    for w in [4, 8, 16, 32] {
        set.push(benchset::adders(w));
        set.push(benchset::adders_wrong(w));
    }
    for w in [3, 4, 5, 6, 7, 8] {
        set.push(benchset::multipliers(w));
    }
    for n in [50, 75, 100, 125, 150, 175] {
        for s in 0..6 {
            set.push(benchset::random_3sat(
                n,
                20_261_025 + u64::from(n) * 100 + s,
            ));
        }
    }
    for n in [5, 6, 7, 8] {
        set.push(benchset::pigeonhole(n));
    }
    let small: Vec<&Instance> = set
        .iter()
        .filter(|i| i.num_vars <= 400 || i.name.starts_with("adder"))
        .collect();
    assert!(small.len() > 10);
    let out = determinism_check(|| try_map(&small, |_, inst| Ok(run_instance(inst))).unwrap());
    // The set holds all three outcomes, so the comparison is not about one shape.
    let all: Vec<&SatResult> = out.iter().flatten().collect();
    assert!(all.iter().any(|r| matches!(r, SatResult::Sat(_))));
    assert!(all.iter().any(|r| matches!(r, SatResult::Unsat(_))));
    assert!(all.iter().any(|r| matches!(r, SatResult::Exhausted)));
}

#[test]
fn the_adder_miters_decide_as_designed() {
    let mut s = BatSolver::new();
    let eq = benchset::adders(8);
    eq.load(&mut s);
    for q in &eq.queries {
        assert!(matches!(solve(&mut s, q), SatResult::Unsat(c) if c == *q));
    }
    let mut s = BatSolver::new();
    let wrong = benchset::adders_wrong(8);
    wrong.load(&mut s);
    let verdicts: Vec<bool> = wrong
        .queries
        .iter()
        .map(|q| matches!(solve(&mut s, q), SatResult::Sat(_)))
        .collect();
    assert_eq!(verdicts[..4], [false; 4]);
    assert!(verdicts[4]);
}

/// Truth of `clauses` under assumptions, by trying every assignment.
fn brute_force(n: u32, clauses: &[Vec<Lit>], assumptions: &[Lit]) -> bool {
    (0u32..1 << n).any(|bits| {
        let val = |l: Lit| ((bits >> l.var().0) & 1 == 1) != l.is_neg();
        assumptions.iter().all(|&l| val(l)) && clauses.iter().all(|c| c.iter().any(|&l| val(l)))
    })
}

fn lit_strategy(n: u32) -> impl Strategy<Value = Lit> {
    (0..n, any::<bool>()).prop_map(|(v, p)| Lit::new(Var(v), p))
}

fn cnf_strategy(n: u32) -> impl Strategy<Value = Vec<Vec<Lit>>> {
    prop::collection::vec(prop::collection::vec(lit_strategy(n), 1..4), 0..24)
}

#[test]
fn small_cnfs_agree_with_brute_force() {
    const N: u32 = 7;
    // A fixed generator, so the cases are the same on every run and every machine.
    let config = Config {
        cases: 400,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let strategy = (
        cnf_strategy(N),
        cnf_strategy(N),
        prop::collection::vec(lit_strategy(N), 0..4),
    );
    let tally = std::cell::RefCell::new((0u32, 0u32, 0u32));
    runner
        .run(&strategy, |(first, second, assumptions)| {
            let mut s = BatSolver::new();
            for _ in 0..N {
                s.new_var();
            }
            let mut all: Vec<Vec<Lit>> = Vec::new();
            for batch in [&first, &second] {
                for c in batch {
                    s.add_clause(c);
                    all.push(c.clone());
                }
                let want = brute_force(N, &all, &assumptions);
                match s
                    .solve(&assumptions, Budget::UNLIMITED, &Job::default())
                    .unwrap()
                {
                    SatResult::Sat(m) => {
                        prop_assert!(want);
                        tally.borrow_mut().0 += 1;
                        prop_assert!(assumptions.iter().all(|&l| m.lit_value(l)));
                        prop_assert!(all.iter().all(|c| c.iter().any(|&l| m.lit_value(l))));
                    }
                    SatResult::Unsat(core) => {
                        prop_assert!(!want);
                        tally.borrow_mut().1 += 1;
                        tally.borrow_mut().2 += u32::from(!core.is_empty());
                        prop_assert!(core.windows(2).all(|w| w[0] < w[1]), "{core:?}");
                        prop_assert!(core.iter().all(|l| assumptions.contains(l)));
                        prop_assert!(!brute_force(N, &all, &core));
                    }
                    SatResult::Exhausted => prop_assert!(false, "no budget was set"),
                }
            }
            Ok(())
        })
        .unwrap();
    let (sat, unsat, with_core) = *tally.borrow();
    eprintln!("proptest mix: sat {sat}, unsat {unsat}, unsat with a non-empty core {with_core}");
    // The generator must reach all three outcomes, or the comparison proves little.
    assert!(sat >= 100 && unsat >= 100 && with_core >= 50);
}

#[test]
fn an_empty_clause_makes_every_call_unsat() {
    let mut s = BatSolver::new();
    s.add_clause(&[pos(0), pos(1)]);
    s.add_clause(&[]);
    assert_eq!(solve(&mut s, &[]), SatResult::Unsat(Vec::new()));
    assert_eq!(solve(&mut s, &[pos(0)]), SatResult::Unsat(Vec::new()));
}

#[test]
fn a_limit_of_zero_is_exhausted_unless_the_root_already_decides() {
    let job = Job::default();
    let mut easy = BatSolver::new();
    easy.add_clause(&[pos(0), pos(1)]);
    let r = easy.solve(&[], Budget::conflicts(0), &job).unwrap();
    assert_eq!(r, SatResult::Exhausted);
    let mut root = BatSolver::new();
    root.add_clause(&[pos(0)]);
    root.add_clause(&[neg(0)]);
    let r = root.solve(&[], Budget::conflicts(0), &job).unwrap();
    assert_eq!(r, SatResult::Unsat(Vec::new()));
}

#[test]
fn a_model_can_be_built_outside_the_crate() {
    let m = craft_sat::Model::new(vec![true, false]);
    assert!(m.value(Var(0)) && !m.value(Var(1)) && !m.value(Var(9)));
    assert!(m.lit_value(neg(1)));
    assert_eq!(SatResult::Sat(m.clone()), SatResult::Sat(m));
}
