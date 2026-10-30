//! Bounded model checking for traces: counterexamples and cover traces.
//!
//! A target is a bad property of the AIG (by index in [`Aig::bads`]). [`bmc`] unrolls the AIG
//! from the initial state one frame at a time and asks the solver, under one assumption, whether
//! the target can hold in that frame. The first frame where it can gives a [`Trace`]: the
//! initial values of the free latches and the inputs of every step, ready to be written with
//! `sc_equiv_aig::write_trace` in the AIGER witness format.
//!
//! The search is untrusted and never confirms its own traces. The caller replays each trace
//! with `sc_equiv_aig::eval`; only a confirmed trace counts as a counterexample or a cover.
//! A target that BMC finds nowhere up to the bound proves nothing about deeper frames: proving
//! it unreachable is the job of induction.
//!
//! Cost. Frame `k` adds the clauses of the cones of the target and of the inputs in that frame
//! that are not encoded yet: linear in the size of the AIG per frame, 3 clauses per AND gate,
//! and none for latches. Each frame makes one SAT call under one assumption; the solver keeps
//! what it learned from the earlier frames. A whole run is `O(depth * size)` clauses plus the
//! SAT work. The result is deterministic: the same AIG, target, depth and conflict limit give
//! the same trace on every machine (the wall-clock limit only decides whether the run is
//! stopped).

use std::time::{Duration, Instant};

use sc_equiv_aig::{Aig, Init, Lit as AigLit, Trace};
use sc_kernel::Job;
use sc_sat::Lit;

use crate::sat::{BatSolver, Budget, Cnf, SatResult, SatSolver};
use crate::{SearchBudget, SearchStop};

/// The answer of a bounded search for one target.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BmcResult {
    /// The target holds at the last step of this trace, which starts at the initial state. The
    /// trace is the shortest: the target holds in no earlier frame. Not yet confirmed.
    Trace(Trace),
    /// The target holds in none of the frames 0 up to and including this depth.
    NoneUpTo(u32),
    /// The search stopped before it reached the bound.
    Stopped(SearchStop),
}

/// One unrolling of an AIG from the initial state, shared by the targets of a run.
struct Unroll<'a> {
    aig: &'a Aig,
    cnf: Cnf<'a, BatSolver>,
    /// Per frame: the solver literal of each input, in creation order.
    inputs: Vec<Vec<Lit>>,
    /// The solver literal of each free latch in frame 0: `(latch index, literal)`.
    free: Vec<(usize, Lit)>,
    job: Job,
}

impl<'a> Unroll<'a> {
    fn new(aig: &'a Aig) -> Unroll<'a> {
        Unroll {
            aig,
            cnf: Cnf::new(aig, true, BatSolver::new()),
            inputs: Vec::new(),
            free: Vec::new(),
            job: Job::new(None),
        }
    }

    /// Makes sure the input literals of `frame` (and the free latches, for frame 0) exist, so
    /// the model has a value for them.
    fn declare(&mut self, frame: usize) {
        while self.inputs.len() <= frame {
            let f = self.inputs.len();
            let row: Vec<Lit> = self
                .aig
                .inputs()
                .map(|(_, v)| self.cnf.lit(f, AigLit::new(v, false)))
                .collect();
            self.inputs.push(row);
            if f == 0 {
                for (i, l) in self.aig.latches().iter().enumerate() {
                    if l.init == Init::Free {
                        let lit = AigLit::new(l.var, false);
                        self.free.push((i, self.cnf.lit(0, lit)));
                    }
                }
            }
        }
    }

    /// The first frame up to `max_depth` where bad property `target` can hold.
    #[allow(
        clippy::disallowed_methods,
        reason = "the time limit only decides whether a run is stopped"
    )]
    fn run(
        &mut self,
        target: usize,
        max_depth: u32,
        conflicts: Option<u64>,
        deadline: Instant,
    ) -> BmcResult {
        let Some(&(_, bad)) = self.aig.bads().get(target) else {
            unreachable!("target {target} is checked by the caller")
        };
        for k in 0..=max_depth {
            if Instant::now() >= deadline {
                return BmcResult::Stopped(SearchStop::Time);
            }
            let frame = k as usize;
            self.declare(frame);
            let t = self.cnf.lit(frame, bad);
            let r = self
                .cnf
                .solver_mut()
                .solve(&[t], Budget { conflicts }, &self.job);
            match r {
                Err(_) => return BmcResult::Stopped(SearchStop::Cancelled),
                Ok(SatResult::Exhausted) => return BmcResult::Stopped(SearchStop::Conflicts),
                Ok(SatResult::Unsat(_)) => {}
                Ok(SatResult::Sat(m)) => {
                    let mut init = vec![false; self.aig.latches().len()];
                    for &(i, l) in &self.free {
                        init[i] = m.lit_value(l);
                    }
                    let steps = self.inputs[..=frame]
                        .iter()
                        .map(|row| row.iter().map(|&l| m.lit_value(l)).collect())
                        .collect();
                    return BmcResult::Trace(Trace { init, steps });
                }
            }
        }
        BmcResult::NoneUpTo(max_depth)
    }
}

/// Searches for a trace from the initial state that makes bad property `target` (an index into
/// [`Aig::bads`]) hold in some step up to `max_depth`.
///
/// `budget.conflicts` limits each SAT call (one per frame) and `budget.time` the whole run;
/// `budget.rounds` does not apply. See the module comment for the cost.
///
/// # Panics
///
/// When `target` is not an index of [`Aig::bads`].
#[must_use]
pub fn bmc(aig: &Aig, target: u32, max_depth: u32, budget: &SearchBudget) -> BmcResult {
    assert!(
        (target as usize) < aig.bads().len(),
        "bmc target {target} out of range"
    );
    let deadline = deadline(budget);
    Unroll::new(aig).run(target as usize, max_depth, budget.conflicts, deadline)
}

/// [`bmc`] for every target of `cover`, in target order; the pair is the target and its result.
/// The targets share one unrolling and one solver, so the cones are encoded once per frame for
/// all of them. The time limit covers the whole run: once it passes, the remaining targets are
/// `Stopped`.
#[must_use]
pub fn covers(cover: &Aig, max_depth: u32, budget: &SearchBudget) -> Vec<(u32, BmcResult)> {
    let deadline = deadline(budget);
    let mut u = Unroll::new(cover);
    (0..u32::try_from(cover.bads().len()).unwrap_or(u32::MAX))
        .map(|t| (t, u.run(t as usize, max_depth, budget.conflicts, deadline)))
        .collect()
}

#[allow(
    clippy::disallowed_methods,
    reason = "the time limit only decides whether a run is stopped"
)]
fn deadline(budget: &SearchBudget) -> Instant {
    let now = Instant::now();
    now.checked_add(budget.time)
        .unwrap_or_else(|| now + Duration::from_hours(24 * 365))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_equiv_aig::trace::read_witness;
    use sc_equiv_aig::write_trace;

    const BUDGET: SearchBudget = SearchBudget {
        conflicts: None,
        time: Duration::from_secs(60),
        rounds: 0,
    };

    fn trace(r: BmcResult) -> Trace {
        match r {
            BmcResult::Trace(t) => t,
            other => panic!("expected a trace, got {other:?}"),
        }
    }

    /// A 2-bit counter from 0 with bad `three` (q1 and q0).
    fn counter() -> Aig {
        let mut b = Aig::builder();
        let q0 = b.latch("q0", Init::Zero);
        let q1 = b.latch("q1", Init::Zero);
        let (l0, l1) = (b.latch_lit(q0), b.latch_lit(q1));
        let both = b.and(l1, l0);
        let none = b.and(!l1, !l0);
        let xor = b.and(!both, !none);
        b.set_next(q0, !l0);
        b.set_next(q1, xor);
        b.bad("three", both);
        b.finish().unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn bmc_finds_bad_at_depth_3() {
        let aig = counter();
        let t = trace(bmc(&aig, 0, 10, &BUDGET));
        assert_eq!(t.steps.len(), 4);
        let ev = sc_equiv_aig::eval(&aig, &t);
        assert!(ev.bad_at(0, 3));
        assert!(!(0..3).any(|s| ev.bad_at(0, s)));
    }

    #[test]
    fn bmc_none_up_to_depth() {
        let aig = counter();
        assert_eq!(bmc(&aig, 0, 2, &BUDGET), BmcResult::NoneUpTo(2));
        assert!(matches!(bmc(&aig, 0, 3, &BUDGET), BmcResult::Trace(_)));
    }

    /// Input `a`, free latch `f`, latch `s` set by `a`. Targets: `s and f` (needs `a` in step
    /// 0 and the free latch), `a and !a` (never), `a` (frame 0).
    fn design() -> Aig {
        let mut b = Aig::builder();
        let a = b.input("a");
        let f = b.latch("f", Init::Free);
        let s = b.latch("s", Init::Zero);
        let (fl, sl) = (b.latch_lit(f), b.latch_lit(s));
        b.set_next(f, fl);
        b.set_next(s, a);
        let sf = b.and(sl, fl);
        let never = b.and(a, !a);
        b.bad("sf", sf);
        b.bad("never", never);
        b.bad("a", a);
        b.finish().unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn cover_trace_for_each_target() {
        let aig = design();
        let r = covers(&aig, 4, &BUDGET);
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].0, 0);
        let t0 = trace(r[0].1.clone());
        assert_eq!(t0.steps.len(), 2, "a in step 0, s and f in step 1");
        assert_eq!(t0.init, vec![true, false]);
        assert_eq!(t0.steps[0], vec![true]);
        assert_eq!(r[1], (1, BmcResult::NoneUpTo(4)));
        assert_eq!(trace(r[2].1.clone()).steps.len(), 1);
    }

    #[test]
    fn trace_replays_with_aig_eval() {
        let aig = design();
        let mut seen = 0;
        for (target, r) in covers(&aig, 4, &BUDGET) {
            if let BmcResult::Trace(t) = r {
                // Through the witness text, as the checker reads it.
                let mut text = Vec::new();
                write_trace(&t, &[target as usize], &mut text).unwrap();
                let (bads, back) = read_witness(std::str::from_utf8(&text).unwrap()).unwrap();
                assert_eq!(bads, vec![target as usize]);
                assert_eq!(back, t);
                assert!(back.check_shape(&aig).is_ok());
                let ev = sc_equiv_aig::eval(&aig, &back);
                assert!(ev.bad_at(target as usize, back.steps.len() - 1));
                seen += 1;
            }
        }
        assert_eq!(seen, 2);
    }

    #[test]
    fn bmc_is_deterministic() {
        let aig = design();
        let a = covers(&aig, 4, &BUDGET);
        let b = covers(&aig, 4, &BUDGET);
        assert_eq!(a, b);
        assert_eq!(bmc(&aig, 0, 4, &BUDGET), a[0].1);
    }

    #[test]
    fn stops_on_time() {
        let zero = SearchBudget {
            time: Duration::ZERO,
            ..BUDGET
        };
        assert_eq!(
            bmc(&counter(), 0, 10, &zero),
            BmcResult::Stopped(SearchStop::Time)
        );
    }
}
