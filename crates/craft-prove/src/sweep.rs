//! SAT sweeping of the two sides of a cone, on one solver.
//!
//! The method, in order:
//!
//! 1. Simulate the cone on random patterns.
//! 2. Group the nodes by their values on all patterns (a node and its complement are one
//!    class). A node of the second side that falls in the class of a node of the first is a
//!    candidate pair.
//! 3. Hash the first side: a gate with the structure of an earlier gate is merged with it
//!    (`crate::hash`). With `ProveOpts::local` the first side is then reduced (equal gates of
//!    one class merged by SAT).
//! 4. In rounds, in order over the second side: hash each gate against both sides (a gate whose
//!    fanins are merged reads its partners, so a merge is hashed into its fanouts), then ask the
//!    solver whether each candidate pair can differ. A proven pair is merged: its equality is
//!    added as clauses and the node of the second side is replaced by its partner, so later
//!    cones read the first side through it. A pair that the budget does not decide is left
//!    alone. A pair that differs gives a counterexample; every 64 of them are simulated as one
//!    more word, which splits the classes. With `ProveOpts::local` a node is matched by its
//!    function over merged points before SAT (`crate::local`); with `ProveOpts::members` above 1
//!    a refuted node is asked against the next members of its class. A node refuted against
//!    every member it was asked against is asked again in the next round, after the
//!    counterexamples split the classes.
//! 5. Decide each goal: simulation first (a differing pattern is a counterexample), then the
//!    solver. The goals that the budget leaves open are asked again in rounds, with the budget
//!    of a call doubled in each round, while the escalation allowance lasts
//!    (`ProveOpts::escalation`); the merges of a round are hashed into their fanouts.
//!
//! The solver holds only the cones it was asked about since its last restart, so a call costs
//! about the size of its cones and not of the whole task. The sweep is linear in the size of the
//! task while the cones of single queries stay small. Two costs remain: every 64
//! counterexamples the refinement simulates the whole cone, and after a restart the cone of a
//! representative of the first side is loaded again.
//!
//! Simulation classes and SAT sweeping follow Kuehlmann et al. (2002) and Mishchenko et al.
//! (2005, 2006); see the design page `equivalence`.

use craft_kernel::Job;
use craft_sat::{Budget, Ladder, Model, SatResult, SatSolver, SatStats};

use crate::classes::{Classes, NONE};
use crate::cone::{Cone, Lit};
use crate::local::{Cut, Fanouts, Merges, local_match, table_equal};
use crate::miter::Miter;
use crate::parity;
use crate::patterns::{Patterns, keyed, patterns};
use crate::proof::{Proof, Rule};
use crate::rolling::{Pattern, RollingCex};
use crate::sim::{LazySim, Sim, Values};
use crate::task::{
    Assignment, Cause, Goal, Hint, HintCounts, Outcome, ProveError, ProveOpts, Stats, Task, Verdict,
};

/// The rounds of the sweep at most. A proposed bound, not a measured one: a round only asks
/// the nodes that the round before refuted, so the rounds end early when the classes stop
/// splitting; see the design page `equivalence`.
const ROUNDS: u32 = 8;

/// The solver refutations of a node against the class of the constant after which the sweep
/// stops asking nodes of that class, for the rest of the pass. A proposed bound, not a
/// measured one. A sparse decoder or a wide AND puts many nodes that are 0 on every pattern
/// into that class, and they are rarely equal to the constant (the reduction of the first
/// side skips the class for the same reason). Only the probing stops: every goal is still
/// decided by [`Pass::decide`] and the escalation.
const CONST0_MISS_LIMIT: u32 = 128;

/// Decides the goals of `task` on `solver`.
///
/// The solver is reset first and again whenever it has grown, so any clauses it held before the
/// call are dropped. The answer is the same on every run: the patterns come from the seed,
/// classes and queries go in the order of the nodes, the solver restarts at fixed points and is
/// deterministic. A caller that runs tasks in parallel uses one solver and one [`Job::child`]
/// for each.
///
/// With [`ProveOpts::local`], goals that stay open are asked once more by a second pass without
/// the reduction, the local matching, the member search (the representative only) and the hints,
/// which merges other pairs: the two strategies decide different goals, and each answer is
/// exact, so a goal keeps the answer of whichever pass decided it.
///
/// Memory: tables of the size of the cone (the values take `sim_words` words a node), and the
/// solver, which holds the cones asked about since its last restart.
///
/// # Errors
/// [`ProveError`].
///
/// # Panics
/// Panics when a goal or a hint names a node that is not in the cone.
pub fn prove(
    task: &Task<'_>,
    solver: &mut dyn SatSolver,
    job: &Job,
) -> Result<Outcome, ProveError> {
    let cone = task.cone;
    let sim = LazySim::new(cone);
    let mark = marks(cone, task.goals.iter().map(|g| g.lits()));
    let opts = task.opts;
    // The escalation allowance, shared by both passes.
    let mut left = opts.escalation;
    let rows = patterns(opts.seed, cone.leaves(), opts.sim_words.max(1));
    let mut out = pass(task, (&sim, &mark), rows, &mut left, solver, job)?;
    if out.stats.stopped || !opts.local || !out.verdicts.iter().any(Verdict::is_open) {
        return Ok(out);
    }
    if !second_pass_fits(opts, left) {
        out.stats.second_skipped = 1;
        return Ok(out);
    }
    let plain = ProveOpts {
        local: false,
        members: 1,
        ..*opts
    };
    let rows = if task.hints.is_empty() {
        patterns(opts.seed, cone.leaves(), opts.sim_words.max(1))
    } else {
        goal_rows(task)
    };
    let again = Task {
        hints: &[],
        opts: &plain,
        ..*task
    };
    let again = pass(&again, (&sim, &mark), rows, &mut left, solver, job)?;
    take_second(&mut out, again);
    Ok(out)
}

/// Looks for a difference on `opts.sim_words` words of random patterns only, with no solver call:
/// an [`Goal::Equal`] whose two sides differ on a pattern is refuted by it, and every other goal
/// is open, because simulation proves nothing. The rest of the options and the hints are not
/// read.
///
/// # Errors
/// [`ProveError::TooLarge`].
///
/// # Panics
/// As [`prove`].
pub fn simulate(task: &Task<'_>) -> Result<Outcome, ProveError> {
    let pats = patterns(
        task.opts.seed,
        task.cone.leaves(),
        task.opts.sim_words.max(1),
    );
    let _span = tracing::info_span!("check_simulate", words = pats.words()).entered();
    let v = Sim::new(task.cone)?.run(&pats)?;
    let shown = |g: &Goal| match *g {
        Goal::Equal(a, b) => v.first_difference(a, b).map(|p| column(&pats, p)),
        Goal::BothZero(..) => None,
    };
    Ok(Outcome {
        verdicts: task
            .goals
            .iter()
            .map(|g| shown(g).map_or(Verdict::Open(Cause::NotAsked), Verdict::Refuted))
            .collect(),
        proof: Proof::default(),
        stats: Stats::default(),
    })
}

/// The value of every leaf in pattern `p`.
fn column(pats: &Patterns, p: u32) -> Assignment {
    (0..pats.inputs()).map(|i| pats.bit(i, p)).collect()
}

/// The patterns of a second pass after a first one with hints: those of a task without the
/// hints, whose cone would have only the leaves that the goals read. The rows of those are
/// numbered by themselves, and the other leaves, which the pass does not read, are 0.
fn goal_rows(task: &Task<'_>) -> Patterns {
    let cone = task.cone;
    let mut read = vec![false; cone.len()];
    for l in task.goals.iter().flat_map(|g| g.lits()) {
        read[l.node() as usize] = true;
    }
    mark_down(cone, &mut read, |_, _| true);
    let nodes = cone.leaf_nodes().iter();
    let read: Vec<bool> = nodes.map(|&n| n != 0 && read[n as usize]).collect();
    let mut key = 0u64;
    let keys = read.iter().map(|&r| {
        let k = key;
        key += u64::from(r);
        k
    });
    let mut rows = keyed(task.opts.seed, keys, task.opts.sim_words.max(1));
    for (i, &r) in (0..).zip(&read) {
        if !r {
            rows.row_mut(i).fill(0);
        }
    }
    rows
}

/// Whether the second pass of [`ProveOpts::local`] runs, given the escalation allowance `left`
/// after the first: it must pay for one round of escalation, the first rung of the ladder
/// (the budget of a call doubled once, the rung the escalation of the second pass starts on).
/// An allowance that cannot is spent: the second pass would ask its goals once at the budget
/// of a call and could not escalate any of them, which is the work the first pass's escalation
/// already showed to be too small for these goals. An allowance of 0 in `opts` means the
/// escalation is off, not spent, and the second pass runs.
///
/// Soundness: skipping the second pass only leaves goals open, never proves one; a difference
/// that only the second pass would have found stays open, the same class as any other open goal.
pub(crate) fn second_pass_fits(opts: &ProveOpts, left: u64) -> bool {
    if opts.escalation == 0 {
        return true;
    }
    let mut rung = Ladder::new(first_rung(opts), left);
    rung.double();
    rung.fits(1)
}

/// The budget below the first rung of the escalation: that of a call.
pub(crate) fn first_rung(opts: &ProveOpts) -> u64 {
    opts.budget.conflicts.unwrap_or(0).max(1)
}

/// Gives each goal that `first` leaves open the answer of `second`, adds the work of `second`,
/// and sets `exhausted` to whether `second` ran out of budget or a goal stays open: the goals
/// that the first pass could not answer are answered by the second. The steps of the second come
/// after those of the first.
pub(crate) fn take_second(first: &mut Outcome, second: Outcome) {
    // A word reads nodes through the steps of its own proof only.
    assert!(second.proof.words.is_empty(), "a second pass has no words");
    let base = first.proof.len();
    first.proof.append(second.proof);
    for (o, p) in first.verdicts.iter_mut().zip(second.verdicts) {
        if o.is_open() {
            *o = match p {
                Verdict::Proved { steps } => Verdict::Proved {
                    steps: steps.saturating_add(base),
                },
                p => p,
            };
        }
    }
    add_stats(&mut first.stats, second.stats);
    first.stats.exhausted = second.stats.exhausted || first.verdicts.iter().any(Verdict::is_open);
}

/// Adds the work `b` of a second run about the same goals.
pub(crate) fn add_stats(a: &mut Stats, b: Stats) {
    a.merged += b.merged;
    a.hashed += b.hashed;
    a.rounds += b.rounds;
    a.hints = a.hints.plus(b.hints);
    a.conflicts = a.conflicts.plus(b.conflicts);
    a.asked = a.asked.max(b.asked);
    a.stopped |= b.stopped;
    a.exhausted |= b.exhausted;
}

/// Marks the logic of `roots`, each side by itself: a node of the first side is marked when a
/// root of the first side reads it, a gate of the second when a root of the second reads it. A
/// leaf that only the second side reads is not marked: nothing of the first side stands for it
/// but itself.
pub(crate) fn marks(cone: &Cone, roots: impl Iterator<Item = [Lit; 2]>) -> Vec<bool> {
    let split = cone.split();
    let mut mark = vec![false; cone.len()];
    for [a, b] in roots {
        mark[a.node() as usize] = true;
        if cone.is_gate(b.node()) {
            mark[b.node() as usize] = true;
        }
    }
    mark_down(cone, &mut mark, |n, f| n < split || f >= split);
    mark
}

/// Marks the fanins `f` of every marked gate `n` for which `take(n, f)` holds, from the last
/// node to the first.
fn mark_down(cone: &Cone, mark: &mut [bool], take: impl Fn(u32, u32) -> bool) {
    for n in (1..cone.end()).rev() {
        if mark[n as usize] && cone.is_gate(n) {
            for f in cone.fanins(n).map(Lit::node) {
                if take(n, f) {
                    mark[f as usize] = true;
                }
            }
        }
    }
}

/// A candidate pair of the sweep that the budget left open: node `n` of the second side,
/// complemented by `flip`, against `ra` of the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Open {
    n: u32,
    flip: bool,
    ra: Lit,
}

/// Records on `span` the work the solver did since `base`: the conflicts, propagations and
/// decisions that a call costs, so a report can say which part of a proof the solver spent.
fn record_work(span: &tracing::Span, now: SatStats, base: SatStats) {
    span.record("conflicts", now.conflicts.saturating_sub(base.conflicts));
    span.record(
        "propagations",
        now.propagations.saturating_sub(base.propagations),
    );
    span.record("decisions", now.decisions.saturating_sub(base.decisions));
}

/// What a pass does with a node over a node whose pair is open: the logic of the open node is in
/// both sides of the question, so the call mostly costs its budget and proves nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverOpen {
    /// Asked like any other.
    Ask,
    /// Asked with a tenth of the budget, as the sweeper `&fraig` of ABC does (`Cec4_ManSolveTwo`).
    Tenth,
    /// Not asked: left for another pass.
    Leave,
}

/// The answer on a candidate pair.
enum Asked {
    /// The two have one solver literal already.
    Same(craft_sat::Lit),
    /// They are equal, and the later one was merged.
    Merged,
    /// They differ under this model.
    Differ(Model),
    /// The budget ran out.
    Open,
}

/// One pass over the cone.
pub(crate) struct Pass<'a, 'c> {
    cone: &'c Cone,
    opts: &'a ProveOpts,
    sim: &'a LazySim<'c>,
    /// The logic of the goals ([`marks`]).
    mark: &'a [bool],
    /// The patterns and the values of the cone on them, for a pass that has them.
    vals: Option<(Patterns, Values)>,
    pub(crate) miter: Miter<'a>,
    rolling: RollingCex<'c>,
    /// The fanouts that local matching follows: none before the first side is reduced, and none
    /// without [`ProveOpts::local`].
    fanouts: Fanouts,
    /// The candidate pairs that the budget left open, in the order they were asked.
    open: Vec<Open>,
    /// The nodes of the first side that the budget left open.
    hard: Vec<u32>,
    /// The nodes that were not asked because the pass spent its conflicts.
    left: Vec<u32>,
    /// The nodes that were open before the pass, and what to do with the nodes over an open one.
    over: Option<(Vec<bool>, OverOpen)>,
    /// The conflicts of the solver at which the pass stops asking pairs.
    stop: Option<u64>,
    /// The refutations against the constant so far, and the number that ends its class.
    pub(crate) const0_misses: u32,
    const0_limit: u32,
    pub(crate) exhausted: bool,
    pub(crate) merged: u32,
    pub(crate) hashed: u32,
    sat_calls: u32,
}

/// One pass of [`prove`] with the strategies of the options, on the patterns `pats`.
fn pass<'c>(
    task: &Task<'c>,
    (sim, mark): (&LazySim<'c>, &[bool]),
    pats: Patterns,
    left: &mut u64,
    solver: &mut dyn SatSolver,
    job: &Job,
) -> Result<Outcome, ProveError> {
    let sim_span = tracing::info_span!("check_simulate", words = pats.words()).entered();
    let vals = sim.run(&pats)?;
    drop(sim_span);
    let base = solver.stats();
    let rolling = RollingCex::new(task.cone, &vals, &pats);
    let mut p = Pass::new(task.cone, (task.opts, mark, sim), rolling, (solver, job));
    p.vals = Some((pats, vals));
    let sweep_span = tracing::info_span!(
        "check_sweep",
        sweep_nodes = p.second().len(),
        sat_calls = tracing::field::Empty,
        hinted = tracing::field::Empty,
        restarts = tracing::field::Empty,
        conflicts = tracing::field::Empty,
        propagations = tracing::field::Empty,
        decisions = tracing::field::Empty
    )
    .entered();
    let (rounds, hinted, hints) = p.sweep(task.goals, task.hints)?;
    sweep_span.record("sat_calls", p.sat_calls);
    sweep_span.record("hinted", hinted);
    sweep_span.record("restarts", p.miter.restarts);
    record_work(&sweep_span, p.miter.solver.stats(), base);
    drop(sweep_span);
    let mut stats = Stats {
        rounds: rounds.unwrap_or(0),
        hints,
        ..Stats::default()
    };
    let all = u32::try_from(task.goals.len()).unwrap_or(u32::MAX);
    let verdicts = if rounds.is_none() {
        // Hashing and the hints made every goal one literal: nothing is left to do.
        stats.asked = all;
        vec![p.proved(); task.goals.len()]
    } else {
        p.outputs(task, left, &mut stats)?
    };
    stats.exhausted = p.exhausted;
    stats.merged = p.merged;
    stats.hashed = p.hashed;
    p.miter.solver.lift_decisions();
    Ok(Outcome {
        verdicts,
        proof: p.miter.proof,
        stats,
    })
}

impl<'a, 'c: 'a> Pass<'a, 'c> {
    fn new(
        cone: &'c Cone,
        (opts, mark, sim): (&'a ProveOpts, &'a [bool], &'a LazySim<'c>),
        rolling: RollingCex<'c>,
        (solver, job): (&'a mut dyn SatSolver, &'a Job),
    ) -> Pass<'a, 'c> {
        Pass {
            cone,
            opts,
            sim,
            mark,
            vals: None,
            miter: Miter::new(cone, solver, job),
            rolling,
            fanouts: Fanouts::empty(),
            open: Vec::new(),
            hard: Vec::new(),
            left: Vec::new(),
            over: None,
            stop: None,
            const0_misses: 0,
            const0_limit: CONST0_MISS_LIMIT,
            exhausted: false,
            merged: 0,
            hashed: 0,
            sat_calls: 0,
        }
    }

    /// A pass over a part of a larger cone, copied into `cone`: it has no patterns but the word
    /// `first` of each leaf, from which its counterexamples start. It stops asking pairs after
    /// `conflicts` conflicts and stops probing the class of the constant after `const0`
    /// refutations.
    pub(crate) fn part(
        cone: &'c Cone,
        with: (&'a ProveOpts, &'a [bool], &'a LazySim<'c>),
        first: Vec<u64>,
        (solver, job): (&'a mut dyn SatSolver, &'a Job),
        (conflicts, const0): (u64, u32),
    ) -> Pass<'a, 'c> {
        let stop = solver.stats().conflicts.saturating_add(conflicts);
        let mut p = Pass::new(cone, with, RollingCex::logged(cone, first), (solver, job));
        p.stop = Some(stop);
        p.const0_limit = const0;
        p
    }

    /// Tells the pass which nodes were left open before it, and what to do with the nodes over an
    /// open one.
    pub(crate) fn set_open(&mut self, open: Vec<bool>, over: OverOpen) {
        self.over = Some((open, over));
    }

    /// The nodes whose pair the budget left open, on both sides.
    pub(crate) fn open_nodes(&self) -> impl Iterator<Item = u32> {
        self.open
            .iter()
            .map(|o| o.n)
            .chain(self.hard.iter().copied())
    }

    /// The nodes that were not asked because the pass spent its conflicts.
    pub(crate) fn left(&self) -> &[u32] {
        &self.left
    }

    /// The counterexamples so far, one word of each leaf for a batch.
    pub(crate) fn words(&self) -> impl Iterator<Item = &[u64]> {
        self.rolling.words()
    }

    /// Whether the pass spent its conflicts. The first call is always made, so a pass that has a
    /// pair to ask gets on with any number of conflicts, 0 too.
    fn spent(&self) -> bool {
        self.sat_calls > 0
            && self
                .stop
                .is_some_and(|s| self.miter.solver.stats().conflicts >= s)
    }

    /// Finds the fanouts that local matching follows, once the first side is reduced.
    pub(crate) fn set_fanouts(&mut self) {
        if self.opts.local {
            self.fanouts = Fanouts::new(self.cone, self.mark, &self.miter.enc);
        }
    }

    /// The nodes of the second side.
    fn second(&self) -> std::ops::Range<u32> {
        self.cone.split()..self.cone.end()
    }

    /// A proof that the steps so far give.
    fn proved(&self) -> Verdict {
        Verdict::Proved {
            steps: self.miter.proof.len(),
        }
    }

    /// Whether the merges make every goal one literal.
    fn all_merged(&self, goals: &[Goal]) -> bool {
        goals.iter().all(|g| match *g {
            Goal::Equal(a, b) => self.miter.enc.canon(a) == self.miter.enc.canon(b),
            Goal::BothZero(..) => false,
        })
    }

    /// Hashes the gates of `nodes` that are in the logic of the goals and not replaced, in
    /// order: before the sweep, and again after merges made outside it.
    pub(crate) fn rehash(&mut self, nodes: std::ops::Range<u32>) {
        for n in nodes {
            if self.mark[n as usize]
                && self.cone.is_gate(n)
                && !self.miter.enc.is_replaced(n)
                && self.miter.hash(n)
            {
                self.hashed += 1;
            }
        }
    }

    /// Hashes both sides, asks the hints, reduces the first side and sweeps the second. Gives the
    /// rounds, or `None` when hashing and the hints decided every goal, the gates merged by a
    /// hint, and the counts of the hints.
    fn sweep(
        &mut self,
        goals: &[Goal],
        hints: &[Hint],
    ) -> Result<(Option<u32>, u32, HintCounts), ProveError> {
        let table = HintTable::new(self.cone, hints);
        let mut hinted = 0u32;
        let mut counts = HintCounts {
            given: table.rows.len() as u64,
            ..HintCounts::default()
        };
        // Both sides are hashed first, the first, then the second onto it: a gate of the second
        // with the structure of a gate of the first needs no candidate.
        self.rehash(1..self.cone.split());
        self.rehash(self.second());
        // Every goal that hashing (and the hints) make one literal is proved; when that is every
        // goal, the classes, the reduction and the sweep have nothing left to do.
        if self.all_merged(goals) {
            return Ok((None, hinted, counts));
        }
        // With hints, the hinted gates are asked next, in order (each hashed again first: its
        // fanins may have been merged by a hint): their cells close on cell inputs that are
        // already merged, so most are proved by their truth tables. A gate is then swept only
        // when a path from it to a goal avoids every gate merged into the first side; the other
        // gates are inside proved cells and are never encoded. The classes, the reduction of the
        // first side and the class search see only the gates left.
        let mut swept = self.mark.to_vec();
        if !table.rows.is_empty() {
            hinted = self.hint_nodes(&table, (&swept, &swept), &mut counts)?;
            if self.all_merged(goals) {
                return Ok((None, hinted, counts));
            }
            let reach = self.open_cone(goals.iter().map(|g| g.lits()[1]));
            for n in self.second() {
                let i = n as usize;
                swept[i] = swept[i] && reach[i] && self.miter.enc.in_first(n).is_none();
            }
        }
        let Some((_, vals)) = &self.vals else {
            unreachable!("a pass over a whole cone has its patterns")
        };
        let mut classes = Classes::new(self.cone, vals, &swept);
        // The first side is reduced (with `local`, hashed again after each merge) in the classes
        // that the second side still meets: those of its gates that are still open and of their
        // fanins, which the open gates read (with hints, a fanin merged into the first side is
        // not swept and has no class).
        let split = self.cone.split();
        let mut meets = vec![false; self.cone.len()];
        for n in self.second() {
            if swept[n as usize] && self.cone.is_gate(n) && !self.miter.enc.is_replaced(n) {
                meets[n as usize] = true;
                for f in self.cone.fanins(n).map(Lit::node) {
                    meets[f as usize] |= f >= split;
                }
            }
        }
        let open: Vec<u32> = self.second().filter(|&n| meets[n as usize]).collect();
        drop(meets);
        if self.rolling.is_full() {
            self.flush(&mut classes, open.iter().copied())?;
        }
        {
            let _s = tracing::info_span!("reduce_first", open = open.len()).entered();
            self.reduce_first(&mut classes, Some(&open), (self.mark, self.mark))?;
        }
        self.flush(&mut classes, self.second())?;
        self.set_fanouts();
        let rounds = self.sweep_second(&mut classes, &swept)?;
        Ok((Some(rounds), hinted, counts))
    }

    /// Splits the classes by the counterexamples that wait, if there are any.
    fn flush(
        &mut self,
        classes: &mut Classes,
        rest: impl Iterator<Item = u32>,
    ) -> Result<(), ProveError> {
        self.rolling.flush(classes, self.sim, rest)
    }

    /// The gates of the second side on a path from `roots` that avoids every node that stands for
    /// a literal of the first side, as marks. Such a node is marked and the walk does not go below
    /// it. A gate hashed onto an earlier gate of the second side stands for that gate: its target
    /// is marked in place of its fanins.
    fn open_cone(&self, roots: impl Iterator<Item = Lit>) -> Vec<bool> {
        let enc = &self.miter.enc;
        let mut mark = vec![false; self.cone.len()];
        for r in roots {
            mark[r.node() as usize] = true;
        }
        for n in self.second().rev() {
            if !mark[n as usize] || !self.cone.is_gate(n) || enc.in_first(n).is_some() {
                continue;
            }
            let to = enc.canon(Lit::new(n, false)).node();
            if to != n {
                mark[to as usize] = true;
                continue;
            }
            for f in self.cone.fanins(n) {
                mark[f.node() as usize] = true;
            }
        }
        mark
    }

    /// Asks the hints of the gates of the second side in `asks`, in order, each gate of `nodes`
    /// hashed again first. Gives the number of gates merged by a hint.
    pub(crate) fn hint_nodes(
        &mut self,
        table: &HintTable,
        (nodes, asks): (&[bool], &[bool]),
        counts: &mut HintCounts,
    ) -> Result<u32, ProveError> {
        let mut hinted = 0;
        for n in self.second() {
            if !nodes[n as usize] || !self.cone.is_gate(n) || self.miter.enc.is_replaced(n) {
                continue;
            }
            if self.miter.hash(n) {
                self.hashed += 1;
            } else if !asks[n as usize] {
            } else if self.spent() {
                self.left.push(n);
            } else if self.ask_hints(table, n, counts)? {
                self.merged += 1;
                hinted += 1;
            }
        }
        Ok(hinted)
    }

    /// Reduces the first side (only hashed again without [`ProveOpts::local`]). Each gate in the
    /// logic of a goal (`nodes` and `asks`: the gates to hash again and, of them, to ask) that is
    /// in a class that one of `open`, the nodes of the second side that are still open, is in (any
    /// class without `open`), that is not the first member of its class and not in the class of
    /// the constant, is asked, in order, against the earlier members that are not replaced, at
    /// most [`ProveOpts::members`] of them, and replaced by the first that is proved equal. The
    /// second side then meets one node of the first for each function, and a node of the second
    /// side merged with one of two equal nodes of the first still matches the cones built on the
    /// other (Kuehlmann et al. 2002 and Mishchenko et al. 2005 merge every pair of equal nodes of
    /// the miter, not only pairs across the two circuits). Every 64 counterexamples split the
    /// classes, as in the sweep.
    pub(crate) fn reduce_first(
        &mut self,
        classes: &mut Classes,
        open: Option<&[u32]>,
        (nodes, asks): (&[bool], &[bool]),
    ) -> Result<(), ProveError> {
        let met_by = |c: &Classes| open.map(|o| c.met(o));
        let open = open.unwrap_or_default();
        let mut pat = Pattern::new();
        let mut met = met_by(classes);
        for x in 1..self.cone.split() {
            if self.rolling.is_full() {
                self.flush(classes, open.iter().copied())?;
                met = met_by(classes);
            }
            if !nodes[x as usize] || !self.cone.is_gate(x) || self.miter.enc.is_replaced(x) {
                continue;
            }
            // Hashed again: an earlier gate may have been merged by SAT since the first pass.
            if self.miter.hash(x) {
                self.hashed += 1;
                continue;
            }
            if !self.opts.local || !asks[x as usize] {
                continue;
            }
            if self.spent() {
                self.left.push(x);
                continue;
            }
            let (c, flip) = classes.of(x);
            // A class that no node of the second side is in: nothing will be matched to it.
            // The class of the constant: its members are 0 on every pattern, many, rarely equal
            // and slow to refute.
            if c == NONE || c == 0 || met.as_ref().is_some_and(|m| !m[c as usize]) {
                continue;
            }
            let me = Lit::new(x, flip);
            let mut tries = 0u32;
            for t in 0..classes.members[c as usize].len() {
                let m = classes.members[c as usize][t];
                if m.node() == x || tries >= self.opts.members.max(1) {
                    break;
                }
                if self.miter.enc.is_replaced(m.node()) {
                    continue;
                }
                tries += 1;
                if !self.rolling.same(m, me) {
                    continue;
                }
                self.miter.restart_if_due();
                match self.ask((x, flip), m, self.opts.budget)? {
                    Asked::Same(_) => break,
                    Asked::Merged => {
                        self.merged += 1;
                        break;
                    }
                    Asked::Differ(model) => {
                        self.miter.pattern(&model, &mut pat);
                        if !self.rolling.try_add(&pat) {
                            // The classes are split: the class of `x` is another one now.
                            self.flush(classes, open.iter().copied())?;
                            let _ = self.rolling.try_add(&pat);
                            met = met_by(classes);
                            break;
                        }
                    }
                    // A hard pair: the next members would cost as much.
                    Asked::Open => {
                        self.hard.push(x);
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// Rounds over the gates of the second side that `swept` holds, in order. Every gate is
    /// hashed first (its fanins have their merges of this round). The first round asks every node
    /// that has a candidate; a later round asks again the nodes that the round before refuted
    /// against every member it asked, after their counterexamples split the classes (the
    /// iterations of fraiging of Mishchenko et al. 2006, section 4), so a refuted representative
    /// does not leave an equal member unasked. Gives the number of rounds.
    #[allow(
        clippy::too_many_lines,
        reason = "one loop: a round, a node, its candidates"
    )]
    pub(crate) fn sweep_second(
        &mut self,
        classes: &mut Classes,
        swept: &[bool],
    ) -> Result<u32, ProveError> {
        let end = self.cone.end();
        let mut pat = Pattern::new();
        let mut ask = vec![true; self.cone.len()];
        let mut rounds = 0u32;
        while rounds < ROUNDS {
            rounds += 1;
            // The nodes of this round to ask again, in order: with the nodes still ahead, they
            // are the nodes whose classes a split must keep.
            let mut pend: Vec<u32> = Vec::new();
            // The nodes that are open or over an open one, for a pass that asks.
            let mut shaky = self.over.as_ref().map(|o| o.0.clone());
            for n in self.second() {
                let over_open = match &mut shaky {
                    Some(s) if self.cone.is_gate(n) => {
                        let reads = self.cone.fanins(n);
                        let over = reads
                            .into_iter()
                            .any(|f| s[self.miter.enc.canon(f).node() as usize]);
                        s[n as usize] |= over;
                        over
                    }
                    _ => false,
                };
                if self.rolling.is_full() {
                    self.flush(classes, pend.iter().copied().chain(n..end))?;
                }
                if !swept[n as usize] || !self.cone.is_gate(n) || self.miter.enc.is_replaced(n) {
                    continue;
                }
                if self.miter.hash(n) {
                    self.hashed += 1;
                    continue;
                }
                if !ask[n as usize] {
                    continue;
                }
                let (c, flip) = classes.of(n);
                if c == NONE || (c == 0 && self.const0_misses >= self.const0_limit) {
                    continue;
                }
                if self.spent() {
                    // Asked by another pass; a node that was asked already is not left.
                    if rounds == 1 {
                        self.left.push(n);
                    }
                    continue;
                }
                if self.opts.local && self.merge_local(n) {
                    self.merged += 1;
                    continue;
                }
                let mut budget = self.opts.budget;
                match self.over {
                    Some((_, OverOpen::Leave)) if over_open => {
                        if rounds == 1 {
                            self.left.push(n);
                        }
                        continue;
                    }
                    Some((_, OverOpen::Tenth)) if over_open => {
                        budget.conflicts = budget.conflicts.map(|c| (c / 10).max(1));
                    }
                    _ => {}
                }
                // The members of the class in turn, until one is proved equal (Mishchenko et al.
                // 2005, figure 4): a class of the first side can hold nodes that simulation did
                // not tell apart, and the node may be equal to a later one. A refuted member is
                // passed; an exhausted one ends the search. A member replaced by an earlier one
                // is that one, so it is not asked.
                let me = Lit::new(n, flip);
                let mut tried = 0u32;
                let mut refuted = false;
                for t in 0..classes.members[c as usize].len() {
                    if tried >= self.opts.members.max(1) {
                        break;
                    }
                    let ra = classes.members[c as usize][t];
                    if self.miter.enc.is_replaced(ra.node()) {
                        continue;
                    }
                    tried += 1;
                    if !self.rolling.same(ra, me) {
                        refuted = true;
                        continue;
                    }
                    self.miter.restart_if_due();
                    match self.ask((n, flip), ra, budget)? {
                        Asked::Same(_) => {
                            refuted = false;
                            break;
                        }
                        Asked::Merged => {
                            // Later cones read the first side.
                            self.merged += 1;
                            refuted = false;
                            break;
                        }
                        Asked::Differ(model) => {
                            self.miter.pattern(&model, &mut pat);
                            refuted = true;
                            if c == 0 {
                                self.const0_misses += 1;
                                if self.const0_misses >= self.const0_limit {
                                    // The class of the constant is no longer probed, so the node
                                    // is not asked again either.
                                    refuted = false;
                                }
                            }
                            if !self.rolling.try_add(&pat) {
                                // The buffer is full: its word splits the classes of the nodes
                                // still to be asked, then this counterexample starts the next
                                // one. The class of `n` is looked up again in the next round.
                                self.flush(classes, pend.iter().copied().chain(n..end))?;
                                let _ = self.rolling.try_add(&pat);
                                break;
                            }
                            if c == 0 && self.const0_misses >= self.const0_limit {
                                break;
                            }
                        }
                        Asked::Open => {
                            // A hard pair: the next members would cost as much. Escalation asks
                            // it again.
                            self.exhausted = true;
                            self.open.push(Open { n, flip, ra });
                            if let Some((open, _)) = &mut self.over {
                                open[n as usize] = true;
                            }
                            if let Some(s) = &mut shaky {
                                s[n as usize] = true;
                            }
                            refuted = false;
                            break;
                        }
                    }
                }
                if refuted {
                    pend.push(n);
                }
            }
            // A round that refuted nothing ends the sweep; nothing reads the classes after it.
            if pend.is_empty() {
                break;
            }
            // The counterexamples of the round split the classes of the nodes asked next.
            self.flush(classes, pend.iter().copied())?;
            ask.fill(false);
            for n in pend {
                ask[n as usize] = true;
            }
        }
        Ok(rounds)
    }

    /// Merges node `n` of the second side with a literal of the first that [`local_match`] finds
    /// equal to it, and tells whether it found one.
    fn merge_local(&mut self, n: u32) -> bool {
        let Some((l, cut)) = local_match(self.cone, &self.miter.enc, &self.fanouts, n) else {
            return false;
        };
        self.miter.merge_proved(n, l, cut);
        true
    }

    /// Asks whether node `n`, complemented by `flip`, equals the earlier literal `to`, and merges it
    /// when it does. The parities of the two are compared first ([`parity::reduce`]): then the
    /// solver is asked about what is left of the difference, or not at all.
    fn ask(
        &mut self,
        (n, flip): (u32, bool),
        to: Lit,
        budget: Budget,
    ) -> Result<Asked, ProveError> {
        let me = Lit::new(n, flip);
        let parity = match parity::reduce(self.cone, &self.miter.enc, me, to) {
            Some(p) if p.rest.is_empty() => {
                self.miter.merge_parity(n, to.flip(flip), p);
                return Ok(Asked::Merged);
            }
            p => p,
        };
        let x = self.miter.lit(to);
        let y = self.miter.lit(me);
        if x == y {
            return Ok(Asked::Same(x));
        }
        self.sat_calls += 1;
        let r = match &parity {
            Some(p) => self.miter.odd(&p.rest, budget),
            None => self.miter.differ((to, me), (x, y), budget),
        };
        Ok(match r? {
            SatResult::Unsat(_) => {
                match parity {
                    Some(p) => self.miter.merge_parity(n, to.flip(flip), p),
                    None => self.miter.merge((n, flip), to, (x, y)),
                }
                Asked::Merged
            }
            SatResult::Sat(model) => Asked::Differ(model),
            SatResult::Exhausted => Asked::Open,
        })
    }

    /// Asks the hinted literals of node `n` of the second side in turn until one is proved equal
    /// and merged: simulation first (a difference refutes the hint), then the truth tables over
    /// the inputs of the cell ([`table_equal`], with the hinted nodes as the cell boundaries;
    /// equal tables prove the pair), then the solver within the budget of a call when there is no
    /// table or the tables differ (over points that depend on each other, equal functions can
    /// have different tables). Tells whether `n` was merged.
    fn ask_hints(
        &mut self,
        table: &HintTable,
        n: u32,
        counts: &mut HintCounts,
    ) -> Result<bool, ProveError> {
        let me = Lit::new(n, false);
        for &(_, l) in table.of(n) {
            // The literal of the first side that `l` stands for after the reduction.
            let target = self.miter.enc.first(l);
            if self.on_patterns(l, me).is_some() || !self.rolling.same(l, me) {
                counts.refuted += 1;
                continue;
            }
            // Different tables prove nothing (the points can depend on each other), so they go to
            // the solver like a cone without a table.
            let boundary = |v: u32| !table.of(v).is_empty();
            let table = table_equal(self.cone, &self.miter.enc, n, target, &boundary);
            if let Some((true, cut)) = table {
                self.miter.merge_proved(n, target, cut);
                counts.proved_table += 1;
                return Ok(true);
            }
            self.miter.restart_if_due();
            let x = self.miter.lit(target);
            let y = self.miter.lit(me);
            if x == y {
                self.miter.merge_proved(n, target, Cut::default());
                counts.proved_table += 1;
                return Ok(true);
            }
            self.sat_calls += 1;
            match self.miter.differ((target, me), (x, y), self.opts.budget)? {
                SatResult::Unsat(_) => {
                    self.miter.merge((n, false), target, (x, y));
                    counts.proved_sat += 1;
                    return Ok(true);
                }
                SatResult::Sat(model) => {
                    counts.refuted += 1;
                    let mut pat = Pattern::new();
                    self.miter.pattern(&model, &mut pat);
                    let _ = self.rolling.try_add(&pat);
                }
                SatResult::Exhausted => {
                    self.exhausted = true;
                    counts.open += 1;
                    self.open.push(Open {
                        n,
                        flip: false,
                        ra: target,
                    });
                }
            }
        }
        Ok(false)
    }

    /// Decides the goals, then escalates the open ones.
    fn outputs(
        &mut self,
        task: &Task<'_>,
        left: &mut u64,
        stats: &mut Stats,
    ) -> Result<Vec<Verdict>, ProveError> {
        let (base, restarts) = (self.miter.solver.stats(), self.miter.restarts);
        let span = tracing::info_span!(
            "check_outputs",
            outputs = task.goals.len(),
            escalated = tracing::field::Empty,
            restarts = tracing::field::Empty,
            conflicts = tracing::field::Empty,
            propagations = tracing::field::Empty,
            decisions = tracing::field::Empty
        )
        .entered();
        let mut verdicts = Vec::with_capacity(task.goals.len());
        for &g in task.goals {
            if stats.stopped {
                // Not asked: not proved either. Simulation is cheap, so a difference it shows
                // is still reported.
                let shown = self.shown(g);
                verdicts.push(shown.map_or(Verdict::Open(Cause::NotAsked), Verdict::Refuted));
                continue;
            }
            self.miter.restart_if_due();
            let v = self.decide(g, self.opts.budget, true)?;
            stats.asked += 1;
            self.exhausted |= v.is_open();
            // An open goal refuses the answer, so the rest is not asked.
            stats.stopped |= task.stop_at_open && v.is_open();
            verdicts.push(v);
        }
        let escalated = if stats.stopped {
            0
        } else {
            let mut ladder = Ladder::new(first_rung(self.opts), *left);
            let decided = self.escalate(task.goals, &mut verdicts, &mut ladder);
            *left = ladder.left();
            decided?
        };
        span.record("escalated", escalated);
        span.record("restarts", self.miter.restarts - restarts);
        record_work(&span, self.miter.solver.stats(), base);
        Ok(verdicts)
    }

    /// An assignment under which goal `g` fails, when the patterns or the counterexamples in the
    /// buffer show one.
    fn shown(&mut self, g: Goal) -> Option<Assignment> {
        let Goal::Equal(a, b) = g else {
            return None;
        };
        self.on_patterns(a, b)
            .or_else(|| Some(self.rolling.difference(a, b)?.into_iter().collect()))
    }

    /// The value of every leaf in the first pattern on which `a` and `b` differ.
    fn on_patterns(&self, a: Lit, b: Lit) -> Option<Assignment> {
        let (pats, vals) = self.vals.as_ref()?;
        vals.first_difference(a, b).map(|p| column(pats, p))
    }

    /// Decides one goal within `budget` conflicts a solver call: simulation first (a differing
    /// pattern is a counterexample; the buffer of the sweep is read, and gets the counterexample
    /// of the solver, only with `rolling`), then the solver. For [`Goal::BothZero`] the solver is
    /// asked whether one of the two can be 1. The goal is open when a call used its budget.
    pub(crate) fn decide(
        &mut self,
        g: Goal,
        budget: Budget,
        rolling: bool,
    ) -> Result<Verdict, ProveError> {
        let [a, b] = g.lits();
        if matches!(g, Goal::BothZero(..)) {
            let (x, y) = (self.miter.lit(a), self.miter.lit(b));
            return Ok(match self.miter.fire((a, b), (x, y), budget)? {
                SatResult::Sat(model) => Verdict::Refuted(self.miter.assignment(&model)),
                SatResult::Exhausted => Verdict::Open(Cause::Budget),
                SatResult::Unsat(_) => {
                    self.miter.step(a, Lit::FALSE, Rule::Sat);
                    self.miter.step(b, Lit::FALSE, Rule::Sat);
                    self.proved()
                }
            });
        }
        let shown = if rolling {
            self.shown(g)
        } else {
            self.on_patterns(a, b)
        };
        if let Some(v) = shown {
            return Ok(Verdict::Refuted(v));
        }
        // Both sides stand for one literal after the merges: equal without a solver call, and
        // without encoding the cones.
        if self.miter.enc.canon(a) == self.miter.enc.canon(b) {
            return Ok(self.proved());
        }
        let (x, y) = (self.miter.lit(a), self.miter.lit(b));
        if x == y {
            return Ok(self.proved());
        }
        Ok(match self.miter.differ((a, b), (x, y), budget)? {
            SatResult::Unsat(_) => {
                self.miter.tie_goal((a, b), (x, y));
                self.proved()
            }
            SatResult::Sat(model) => {
                if rolling {
                    let mut pat = Pattern::new();
                    self.miter.pattern(&model, &mut pat);
                    let _ = self.rolling.try_add(&pat);
                }
                Verdict::Refuted(self.miter.assignment(&model))
            }
            SatResult::Exhausted => Verdict::Open(Cause::Budget),
        })
    }

    /// Asks again, in rounds with the budget of a call doubled in each round, what the first
    /// budget left open: the open goals in their order, then the candidate pairs of the sweep in
    /// the cones of the goals still open (in order, so a pair proved and merged makes the pairs
    /// after it and the goals of the next round easier). The goals come first so that the pairs
    /// never use up the budget of a round before a goal that needs only that budget is asked.
    /// Sweeping and the queries of the goals both get more effort in each round (Kuehlmann et al.
    /// 2002, p. 1389). The rounds stop when every goal is decided, or before a call whose budget
    /// is above the conflicts of the allowance still left, so the escalation uses at most that
    /// many conflicts (plus the few a call may run over). A goal still open then stays open.
    /// Gives the number of goals that the escalation decided.
    fn escalate(
        &mut self,
        goals: &[Goal],
        verdicts: &mut [Verdict],
        ladder: &mut Ladder,
    ) -> Result<u32, ProveError> {
        let mut decided = 0u32;
        while verdicts.iter().any(Verdict::is_open) {
            let budget = Budget::conflicts(ladder.double());
            // The open goals first, so that each gets the budget of every round.
            for (g, v) in goals.iter().zip(verdicts.iter_mut()) {
                if !v.is_open() {
                    continue;
                }
                if !ladder.fits(1) {
                    return Ok(decided);
                }
                self.miter.restart_if_due();
                let before = self.miter.solver.stats().conflicts;
                *v = self.decide(*g, budget, false)?;
                ladder.charge(self.conflicts_since(before));
                decided += u32::from(!v.is_open());
            }
            if !verdicts.iter().any(Verdict::is_open) {
                break;
            }
            // Then the open pairs in the cones of the goals still open, in order, for the next
            // round.
            let still = goals
                .iter()
                .zip(verdicts.iter())
                .filter(|(_, v)| v.is_open());
            let mut mark = vec![false; self.cone.len()];
            for (g, _) in still {
                mark[g.lits()[1].node() as usize] = true;
            }
            mark_down(self.cone, &mut mark, |_, _| true);
            // The pairs still open after this round, rebuilt once per round in their order.
            let mut kept = Vec::with_capacity(self.open.len());
            let mut pending = std::mem::take(&mut self.open).into_iter();
            for o in pending.by_ref() {
                if self.miter.enc.in_first(o.n).is_some() {
                    continue;
                }
                if !mark[o.n as usize] {
                    kept.push(o);
                    continue;
                }
                if !ladder.fits(1) {
                    kept.push(o);
                    break;
                }
                self.miter.restart_if_due();
                let before = self.miter.solver.stats().conflicts;
                let r = if self.opts.local && self.merge_local(o.n) {
                    Asked::Merged
                } else {
                    self.prove_open(o, budget)?
                };
                ladder.charge(self.conflicts_since(before));
                match r {
                    Asked::Open => kept.push(o),
                    Asked::Merged | Asked::Same(_) => self.merged += 1,
                    Asked::Differ(_) => {}
                }
            }
            kept.extend(pending);
            self.open = kept;
            // The pairs merged in this round are hashed into their fanouts.
            self.rehash(self.second());
            if !ladder.fits(1) {
                return Ok(decided);
            }
        }
        Ok(decided)
    }

    /// The conflicts since the solver had `before`.
    fn conflicts_since(&self, before: u64) -> u64 {
        let now = self.miter.solver.stats().conflicts;
        now.saturating_sub(before)
    }

    /// Asks an open candidate pair again within `budget`, and merges it when it is proved.
    fn prove_open(&mut self, o: Open, budget: Budget) -> Result<Asked, ProveError> {
        let r = self.ask((o.n, o.flip), o.ra, budget)?;
        if let Asked::Same(x) = r {
            self.miter.merge((o.n, o.flip), o.ra, (x, x));
        }
        Ok(r)
    }
}

/// The hints of a task by node of the second side: per entry the node, and the literal of the
/// first side that the node (not complemented) should equal, sorted by the node and in the order
/// of the list for one node.
pub(crate) struct HintTable {
    rows: Vec<(u32, Lit)>,
}

impl HintTable {
    /// The hints that name a gate of the second side.
    pub(crate) fn new(cone: &Cone, hints: &[Hint]) -> HintTable {
        let rows = hints
            .iter()
            .filter(|h| h.b.node() >= cone.split() && cone.is_gate(h.b.node()))
            .map(|h| (h.b.node(), h.a.flip(h.b.is_compl())))
            .collect();
        HintTable::of_rows(rows)
    }

    /// The table of `rows`: nodes, and the literal that each should equal.
    pub(crate) fn of_rows(mut rows: Vec<(u32, Lit)>) -> HintTable {
        // Stable: the hints of one node keep the order of the list.
        rows.sort_by_key(|e| e.0);
        HintTable { rows }
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    /// The hints for which `keep` holds.
    pub(crate) fn keep(mut self, keep: impl Fn(u32, Lit) -> bool) -> HintTable {
        self.rows.retain(|&(n, l)| keep(n, l));
        self
    }

    /// The hinted literals of node `n`.
    pub(crate) fn of(&self, n: u32) -> &[(u32, Lit)] {
        let lo = self.rows.partition_point(|e| e.0 < n);
        let hi = self.rows.partition_point(|e| e.0 <= n);
        &self.rows[lo..hi]
    }
}
