//! Induction with candidate lemmas, to a fixed point (untrusted).
//!
//! The candidates (the guarded form `first | gx | (g == other)`) are the lemmas the loop starts
//! from, after the houdini loop of Flanagan and Leino \[@houdini01\]: assume every surviving
//! lemma in a state, check each in the next state, drop every lemma that fails, repeat until
//! none fails. The lemmas are register and internal-signal correspondences found by a fixed
//! point as in \[@vaneijk00\]. A wrong lemma is never assumed for good: it is dropped,
//! and what is left is inductive. The answer is still only a candidate invariant; the
//! witness ([`crate::witness`]) goes to the certificate check, which decides.
//!
//! Items of the loop, all in the same guarded form `excuse | relation`:
//! - the candidate lemmas (excused by `first` or an x rail);
//! - the bad properties of the AIG as `!bad` (never excused), so a bad that survives is
//!   proved. Only `Aig::bads` count; the outputs are not properties here;
//! - for each latch with a constant reset value, `first -> latch == reset value`. They say
//!   that a state with `first` set is the reset state, which makes the step from the reset
//!   state a real step. If one of them fails (`first` is not a reset marker), nothing is
//!   proved.
//!
//! Base case: every item holds in the reset state (frame 0 from the reset values; a free
//! latch is free). Step case: all surviving items at frame 0 (from free latches) imply each
//! item at frame 1. The reset step is excused by `first`, so a lemma that is false only
//! there survives (it is checked from the reset state in the step case instead).
//!
//! Cost. `n` items, `V` the number of variables of the AIG, `B` the bads. Encoding: linear in
//! the cones of the items, once for the base solver and once for the step solver, a constant
//! number of clauses per item and guard. Base: `n` solver calls. Step: at most `n + 1` rounds,
//! because a round that finds a model drops every item the model violates, at least one. A
//! round costs one solver call, `O(n)` to pass one assumption per item, `O(V)` to copy the
//! model out of the solver and `O(n)` to evaluate the items on it, plus the scan of the
//! assumptions for the unsatisfiable core. The worst case (one drop per round) is
//! `O(n * (n + V))` besides the solver; there is no all-pairs comparison and no
//! re-encoding. Proofs are read off the surviving items: `O(n)`.
//!
//! What bounds a run: [`SearchBudget::rounds`] the step rounds, [`SearchBudget::conflicts`]
//! every solver call, and [`SearchBudget::time`] the whole run: a watchdog thread cancels the
//! internal job at the deadline (if the thread cannot start there is no watchdog, and the
//! check before each solve bounds the run between calls only), which ends the solver call in progress (the solver checks
//! its job while it searches), and the result is `Time`. Wall time can only empty the
//! result; the certificate decides.
//!
//! When a budget is used up the result holds no lemma and no proof: a half-done loop is not
//! inductive.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::Instant;

use sc_equiv_aig::{Aig, Init, Lit, RailMap};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, Lit as SLit, Model, SatResult, SatSolver};

use crate::sat::Cnf;
use crate::sim::Candidate;
use crate::{SearchBudget, SearchStop};

/// The result of [`induct`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Induction {
    /// The candidates that survive: together they are inductive. Empty when `stopped` is set
    /// or the reset markers fail.
    pub lemmas: Vec<Candidate>,
    /// The indices (in `Aig::bads`) of the bad properties the lemmas imply never to be set,
    /// in increasing order.
    pub proves: Vec<u32>,
    /// The number of step-case solver calls.
    pub rounds: u32,
    /// Why the loop stopped without a fixed point, if it did.
    pub stopped: Option<SearchStop>,
}

#[derive(Clone, Copy)]
enum Rel {
    Equal(Lit, Lit),
    Inverse(Lit, Lit),
    Holds(Lit),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Reset,
    Prop(u32),
    Cand(usize),
}

struct Item {
    /// The item holds if any of these is 1.
    excuse: Vec<Lit>,
    rel: Rel,
    kind: Kind,
}

fn items(aig: &Aig, rails: &RailMap, first: Lit, cands: &[Candidate]) -> Vec<Item> {
    let mut out = Vec::new();
    for l in aig.latches() {
        let lit = Lit::new(l.var, false);
        let rel = match l.init {
            Init::Zero => Rel::Holds(!lit),
            Init::One => Rel::Holds(lit),
            Init::Free => continue,
        };
        out.push(Item {
            excuse: vec![!first],
            rel,
            kind: Kind::Reset,
        });
    }
    for (k, (_, bad)) in aig.bads().iter().enumerate() {
        out.push(Item {
            excuse: Vec::new(),
            rel: Rel::Holds(!*bad),
            kind: Kind::Prop(u32::try_from(k).unwrap_or(u32::MAX)),
        });
    }
    for (i, c) in cands.iter().enumerate() {
        let lemma = c.lemma(rails, first);
        let mut excuse = vec![lemma.first];
        excuse.extend(lemma.guards);
        let rel = match lemma.relation {
            Candidate::Equal(a, b) => Rel::Equal(a, b),
            Candidate::Inverse(a, b) => Rel::Inverse(a, b),
            Candidate::Const(a, v) => Rel::Holds(if v { a } else { !a }),
        };
        out.push(Item {
            excuse,
            rel,
            kind: Kind::Cand(i),
        });
    }
    out
}

/// An item with its literals in one frame of a solver.
struct Enc {
    excuse: Vec<SLit>,
    rel: SRel,
}

#[derive(Clone, Copy)]
enum SRel {
    Eq(SLit, SLit),
    Ne(SLit, SLit),
    One(SLit),
}

fn encode(cnf: &mut Cnf<'_, BatSolver>, frame: usize, item: &Item) -> Enc {
    let excuse = item.excuse.iter().map(|&e| cnf.lit(frame, e)).collect();
    let rel = match item.rel {
        Rel::Equal(a, b) => SRel::Eq(cnf.lit(frame, a), cnf.lit(frame, b)),
        Rel::Inverse(a, b) => SRel::Ne(cnf.lit(frame, a), cnf.lit(frame, b)),
        Rel::Holds(a) => SRel::One(cnf.lit(frame, a)),
    };
    Enc { excuse, rel }
}

impl Enc {
    fn violated(&self, m: &Model) -> bool {
        if self.excuse.iter().any(|&e| m.lit_value(e)) {
            return false;
        }
        !match self.rel {
            SRel::Eq(a, b) => m.lit_value(a) == m.lit_value(b),
            SRel::Ne(a, b) => m.lit_value(a) != m.lit_value(b),
            SRel::One(a) => m.lit_value(a),
        }
    }

    /// A fresh literal that implies "the item is violated".
    fn violation(&self, s: &mut BatSolver) -> SLit {
        let v = SLit::pos(s.new_var());
        for &e in &self.excuse {
            s.add_clause(&[!v, !e]);
        }
        match self.rel {
            SRel::Eq(a, b) => {
                s.add_clause(&[!v, a, b]);
                s.add_clause(&[!v, !a, !b]);
            }
            SRel::Ne(a, b) => {
                s.add_clause(&[!v, !a, b]);
                s.add_clause(&[!v, a, !b]);
            }
            SRel::One(a) => s.add_clause(&[!v, !a]),
        }
        v
    }

    /// A fresh literal `act` with the clause `act -> the item holds`.
    fn hypothesis(&self, s: &mut BatSolver) -> SLit {
        let act = SLit::pos(s.new_var());
        let rel = match self.rel {
            SRel::Eq(a, b) => {
                let e = SLit::pos(s.new_var());
                s.add_clause(&[!e, !a, b]);
                s.add_clause(&[!e, a, !b]);
                e
            }
            SRel::Ne(a, b) => {
                let e = SLit::pos(s.new_var());
                s.add_clause(&[!e, a, b]);
                s.add_clause(&[!e, !a, !b]);
                e
            }
            SRel::One(a) => a,
        };
        let mut clause = vec![!act];
        clause.extend(&self.excuse);
        clause.push(rel);
        s.add_clause(&clause);
        act
    }
}

struct Run {
    start: Instant,
    budget: SearchBudget,
    job: Job,
    timed_out: Arc<AtomicBool>,
    /// Dropping the sender stops the watchdog thread.
    stop: Option<Sender<()>>,
    watchdog: Option<JoinHandle<()>>,
}

impl Run {
    #[allow(
        clippy::disallowed_methods,
        reason = "wall time can only empty the result; the certificate decides. The watchdog thread only cancels the job and is joined on drop"
    )]
    fn new(budget: SearchBudget) -> Run {
        let job = Job::new(None);
        let timed_out = Arc::new(AtomicBool::new(false));
        let (stop, rx) = channel::<()>();
        let (j, flag, limit) = (job.clone(), Arc::clone(&timed_out), budget.time);
        // If the thread cannot start there is no watchdog: the check before each solve
        // still bounds the run between calls, but not a call in progress.
        let watchdog = std::thread::Builder::new()
            .name("equiv-induct-watchdog".to_owned())
            .spawn(move || {
                if rx
                    .recv_timeout(limit)
                    .is_err_and(|e| e == std::sync::mpsc::RecvTimeoutError::Timeout)
                {
                    flag.store(true, Ordering::SeqCst);
                    j.cancel();
                }
            })
            .ok();
        Run {
            start: Instant::now(),
            budget,
            job,
            timed_out,
            stop: Some(stop),
            watchdog,
        }
    }

    fn solve(&self, s: &mut BatSolver, assume: &[SLit]) -> Result<SatResult, SearchStop> {
        if self.timed_out.load(Ordering::SeqCst) || self.start.elapsed() >= self.budget.time {
            return Err(SearchStop::Time);
        }
        let b = self
            .budget
            .conflicts
            .map_or(Budget::UNLIMITED, Budget::conflicts);
        match s.solve(assume, b, &self.job) {
            Ok(SatResult::Exhausted) => Err(SearchStop::Conflicts),
            Ok(r) => Ok(r),
            Err(_) if self.timed_out.load(Ordering::SeqCst) => Err(SearchStop::Time),
            Err(_) => Err(SearchStop::Cancelled),
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(h) = self.watchdog.take() {
            let _ = h.join();
        }
    }
}

/// Finds the largest inductive subset of `candidates` (and of the bad properties of `aig`),
/// and which bad properties it proves. `first` is 1 in the reset step. See the module
/// description for the cost. The same arguments give the same result.
#[must_use]
#[allow(
    clippy::needless_pass_by_value,
    reason = "the public interface takes the candidate list by value"
)]
pub fn induct(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    candidates: Vec<Candidate>,
    budget: &SearchBudget,
) -> Induction {
    let run = Run::new(*budget);
    let mut out = Induction {
        lemmas: Vec::new(),
        proves: Vec::new(),
        rounds: 0,
        stopped: None,
    };
    match fixed_point(aig, rails, first, &candidates, &run, &mut out.rounds) {
        Ok((lemmas, proves)) => {
            out.lemmas = lemmas.into_iter().map(|i| candidates[i]).collect();
            out.proves = proves;
        }
        Err(stop) => out.stopped = Some(stop),
    }
    out
}

fn fixed_point(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    cands: &[Candidate],
    run: &Run,
    rounds: &mut u32,
) -> Result<(Vec<usize>, Vec<u32>), SearchStop> {
    let items = items(aig, rails, first, cands);
    let n = items.len();
    let mut alive = vec![true; n];

    // Base case: every item holds in the reset state.
    let mut base = Cnf::new(aig, true, BatSolver::new());
    for (i, item) in items.iter().enumerate() {
        let enc = encode(&mut base, 0, item);
        let v = enc.violation(base.solver_mut());
        if let SatResult::Sat(_) = run.solve(base.solver_mut(), &[v])? {
            alive[i] = false;
        }
    }

    // Step case: hypotheses at frame 0, a violation of some live item at frame 1.
    let mut step = Cnf::new(aig, false, BatSolver::new());
    let mut acts = Vec::with_capacity(n);
    let mut next = Vec::with_capacity(n);
    let mut ws = Vec::with_capacity(n);
    for item in &items {
        let e0 = encode(&mut step, 0, item);
        let act = e0.hypothesis(step.solver_mut());
        let e1 = encode(&mut step, 1, item);
        let v = e1.violation(step.solver_mut());
        let s = step.solver_mut();
        let w = SLit::pos(s.new_var());
        s.add_clause(&[!w, v]);
        s.add_clause(&[!w, act]);
        acts.push(act);
        next.push(e1);
        ws.push(w);
    }
    let any = SLit::pos(step.solver_mut().new_var());
    let mut clause = vec![!any];
    clause.extend(&ws);
    step.solver_mut().add_clause(&clause);

    let assumptions = |alive: &[bool]| -> Vec<SLit> {
        acts.iter()
            .zip(alive)
            .map(|(&a, &live)| if live { a } else { !a })
            .collect()
    };
    while alive.iter().any(|&a| a) {
        if *rounds >= run.budget.rounds {
            return Err(SearchStop::Rounds);
        }
        *rounds += 1;
        let mut assume = assumptions(&alive);
        assume.push(any);
        let SatResult::Sat(model) = run.solve(step.solver_mut(), &assume)? else {
            break;
        };
        let mut dropped = false;
        for (live, enc) in alive.iter_mut().zip(&next) {
            if *live && enc.violated(&model) {
                *live = false;
                dropped = true;
            }
        }
        assert!(
            dropped,
            "the model satisfies some w, which implies a violated live item"
        );
    }

    let pinned_fail = items
        .iter()
        .zip(&alive)
        .any(|(it, &a)| it.kind == Kind::Reset && !a);
    if pinned_fail {
        return Ok((Vec::new(), Vec::new()));
    }
    let lemmas = items
        .iter()
        .zip(&alive)
        .filter_map(|(it, &a)| match it.kind {
            Kind::Cand(i) if a => Some(i),
            _ => None,
        })
        .collect();

    // A bad is proved when its property item survived: the items are in bad order.
    let proves = items
        .iter()
        .zip(&alive)
        .filter_map(|(it, &a)| match it.kind {
            Kind::Prop(k) if a => Some(k),
            _ => None,
        })
        .collect();
    Ok((lemmas, proves))
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "small test designs"
)]
mod tests {
    use std::time::Duration;

    use sc_equiv_aig::{AigBuilder, LatchId, NameTable, Side, eval};

    use super::*;
    use crate::names::name_pairs;
    use crate::sim::{Stimulus, candidates};
    use crate::witness::{WitnessError, build, witness};

    fn budget() -> SearchBudget {
        SearchBudget {
            conflicts: None,
            time: Duration::from_secs(60),
            rounds: 1000,
        }
    }

    fn wit(aig: &Aig, r: &Induction, rails: &RailMap, first: Lit) -> Aig {
        witness(aig, &r.lemmas, rails, first, &r.proves).unwrap_or_else(|e| panic!("{e:?}"))
    }

    fn xor1(b: &mut AigBuilder, x: Lit, y: Lit) -> Lit {
        let p = b.and(x, !y);
        let q = b.and(!x, y);
        !b.and(!p, !q)
    }

    fn xor2(b: &mut AigBuilder, x: Lit, y: Lit) -> Lit {
        let both = b.and(x, y);
        let or = !b.and(!x, !y);
        b.and(or, !both)
    }

    struct Design {
        aig: Aig,
        first: Lit,
        ids: Vec<LatchId>,
        lits: Vec<Lit>,
    }

    /// Two 2-bit counters with enable (gold `a`, impl `b`, different gates), `first` as the
    /// reset marker, and the bad `a1 != b1` (and `a0 & a1` when `extra`, reachable).
    fn two_counters(break_b: bool, extra: bool) -> Design {
        let mut b = Aig::builder();
        let en = b.input("en");
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let a: Vec<LatchId> = (0..2)
            .map(|i| b.latch(format!("a{i}"), Init::Zero))
            .collect();
        let c: Vec<LatchId> = (0..2)
            .map(|i| b.latch(format!("b{i}"), Init::Zero))
            .collect();
        let (a0, a1) = (b.latch_lit(a[0]), b.latch_lit(a[1]));
        let (b0, b1) = (b.latch_lit(c[0]), b.latch_lit(c[1]));
        let n = xor1(&mut b, a0, en);
        b.set_next(a[0], n);
        let carry = b.and(a0, en);
        let n = xor1(&mut b, a1, carry);
        b.set_next(a[1], n);
        let n = xor2(&mut b, b0, en);
        b.set_next(c[0], n);
        let carry = b.and(b0, if break_b { Lit::TRUE } else { en });
        let n = xor2(&mut b, b1, carry);
        b.set_next(c[1], n);
        let diff = xor1(&mut b, a1, b1);
        b.bad("diff", diff);
        if extra {
            let both = b.and(a0, a1);
            b.bad("both", both);
        }
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        Design {
            aig,
            first,
            ids: [a, c].concat(),
            lits: vec![a0, a1, b0, b1],
        }
    }

    fn good(d: &Design) -> Vec<Candidate> {
        vec![
            Candidate::Equal(d.lits[0], d.lits[2]),
            Candidate::Equal(d.lits[1], d.lits[3]),
        ]
    }

    /// Every bad of `w` except those in `skip` stays 0 on random traces from the reset state.
    fn never_bad(w: &Aig, skip: &[usize]) {
        for seed in 0..4 {
            let stim = Stimulus::new(w, seed, 24);
            for lane in 0..64 {
                let ev = eval(w, &stim.lane_trace(w, lane));
                for k in 0..w.bads().len() {
                    if skip.contains(&k) {
                        continue;
                    }
                    for t in 0..24 {
                        assert!(!ev.bad_at(k, t), "bad {k} at step {t}");
                    }
                }
            }
        }
    }

    /// The conditions the certificate checks, as one base and one step query on the AIG.
    fn is_inductive(w: &Aig) -> bool {
        let run = Run::new(budget());
        let mut base = Cnf::new(w, true, BatSolver::new());
        let assume: Vec<SLit> = w.bads().iter().map(|(_, bad)| base.lit(0, *bad)).collect();
        let any = SLit::pos(base.solver_mut().new_var());
        let mut cl = vec![!any];
        cl.extend(&assume);
        base.solver_mut().add_clause(&cl);
        let base_ok = matches!(
            run.solve(base.solver_mut(), &[any]),
            Ok(SatResult::Unsat(_))
        );
        let mut step = Cnf::new(w, false, BatSolver::new());
        let mut hyp = Vec::new();
        let mut now = Vec::new();
        for (_, bad) in w.bads() {
            hyp.push(!step.lit(0, *bad));
            now.push(step.lit(1, *bad));
        }
        let any = SLit::pos(step.solver_mut().new_var());
        let mut cl = vec![!any];
        cl.extend(&now);
        step.solver_mut().add_clause(&cl);
        hyp.push(any);
        let step_ok = matches!(run.solve(step.solver_mut(), &hyp), Ok(SatResult::Unsat(_)));
        base_ok && step_ok
    }

    #[test]
    fn two_counters_induct_to_equal() {
        let d = two_counters(false, false);
        let r = induct(&d.aig, &RailMap::new(), d.first, good(&d), &budget());
        assert_eq!(r.lemmas, good(&d));
        assert_eq!(r.proves, vec![0]);
        assert_eq!(r.stopped, None);
        let w = wit(&d.aig, &r, &RailMap::new(), d.first);
        never_bad(&w, &[]);
        assert!(is_inductive(&w));
    }

    #[test]
    fn simulation_candidates_reach_the_fixed_point() {
        let d = two_counters(false, false);
        let c = candidates(&d.aig, &RailMap::new(), 4, 16, 7);
        assert_ne!(c, Vec::new());
        let r = induct(&d.aig, &RailMap::new(), d.first, c, &budget());
        assert_eq!(r.proves, vec![0]);
        let w = wit(&d.aig, &r, &RailMap::new(), d.first);
        assert!(is_inductive(&w));
    }

    #[test]
    fn false_candidate_is_dropped() {
        let d = two_counters(false, false);
        let mut c = good(&d);
        c.push(Candidate::Equal(d.lits[0], d.lits[3]));
        c.push(Candidate::Const(d.lits[0], false));
        c.push(Candidate::Inverse(d.lits[1], d.lits[3]));
        let r = induct(&d.aig, &RailMap::new(), d.first, c, &budget());
        assert_eq!(r.lemmas, good(&d));
        assert_eq!(r.proves, vec![0]);
    }

    #[test]
    fn false_name_pair_never_reaches_witness() {
        let d = two_counters(false, false);
        let mut t = NameTable::new();
        // a1 pairs with b1 (true); a0 pairs with b1 under a second name (false).
        t.insert(d.ids[1], Side::Gold, "top.hi");
        t.insert(d.ids[3], Side::Impl, "top.hi");
        t.insert(d.ids[0], Side::Gold, "top.lo");
        t.insert(d.ids[2], Side::Impl, "top.lo");
        let mut pairs = name_pairs(&d.aig, &t);
        let wrong = Candidate::Equal(d.lits[0], d.lits[3]);
        pairs.push(wrong);
        let r = induct(&d.aig, &RailMap::new(), d.first, pairs, &budget());
        assert_eq!(r.lemmas, good(&d));
        let w = wit(&d.aig, &r, &RailMap::new(), d.first);
        // model bad + surviving lemmas + reset markers (5 latches with a reset value).
        assert_eq!(w.bads().len(), 1 + r.lemmas.len() + 5);
        assert!(is_inductive(&w));
    }

    /// Gold `g` takes 0 when its x rail is 1, impl `i` never does: `g != i` exactly when `gx`.
    fn x_miter() -> (Aig, Lit, RailMap, Vec<Candidate>) {
        let mut b = Aig::builder();
        let en = b.input("en");
        let xin = b.input("x=3");
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let g = b.latch("g=8", Init::Zero);
        let gx = b.latch("gx", Init::Zero);
        let i = b.latch("i", Init::Zero);
        let (gl, gxl, il) = (b.latch_lit(g), b.latch_lit(gx), b.latch_lit(i));
        let ng = b.and(en, !xin);
        b.set_next(g, ng);
        b.set_next(gx, xin);
        b.set_next(i, en);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(gl, gxl);
        (aig, first, rails, vec![Candidate::Equal(gl, il)])
    }

    #[test]
    fn gold_x_lemma_holds_where_gold_is_x() {
        let (aig, first, rails, c) = x_miter();
        let r = induct(&aig, &rails, first, c.clone(), &budget());
        assert_eq!(r.lemmas, c);
        let w = wit(&aig, &r, &rails, first);
        assert!(is_inductive(&w));
        // Without the rail the same lemma is false and is dropped.
        let r = induct(&aig, &RailMap::new(), first, c, &budget());
        assert_eq!(r.lemmas, Vec::new());
    }

    #[test]
    fn step0_does_not_drop_lemmas() {
        // p is 0 in the reset step and 1 after; q is 1: p == q is false only at step 0.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let p = b.latch("p", Init::Zero);
        let q = b.latch("q", Init::One);
        let (pl, ql) = (b.latch_lit(p), b.latch_lit(q));
        b.set_next(p, Lit::TRUE);
        b.set_next(q, Lit::TRUE);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = vec![Candidate::Equal(pl, ql)];
        let r = induct(&aig, &RailMap::new(), first, c.clone(), &budget());
        assert_eq!(r.lemmas, c);
        let w = wit(&aig, &r, &RailMap::new(), first);
        never_bad(&w, &[]);
        assert!(is_inductive(&w));
    }

    #[test]
    fn bad_at_reset_is_not_proved() {
        // `!p` is inductive (p falls to 0) but p is 1 in the reset step: the base case fails.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let p = b.latch("p", Init::One);
        let pl = b.latch_lit(p);
        b.set_next(p, Lit::FALSE);
        b.bad("p", pl);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let r = induct(&aig, &RailMap::new(), first, vec![], &budget());
        assert_eq!(r.proves, Vec::<u32>::new());
        assert_eq!(r.stopped, None);
    }

    #[test]
    fn broken_reset_marker_proves_nothing() {
        // `first` stays 1: it is not a reset marker, so the reset markers fail.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        let first = b.latch_lit(f);
        b.set_next(f, first);
        let p = b.latch("p", Init::Zero);
        let pl = b.latch_lit(p);
        b.set_next(p, Lit::TRUE);
        b.bad("p", pl);
        // Always safe: it would be proved if the reset markers did not decide.
        b.bad("safe", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let r = induct(&aig, &RailMap::new(), first, vec![], &budget());
        assert_eq!((r.lemmas, r.proves), (Vec::new(), Vec::new()));
    }

    #[test]
    fn fixed_point_is_deterministic() {
        let d = two_counters(false, true);
        let c = candidates(&d.aig, &RailMap::new(), 4, 16, 3);
        let a = induct(&d.aig, &RailMap::new(), d.first, c.clone(), &budget());
        let b = induct(&d.aig, &RailMap::new(), d.first, c, &budget());
        assert_eq!(a, b);
    }

    #[test]
    fn different_pair_does_not_prove() {
        let d = two_counters(true, false);
        let mut c = candidates(&d.aig, &RailMap::new(), 4, 16, 1);
        c.extend(good(&d));
        let r = induct(&d.aig, &RailMap::new(), d.first, c, &budget());
        assert_eq!(r.proves, Vec::<u32>::new());
        assert_eq!(r.stopped, None);
    }

    #[test]
    fn unreachable_cover_target_is_proved() {
        // bad 0 (a1 != b1) is unreachable, bad 1 (a0 & a1) is reachable.
        let d = two_counters(false, true);
        let r = induct(&d.aig, &RailMap::new(), d.first, good(&d), &budget());
        assert_eq!(r.proves, vec![0]);
    }

    #[test]
    fn witness_has_model_latch_order() {
        let d = two_counters(false, false);
        let w = build(&d.aig, &good(&d), &RailMap::new(), d.first);
        let inits = |a: &Aig| a.latches().iter().map(|l| l.init).collect::<Vec<_>>();
        assert_eq!(inits(&w), inits(&d.aig));
        assert_eq!(w.num_inputs(), d.aig.num_inputs());
        let ls: Vec<&str> = w.latches().iter().map(|l| l.name.as_str()).collect();
        assert_eq!(ls, ["l0", "l1", "l2", "l3", "l4"]);
        let stim = Stimulus::new(&d.aig, 5, 12);
        let tr = stim.lane_trace(&d.aig, 3);
        let (em, ew) = (eval(&d.aig, &tr), eval(&w, &tr));
        for t in 0..12 {
            for (lm, lw) in d.aig.latches().iter().zip(w.latches()) {
                assert_eq!(
                    em.value(t, Lit::new(lm.var, false)),
                    ew.value(t, Lit::new(lw.var, false))
                );
            }
        }
    }

    #[test]
    fn witness_bads_are_lemmas_and_model_bads() {
        let d = two_counters(false, true);
        let mut lemmas = good(&d);
        // A false lemma written into the witness fires: its bad is the negated lemma.
        lemmas.push(Candidate::Const(d.lits[0], false));
        let w = build(&d.aig, &lemmas, &RailMap::new(), d.first);
        let mb = d.aig.bads().len();
        assert_eq!(w.bads().len(), mb + lemmas.len() + 5);
        let names = |a: &Aig| {
            a.bads()
                .iter()
                .take(mb)
                .map(|b| b.0.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&w), names(&d.aig));
        let (mut fired, mut model_fired) = (false, false);
        for lane in 0..64 {
            let stim = Stimulus::new(&w, 11, 16);
            let ev = eval(&w, &stim.lane_trace(&w, lane));
            for t in 0..16 {
                assert!(!ev.bad_at(0, t));
                assert!(!ev.bad_at(mb, t) && !ev.bad_at(mb + 1, t));
                model_fired |= ev.bad_at(1, t);
                fired |= ev.bad_at(mb + 2, t);
            }
        }
        assert!(fired && model_fired);
    }

    /// The files of `tests/fixtures/cert/` are the model and witness this code writes. They
    /// are the input of the pinned certifaiger (see the design page). With
    /// `SC_UPDATE_FIXTURES=1` the test rewrites them: `cargo xtask equiv witness-fixtures`.
    #[test]
    fn cert_fixtures_are_current() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cert");
        let update = std::env::var_os("SC_UPDATE_FIXTURES").is_some();
        let check = |name: &str, aig: &Aig| {
            let mut bytes = Vec::new();
            sc_equiv_aig::write(aig, &mut bytes, sc_equiv_aig::Form::Ascii)
                .unwrap_or_else(|e| panic!("{e}"));
            let path = dir.join(name);
            if update {
                std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
                std::fs::write(&path, &bytes).unwrap_or_else(|e| panic!("{e}"));
            }
            let held = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(held == bytes, "{name} differs from what the code writes");
        };
        let d = two_counters(false, false);
        let r = induct(&d.aig, &RailMap::new(), d.first, good(&d), &budget());
        check("two_counters.model.aag", &d.aig);
        check(
            "two_counters.witness.aag",
            &wit(&d.aig, &r, &RailMap::new(), d.first),
        );
        let (aig, first, rails, c) = x_miter();
        let r = induct(&aig, &rails, first, c, &budget());
        assert_eq!(r.lemmas.len(), 1);
        check("x_miter.model.aag", &aig);
        check("x_miter.witness.aag", &wit(&aig, &r, &rails, first));
    }

    #[test]
    fn witness_names_never_map_to_the_model() {
        // The model has `g=8` and `x=3`: certifaiger would read them as mappings.
        let (aig, first, rails, c) = x_miter();
        let r = induct(&aig, &rails, first, c, &budget());
        let w = wit(&aig, &r, &rails, first);
        let mut text = Vec::new();
        sc_equiv_aig::write(&w, &mut text, sc_equiv_aig::Form::Ascii)
            .unwrap_or_else(|e| panic!("{e}"));
        let text = String::from_utf8(text).unwrap_or_else(|e| panic!("{e}"));
        let symbols: Vec<&str> = text
            .lines()
            .filter(|l| l.starts_with('i') || l.starts_with('l'))
            .collect();
        assert_ne!(symbols.len(), 0);
        assert!(symbols.iter().all(|l| !l.contains('=')), "{symbols:?}");
    }

    #[test]
    fn witness_needs_every_model_bad_proved() {
        // bad 0 is proved, bad 1 (a0 & a1) is reachable.
        let d = two_counters(false, true);
        let r = induct(&d.aig, &RailMap::new(), d.first, good(&d), &budget());
        assert_eq!(r.proves, vec![0]);
        let e = witness(&d.aig, &r.lemmas, &RailMap::new(), d.first, &r.proves);
        assert_eq!(e.err(), Some(WitnessError::Unproved(1)));
        // The naive witness is not inductive: it would be rejected.
        let w = build(&d.aig, &r.lemmas, &RailMap::new(), d.first);
        assert!(!is_inductive(&w));
        // A model whose only property is an output has nothing to prove.
        let mut b = Aig::builder();
        let l = b.latch("q", Init::Zero);
        let q = b.latch_lit(l);
        b.set_next(l, q);
        b.output("o", q);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let e = witness(&aig, &[], &RailMap::new(), Lit::TRUE, &[]);
        assert_eq!(e.err(), Some(WitnessError::NoBads));
    }

    #[test]
    fn dropped_lemma_is_not_a_hypothesis_for_the_next_one() {
        // u' = w, w' = w, all 0. L1 (w == 1) is false. L2 (u == 0) holds only if w == 0: it is
        // inductive given the true w == 0, but with L1 as the only hypothesis it fails first.
        // Both must go, in two rounds, and the witness has neither.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let u = b.latch("u", Init::Zero);
        let w = b.latch("w", Init::Zero);
        let (ul, wl) = (b.latch_lit(u), b.latch_lit(w));
        b.set_next(u, wl);
        b.set_next(w, wl);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = vec![Candidate::Const(wl, true), Candidate::Const(ul, false)];
        let r = induct(&aig, &RailMap::new(), first, c, &budget());
        assert_eq!(r.lemmas, Vec::new());
        assert_eq!(r.stopped, None);
        assert!(r.rounds >= 2, "{}", r.rounds);
        let wt = wit(&aig, &r, &RailMap::new(), first);
        assert!(is_inductive(&wt));
    }

    fn full_adder(b: &mut AigBuilder, x: Lit, y: Lit, c: Lit) -> (Lit, Lit) {
        let p = xor1(b, x, y);
        let s = xor1(b, p, c);
        let g = b.and(x, y);
        let t = b.and(c, p);
        let co = !b.and(!g, !t);
        (s, co)
    }

    /// The `2n` product bits of the array multiplier `x * y`.
    fn multiply(b: &mut AigBuilder, x: &[Lit], y: &[Lit]) -> Vec<Lit> {
        let n = x.len();
        let mut acc = vec![Lit::FALSE; 2 * n];
        for (i, &yi) in y.iter().enumerate() {
            let mut carry = Lit::FALSE;
            for (j, &xj) in x.iter().enumerate() {
                let pp = b.and(xj, yi);
                let (s, c) = full_adder(b, acc[i + j], pp, carry);
                acc[i + j] = s;
                carry = c;
            }
            acc[i + n] = carry;
        }
        acc
    }

    #[test]
    fn time_limit_cancels_a_solve_in_progress() {
        // a * b == b * a for 14-bit registers that hold their value: the step case is a
        // multiplier miter, which the solver cannot finish in the time limit.
        const N: usize = 14;
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let mut reg = |name: &str| -> Vec<Lit> {
            (0..N)
                .map(|i| {
                    let id = b.latch(format!("{name}{i}"), Init::Zero);
                    let l = b.latch_lit(id);
                    b.set_next(id, l);
                    l
                })
                .collect()
        };
        let (x, y) = (reg("a"), reg("b"));
        let p = multiply(&mut b, &x, &y);
        let q = multiply(&mut b, &y, &x);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c: Vec<Candidate> = (N..2 * N).map(|k| Candidate::Equal(p[k], q[k])).collect();
        let time = SearchBudget {
            time: Duration::from_millis(200),
            ..budget()
        };
        #[allow(clippy::disallowed_methods, reason = "test of a wall-clock limit")]
        let start = Instant::now();
        let r = induct(&aig, &RailMap::new(), first, c, &time);
        let took = start.elapsed();
        assert_eq!(r.stopped, Some(SearchStop::Time));
        assert_eq!((r.lemmas, r.proves), (Vec::new(), Vec::new()));
        assert!(took < Duration::from_secs(20), "{took:?}");
    }

    #[test]
    fn zero_time_limit_stops_before_the_first_solve() {
        let d = two_counters(false, false);
        let time = SearchBudget {
            time: Duration::ZERO,
            ..budget()
        };
        let r = induct(&d.aig, &RailMap::new(), d.first, good(&d), &time);
        assert_eq!(r.stopped, Some(SearchStop::Time));
        assert_eq!((r.lemmas, r.proves), (Vec::new(), Vec::new()));
    }

    #[test]
    fn budget_stop_reported() {
        let d = two_counters(false, false);
        let mut c = good(&d);
        c.push(Candidate::Equal(d.lits[0], d.lits[3]));
        let rounds = SearchBudget {
            rounds: 1,
            ..budget()
        };
        let r = induct(&d.aig, &RailMap::new(), d.first, c.clone(), &rounds);
        assert_eq!(r.stopped, Some(SearchStop::Rounds));
        assert_eq!((r.lemmas, r.proves), (Vec::new(), Vec::new()));
        let time = SearchBudget {
            time: Duration::ZERO,
            ..budget()
        };
        let r = induct(&d.aig, &RailMap::new(), d.first, c.clone(), &time);
        assert_eq!(r.stopped, Some(SearchStop::Time));
        let conf = SearchBudget {
            conflicts: Some(0),
            ..budget()
        };
        let r = induct(&d.aig, &RailMap::new(), d.first, c, &conf);
        assert_eq!(r.stopped, Some(SearchStop::Conflicts));
    }
}
