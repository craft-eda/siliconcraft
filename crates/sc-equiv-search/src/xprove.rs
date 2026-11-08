//! The obligation stage: proofs and traces for the bads that state the two-state obligations of
//! gold (untrusted).
//!
//! An obligation bad says that an x reaches a two-state conversion. The stage runs before the
//! main induction and decides as many of these bads as it can, cheaply and in parallel:
//!
//! 1. A combinational check per obligation: one SAT call on the frame-0 cone of the bad with
//!    every latch free ([`Sub::comb`]). Unsatisfiable: the bad holds in no state, its proof needs
//!    no lemma. Calls run in parallel, the largest cone first.
//! 2. Units. The open obligations are grouped by the logic their sequential cones share: one
//!    multi-source traversal of the model from all open bads ([`group`]) unions two obligations
//!    when it reaches a gate or a latch that an earlier one visited (it stops there, so every node
//!    is visited once: linear in the model, never obligations times design). The cone of `first`
//!    is shared by all and does not join.
//! 3. A houdini loop per unit ([`crate::induct::induct_covered`]) on the sequential cone of the
//!    unit ([`Sub::seq`], variables numbered by the cone alone): the candidates are the claims
//!    `x == 0` for every x latch of the cone, the seeds of the caller that lie in the cone (gold
//!    register pairs and classes, the facts of the RTL), and the simulation candidates of the
//!    cone; the covering clauses of counterexamples to induction join as in the main loop. The
//!    result is a candidate only: the certificate checker decides.
//! 4. A bounded search from the reset state (through the reset phase, which the model holds) on
//!    the bads the loop left open, with a trace for each one it reaches ([`Refuted`]).
//!
//! The lemmas of the units are the union of their sets. Each set is a fixed point of its own
//! cone, and the cone of a set is closed under the next-state functions of its latches, so each
//! set is inductive in the whole model and so is the union.
//!
//! Cost and parallelism. Units (and, before them, comb checks) are the tasks: they run on up to
//! `threads` scoped threads, taken in order of falling cost from one atomic cursor, and each task
//! writes its result to a slot of its own, so the output does not depend on the thread count or
//! on the order in which threads finish. The serial parts are the traversal of [`group`]
//! (linear in the model), the sort of the units (by cost) and the merge of the slots (linear in
//! the results); all are small next to the solver calls. A unit is sequential inside. Its
//! budget is a fixed slice of the stage's pool, `pool * cost / total cost` computed before any
//! unit runs, so each unit stops at a point that depends on its input only. Peak memory is
//! `threads` times the largest unit: its cone ([`Sub`]), the solvers of its loop and its
//! unrolling; only the traces of refuted bads outlive a task, and they keep the maps of their
//! cone, not arrays of the model.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Init, Lit, RailMap, Trace};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, SatResult, SatSolver};

use crate::SearchBudget;
use crate::bmc::{BmcResult, covers_counted};
use crate::cover::{CoverParams, Simulation};
use crate::induct::{StepCheck, induct_covered};
use crate::sat::Cnf;
use crate::sim::{Candidate, SimScope, candidates_in};

/// The inputs of the stage besides the model.
#[derive(Clone, Copy, Debug)]
pub struct StageParams {
    /// The work units the units' induction (and the comb checks) may use together.
    pub induct_work: u64,
    /// The work units the bounded searches for traces may use together.
    pub bmc_work: u64,
    /// The conflicts of one comb check and of one step call of the loops.
    pub step_conflicts: u64,
    /// The conflicts of one call of the bounded search.
    pub bmc_conflicts: u64,
    /// The hang guard of each task.
    pub backstop: Duration,
    /// The step check of the loops.
    pub check: StepCheck,
    /// The simulation of the candidates and of the covering clauses.
    pub sim: Simulation,
    /// The nodes the simulation candidates relate.
    pub scope: SimScope,
    /// The depth of the bounded search.
    pub depth: u32,
    /// The most threads.
    pub threads: usize,
}

/// A bad that a bounded search reached: the trace is in the variables of its cone and
/// [`Refuted::trace_in`] makes it a trace of the AIG the stage ran on.
#[derive(Clone, Debug)]
pub struct Refuted {
    /// The bad, by position in the bads of the AIG.
    pub bad: u32,
    trace: Trace,
    latch_back: Vec<usize>,
    input_back: Vec<usize>,
}

impl Refuted {
    /// The trace as a trace of `aig`, the AIG the stage ran on: a latch or input outside the
    /// cone is 0 (a latch with a reset value starts at it), which reaches no bit of the bad.
    #[must_use]
    pub fn trace_in(&self, aig: &Aig) -> Trace {
        let mut init: Vec<bool> = aig.latches().iter().map(|l| l.init == Init::One).collect();
        for (j, &g) in self.latch_back.iter().enumerate() {
            if let Some(slot) = init.get_mut(g) {
                *slot = self.trace.init.get(j).copied().unwrap_or(false);
            }
        }
        let width = aig.num_inputs();
        let steps = self
            .trace
            .steps
            .iter()
            .map(|s| {
                let mut v = vec![false; width];
                for (j, &g) in self.input_back.iter().enumerate() {
                    if let Some(slot) = v.get_mut(g) {
                        *slot = s.get(j).copied().unwrap_or(false);
                    }
                }
                v
            })
            .collect();
        Trace { init, steps }
    }
}

/// What the stage did, for the counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StageStats {
    /// The obligation bads.
    pub obligations: u64,
    /// Proved by the combinational check.
    pub comb_proved: u64,
    /// The units.
    pub units: u64,
    /// The cost (nodes visited) of the largest unit.
    pub largest_unit: u64,
    /// Proved by the loop of a unit.
    pub unit_proved: u64,
    /// Reached by the bounded search.
    pub refuted: u64,
    /// Neither proved nor reached.
    pub open: u64,
    /// The work units of the comb checks.
    pub work_comb: u64,
    /// The work units of the loops of the units.
    pub work_induct: u64,
    /// The work units of the bounded searches.
    pub work_bmc: u64,
    /// The rounds of the loops, summed.
    pub rounds: u64,
    /// The lemmas kept.
    pub lemmas: u64,
    /// The counterexamples to induction the covering clauses recorded, summed.
    pub ctis: u64,
}

/// The result of [`prove_obligations`].
#[derive(Clone, Debug, Default)]
pub struct Stage {
    /// The bads proved (increasing), in the bads of the AIG the stage ran on.
    pub proved: Vec<u32>,
    /// The lemmas that make the proofs inductive, in literals of that AIG. Empty when nothing
    /// needed one.
    pub lemmas: Vec<Candidate>,
    /// The bads reached, in bad order, each with its trace.
    pub refuted: Vec<Refuted>,
    /// The bads neither proved nor reached (increasing).
    pub open: Vec<u32>,
    /// The counts.
    pub stats: StageStats,
}

/// The nodes of a cone, as a small AIG numbered by the cone alone.
#[derive(Debug)]
struct Sub {
    aig: Aig,
    rails: RailMap,
    first: Lit,
    /// The variables of the big AIG in the cone, increasing.
    vars: Vec<u32>,
    /// The local literal of `vars[i]`.
    local: Vec<Lit>,
    /// The variable of the big AIG of each local variable (`back[0] == 0`).
    back: Vec<u32>,
    /// The latch (position in the big AIG) of each local latch, in local order.
    latch_back: Vec<usize>,
    /// The input (position in the big AIG) of each local input, in local order.
    input_back: Vec<usize>,
}

impl Sub {
    /// The cone of `roots`. With `sequential` the next state of a latch is in the cone (and the
    /// x literal of each value literal that `rails` has an entry for); otherwise a latch is an
    /// input of the result. `O(cone log cone)`.
    fn collect(aig: &Aig, rails: &RailMap, roots: &[Lit], sequential: bool) -> Vec<u32> {
        let mut seen: HashSet<u32> = HashSet::new();
        let mut stack: Vec<u32> = roots.iter().map(|l| l.var()).collect();
        while let Some(v) = stack.pop() {
            if v == 0 || !seen.insert(v) {
                continue;
            }
            match aig.node(v) {
                Some(Node::Latch(id)) => {
                    if sequential && let Some(l) = aig.latch(id) {
                        stack.push(l.next.var());
                    }
                }
                Some(Node::And(a, b)) => {
                    stack.push(a.var());
                    stack.push(b.var());
                }
                Some(Node::Input(_)) | None => {}
            }
            if sequential && let Some(x) = rails.get(Lit::new(v, false)) {
                stack.push(x.var());
            }
        }
        let mut vars: Vec<u32> = seen.into_iter().collect();
        vars.sort_unstable();
        vars
    }

    fn build(
        aig: &Aig,
        rails: &RailMap,
        first: Lit,
        bads: &[u32],
        sequential: bool,
    ) -> Option<Sub> {
        let mut roots: Vec<Lit> = bads
            .iter()
            .filter_map(|&k| aig.bads().get(k as usize).map(|(_, l)| *l))
            .collect();
        if sequential {
            roots.push(first);
        }
        let vars = Sub::collect(aig, rails, &roots, sequential);
        let mut b = Aig::builder();
        let mut local: Vec<Lit> = Vec::with_capacity(vars.len());
        let mut back: Vec<u32> = vec![0];
        let mut latch_back = Vec::new();
        let mut input_back = Vec::new();
        let mut ids = Vec::new();
        let at = |local: &[Lit], l: Lit| -> Option<Lit> {
            if l.var() == 0 {
                return Some(l);
            }
            let i = vars.binary_search(&l.var()).ok()?;
            let m = *local.get(i)?;
            Some(if l.is_negated() { !m } else { m })
        };
        for &v in &vars {
            let lit = match aig.node(v)? {
                Node::Input(k) => {
                    input_back.push(k);
                    b.input(format!("i{k}"))
                }
                Node::Latch(id) => {
                    let l = aig.latch(id)?;
                    if sequential {
                        let nid = b.latch(l.name.clone(), l.init);
                        ids.push((nid, l.next));
                        latch_back.push(id.index());
                        b.latch_lit(nid)
                    } else {
                        input_back.push(usize::MAX);
                        b.input(format!("l{v}"))
                    }
                }
                Node::And(x, y) => b.and(at(&local, x)?, at(&local, y)?),
            };
            back.push(v);
            local.push(lit);
        }
        for (id, next) in ids {
            b.set_next(id, at(&local, next)?);
        }
        for &k in bads {
            let (n, l) = aig.bads().get(k as usize)?;
            b.bad(n.clone(), at(&local, *l)?);
        }
        let first = if sequential {
            at(&local, first)?
        } else {
            Lit::FALSE
        };
        let mut new_rails = RailMap::new();
        if sequential {
            for &v in &vars {
                let value = Lit::new(v, false);
                if let Some(x) = rails.get(value)
                    && let (Some(nv), Some(nx)) = (at(&local, value), at(&local, x))
                {
                    new_rails.insert(nv, nx);
                }
            }
        }
        let aig = b.finish().ok()?;
        Some(Sub {
            aig,
            rails: new_rails,
            first,
            vars,
            local,
            back,
            latch_back,
            input_back,
        })
    }

    /// The frame-0 cone of one bad, latches as inputs.
    fn comb(aig: &Aig, bad: u32) -> Option<Sub> {
        Sub::build(aig, &RailMap::new(), Lit::FALSE, &[bad], false)
    }

    /// The sequential cone of `bads` and of `first`.
    fn seq(aig: &Aig, rails: &RailMap, first: Lit, bads: &[u32]) -> Option<Sub> {
        Sub::build(aig, rails, first, bads, true)
    }

    fn lit_in(&self, l: Lit) -> Option<Lit> {
        if l.var() == 0 {
            return Some(l);
        }
        let i = self.vars.binary_search(&l.var()).ok()?;
        let m = *self.local.get(i)?;
        Some(if l.is_negated() { !m } else { m })
    }

    fn lit_out(&self, l: Lit) -> Lit {
        let v = self.back.get(l.var() as usize).copied().unwrap_or(0);
        Lit::new(v, l.is_negated())
    }

    /// The candidate in the cone, or `None` when it names a literal outside.
    fn cand_in(&self, c: Candidate) -> Option<Candidate> {
        Some(match c {
            Candidate::Equal(a, b) => Candidate::Equal(self.lit_in(a)?, self.lit_in(b)?),
            Candidate::Inverse(a, b) => Candidate::Inverse(self.lit_in(a)?, self.lit_in(b)?),
            Candidate::Const(a, v) => Candidate::Const(self.lit_in(a)?, v),
            Candidate::EqualWhen(a, b, g) => {
                Candidate::EqualWhen(self.lit_in(a)?, self.lit_in(b)?, self.lit_in(g)?)
            }
            Candidate::Or2(a, b) => Candidate::or2(self.lit_in(a)?, self.lit_in(b)?),
            Candidate::Or3(a, b, c) => {
                Candidate::or3(self.lit_in(a)?, self.lit_in(b)?, self.lit_in(c)?)
            }
        })
    }

    fn cand_out(&self, c: Candidate) -> Candidate {
        match c {
            Candidate::Equal(a, b) => Candidate::Equal(self.lit_out(a), self.lit_out(b)),
            Candidate::Inverse(a, b) => Candidate::Inverse(self.lit_out(a), self.lit_out(b)),
            Candidate::Const(a, v) => Candidate::Const(self.lit_out(a), v),
            Candidate::EqualWhen(a, b, g) => {
                Candidate::EqualWhen(self.lit_out(a), self.lit_out(b), self.lit_out(g))
            }
            Candidate::Or2(a, b) => Candidate::or2(self.lit_out(a), self.lit_out(b)),
            Candidate::Or3(a, b, c) => {
                Candidate::or3(self.lit_out(a), self.lit_out(b), self.lit_out(c))
            }
        }
    }
}

/// A set of obligations whose cones share logic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The bads (increasing).
    pub bads: Vec<u32>,
    /// The nodes the traversal first visited for them: their share of the model.
    pub cost: u64,
}

const NONE: u32 = u32::MAX;
const SKIP: u32 = u32::MAX - 1;

fn find(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        let p = parent[parent[i as usize] as usize];
        parent[i as usize] = p;
        i = p;
    }
    i
}

/// Groups the bads `bads` of `aig` by shared cone: the union-find over them, joined when the
/// traversal of one reaches a gate or a latch an earlier traversal visited. The cone of `first`
/// joins nothing, and inputs join nothing. Groups come in the order of their first bad.
/// The x rail of a value variable is followed like a fan-in, as the cone of a unit does. `O(size
/// of the model)`: every node is expanded once.
#[must_use]
pub fn group(aig: &Aig, rails: &RailMap, first: Lit, bads: &[u32]) -> Vec<Group> {
    let n = aig.num_vars() as usize + 1;
    let mut owner = vec![NONE; n];
    let mut cost = vec![0u64; bads.len()];
    let walk = |owner: &mut Vec<u32>,
                parent: Option<&mut Vec<u32>>,
                cost: &mut u64,
                mark: u32,
                root: Lit,
                me: u32| {
        let mut parent = parent;
        let mut stack = vec![root.var()];
        while let Some(v) = stack.pop() {
            if v == 0 {
                continue;
            }
            let o = owner[v as usize];
            let node = aig.node(v);
            if o == NONE {
                owner[v as usize] = mark;
                *cost += 1;
                match node {
                    Some(Node::Latch(id)) => {
                        if let Some(l) = aig.latch(id) {
                            stack.push(l.next.var());
                        }
                    }
                    Some(Node::And(a, b)) => {
                        stack.push(a.var());
                        stack.push(b.var());
                    }
                    Some(Node::Input(_)) | None => {}
                }
                // The x rail of a value is part of the cone, as in `Sub::collect`.
                if let Some(x) = rails.get(Lit::new(v, false)) {
                    stack.push(x.var());
                }
            } else if o != SKIP
                && o != mark
                && !matches!(node, Some(Node::Input(_)))
                && let Some(p) = parent.as_deref_mut()
            {
                let (a, b) = (find(p, o), find(p, me));
                if a != b {
                    p[a.max(b) as usize] = a.min(b);
                }
            }
        }
    };
    let mut skip_cost = 0;
    walk(&mut owner, None, &mut skip_cost, SKIP, first, 0);
    let count = u32::try_from(bads.len()).unwrap_or(u32::MAX);
    let mut parent: Vec<u32> = (0..count).collect();
    for (i, &k) in bads.iter().enumerate() {
        let Some((_, lit)) = aig.bads().get(k as usize) else {
            continue;
        };
        let me = u32::try_from(i).unwrap_or(u32::MAX);
        let mut c = 0;
        walk(&mut owner, Some(&mut parent), &mut c, me, *lit, me);
        cost[i] = c;
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut at: Vec<Option<usize>> = vec![None; bads.len()];
    for (i, &k) in bads.iter().enumerate() {
        let r = find(&mut parent, u32::try_from(i).unwrap_or(u32::MAX)) as usize;
        let slot = if let Some(g) = at[r] {
            g
        } else {
            groups.push(Group {
                bads: Vec::new(),
                cost: 0,
            });
            at[r] = Some(groups.len() - 1);
            groups.len() - 1
        };
        groups[slot].bads.push(k);
        groups[slot].cost += cost[i];
    }
    for g in &mut groups {
        g.bads.sort_unstable();
        g.cost = g.cost.max(1);
    }
    groups
}

/// Runs `f(i)` for `i in 0..n`, in parallel on up to `threads` scoped threads that take the
/// indices of `order` one after the other, and returns the results by index. The result does not
/// depend on the thread count or on the finish order.
#[allow(
    clippy::disallowed_methods,
    reason = "each task writes a slot of its own, so the result is the same at any thread count; \
              sc_kernel's data-parallel helpers are out of reach of this crate"
)]
fn par_slots<T: Send>(
    n: usize,
    order: &[usize],
    threads: usize,
    f: impl Fn(usize) -> T + Sync,
) -> Vec<T> {
    let slots: Vec<Mutex<Option<T>>> = (0..n).map(|_| Mutex::new(None)).collect();
    let cursor = AtomicUsize::new(0);
    let work = || {
        loop {
            let at = cursor.fetch_add(1, Ordering::SeqCst);
            let Some(&i) = order.get(at) else { break };
            let r = f(i);
            if let Ok(mut held) = slots[i].lock() {
                *held = Some(r);
            }
        }
    };
    let used = threads.max(1).min(order.len().max(1));
    if used == 1 {
        work();
    } else {
        std::thread::scope(|s| {
            for _ in 0..used {
                s.spawn(work);
            }
        });
    }
    slots
        .into_iter()
        .map(|m| m.into_inner().ok().flatten())
        .map(|o| o.unwrap_or_else(|| unreachable!("every index of `order` is run")))
        .collect()
}

/// `pool * part / total`, without overflow.
fn share(pool: u64, part: u64, total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    let v = u128::from(pool) * u128::from(part) / u128::from(total);
    u64::try_from(v).unwrap_or(u64::MAX)
}

/// The result of the comb check of one bad.
struct Comb {
    proved: bool,
    work: u64,
}

fn comb_check(aig: &Aig, bad: u32, conflicts: u64, work: u64) -> Comb {
    let Some(sub) = Sub::comb(aig, bad) else {
        return Comb {
            proved: false,
            work: 0,
        };
    };
    let job = Job::new(Some(work));
    let mut cnf = Cnf::new(&sub.aig, false, BatSolver::new());
    let Some((_, lit)) = sub.aig.bads().first() else {
        return Comb {
            proved: false,
            work: 0,
        };
    };
    let s = cnf.lit(0, *lit);
    let r = cnf
        .solver_mut()
        .solve(&[s], Budget::conflicts(conflicts), &job);
    Comb {
        proved: matches!(r, Ok(SatResult::Unsat(_))),
        work: job.progress().done,
    }
}

/// The result of one unit.
#[derive(Default)]
struct UnitOut {
    proved: Vec<u32>,
    lemmas: Vec<Candidate>,
    refuted: Vec<Refuted>,
    work_induct: u64,
    work_bmc: u64,
    rounds: u64,
    ctis: u64,
}

#[allow(
    clippy::too_many_arguments,
    reason = "the model, the unit and its two slices of the budget"
)]
fn run_unit(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    seeds: &[Candidate],
    bads: &[u32],
    induct_slice: u64,
    bmc_slice: u64,
    p: &StageParams,
) -> UnitOut {
    let mut out = UnitOut::default();
    let Some(sub) = Sub::seq(aig, rails, first, bads) else {
        return out;
    };
    // x claims first, then the seeds in the cone, then the simulation candidates of the cone.
    let mut paired: Vec<Candidate> = Vec::new();
    for (_, x) in sub.rails.iter() {
        if !x.is_negated() && matches!(sub.aig.node(x.var()), Some(Node::Latch(_))) {
            paired.push(Candidate::Const(x, false));
        }
    }
    paired.sort_unstable();
    paired.dedup();
    let mut seen: HashSet<Candidate> = paired.iter().copied().collect();
    for &c in seeds {
        if let Some(l) = sub.cand_in(c)
            && seen.insert(l)
        {
            paired.push(l);
        }
    }
    let simulated: Vec<Candidate> = candidates_in(
        &sub.aig,
        &sub.rails,
        p.sim.rounds,
        p.sim.steps,
        p.sim.seed,
        p.scope,
    )
    .into_iter()
    .filter(|c| seen.insert(*c))
    .collect();
    let budget = SearchBudget {
        conflicts: None,
        work: induct_slice,
        backstop: p.backstop,
        rounds: u32::MAX,
    };
    let cover = CoverParams::new(p.sim);
    let staged = induct_covered(
        &sub.aig, &sub.rails, sub.first, paired, simulated, &budget, p.check, &cover,
    );
    out.ctis = u64::from(staged.cover.ctis);
    out.work_induct = staged.paired.as_ref().map_or(0, |o| o.work)
        + staged.last.work
        + staged.batches.iter().map(|b| b.work).sum::<u64>();
    out.rounds = u64::from(staged.last.rounds)
        + staged.paired.as_ref().map_or(0, |o| u64::from(o.rounds))
        + staged
            .batches
            .iter()
            .map(|b| u64::from(b.rounds))
            .sum::<u64>();
    let mut proved_local: Vec<u32> = Vec::new();
    if staged.last.stopped.is_none() && !staged.last.proves.is_empty() {
        proved_local.clone_from(&staged.last.proves);
        out.lemmas = staged
            .last
            .lemmas
            .iter()
            .map(|c| sub.cand_out(*c))
            .collect();
    }
    proved_local.sort_unstable();
    for (j, &k) in bads.iter().enumerate() {
        if proved_local
            .binary_search(&u32::try_from(j).unwrap_or(u32::MAX))
            .is_ok()
        {
            out.proved.push(k);
        }
    }
    // The cone of the loop is not needed any more: the search builds its own.
    drop(sub);
    search_open(aig, rails, first, bads, bmc_slice, p, &mut out);
    out
}

/// A bounded search on the bads of `bads` that `out` has not proved, with a trace for each one
/// it reaches.
fn search_open(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    bads: &[u32],
    bmc_slice: u64,
    p: &StageParams,
    out: &mut UnitOut,
) {
    let open: Vec<u32> = bads
        .iter()
        .copied()
        .filter(|k| out.proved.binary_search(k).is_err())
        .collect();
    if open.is_empty() || bmc_slice == 0 || p.depth == 0 {
        return;
    }
    let Some(bsub) = Sub::seq(aig, rails, first, &open) else {
        return;
    };
    let budget = SearchBudget {
        conflicts: Some(p.bmc_conflicts),
        work: bmc_slice,
        backstop: p.backstop,
        rounds: u32::MAX,
    };
    let (results, work) = covers_counted(&bsub.aig, p.depth, &budget);
    out.work_bmc = work;
    for (j, r) in results {
        if let (BmcResult::Trace(trace), Some(&bad)) = (r, open.get(j as usize)) {
            out.refuted.push(Refuted {
                bad,
                trace,
                latch_back: bsub.latch_back.clone(),
                input_back: bsub.input_back.clone(),
            });
        }
    }
}

/// Decides what it can of the obligation bads `bads` (positions in the bads of `aig`, increasing)
/// of the search AIG `aig` with the x rails `rails` and the reset marker `first`. `seeds` are the
/// candidates of the caller (in literals of `aig`); only those whose literals lie in the cone of
/// a unit join its loop. The same arguments give the same result at any thread count.
#[must_use]
pub fn prove_obligations(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    bads: &[u32],
    seeds: &[Candidate],
    p: &StageParams,
) -> Stage {
    let mut stage = Stage::default();
    stage.stats.obligations = bads.len() as u64;
    if bads.is_empty() {
        return stage;
    }
    // Step 1: the combinational check. A quarter of the pool, in equal slices.
    let comb_pool = p.induct_work / 4;
    let slice = comb_pool / bads.len() as u64;
    let identity: Vec<usize> = (0..bads.len()).collect();
    let costs: Vec<u64> = par_slots(bads.len(), &identity, p.threads, |i| {
        aig.bads().get(bads[i] as usize).map_or(0, |(_, l)| {
            Sub::collect(aig, &RailMap::new(), &[*l], false).len() as u64
        })
    });
    let mut order: Vec<usize> = (0..bads.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(costs[i]), i));
    let combs = par_slots(bads.len(), &order, p.threads, |i| {
        comb_check(aig, bads[i], p.step_conflicts, slice)
    });
    let mut open: Vec<u32> = Vec::new();
    for (&k, c) in bads.iter().zip(&combs) {
        stage.stats.work_comb += c.work;
        if c.proved {
            stage.proved.push(k);
            stage.stats.comb_proved += 1;
        } else {
            open.push(k);
        }
    }
    if open.is_empty() {
        return stage;
    }
    // Step 2: units, largest first.
    let groups = group(aig, rails, first, &open);
    stage.stats.units = groups.len() as u64;
    let total: u64 = groups.iter().map(|g| g.cost).sum();
    stage.stats.largest_unit = groups.iter().map(|g| g.cost).max().unwrap_or(0);
    let induct_pool = p.induct_work.saturating_sub(stage.stats.work_comb);
    let bmc_pool = p.bmc_work;
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(groups[i].cost), i));
    // Steps 3 and 4.
    let outs = par_slots(groups.len(), &order, p.threads, |i| {
        let g = &groups[i];
        run_unit(
            aig,
            rails,
            first,
            seeds,
            &g.bads,
            share(induct_pool, g.cost, total),
            share(bmc_pool, g.cost, total),
            p,
        )
    });
    let mut seen: HashSet<Candidate> = HashSet::new();
    for o in outs {
        stage.stats.unit_proved += o.proved.len() as u64;
        stage.stats.work_induct += o.work_induct;
        stage.stats.work_bmc += o.work_bmc;
        stage.stats.rounds += o.rounds;
        stage.stats.ctis += o.ctis;
        stage.proved.extend(o.proved);
        for c in o.lemmas {
            if seen.insert(c) {
                stage.lemmas.push(c);
            }
        }
        stage.refuted.extend(o.refuted);
    }
    stage.proved.sort_unstable();
    stage.proved.dedup();
    stage.refuted.sort_by_key(|r| r.bad);
    stage.stats.refuted = stage.refuted.len() as u64;
    stage.open = bads
        .iter()
        .copied()
        .filter(|k| {
            stage.proved.binary_search(k).is_err()
                && stage.refuted.binary_search_by_key(k, |r| r.bad).is_err()
        })
        .collect();
    stage.stats.open = stage.open.len() as u64;
    stage.stats.lemmas = stage.lemmas.len() as u64;
    stage
}

/// `aig` with the bads `proved` replaced by the constant 0, so a loop that reads it has nothing
/// to prove for them and the indices of the other bads stay. `O(size)`, once per stage.
#[must_use]
pub fn mask_bads(aig: &Aig, proved: &[u32]) -> Aig {
    let names: Vec<&str> = aig.inputs().map(|(n, _)| n).collect();
    let mut b = Aig::builder();
    let mut ids = Vec::with_capacity(aig.latches().len());
    for var in 1..=aig.num_vars() {
        match aig.node(var) {
            Some(Node::Input(k)) => {
                b.input(names.get(k).copied().unwrap_or(""));
            }
            Some(Node::Latch(id)) => {
                let l = &aig.latches()[id.index()];
                ids.push(b.latch(l.name.clone(), l.init));
            }
            Some(Node::And(x, y)) => {
                b.and(x, y);
            }
            None => {}
        }
    }
    for (id, l) in ids.iter().zip(aig.latches()) {
        b.set_next(*id, l.next);
    }
    for (n, lit) in aig.outputs() {
        b.output(n.clone(), *lit);
    }
    for (k, (n, lit)) in aig.bads().iter().enumerate() {
        let off = u32::try_from(k).is_ok_and(|k| proved.binary_search(&k).is_ok());
        b.bad(n.clone(), if off { Lit::FALSE } else { *lit });
    }
    match b.finish() {
        Ok(a) => a,
        Err(e) => unreachable!("a copy of a valid graph: {e}"),
    }
}
