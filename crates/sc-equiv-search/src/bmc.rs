//! Bounded model checking for traces: counterexamples and cover traces.
//!
//! A target is a bad property of the AIG (by index in [`Aig::bads`]). The search unrolls the AIG
//! from the initial state one frame at a time and asks the solver whether a target can hold in
//! that frame. A hit gives a [`Trace`]: the value of every latch before step 0 (the reset value
//! of a latch that has one, the model value of a free latch) and the inputs of every step, ready
//! for `sc_equiv_aig::write_trace` in the AIGER witness format.
//!
//! The search is untrusted and never confirms its own traces. The caller replays each trace
//! with `sc_equiv_aig::eval`; only a confirmed trace counts as a counterexample or a cover.
//! A target that BMC finds nowhere up to the bound proves nothing about deeper frames: proving
//! it unreachable is the job of induction.
//!
//! Frame by frame over all open targets. In frame `k` the search asks, under a fresh activation
//! literal, for any open target at once (the clause `act -> OR(targets at k)`). A model gives one
//! trace; every open target that holds in that model is hit with it and closed. The activation
//! literal is then disabled and the question is asked again until it is unsatisfiable, and the
//! search moves to frame `k + 1`. The trace of a target is therefore the shortest one: the
//! target holds in no earlier frame.
//!
//! Cost, for `T` targets, depth `D` and an AIG of `V` variables:
//! - Questions: each asks for the OR of the open targets in the frame, a clause of `|open|`
//!   literals, and costs `O(|open|)` besides the SAT call; the open targets are kept in a vector
//!   pruned in place. In all `O((D + 1 + T) * T)` in the worst case, and `O(T)` per frame when
//!   few targets are open.
//! - SAT calls: at most `(D + 1) + T`, one per frame that has no hit plus one per group of hits.
//!   Not `T * (D + 1)`: the targets share the frames, the clauses and what the solver learned.
//! - Clauses: frame `k` adds the cones, not yet encoded, of the targets and of the inputs in
//!   that frame: three clauses per gate, none for latches. A run is `O(D * V)` clauses.
//! - Model copy: every SAT answer copies the model, `O(variables of the solver)`, so the
//!   copies cost `O(((D + 1) + T) * D * V)` in the worst case; the traces read only the inputs.
//! - Memory: the encoding keeps a dense table of `V + 1` solver literals (8 bytes each) for
//!   every frame, `8 * V * D` bytes, plus the clauses.
//!
//! What bounds a run. The conflict limit bounds each SAT call. The work limit
//! ([`SearchBudget::work`], the units of `Job::charge`: a unit and the conflicts per call)
//! bounds the whole run, and the solver stops inside a call when it is used. Both count work,
//! so the same AIG, targets, depth and limits give the same traces and the same stop point on
//! every machine and at every load. The wall-clock hang guard [`SearchBudget::backstop`] is checked before
//! every SAT question, and a watcher thread cancels the solver at the deadline, so a call in
//! progress stops too; it is no part of a decision. The caller's [`Job`] ([`bmc_with_job`],
//! [`covers_with_job`]) cancels the run in the same way.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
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

/// What a bounded search has done so far, reported after each solver call: a measurement for
/// choosing budgets and for seeing a long run before it ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct BmcProgress {
    /// The frame being searched.
    pub frame: u32,
    /// The targets still open.
    pub open: u64,
    /// The solver calls so far, in all frames.
    pub calls: u64,
    /// The work units charged so far, in all frames.
    pub work: u64,
    /// The wall time of the solver calls so far, in milliseconds (a measurement).
    pub ms: u64,
    /// The wall time of the longest call so far, in milliseconds (a measurement).
    pub max_call_ms: u64,
    /// The work units of the longest call so far.
    pub max_call_work: u64,
}

/// Cancels a run at its deadline or when the caller's job is cancelled, and says which.
struct Watch {
    /// The job the solver runs under.
    job: Job,
    caller: Job,
    deadline: Instant,
    /// The work budget of `job`.
    work: u64,
    timed_out: Arc<AtomicBool>,
    done: Option<mpsc::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Watch {
    #[allow(
        clippy::disallowed_methods,
        reason = "the time limit only decides where a run is stopped, never a result; the watcher thread only cancels and is joined on drop"
    )]
    fn start(work: u64, time: Duration, caller: &Job) -> Option<Watch> {
        let now = Instant::now();
        let deadline = now
            .checked_add(time)
            .unwrap_or_else(|| now + Duration::from_hours(24 * 365));
        let job = Job::new(Some(work));
        let timed_out = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<()>();
        let (j, t, c) = (job.clone(), Arc::clone(&timed_out), caller.clone());
        let spawned = thread::Builder::new()
            .name("bmc-watch".into())
            .spawn(move || {
                loop {
                    let now = Instant::now();
                    if now >= deadline {
                        t.store(true, Ordering::Relaxed);
                        j.cancel();
                        return;
                    }
                    if c.is_cancelled() {
                        j.cancel();
                        return;
                    }
                    let wait = (deadline - now).min(Duration::from_millis(5));
                    if rx.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                        return;
                    }
                }
            });
        let thread = spawned.ok()?;
        Some(Watch {
            job,
            caller: caller.clone(),
            work,
            deadline,
            timed_out,
            done: Some(tx),
            thread: Some(thread),
        })
    }

    /// Why the run must stop now, if it must.
    #[allow(
        clippy::disallowed_methods,
        reason = "the time limit only decides where a run is stopped, never a result"
    )]
    fn stop(&self) -> Option<SearchStop> {
        #[cfg(test)]
        crate::slowdown::apply();
        if self.job.progress().done > self.work {
            Some(SearchStop::Work)
        } else if self.timed_out.load(Ordering::Relaxed) || Instant::now() >= self.deadline {
            Some(SearchStop::Time)
        } else if self.job.is_cancelled() || self.caller.is_cancelled() {
            Some(SearchStop::Cancelled)
        } else {
            None
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        drop(self.done.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// One unrolling of an AIG from the initial state, shared by the targets of a run.
struct Unroll<'a> {
    aig: &'a Aig,
    cnf: Cnf<'a, BatSolver>,
    /// Per frame: the solver literal of each input, in creation order.
    inputs: Vec<Vec<Lit>>,
    /// The solver literal of each free latch in frame 0: `(latch index, literal)`.
    free: Vec<(usize, Lit)>,
}

impl<'a> Unroll<'a> {
    fn new(aig: &'a Aig) -> Unroll<'a> {
        Unroll {
            aig,
            cnf: Cnf::new(aig, true, BatSolver::new()),
            inputs: Vec::new(),
            free: Vec::new(),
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

    /// The trace of a model that ends in `frame`.
    fn trace(&self, m: &sc_sat::Model, frame: usize) -> Trace {
        let mut init: Vec<bool> = self
            .aig
            .latches()
            .iter()
            .map(|l| l.init == Init::One)
            .collect();
        for &(i, l) in &self.free {
            init[i] = m.lit_value(l);
        }
        let steps = self.inputs[..=frame]
            .iter()
            .map(|row| row.iter().map(|&l| m.lit_value(l)).collect())
            .collect();
        Trace { init, steps }
    }

    /// The result for each of `targets` (indices of bad properties).
    fn run(
        &mut self,
        targets: &[usize],
        max_depth: u32,
        conflicts: Option<u64>,
        watch: &Watch,
        progress: &mut dyn FnMut(&BmcProgress),
    ) -> Vec<BmcResult> {
        let mut prog = BmcProgress::default();
        let bads: Vec<AigLit> = targets.iter().map(|&t| self.aig.bads()[t].1).collect();
        let mut out: Vec<Option<BmcResult>> = vec![None; targets.len()];
        let stopped = |out: Vec<Option<BmcResult>>, why: SearchStop| {
            out.into_iter()
                .map(|r| r.unwrap_or(BmcResult::Stopped(why)))
                .collect()
        };
        // The targets still open, in target order, pruned in place when a target is hit.
        let mut open: Vec<usize> = (0..targets.len()).collect();
        for k in 0..=max_depth {
            let frame = k as usize;
            self.declare(frame);
            loop {
                if open.is_empty() {
                    return out.into_iter().flatten().collect();
                }
                if let Some(why) = watch.stop() {
                    return stopped(out, why);
                }
                let act = Lit::pos(self.cnf.solver_mut().new_var());
                let mut clause = vec![!act];
                for &i in &open {
                    clause.push(self.cnf.lit(frame, bads[i]));
                }
                self.cnf.solver_mut().add_clause(&clause);
                #[allow(
                    clippy::disallowed_methods,
                    reason = "a measurement of the call, never part of a result"
                )]
                let call_start = Instant::now();
                let units_before = watch.job.progress().done;
                let r = self
                    .cnf
                    .solver_mut()
                    .solve(&[act], Budget { conflicts }, &watch.job);
                self.cnf.solver_mut().add_clause(&[!act]);
                let call_ms = u64::try_from(call_start.elapsed().as_millis()).unwrap_or(u64::MAX);
                let call_work = watch.job.progress().done.saturating_sub(units_before);
                prog.frame = k;
                prog.open = open.len() as u64;
                prog.calls += 1;
                prog.work = watch.job.progress().done;
                prog.ms += call_ms;
                if call_ms >= prog.max_call_ms {
                    prog.max_call_ms = call_ms;
                    prog.max_call_work = call_work;
                }
                progress(&prog);
                match r {
                    Err(_) => {
                        // The only other error of a call is the work budget of the job.
                        let why = watch.stop().unwrap_or(SearchStop::Work);
                        return stopped(out, why);
                    }
                    Ok(SatResult::Exhausted) => return stopped(out, SearchStop::Conflicts),
                    Ok(SatResult::Unsat(_)) => break,
                    Ok(SatResult::Sat(m)) => {
                        let trace = self.trace(&m, frame);
                        open.retain(|&i| {
                            let l = self.cnf.lit(frame, bads[i]);
                            let hit = m.lit_value(l);
                            if hit {
                                out[i] = Some(BmcResult::Trace(trace.clone()));
                            }
                            !hit
                        });
                    }
                }
            }
        }
        out.into_iter()
            .map(|r| r.unwrap_or(BmcResult::NoneUpTo(max_depth)))
            .collect()
    }
}

fn search(
    aig: &Aig,
    targets: &[usize],
    max_depth: u32,
    budget: &SearchBudget,
    caller: &Job,
    progress: &mut dyn FnMut(&BmcProgress),
) -> (Vec<BmcResult>, u64) {
    // Without a watcher a running solver call could not be stopped: no run starts.
    let Some(watch) = Watch::start(budget.work, budget.backstop, caller) else {
        return (
            vec![BmcResult::Stopped(SearchStop::Cancelled); targets.len()],
            0,
        );
    };
    let out = Unroll::new(aig).run(targets, max_depth, budget.conflicts, &watch, progress);
    (out, watch.job.progress().done)
}

/// Searches for a trace from the initial state that makes bad property `target` (an index into
/// [`Aig::bads`]) hold in some step up to `max_depth`. `budget.conflicts` limits each SAT call
/// and `budget.work` the whole run; `budget.rounds` does not apply. See the module comment for
/// the cost and for what bounds a run.
///
/// # Panics
///
/// When `target` is not an index of [`Aig::bads`].
#[must_use]
pub fn bmc(aig: &Aig, target: u32, max_depth: u32, budget: &SearchBudget) -> BmcResult {
    bmc_with_job(aig, target, max_depth, budget, &Job::new(None))
}

/// [`bmc`] that also stops with `Stopped(Cancelled)` when `job` is cancelled. Only cancellation
/// is honoured: the work is not charged to `job` and its budget does not apply.
///
/// # Panics
///
/// When `target` is not an index of [`Aig::bads`].
#[must_use]
pub fn bmc_with_job(
    aig: &Aig,
    target: u32,
    max_depth: u32,
    budget: &SearchBudget,
    job: &Job,
) -> BmcResult {
    assert!(
        (target as usize) < aig.bads().len(),
        "bmc target {target} out of range"
    );
    let mut r = search(aig, &[target as usize], max_depth, budget, job, &mut |_| {}).0;
    r.remove(0)
}

/// [`bmc`] that also returns the work units the run used (a measurement for choosing
/// `SearchBudget::work`).
///
/// # Panics
///
/// When `target` is not an index of [`Aig::bads`].
#[must_use]
pub fn bmc_counted(
    aig: &Aig,
    target: u32,
    max_depth: u32,
    budget: &SearchBudget,
) -> (BmcResult, u64) {
    assert!(
        (target as usize) < aig.bads().len(),
        "bmc target {target} out of range"
    );
    let (mut r, work) = search(
        aig,
        &[target as usize],
        max_depth,
        budget,
        &Job::new(None),
        &mut |_| {},
    );
    (r.remove(0), work)
}

/// [`bmc`] for every target of `cover`, in target order; the pair is the target and its result.
/// The targets share one unrolling and one solver and the search goes frame by frame over all
/// open targets, so each trace is the shortest for its target. The work budget covers the whole
/// run: once it is used, the targets still open are `Stopped(Work)`.
#[must_use]
pub fn covers(cover: &Aig, max_depth: u32, budget: &SearchBudget) -> Vec<(u32, BmcResult)> {
    covers_with_job(cover, max_depth, budget, &Job::new(None))
}

/// [`covers`] that also stops with `Stopped(Cancelled)` when `job` is cancelled. Only
/// cancellation is honoured: the work is not charged to `job` and its budget does not apply.
#[must_use]
pub fn covers_with_job(
    cover: &Aig,
    max_depth: u32,
    budget: &SearchBudget,
    job: &Job,
) -> Vec<(u32, BmcResult)> {
    covers_run(cover, max_depth, budget, job, &mut |_| {}).0
}

fn covers_run(
    cover: &Aig,
    max_depth: u32,
    budget: &SearchBudget,
    job: &Job,
    progress: &mut dyn FnMut(&BmcProgress),
) -> (Vec<(u32, BmcResult)>, u64) {
    let targets: Vec<usize> = (0..cover.bads().len()).collect();
    let (r, work) = search(cover, &targets, max_depth, budget, job, progress);
    ((0u32..).zip(r).collect(), work)
}

/// [`covers`] that also returns the work units the run used (the units of the solver calls, a
/// measurement for choosing `SearchBudget::work`).
#[must_use]
pub fn covers_counted(
    cover: &Aig,
    max_depth: u32,
    budget: &SearchBudget,
) -> (Vec<(u32, BmcResult)>, u64) {
    covers_run(cover, max_depth, budget, &Job::new(None), &mut |_| {})
}

/// [`covers_counted`] that calls `progress` after each solver call, at most once per target and
/// frame, so a caller can show a long run while it goes.
#[must_use]
pub fn covers_observed(
    cover: &Aig,
    max_depth: u32,
    budget: &SearchBudget,
    progress: &mut dyn FnMut(&BmcProgress),
) -> (Vec<(u32, BmcResult)>, u64) {
    covers_run(cover, max_depth, budget, &Job::new(None), progress)
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    clippy::disallowed_methods,
    reason = "small test designs; the tests time a run and cancel it from a thread"
)]
mod tests {
    use super::*;
    use sc_equiv_aig::trace::read_witness;
    use sc_equiv_aig::write_trace;

    const BUDGET: SearchBudget = SearchBudget {
        conflicts: None,
        work: u64::MAX,
        backstop: Duration::from_mins(1),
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

    /// Input `a`, free latch `f`, latch `s` set by `a`, latch `o` that resets to 1 and holds.
    /// Targets: `s and f` (needs `a` in step 0 and the free latch), `a and !a` (never), `a`
    /// (frame 0).
    fn design() -> Aig {
        let mut b = Aig::builder();
        let a = b.input("a");
        let f = b.latch("f", Init::Free);
        let s = b.latch("s", Init::Zero);
        let o = b.latch("o", Init::One);
        let (fl, sl, ol) = (b.latch_lit(f), b.latch_lit(s), b.latch_lit(o));
        b.set_next(f, fl);
        b.set_next(s, a);
        b.set_next(o, ol);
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
        assert_eq!(t0.init, vec![true, false, true]);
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
                assert_eq!(back.check_shape(&aig), Ok(()));
                let ev = sc_equiv_aig::eval(&aig, &back);
                assert!(ev.bad_at(target as usize, back.steps.len() - 1));
                seen += 1;
            }
        }
        assert_eq!(seen, 2);
    }

    /// A shift register `s0 <- a, s1 <- s0, ...` with the bad properties `s_i`, `s0 and s1`
    /// and `a and !a`: targets that are hit in frames 1, 2, 3, two in the same frame, and never.
    fn shifter() -> Aig {
        let mut b = Aig::builder();
        let a = b.input("a");
        let ids: Vec<_> = (0..3)
            .map(|i| b.latch(format!("s{i}"), Init::Zero))
            .collect();
        let l: Vec<AigLit> = ids.iter().map(|&i| b.latch_lit(i)).collect();
        b.set_next(ids[0], a);
        b.set_next(ids[1], l[0]);
        b.set_next(ids[2], l[1]);
        let both = b.and(l[0], l[1]);
        let never = b.and(a, !a);
        b.bad("s2", l[2]); // frame 3
        b.bad("s0", l[0]); // frame 1
        b.bad("s1", l[1]); // frame 2
        b.bad("s0 and s1", both); // frame 2
        b.bad("s1 again", l[1]); // frame 2, same frame as target 2
        b.bad("never", never);
        b.finish().unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn covers_find_the_shortest_trace_of_each_target() {
        let aig = shifter();
        let r = covers(&aig, 6, &BUDGET);
        let want = [Some(4), Some(2), Some(3), Some(3), Some(3), None];
        for ((t, res), w) in r.iter().zip(want) {
            match (res, w) {
                (BmcResult::Trace(tr), Some(len)) => {
                    assert_eq!(tr.steps.len(), len, "target {t}");
                    let ev = sc_equiv_aig::eval(&aig, tr);
                    assert!(ev.bad_at(*t as usize, len - 1), "target {t}");
                    assert!(
                        !(0..len - 1).any(|s| ev.bad_at(*t as usize, s)),
                        "target {t}"
                    );
                }
                (BmcResult::NoneUpTo(6), None) => {}
                other => panic!("target {t}: {other:?}"),
            }
            // The search of the target alone finds a trace of the same length (the inputs the
            // target does not need may differ).
            match (bmc(&aig, *t, 6, &BUDGET), res) {
                (BmcResult::Trace(a), BmcResult::Trace(b)) => {
                    assert_eq!(a.steps.len(), b.steps.len(), "target {t}");
                }
                (a, b) => assert_eq!(&a, b, "target {t}"),
            }
        }
    }

    /// The bad property `x1 != x2` for the two xors of two inputs: equal, but proving it takes
    /// a conflict.
    fn xor_two_ways() -> Aig {
        let mut b = Aig::builder();
        let (x, y) = (b.input("x"), b.input("y"));
        let p = b.and(x, !y);
        let q = b.and(!x, y);
        let x1 = !b.and(!p, !q);
        let o = b.and(x, y);
        let n = b.and(!x, !y);
        let x2 = b.and(!o, !n);
        let d1 = b.and(x1, !x2);
        let d2 = b.and(!x1, x2);
        let d = !b.and(!d1, !d2);
        b.bad("differ", d);
        b.finish().unwrap_or_else(|e| panic!("{e}"))
    }

    /// A guard, not a mutation target: the same inputs give the same results.
    #[test]
    fn runs_are_deterministic() {
        for aig in [shifter(), design()] {
            let a = covers(&aig, 6, &BUDGET);
            assert_eq!(a, covers(&aig, 6, &BUDGET));
            for t in 0..u32::try_from(aig.bads().len()).unwrap() {
                assert_eq!(bmc(&aig, t, 6, &BUDGET), bmc(&aig, t, 6, &BUDGET));
            }
        }
    }

    #[test]
    fn conflict_limit_stops_a_frame() {
        let aig = xor_two_ways();
        let limited = SearchBudget {
            conflicts: Some(0),
            ..BUDGET
        };
        assert_eq!(
            bmc(&aig, 0, 3, &limited),
            BmcResult::Stopped(SearchStop::Conflicts)
        );
        assert_eq!(bmc(&aig, 0, 3, &BUDGET), BmcResult::NoneUpTo(3));
    }

    #[test]
    fn the_work_budget_stops_a_run_at_the_same_point_whatever_the_speed() {
        let aig = shifter();
        let run = |work: u64| covers(&aig, 6, &SearchBudget { work, ..BUDGET });
        let full = run(u64::MAX);
        assert!(
            full.iter()
                .all(|(_, r)| !matches!(r, BmcResult::Stopped(_))),
            "{full:?}"
        );
        let short = run(3);
        assert!(
            short
                .iter()
                .any(|(_, r)| *r == BmcResult::Stopped(SearchStop::Work)),
            "{short:?}"
        );
        assert_ne!(short, full);
        // A slow solver, with the hang guard far away, changes nothing.
        crate::slowdown::set(Duration::from_millis(3));
        let (slow_short, slow_full) = (run(3), run(u64::MAX));
        crate::slowdown::set(Duration::ZERO);
        assert_eq!((slow_short, slow_full), (short, full));
        assert_eq!(
            bmc(&counter(), 0, 10, &SearchBudget { work: 0, ..BUDGET }),
            BmcResult::Stopped(SearchStop::Work)
        );
    }

    #[test]
    fn a_charge_over_the_budget_is_a_work_stop_even_when_the_guard_fired_too() {
        let watch = Watch::start(3, Duration::from_mins(1), &Job::new(None)).unwrap();
        watch.timed_out.store(true, Ordering::Relaxed);
        assert_eq!(watch.stop(), Some(SearchStop::Time));
        assert!(watch.job.charge(5).is_err());
        assert_eq!(watch.stop(), Some(SearchStop::Work));
    }

    #[test]
    fn progress_is_reported_after_each_call() {
        let aig = shifter();
        let mut seen = Vec::new();
        let (r, work) = covers_observed(&aig, 6, &BUDGET, &mut |p| seen.push(*p));
        assert_eq!(r, covers(&aig, 6, &BUDGET));
        assert_ne!(seen.len(), 0);
        // The counters only grow, one call at a time, and the last report has all the work.
        for w in seen.windows(2) {
            assert_eq!(w[1].calls, w[0].calls + 1);
            assert!(w[1].work >= w[0].work && w[1].frame >= w[0].frame);
        }
        assert_eq!(seen.last().map(|p| p.work), Some(work));
        // `open` counts the targets at the start of the call.
        assert!(seen.iter().all(|p| p.open >= 1));
    }

    #[test]
    fn zero_time_stops_every_target() {
        let zero = SearchBudget {
            backstop: Duration::ZERO,
            ..BUDGET
        };
        let r = covers(&shifter(), 6, &zero);
        assert_eq!(r.len(), 6);
        assert!(
            r.iter()
                .all(|(_, r)| *r == BmcResult::Stopped(SearchStop::Time))
        );
        assert_eq!(
            bmc(&counter(), 0, 10, &zero),
            BmcResult::Stopped(SearchStop::Time)
        );
    }

    /// `a * b != b * a` on `n`-bit inputs: unsatisfiable and hard for a solver.
    fn multipliers(n: usize) -> Aig {
        let mut b = Aig::builder();
        let x: Vec<AigLit> = (0..n).map(|i| b.input(format!("x{i}"))).collect();
        let y: Vec<AigLit> = (0..n).map(|i| b.input(format!("y{i}"))).collect();
        let mul = |b: &mut sc_equiv_aig::AigBuilder, p: &[AigLit], q: &[AigLit]| {
            let mut acc = vec![AigLit::FALSE; 2 * n];
            for (i, &qi) in q.iter().enumerate() {
                let mut carry = AigLit::FALSE;
                for j in 0..2 * n - i {
                    let pj = if j < n {
                        b.and(p[j], qi)
                    } else {
                        AigLit::FALSE
                    };
                    let s = xor(b, acc[i + j], pj);
                    let sum = xor(b, s, carry);
                    let c1 = b.and(acc[i + j], pj);
                    let c2 = b.and(s, carry);
                    carry = !b.and(!c1, !c2);
                    acc[i + j] = sum;
                }
            }
            acc
        };
        let m1 = mul(&mut b, &x, &y);
        let m2 = mul(&mut b, &y, &x);
        let mut any = AigLit::FALSE;
        for (p, q) in m1.iter().zip(&m2) {
            let d = xor(&mut b, *p, *q);
            any = !b.and(!any, !d);
        }
        b.bad("differ", any);
        b.finish().unwrap_or_else(|e| panic!("{e}"))
    }

    fn xor(b: &mut sc_equiv_aig::AigBuilder, p: AigLit, q: AigLit) -> AigLit {
        let u = b.and(p, !q);
        let v = b.and(!p, q);
        !b.and(!u, !v)
    }

    #[test]
    fn time_limit_stops_a_running_solver_call() {
        let aig = multipliers(14);
        let budget = SearchBudget {
            backstop: Duration::from_millis(200),
            ..BUDGET
        };
        let start = Instant::now();
        let r = bmc(&aig, 0, 0, &budget);
        assert_eq!(r, BmcResult::Stopped(SearchStop::Time));
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn caller_cancel_stops_a_running_solver_call() {
        let aig = multipliers(14);
        let job = Job::new(None);
        let j = job.clone();
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            j.cancel();
        });
        let start = Instant::now();
        let r = bmc_with_job(&aig, 0, 0, &BUDGET, &job);
        canceller.join().unwrap();
        assert_eq!(r, BmcResult::Stopped(SearchStop::Cancelled));
        assert!(start.elapsed() < Duration::from_secs(20));
        // A job that is cancelled before the run stops it at once.
        assert_eq!(
            bmc_with_job(&counter(), 0, 10, &BUDGET, &job),
            BmcResult::Stopped(SearchStop::Cancelled)
        );
    }
}
