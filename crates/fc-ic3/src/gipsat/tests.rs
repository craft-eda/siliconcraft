//! The solver alone, against `BatSolver` and against all assignments.
//!
//! A wrong `Unsat` is the worst mistake of the solver and its learnt clauses have no proof, so
//! these tests ask for many small problems, all of them of the form that IC3 asks: a circuit of
//! AND gates, lemmas added between the calls, and calls under assumptions with temporary clauses
//! and a domain. Every answer is compared with `BatSolver` on a fresh solver with all clauses
//! of the call; the small problems with every assignment of the variables too. A model is
//! checked on the clauses, also when variables were freed (`flip_to_none`): every clause of the
//! domain has a true literal, and every completion of the rest over the gates satisfies
//! all clauses. A core is checked to be a subset of the assumptions that is unsatisfiable on
//! `BatSolver`.

#![allow(
    clippy::range_plus_one,
    clippy::needless_range_loop,
    clippy::unwrap_used,
    reason = "test code over small counts: a failed expectation is the failure"
)]

use std::rc::Rc;

use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, SatResult, SatSolver};

use super::dagcnf::DagCnf;
use super::lit::{Lit, Var};
use super::*;
use crate::utils::Rng;

/// A planted mistake of the solver: each one is a change of one rule of the search. A test of
/// this file must fail for each (`a_mistake_is_caught`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mistake {
    None,
    /// A watch that is found for a falsified literal is not put in the list of the new literal.
    WatchNotMoved,
    /// The backjump goes one level lower than the second highest level of the learnt clause.
    WrongBackjump,
    /// The reduction of the learnt clauses deletes a clause that is the reason of an
    /// assignment. A learnt clause is redundant and the arena keeps its literals until the
    /// collection, so this changes no answer (`a_learnt_clause_that_is_a_reason_may_go`).
    DeleteReason,
    /// A gate of the DAG lists only its first operand as a dependency.
    DomainMissesDep,
    /// A learnt clause that rests on a temporary clause is kept for the calls after it.
    TemporaryLearntKept,
    /// The conflicts do not bump the activity of their variables: the queue of decisions has
    /// no order.
    ActivityNotBumped,
    /// A variable is decided on with the phase opposite to the saved one.
    PhaseOpposite,
}

/// A random system: the DAG, and the random stream.
struct Problem {
    dc: Rc<DagCnf>,
    num: usize,
    /// The variables that are gates.
    is_gate: Vec<bool>,
}

fn random_lit(rng: &mut Rng, num: usize) -> Lit {
    let v = Var::new((rng.next_u64() % num as u64) as usize);
    Lit::new(v, rng.chance(0.5))
}

fn problem(rng: &mut Rng, drop_dep: bool) -> Problem {
    let num = 6 + (rng.next_u64() % 30) as usize;
    let inputs = 2 + (rng.next_u64() % 6) as usize;
    let mut gates: Vec<Option<(Lit, Lit, Lit)>> = vec![None; num];
    for (v, slot) in gates.iter_mut().enumerate().skip(inputs.min(num - 1) + 1) {
        let a = Lit::new(
            Var::new((rng.next_u64() % v as u64) as usize),
            rng.chance(0.5),
        );
        let b = Lit::new(
            Var::new((rng.next_u64() % v as u64) as usize),
            rng.chance(0.5),
        );
        *slot = Some((Var::new(v).lit(), a, b));
    }
    let is_gate = gates.iter().map(Option::is_some).collect();
    let mut dc = DagCnf::from_gates(num, |v| gates[v.idx()]);
    if drop_dep {
        dc.drop_second_dependencies();
    }
    Problem {
        dc: Rc::new(dc),
        num,
        is_gate,
    }
}

fn to_sc(l: Lit) -> sc_sat::Lit {
    sc_sat::Lit::new(sc_sat::Var(l.var().0), l.polarity())
}

fn lit_true(value: &[Option<bool>], l: Lit) -> Option<bool> {
    value[l.var().idx()].map(|v| v == l.polarity())
}

/// One call of a random run: what was asked and what the solver said.
struct Call {
    assump: Vec<Lit>,
    constraint: Vec<Vec<Lit>>,
    domain: Option<Vec<Lit>>,
}

/// The clauses of the DAG and the lemmas of the reference, and the verdict of `BatSolver` on a
/// call.
fn reference(p: &Problem, lemmas: &[Vec<Lit>], call: &Call) -> (bool, BatSolver) {
    let mut sat = BatSolver::new();
    while sat.num_vars() < p.num as u32 {
        sat.new_var();
    }
    for c in p.dc.clause() {
        let c: Vec<_> = c.iter().map(|&l| to_sc(l)).collect();
        sat.add_clause(&c);
    }
    for c in lemmas.iter().chain(&call.constraint) {
        let c: Vec<_> = c.iter().map(|&l| to_sc(l)).collect();
        sat.add_clause(&c);
    }
    let assump: Vec<_> = call.assump.iter().map(|&l| to_sc(l)).collect();
    let res = sat
        .solve(&assump, Budget::UNLIMITED, &Job::default())
        .unwrap();
    (matches!(res, SatResult::Sat(_)), sat)
}

/// Whether some assignment of all variables satisfies the clauses and the assumptions.
fn brute_force(p: &Problem, lemmas: &[Vec<Lit>], call: &Call) -> bool {
    let clauses: Vec<&[Lit]> =
        p.dc.clause()
            .chain(lemmas.iter().map(Vec::as_slice))
            .chain(call.constraint.iter().map(Vec::as_slice))
            .collect();
    (0u64..1 << p.num).any(|bits| {
        let val = |l: Lit| (bits >> l.var().idx() & 1 == 1) == l.polarity();
        call.assump.iter().all(|&a| val(a)) && clauses.iter().all(|c| c.iter().any(|&l| val(l)))
    })
}

/// The values of the solver as a vector, with the constant.
fn values(s: &DagCnfSolver, num: usize) -> Vec<Option<bool>> {
    (0..num).map(|v| s.sat_value(Var::new(v).lit())).collect()
}

/// A satisfiable answer is a model of the clauses in the domain, and every completion of the
/// variables that are free, over the gates, satisfies all clauses.
fn check_model(s: &mut DagCnfSolver, p: &Problem, lemmas: &[Vec<Lit>], call: &Call, rng: &mut Rng) {
    let all: Vec<&[Lit]> =
        p.dc.clause()
            .chain(lemmas.iter().map(Vec::as_slice))
            .chain(call.constraint.iter().map(Vec::as_slice))
            .collect();
    let mut value = values(s, p.num);
    for &a in &call.assump {
        assert_eq!(lit_true(&value, a), Some(true), "an assumption is not true");
    }
    let tautology = |c: &[Lit]| c.iter().any(|&l| c.contains(&!l));
    let in_domain =
        |c: &[Lit], s: &DagCnfSolver| !tautology(c) && c.iter().all(|l| s.domain_has(l.var()));
    for c in &all {
        if in_domain(c, s) {
            assert!(
                c.iter().any(|&l| lit_true(&value, l) == Some(true)),
                "a clause of the domain has no true literal: {c:?}"
            );
        }
    }
    // Free some variables of the domain, as the lift and the generalisation do.
    let mut order: Vec<usize> = (1..p.num).collect();
    rng.shuffle(&mut order);
    for &v in order.iter().take(1 + (rng.next_u64() % 4) as usize) {
        let var = Var::new(v);
        if s.domain_has(var) && rng.chance(0.7) {
            s.flip_to_none(var);
        }
    }
    value = values(s, p.num);
    for c in &all {
        if in_domain(c, s) {
            assert!(
                c.iter().any(|&l| lit_true(&value, l) == Some(true)),
                "a clause of the domain has no true literal after a variable was freed: {c:?}"
            );
        }
    }
    // Completions: the free variables that are leaves get a random value, the gates that are
    // free are computed.
    for _ in 0..4 {
        let mut full = value.clone();
        full[0] = Some(false);
        for v in 1..p.num {
            if full[v].is_none() && !p.is_gate[v] {
                full[v] = Some(rng.chance(0.5));
            }
        }
        for v in 1..p.num {
            if full[v].is_none() {
                let mut out = None;
                for c in p.dc.clause() {
                    // The clauses of a gate are `!o | a`, `!o | b`, `o | !a | !b`.
                    if c.len() == 2 && c[0] == !Var::new(v).lit() {
                        let a = lit_true(&full, c[1]).unwrap();
                        let b =
                            p.dc.clause()
                                .find(|d| d.len() == 2 && d[0] == c[0] && d[1] != c[1])
                                .map(|d| lit_true(&full, d[1]).unwrap());
                        out = Some(a && b.unwrap_or(true));
                        break;
                    }
                }
                full[v] = out;
            }
        }
        if full.iter().any(Option::is_none) {
            continue;
        }
        for c in &all {
            if tautology(c)
                || (!in_domain(c, s) && c.iter().any(|l| value[l.var().idx()].is_none()))
            {
                continue;
            }
            assert!(
                c.iter().any(|&l| lit_true(&full, l) == Some(true)),
                "a completion of the model falsifies a clause: {c:?}"
            );
        }
    }
}

/// A core is a subset of the assumptions that `BatSolver` finds unsatisfiable.
fn check_core(s: &DagCnfSolver, p: &Problem, lemmas: &[Vec<Lit>], call: &Call) {
    let core: Vec<Lit> = call
        .assump
        .iter()
        .copied()
        .filter(|&l| s.unsat_has(l))
        .collect();
    let sub = Call {
        assump: core.clone(),
        constraint: call.constraint.clone(),
        domain: None,
    };
    let (sat, _) = reference(p, lemmas, &sub);
    assert!(
        !sat,
        "the core {core:?} of the assumptions {:?} is satisfiable",
        call.assump
    );
}

/// `calls` calls on random systems. Returns the number of unsatisfiable and satisfiable
/// answers, and the work of the solvers.
pub(crate) fn run(
    seed: u64,
    systems: usize,
    calls: usize,
    mistake: Mistake,
) -> (usize, usize, SolverStatistic) {
    let mut rng = Rng::new(seed);
    let (mut unsat, mut sat) = (0, 0);
    let mut work = SolverStatistic::default();
    for _ in 0..systems {
        let p = problem(&mut rng, mistake == Mistake::DomainMissesDep);
        let mut s = DagCnfSolver::new(&p.dc);
        s.mistake = mistake;
        let mut lemmas: Vec<Vec<Lit>> = Vec::new();
        let small = p.num <= 12;
        let mut domain: Option<Vec<Lit>> = None;
        for step in 0..calls {
            if domain.is_none() && rng.chance(0.35) {
                let n = 1 + (rng.next_u64() % 3) as usize;
                let c: Vec<Lit> = (0..n).map(|_| random_lit(&mut rng, p.num)).collect();
                s.add_clause(&c);
                lemmas.push(c);
            }
            if step % 7 == 3 && domain.is_none() {
                // One domain for several calls: the cones of some literals.
                let d: Vec<Lit> = (0..1 + rng.next_u64() % 3)
                    .map(|_| random_lit(&mut rng, p.num))
                    .collect();
                s.set_domain(d.clone());
                domain = Some(d);
            } else if step % 7 == 6 && domain.is_some() {
                s.unset_domain();
                domain = None;
            }
            // The literals of a call are over the variables of the domain that is set.
            let pool: Vec<Var> = match &domain {
                Some(d) => d.iter().map(|l| l.var()).collect(),
                None => (0..p.num).map(Var::new).collect(),
            };
            let pick = |rng: &mut Rng| {
                Lit::new(
                    pool[(rng.next_u64() % pool.len() as u64) as usize],
                    rng.chance(0.5),
                )
            };
            let mut call = Call {
                assump: (0..(rng.next_u64() % 5)).map(|_| pick(&mut rng)).collect(),
                constraint: Vec::new(),
                domain: domain.clone(),
            };
            if rng.chance(0.4) {
                for _ in 0..1 + rng.next_u64() % 2 {
                    let n = 1 + (rng.next_u64() % 3) as usize;
                    call.constraint
                        .push((0..n).map(|_| pick(&mut rng)).collect());
                }
            }
            if rng.chance(0.3) {
                // A call that a limit of conflicts may stop: the next one must not feel it.
                s.set_limit(Some(rng.next_u64() % 3), None);
                let _ = s.solve_with_constraint(&call.assump, call.constraint.clone());
                s.set_limit(None, None);
            }
            let answer = s
                .solve_with_constraint(&call.assump, call.constraint.clone())
                .unwrap();
            let (expected, _) = reference(&p, &lemmas, &call);
            assert_eq!(
                answer, expected,
                "GipSAT and BatSolver differ on {:?} with {:?}, domain {:?}, lemmas {:?}",
                call.assump, call.constraint, call.domain, lemmas
            );
            if small {
                assert_eq!(
                    expected,
                    brute_force(&p, &lemmas, &call),
                    "BatSolver and the assignments differ"
                );
            }
            if answer {
                sat += 1;
                check_model(&mut s, &p, &lemmas, &call, &mut rng);
            } else {
                unsat += 1;
                check_core(&s, &p, &lemmas, &call);
            }
        }
        work += *s.statistic();
    }
    (unsat, sat, work)
}

#[test]
fn many_small_problems_agree_with_bat_solver_and_the_assignments() {
    let (unsat, sat, work) = run(1, 6000, 12, Mistake::None);
    assert!(
        unsat > 5000 && sat > 5000,
        "both answers are common: {unsat} {sat}"
    );
    assert!(
        work.conflicts > 1000,
        "the problems have conflicts: {work:?}"
    );
    assert!(work.propagations > 0 && work.decisions > 0);
}

#[test]
fn the_same_seed_gives_the_same_work() {
    let a = run(5, 200, 10, Mistake::None);
    let b = run(5, 200, 10, Mistake::None);
    assert_eq!(a, b);
}

/// A larger system with many lemmas that a hidden assignment satisfies, and many calls: the
/// simplification of the lemmas, the reduction of the learnt clauses, the collection of the
/// arena and the restarts all run. Every answer is compared with `BatSolver`.
pub(crate) fn stress(
    seed: u64,
    calls: usize,
    num: usize,
    lemma_limit: usize,
    mistake: Mistake,
) -> SolverStatistic {
    let mut rng = Rng::new(seed);
    let inputs = num / 4;
    let mut gates: Vec<Option<(Lit, Lit, Lit)>> = vec![None; num];
    for (v, slot) in gates.iter_mut().enumerate().skip(inputs + 1) {
        let a = Lit::new(
            Var::new(1 + (rng.next_u64() % (v as u64 - 1)) as usize),
            rng.chance(0.5),
        );
        let b = Lit::new(
            Var::new(1 + (rng.next_u64() % (v as u64 - 1)) as usize),
            rng.chance(0.5),
        );
        *slot = Some((Var::new(v).lit(), a, b));
    }
    let is_gate = gates.iter().map(Option::is_some).collect();
    let mut dc = DagCnf::from_gates(num, |v| gates[v.idx()]);
    if mistake == Mistake::DomainMissesDep {
        dc.drop_second_dependencies();
    }
    let p = Problem {
        dc: Rc::new(dc),
        num,
        is_gate,
    };
    // The hidden assignment: the inputs at random, the gates computed.
    let mut hidden = vec![false; num];
    for v in 1..num {
        hidden[v] = match gates[v] {
            None => rng.chance(0.5),
            Some((_, a, b)) => {
                (hidden[a.var().idx()] == a.polarity()) && (hidden[b.var().idx()] == b.polarity())
            }
        };
    }
    let mut s = DagCnfSolver::new(&p.dc);
    s.mistake = mistake;
    let mut lemmas: Vec<Vec<Lit>> = Vec::new();
    for step in 0..calls {
        for _ in 0..(1 + step % 2) {
            if lemmas.len() >= lemma_limit {
                break;
            }
            let n = 3 + (rng.next_u64() % 2) as usize;
            let mut c: Vec<Lit> = (0..n).map(|_| random_lit(&mut rng, num)).collect();
            // One literal that the hidden assignment makes true.
            let v = c[0].var();
            c[0] = Lit::new(v, hidden[v.idx()]);
            s.add_clause(&c);
            lemmas.push(c);
        }
        let n = 2 + (rng.next_u64() % 6) as usize;
        let assump: Vec<Lit> = (0..n)
            .map(|_| {
                let l = random_lit(&mut rng, num);
                if rng.chance(0.6) {
                    Lit::new(l.var(), hidden[l.var().idx()])
                } else {
                    l
                }
            })
            .collect();
        let mut call = Call {
            assump,
            constraint: Vec::new(),
            domain: None,
        };
        if rng.chance(0.5) {
            call.constraint
                .push((0..3).map(|_| random_lit(&mut rng, num)).collect());
        }
        if rng.chance(0.25) {
            // Random 3-clauses above the threshold: a refutation that needs a search.
            let vars = (24 + (rng.next_u64() % 12) as usize).min(num - 1);
            for _ in 0..vars * 5 {
                call.constraint
                    .push((0..3).map(|_| random_lit(&mut rng, vars + 1)).collect());
            }
        }
        let before = s.statistic().conflicts;
        let answer = s
            .solve_with_constraint(&call.assump, call.constraint.clone())
            .unwrap();
        let (expected, _) = reference(&p, &lemmas, &call);
        if call.constraint.len() > 10 && std::env::var("GIP_DEBUG").is_ok() {
            eprintln!(
                "big call {step}: {answer} conflicts {}",
                s.statistic().conflicts - before
            );
        }
        assert_eq!(
            answer, expected,
            "GipSAT and BatSolver differ at call {step}"
        );
        if answer {
            check_model(&mut s, &p, &lemmas, &call, &mut rng);
        } else {
            check_core(&s, &p, &lemmas, &call);
        }
    }
    *s.statistic()
}

#[test]
fn a_long_run_reduces_and_collects() {
    let w = stress(4, 1500, 70, 300, Mistake::None);
    assert!(w.conflicts > 50, "{w:?}");
    assert!(w.reductions > 0 && w.collections > 0, "{w:?}");
}

/// Many clauses over free variables, some of them part of others: the simplification every 100
/// calls drops the subsumed ones and strengthens the ones that differ in one literal, and the
/// answers stay those of `BatSolver`.
#[test]
fn the_simplification_of_lemmas_subsumes_and_strengthens() {
    let mut rng = Rng::new(21);
    let n = 400;
    let dc = Rc::new(DagCnf::from_gates(n + 1, |_| None));
    let p = Problem {
        dc: dc.clone(),
        num: n + 1,
        is_gate: vec![false; n + 1],
    };
    let mut s = DagCnfSolver::new(&dc);
    let mut lemmas: Vec<Vec<Lit>> = Vec::new();
    let add = |s: &mut DagCnfSolver, c: Vec<Lit>, lemmas: &mut Vec<Vec<Lit>>| {
        s.add_clause(&c);
        lemmas.push(c);
    };
    for _ in 0..2100 {
        let c: Vec<Lit> = (0..6)
            .map(|_| {
                Lit::new(
                    Var::new(1 + (rng.next_u64() % n as u64) as usize),
                    rng.chance(0.5),
                )
            })
            .collect();
        add(&mut s, c, &mut lemmas);
    }
    for i in 0..150 {
        // A clause that subsumes an earlier one, and one that differs in a literal from it.
        let old = lemmas[i * 7].clone();
        add(&mut s, old[..3].to_vec(), &mut lemmas);
        let other = lemmas[i * 7 + 3].clone();
        let strong = vec![other[3], other[4], !other[5]];
        add(&mut s, strong, &mut lemmas);
    }
    for i in 0..260 {
        let assump: Vec<Lit> = (0..(2 + i % 5))
            .map(|_| {
                Lit::new(
                    Var::new(1 + (rng.next_u64() % n as u64) as usize),
                    rng.chance(0.5),
                )
            })
            .collect();
        let call = Call {
            assump,
            constraint: Vec::new(),
            domain: None,
        };
        let answer = s.solve_with_constraint(&call.assump, Vec::new()).unwrap();
        let (expected, _) = reference(&p, &lemmas, &call);
        assert_eq!(answer, expected, "call {i}");
        if answer {
            check_model(&mut s, &p, &lemmas, &call, &mut rng);
        } else {
            check_core(&s, &p, &lemmas, &call);
        }
    }
    let w = s.statistic();
    assert!(w.num_simplify_subsume > 100, "{w:?}");
    assert!(w.num_simplify_self_subsume > 50, "{w:?}");
}

/// The number of calls that a battery of the random problems and the long run answer wrongly
/// or panic on, with a planted mistake.
fn battery(mistake: Mistake) -> Result<(), String> {
    let r = std::panic::catch_unwind(|| {
        run(11, 300, 12, mistake);
        stress(7, 300, 70, 300, mistake);
        hard(13, 6, 5, mistake);
        stress(8, 150, 700, 2300, mistake);
    });
    r.map_err(|e| {
        e.downcast_ref::<String>()
            .cloned()
            .or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_string()))
            .unwrap_or_default()
    })
}

/// Each planted mistake that gives a wrong answer is found by the battery.
#[test]
fn a_mistake_of_the_search_is_caught() {
    assert_eq!(battery(Mistake::None), Ok(()));
    let mut caught = Vec::new();
    for m in [
        Mistake::WatchNotMoved,
        Mistake::WrongBackjump,
        Mistake::TemporaryLearntKept,
        Mistake::DomainMissesDep,
    ] {
        caught.push((m, battery(m).is_err()));
    }
    for (m, c) in caught {
        assert!(c, "{m:?} is not caught");
    }
}

/// A learnt clause that is the reason of an assignment may be deleted: the answers stay right.
#[test]
fn a_learnt_clause_that_is_a_reason_may_go() {
    assert_eq!(battery(Mistake::DeleteReason), Ok(()));
}

/// The same satisfiable call again and again: the saved phases give the model of the call before,
/// so the later calls need almost no search.
fn repeated(mistake: Mistake) -> SolverStatistic {
    let mut total = SolverStatistic::default();
    for seed in 0..8 {
        let mut rng = Rng::new(300 + seed);
        let n = 150;
        let dc = Rc::new(DagCnf::from_gates(n + 1, |_| None));
        let mut s = DagCnfSolver::new(&dc);
        s.mistake = mistake;
        for _ in 0..n * 38 / 10 {
            let c: Vec<Lit> = (0..3)
                .map(|_| {
                    Lit::new(
                        Var::new(1 + (rng.next_u64() % n as u64) as usize),
                        rng.chance(0.5),
                    )
                })
                .collect();
            s.add_clause(&c);
        }
        for _ in 0..6 {
            let assump = [Var::new(1).lit(), Var::new(2).lit()];
            if s.solve_with_constraint(&assump, Vec::new()) == Some(false) {
                break;
            }
        }
        total += *s.statistic();
    }
    total
}

/// A mistake that only costs time gives the right answers and many more steps: the counts of
/// the work say so. A flipped phase is no harm to one random problem (it is a symmetry of it),
/// but a call that repeats needs the saved phase.
#[test]
fn a_mistake_that_costs_time_is_caught_by_the_count_of_steps() {
    let base = hard(100, 12, 6, Mistake::None);
    let w = hard(100, 12, 6, Mistake::ActivityNotBumped);
    assert!(
        w.conflicts > base.conflicts * 3,
        "ActivityNotBumped costs no time: {} conflicts against {}",
        w.conflicts,
        base.conflicts
    );
    let base = repeated(Mistake::None);
    let w = repeated(Mistake::PhaseOpposite);
    assert!(
        w.conflicts > base.conflicts * 2 + 50,
        "PhaseOpposite costs no time: {} conflicts against {}",
        w.conflicts,
        base.conflicts
    );
}

/// Random 3-clauses at the threshold as lemmas, and calls under a few assumptions: the search
/// restarts many times, goes over from the buckets to the heap, reduces the learnt clauses and
/// collects the arena. Every answer is that of `BatSolver`.
pub(crate) fn hard(seed: u64, systems: usize, calls: usize, mistake: Mistake) -> SolverStatistic {
    let mut rng = Rng::new(seed);
    let mut total = SolverStatistic::default();
    for _ in 0..systems {
        let n = 90 + (rng.next_u64() % 20) as usize;
        let dc = Rc::new(DagCnf::from_gates(n + 1, |_| None));
        let p = Problem {
            dc: dc.clone(),
            num: n + 1,
            is_gate: vec![false; n + 1],
        };
        let mut s = DagCnfSolver::new(&dc);
        s.mistake = mistake;
        let mut lemmas: Vec<Vec<Lit>> = Vec::new();
        for _ in 0..n * 41 / 10 {
            let c: Vec<Lit> = (0..3)
                .map(|_| {
                    Lit::new(
                        Var::new(1 + (rng.next_u64() % n as u64) as usize),
                        rng.chance(0.5),
                    )
                })
                .collect();
            s.add_clause(&c);
            lemmas.push(c);
        }
        for _ in 0..calls {
            let assump: Vec<Lit> = (0..1 + rng.next_u64() % 3)
                .map(|_| {
                    Lit::new(
                        Var::new(1 + (rng.next_u64() % n as u64) as usize),
                        rng.chance(0.5),
                    )
                })
                .collect();
            let call = Call {
                assump,
                constraint: Vec::new(),
                domain: None,
            };
            let answer = s.solve_with_constraint(&call.assump, Vec::new()).unwrap();
            let (expected, _) = reference(&p, &lemmas, &call);
            assert_eq!(
                answer, expected,
                "GipSAT and BatSolver differ on {:?}",
                call.assump
            );
            if answer {
                check_model(&mut s, &p, &lemmas, &call, &mut rng);
            } else {
                check_core(&s, &p, &lemmas, &call);
            }
        }
        total += *s.statistic();
    }
    total
}

#[test]
fn a_hard_call_restarts_reduces_and_agrees_with_bat_solver() {
    let w = hard(100, 12, 6, Mistake::None);
    assert!(w.conflicts > 1500, "{w:?}");
    assert!(w.reductions > 0, "{w:?}");
}

/// What the solver keeps for the calls after this one: every clause that stays and every value
/// at the root follows from the circuit and the lemmas alone, and the watch lists have each
/// clause twice, at its first two literals.
fn check_kept(s: &DagCnfSolver, p: &Problem, lemmas: &[Vec<Lit>]) {
    let act = s.constrain_act;
    let none = Call {
        assump: Vec::new(),
        constraint: Vec::new(),
        domain: None,
    };
    let (_, mut sat) = reference(p, lemmas, &none);
    let mut implied = |c: &[Lit]| {
        let neg: Vec<_> = c.iter().map(|&l| to_sc(!l)).collect();
        let r = sat.solve(&neg, Budget::UNLIMITED, &Job::default()).unwrap();
        matches!(r, SatResult::Unsat(_))
    };
    for &c in s.cdb.learnt.iter().chain(&s.cdb.lemmas).chain(&s.cdb.trans) {
        let c = s.cdb.slice(c);
        assert!(
            c.iter().all(|l| l.var() != act),
            "a kept clause is over the activation variable"
        );
        assert!(implied(c), "the kept clause {c:?} does not follow");
    }
    let root = s
        .pos_in_trail
        .first()
        .map_or(s.trail.len(), |&n| n as usize);
    for &l in &s.trail[..root] {
        assert!(
            l.var() == act || implied(&[l]),
            "the root value {l:?} does not follow"
        );
    }
    let mut watched = std::collections::BTreeMap::new();
    for v in 0..=p.num {
        for l in [Var::new(v).lit(), !Var::new(v).lit()] {
            for w in &s.watchers.wtrs[l] {
                let c = s.cdb.slice(w.clause);
                assert!(c[0] == !l || c[1] == !l, "{c:?} is watched at {l:?}");
                assert!(!s.cdb.is_removed(w.clause), "a removed clause is watched");
                *watched.entry(format!("{:?}", w.clause)).or_insert(0) += 1;
            }
        }
    }
    let lists = [&s.cdb.trans, &s.cdb.lemmas, &s.cdb.learnt, &s.cdb.temporary];
    for c in lists.into_iter().flatten() {
        assert_eq!(
            watched.get(&format!("{c:?}")),
            Some(&2),
            "a clause without two watches"
        );
    }
    assert!(s.analyze_marks().is_empty(), "the analysis left a mark");
}

/// A solver of `mixed`, its lemmas, and the cones of the domain that is set.
type Copy = (DagCnfSolver, Vec<Vec<Lit>>, Option<Vec<Var>>);

/// The features together at random: domains with literals from inside their cones, temporary
/// clauses, calls that a limit stops and what comes after one, copies of the solver that go on
/// apart, variables freed in a model, equal and opposite assumptions, and thresholds so low that
/// the reduction, the simplification, the subsumption, the collection, the restarts and the
/// heap run all the time. Every answer, model and core is checked, and after each step what the
/// solver keeps (`check_kept`).
pub(crate) fn mixed(
    seed: u64,
    systems: usize,
    steps: usize,
    mistake: Mistake,
) -> (SolverStatistic, [usize; 5]) {
    let mut rng = Rng::new(seed);
    let mut work = SolverStatistic::default();
    let [mut sat, mut unsat, mut stopped, mut copies, mut in_domain] = [0; 5];
    for _ in 0..systems {
        let p = problem(&mut rng, mistake == Mistake::DomainMissesDep);
        let mut first = DagCnfSolver::new(&p.dc);
        first.mistake = mistake;
        first.cfg = Config {
            phase_saving: rng.chance(0.8),
            simplify_calls: (rng.next_u64() % 4) as usize,
            subsume_lemmas: (rng.next_u64() % 3) as usize,
            reduce_share: [15, 1_000_000][(rng.next_u64() % 2) as usize],
            collect_share: [3, 1_000_000][(rng.next_u64() % 2) as usize],
            restart_conflicts: [1.0, 2.0, 100.0][(rng.next_u64() % 3) as usize],
        };
        first.simplify.last_num_lemma = 0;
        // A hidden assignment makes most lemmas true, so the clauses stay satisfiable.
        let hidden: Vec<Option<bool>> = {
            let none = Call {
                assump: Vec::new(),
                constraint: Vec::new(),
                domain: None,
            };
            let leaves: Vec<Lit> = (1..p.num)
                .filter(|&v| !p.is_gate[v])
                .map(|v| Lit::new(Var::new(v), rng.chance(0.5)))
                .collect();
            let (_, mut r) = reference(&p, &[], &none);
            let a: Vec<_> = leaves.iter().map(|&l| to_sc(l)).collect();
            let SatResult::Sat(m) = r.solve(&a, Budget::UNLIMITED, &Job::default()).unwrap() else {
                panic!("a circuit has a value for each input");
            };
            (0..p.num)
                .map(|v| Some(m.value(sc_sat::Var(v as u32))))
                .collect()
        };
        let keep = rng.chance(0.9);
        let mut all: Vec<Copy> = vec![(first, Vec::new(), None)];
        for _ in 0..steps {
            let at = (rng.next_u64() % all.len() as u64) as usize;
            if all.len() < 4 && rng.chance(0.08) {
                let copy = all[at].clone();
                all.push(copy);
                copies += 1;
            }
            let (s, lemmas, domain) = &mut all[at];
            if domain.is_some() && rng.chance(0.3) {
                s.unset_domain();
                *domain = None;
            }
            if domain.is_none() {
                for _ in 0..rng.next_u64() % 3 {
                    let n = 1 + (rng.next_u64() % 5) as usize;
                    let mut c: Vec<Lit> = (0..n).map(|_| random_lit(&mut rng, p.num)).collect();
                    if rng.chance(0.4) && !lemmas.is_empty() {
                        // A variation of a lemma: for the subsumption.
                        c = lemmas[(rng.next_u64() % lemmas.len() as u64) as usize].clone();
                        let i = (rng.next_u64() % c.len() as u64) as usize;
                        match rng.next_u64() % 3 {
                            0 => c[i] = !c[i],
                            1 => c.push(random_lit(&mut rng, p.num)),
                            _ if c.len() > 1 => drop(c.remove(i)),
                            _ => {}
                        }
                    }
                    if keep && !c.iter().any(|&l| lit_true(&hidden, l) == Some(true)) {
                        c[0] = !c[0];
                    }
                    s.add_clause(&c);
                    lemmas.push(c);
                }
                if rng.chance(0.3) {
                    let d: Vec<Lit> = (0..1 + rng.next_u64() % 4)
                        .map(|_| random_lit(&mut rng, p.num))
                        .collect();
                    s.set_domain(d.clone());
                    // The cones of the domain.
                    let mut cone: Vec<Var> = d.iter().map(|l| l.var()).collect();
                    let mut i = 0;
                    while i < cone.len() {
                        for &x in p.dc.dep(cone[i]) {
                            if !cone.contains(&x) {
                                cone.push(x);
                            }
                        }
                        i += 1;
                    }
                    *domain = Some(cone);
                }
            }
            let pool: Vec<Var> = domain
                .clone()
                .unwrap_or_else(|| (0..p.num).map(Var::new).collect());
            let pick = |rng: &mut Rng| {
                Lit::new(
                    pool[(rng.next_u64() % pool.len() as u64) as usize],
                    rng.chance(0.5),
                )
            };
            let mut call = Call {
                assump: (0..(rng.next_u64() % 7)).map(|_| pick(&mut rng)).collect(),
                constraint: Vec::new(),
                domain: None,
            };
            if !call.assump.is_empty() && rng.chance(0.15) {
                let l = call.assump[0];
                call.assump.push(if rng.chance(0.5) { l } else { !l });
            }
            if rng.chance(0.6) {
                for _ in 0..1 + rng.next_u64() % 12 {
                    let n = (rng.next_u64() % 5) as usize;
                    let n = if n == 0 && rng.chance(0.9) { 3 } else { n };
                    call.constraint
                        .push((0..n).map(|_| pick(&mut rng)).collect());
                }
            }
            s.set_limit(rng.chance(0.4).then(|| rng.next_u64() % 4), None);
            let answer = s.solve_with_constraint(&call.assump, call.constraint.clone());
            let Some(answer) = answer else {
                assert!(s.stopped());
                stopped += 1;
                check_kept(s, &p, lemmas);
                continue;
            };
            in_domain += usize::from(domain.is_some());
            let (expected, _) = reference(&p, lemmas, &call);
            assert_eq!(
                answer, expected,
                "GipSAT and BatSolver differ on {:?} with {:?}, lemmas {lemmas:?}",
                call.assump, call.constraint
            );
            check_kept(s, &p, lemmas);
            if answer {
                sat += 1;
                check_model(s, &p, lemmas, &call, &mut rng);
            } else {
                unsat += 1;
                check_core(s, &p, lemmas, &call);
            }
        }
        for (s, ..) in &all {
            work += *s.statistic();
        }
    }
    (work, [sat, unsat, stopped, copies, in_domain])
}

#[test]
fn every_feature_at_once_with_low_thresholds_agrees_and_keeps_only_what_follows() {
    let (w, counts) = mixed(1, 600, 40, Mistake::None);
    println!("{w:?} {counts:?}");
    assert!(counts.iter().all(|&c| c > 100), "{counts:?}");
    assert!(w.reductions > 100 && w.collections > 100, "{w:?}");
    assert!(
        w.num_simplify_subsume > 100 && w.num_simplify_self_subsume > 20,
        "{w:?}"
    );
}

/// `n + 1` pigeons in `n` holes, over the variables from 1 on.
fn pigeons(n: usize) -> (usize, Vec<Vec<Lit>>) {
    let at = |p: usize, h: usize| Var::new(1 + p * n + h).lit();
    let mut c: Vec<Vec<Lit>> = (0..=n)
        .map(|p| (0..n).map(|h| at(p, h)).collect())
        .collect();
    for h in 0..n {
        for p in 0..=n {
            c.extend((0..p).map(|q| vec![!at(p, h), !at(q, h)]));
        }
    }
    ((n + 1) * n + 1, c)
}

/// A long call whose learnt clauses all rest on a temporary clause bumps no activity. The
/// increment stays finite over it, so the clauses learnt later keep an order for the reduction
/// and a bump does not rescale all of them.
#[test]
fn the_activity_of_the_clauses_stays_finite_over_a_long_call_with_temporary_clauses() {
    let (num, clauses) = pigeons(8);
    let dc = Rc::new(DagCnf::from_gates(num, |_| None));
    let mut s = DagCnfSolver::new(&dc);
    assert_eq!(s.solve_with_constraint(&[], clauses), Some(false));
    let w = *s.statistic();
    assert!(w.conflicts > 10_000 && s.cdb.learnt.is_empty(), "{w:?}");
    // The clauses over a few variables, as lemmas: the learnt clauses of the next calls stay.
    for c in pigeons(6).1 {
        s.add_clause(&c);
    }
    s.set_limit(Some(300), None);
    assert_eq!(s.solve_with_constraint(&[], Vec::new()), None);
    let act = s.cdb.learnt_activities();
    assert!(
        act.len() > 5 && act.iter().all(|a| a.is_finite()),
        "{act:?}"
    );
    assert!(
        act.iter().any(|a| a.to_bits() != act[0].to_bits()),
        "no order: {act:?}"
    );
}

/// A job that is cancelled while a call of the engine runs ends the call at its next conflict,
/// and the call after it has the right answer.
#[test]
fn a_cancelled_job_ends_a_call_at_its_next_conflict() {
    let (num, clauses) = pigeons(6);
    let dc = Rc::new(DagCnf::from_gates(num, |_| None));
    let mut s = DagCnfSolver::new(&dc);
    for c in &clauses {
        s.add_clause(c);
    }
    let job = Job::default();
    let cfg = crate::Config::default();
    let sh = crate::solver::Shared::new(Rc::new(BatSolver::new), job.clone(), &cfg).unwrap();
    let res = sh.gip_call(&mut s, |s| {
        job.cancel();
        s.solve_with_constraint(&[], Vec::new())
    });
    assert!(matches!(res, Err(crate::solver::Stop::Job(_))));
    assert!(s.stopped());
    assert_eq!(s.statistic().conflicts, 1);
    s.set_limit(None, None);
    assert_eq!(s.solve_with_constraint(&[], Vec::new()), Some(false));
}

/// A call whose temporary clauses are false at the root has an empty core, not that of the call
/// before it.
#[test]
fn a_call_with_a_false_temporary_clause_has_an_empty_core() {
    let dc = Rc::new(DagCnf::from_gates(4, |_| None));
    let mut s = DagCnfSolver::new(&dc);
    let [a, b] = [Var::new(1).lit(), Var::new(2).lit()];
    s.add_clause(&[!a, !b]);
    assert_eq!(s.solve_with_constraint(&[a, b], Vec::new()), Some(false));
    assert!(s.unsat_has(a) && s.unsat_has(b));
    let empty = vec![Vec::new()];
    assert_eq!(s.solve_with_constraint(&[a, b], empty), Some(false));
    assert!(!s.unsat_has(a) && !s.unsat_has(b));
}
