//! The induction of the register correspondence.
//!
//! The relations are the candidates of the simulation: a register is a constant, or equal to or
//! the complement of the representative of its class. A set of relations is proved when, in the
//! next state, every relation holds under the assumption that all of them hold in the current
//! state \[@vaneijk00, Definition 2, second condition; @mishchenko08, Fig. 3.2, with k = 1\]. Each
//! obligation is one SAT query on the combinational cone of the next-state functions with the
//! registers replaced by their representative or constant, the speculative reduction of
//! \[@mishchenko08, section 3.2\]: the assumption is the substitution, so the clauses of the
//! assumptions are never added.
//!
//! This is the step. The base, that the relations hold at the reference point of the reset
//! phase, is `base.rs`; together they give the relations in every state from there on.
//!
//! The fixed point drops every refuted or undecided obligation and runs again, until a round
//! drops nothing \[@vaneijk00, section IV: greatest fixed point; @mishchenko08, Fig. 3.2\]. A
//! round after the first re-asks the dependents of the registers that the round before dropped
//! (`dependents`); the other obligations keep the verdict of the round that proved them, since
//! their formula is the same. So the set that is applied is one in which every obligation is
//! proved against exactly that set, and this rests on `dependents` covering every register whose
//! relation enters the formula of an obligation.
//!
//! Partitions. The paper partitions the registers for the one-frame register correspondence by
//! structural support: each output goes to the partition of least cost, a linear mix of attraction
//! (common variables) and repulsion (new variables), under a size limit, and every candidate of
//! a class stays in one partition \[@mishchenko08, p. 3, Fig. 3.3.1\]. Ours is simpler and not the
//! paper's: the obligations are packed in register order into tasks by the number of gates their
//! cones add to the task (shared gates counted once), so obligations with common cones fall into
//! one task and a cone is encoded once per task. Every task assumes all relations (they are
//! substituted in its cones) and proves its own obligations, so the tasks are independent and
//! run in parallel, one solver and one child job each. A counterexample drops every obligation
//! of its task that it violates \[@mishchenko08, p. 2: counter-examples refine the classes\].
//!
//! Our own values, not the paper's: `TASK_COST`, `TASK_OBLIGATIONS` and `MAX_ROUNDS`. They bound
//! the memory of a task and the number of rounds; a design whose tasks are many and small, or
//! whose solver time is dominated by a few huge cones, would change them (measure first).
//!
//! Bounds: a task holds one solver over the cones of at most `TASK_COST` gates (shared gates
//! counted once; one obligation can exceed it and is then a task of its own), and at most
//! `threads` tasks run at once, so peak memory is `threads * (TASK_COST + largest cone)`.
//! A cone includes the cone of the asynchronous control of every flop with one that it reads
//! (the output of such a flop is a multiplexer over its control, `Enc::cone`), and `new_gates`
//! counts those gates and the multiplexer, so `TASK_COST` bounds the solver as stated.
//! Rounds. The first round asks every obligation; a later round asks only the dependents of the
//! last round's drops, so a chain of false constants (the bits of a counter, refuted one stage a
//! round) costs the work of its stages, not of the whole set. The drop at `MAX_ROUNDS` is the
//! obligations that reach a dropped register, transitively. The state is one list of dependent
//! obligations per register: the sum of the supports of the open obligations, built in parallel.
//! Serial parts: the cutting into tasks (one walk of the new gates of each obligation per
//! round, of the order of the encoding that the tasks then do in parallel) and the merge of the
//! verdicts (one pass over the obligations).

use std::collections::HashMap;

use sc_api::diag::Diagnostic;
use sc_kernel::{Job, try_map_costed};
use sc_logic::window::Marks;
use sc_sat::{BatSolver, Budget, Circuit, Ladder, Lit as SLit, SatResult, SatSolver};

use super::model::{FrameEnc, Kind, Ll, Model, encode_next};

/// The cost of the cones in one task, in gates counted once per task. Our own value.
pub(super) const TASK_COST: u64 = 40_000;
/// The most obligations of one task. Our own value.
pub(super) const TASK_OBLIGATIONS: usize = 512;
/// The most rounds of the fixed point (our own value). A round that reaches the cap with drops
/// left also drops every obligation that reaches a dropped register through `dependents`, as
/// far as they go; that is sound and loses what the next rounds would keep.
pub(super) const MAX_ROUNDS: u32 = 64;
/// The values of the leaves of one model: what a counterexample says of the free sources and
/// of the registers that the hypothesis leaves free.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Witness {
    /// `(key, value)` of the free sources and cut registers (the keys of `sim::seq_of`).
    pub free: Vec<(u64, bool)>,
    /// `(register, value)` of the registers with a free stored value.
    pub regs: Vec<(u32, bool)>,
}

/// The tasks of one wave of a round: the counterexamples of a wave are handed to the refiner
/// before the next wave runs, so no more than a wave of them is held. Our own value; it does not
/// depend on the thread count, so the cuts and the result do not either.
pub(super) const WAVE_TASKS: usize = 32;

/// What decides the relations that replace the dropped ones, round by round: the classes of the
/// pass, cut by the counterexamples (`refine.rs`). Without one, a dropped relation is gone.
pub(super) trait Refiner {
    /// The counterexamples `witnesses` of one wave of tasks of a round, each cut to the leaves
    /// of the cones of the obligations it violates, which refuted the registers `failed` under
    /// `rel`.
    ///
    /// # Errors
    /// The errors of the replay.
    fn observe(
        &mut self,
        rel: &[Rel],
        failed: &[u32],
        witnesses: &[Witness],
    ) -> Result<(), Diagnostic>;

    /// The relations that the next round assumes, after a round that asked its obligations under
    /// `rel`: `failed` were refuted, `undecided` were stopped by the budget (and are dropped).
    /// The result lists the registers whose relation changes, including each failed one; the
    /// fixed point asks again the obligations that read them. A register with no relation never
    /// gets one here, since the lists of the registers that an obligation reads leave those out.
    ///
    /// # Errors
    /// `SYN1124` for a refuted member that no counterexample told apart, `SYN1125` for a register
    /// without a relation that would get one.
    fn cut(
        &mut self,
        rel: &[Rel],
        failed: &[u32],
        undecided: &[u32],
    ) -> Result<Vec<(u32, Rel)>, Diagnostic>;
}

/// The relation of a register to the rest.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Rel {
    /// No relation: the register is a free variable of the step.
    Keep,
    /// The register is this constant.
    Const(bool),
    /// The register equals `rep` (a register index), complemented when `inv`.
    Eq { rep: u32, inv: bool },
}

/// The ladder of the escalation of a fixed point: the first rung is above `first`, with
/// `allowance` conflicts in total (`check.escalation_conflicts`; 0 for the pass, which never
/// escalates). One ladder serves all runs on a module.
pub(super) fn ladder(first: Budget, allowance: u64) -> Ladder {
    Ladder::new(first.conflicts.unwrap_or(0).max(1), allowance)
}

/// What a fixed point did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Outcome {
    /// Rounds run, the last of which dropped nothing.
    pub rounds: u32,
    /// Obligations refuted by a counterexample.
    pub refuted: u32,
    /// Obligations dropped because the call used its conflict budget.
    pub undecided: u32,
    /// Obligations dropped because the rounds reached the cap.
    pub capped: u32,
    /// Solver calls.
    pub calls: u64,
    /// Conflicts of all calls.
    pub conflicts: u64,
    /// Tasks of all rounds.
    pub tasks: u64,
    /// Every relation that was dropped, in the order of the rounds and by register.
    pub dropped: Vec<Dropped>,
}

/// Why a relation was dropped.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Why {
    /// A counterexample to the step.
    Refuted,
    /// The call used its conflict budget.
    Undecided,
    /// The rounds reached the cap.
    Capped,
}

/// A relation that a round dropped.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct Dropped {
    /// The register index.
    pub reg: u32,
    /// The round, from 1.
    pub round: u32,
    /// The reason.
    pub why: Why,
}

/// The verdict of one task.
struct TaskOut {
    failed: Vec<u32>,
    undecided: Vec<u32>,
    calls: u64,
    conflicts: u64,
    work: u64,
    /// The counterexamples (only when asked for), each cut to the leaves of the cones of the
    /// obligations that it violates and of their representatives.
    witnesses: Vec<Witness>,
}

/// The roots of the next-state function of register `r`.
pub(super) fn roots_of(m: &Model, r: usize) -> impl Iterator<Item = usize> + '_ {
    let g = &m.regs[r];
    std::iter::once(g.d)
        .chain(g.en)
        .chain(g.sync.map(|x| x.0))
        .chain(g.asynch.map(|x| x.0))
        .map(super::model::Ll::node)
}

/// The items below the roots of `r` (and of `rep`) that the task stamped `id` has not seen yet,
/// counted once and stamped, plus one for the obligation. An item is a gate, or a flop with an
/// asynchronous control (its output is a multiplexer over its control, so the cone of the
/// control is part of the cone of every reader). Any other register leaf ends a cone, since the
/// encoder substitutes it. This is the cost with sharing inside a task.
fn new_gates(m: &Model, stamp: &mut [u32], id: u32, rs: [Option<usize>; 2]) -> u64 {
    let mut cost = 1u64;
    let mut stack: Vec<usize> = rs
        .into_iter()
        .flatten()
        .flat_map(|r| roots_of(m, r))
        .collect();
    while let Some(k) = stack.pop() {
        if stamp[k] == id || !m.is_item(k) {
            continue;
        }
        stamp[k] = id;
        cost += 1;
        let [a, b] = m.item_reads(k);
        stack.push(a);
        stack.push(b);
    }
    cost
}

/// The obligations cut into tasks by the cost of their cones counted with sharing inside a task
/// (`new_gates`), in register order: obligations that share a cone fall into one task and encode
/// it once. One pass over the gates below the obligations, serial, of the order of the encoding
/// that the tasks then do in parallel (not of the SAT work, which is larger).
///
/// When a single obligation exceeds `TASK_COST`, the task budget keeps slack `TASK_COST / 4`
/// above that first obligation so subsequent obligations that share its cone pack into the same
/// task instead of each rebuilding the full oversized cone alone.
pub(super) fn tasks(m: &Model, rel: &[Rel], frozen: &[bool]) -> Vec<(Vec<u32>, u64)> {
    let mut stamp = vec![0u32; m.kind.len()];
    let mut id = 1u32;
    let mut out: Vec<(Vec<u32>, u64)> = Vec::new();
    let mut cur: (Vec<u32>, u64) = (Vec::new(), 0);
    let mut cur_limit = TASK_COST;
    for (r, x) in rel.iter().enumerate() {
        if *x == Rel::Keep || frozen[r] {
            continue;
        }
        let rep = match *x {
            Rel::Eq { rep, .. } => Some(rep as usize),
            _ => None,
        };
        let mut c = new_gates(m, &mut stamp, id, [Some(r), rep]);
        if !cur.0.is_empty() && (cur.1 + c > cur_limit || cur.0.len() >= TASK_OBLIGATIONS) {
            out.push(std::mem::take(&mut cur));
            id += 1;
            c = new_gates(m, &mut stamp, id, [Some(r), rep]);
            cur_limit = TASK_COST;
        }
        if cur.0.is_empty() {
            cur_limit = TASK_COST.max(c.saturating_add(TASK_COST / 4));
        }
        cur.0.push(u32::try_from(r).unwrap_or(u32::MAX));
        cur.1 += c;
    }
    if !cur.0.is_empty() {
        out.push(cur);
    }
    out
}

/// The encoder of one task: the cones of the next-state functions with the relations
/// substituted.
pub(super) struct Enc<'a> {
    m: &'a Model,
    rel: &'a [Rel],
    pub(super) ckt: Circuit,
    map: HashMap<u32, SLit>,
    ns: HashMap<u32, SLit>,
    /// The stored value of each flop made so far.
    st: HashMap<u32, SLit>,
    /// The free and cut leaves made so far, by key, for the witness of a model.
    free_lits: Vec<(u64, SLit)>,
    /// The registers whose stored value is a free variable (`Rel::Keep`).
    keep_lits: Vec<(u32, SLit)>,
    seen: Marks,
}

impl<'a> Enc<'a> {
    /// The encoder of a task over the model `m` with the relations `rel` substituted.
    pub(super) fn new(m: &'a Model, rel: &'a [Rel]) -> Enc<'a> {
        Enc {
            m,
            rel,
            ckt: Circuit::new(BatSolver::new()),
            map: HashMap::new(),
            ns: HashMap::new(),
            st: HashMap::new(),
            free_lits: Vec::new(),
            keep_lits: Vec::new(),
            seen: Marks::new(),
        }
    }

    /// The solver literal of a node whose items are already encoded (leaves are made here). A
    /// flop with an asynchronous control is an item (`cone`), so its visible output is in `map`.
    fn leaf(&mut self, k: usize) -> SLit {
        if let Some(&l) = self.map.get(&(k as u32)) {
            return l;
        }
        let l = match self.m.kind[k] {
            Kind::Const => !self.ckt.tru(),
            Kind::Reg if self.m.regs[self.m.reg_of[k] as usize].cut => {
                let v = self.ckt.fresh();
                self.free_lits.push((k as u64 | super::sim::CUT_KEY, v));
                v
            }
            Kind::Reg => self.stored(k),
            _ => {
                let v = self.ckt.fresh();
                self.free_lits.push((k as u64, v));
                v
            }
        };
        self.map.insert(k as u32, l);
        l
    }

    /// The stored value of the flop at node `k`, with its relation substituted.
    fn stored(&mut self, k: usize) -> SLit {
        if let Some(&l) = self.st.get(&(k as u32)) {
            return l;
        }
        let tru = self.ckt.tru();
        let r = self.m.reg_of[k];
        let l = match self.rel[r as usize] {
            Rel::Keep => {
                let v = self.ckt.fresh();
                self.keep_lits.push((r, v));
                v
            }
            Rel::Const(v) => {
                if v {
                    tru
                } else {
                    !tru
                }
            }
            Rel::Eq { rep, inv } => {
                let l = self.stored(self.m.regs[rep as usize].node);
                if inv { !l } else { l }
            }
        };
        self.st.insert(k as u32, l);
        l
    }

    /// The values that a model gives to the leaves of the cones made so far: the keys of the
    /// free sources (a cut register has its node with `CUT_KEY`) and the registers with a free
    /// stored value.
    pub(super) fn witness(&self, model: &sc_sat::Model) -> Witness {
        Witness {
            free: self
                .free_lits
                .iter()
                .map(|&(k, l)| (k, model.lit_value(l)))
                .collect(),
            regs: self
                .keep_lits
                .iter()
                .map(|&(r, l)| (r, model.lit_value(l)))
                .collect(),
        }
    }

    fn lit(&mut self, l: Ll) -> SLit {
        let v = self.leaf(l.node());
        if l.neg() { !v } else { v }
    }

    /// The next-state literal of register `r`: asynchronous control over synchronous control
    /// over enable over data, as the simulation computes it.
    pub(super) fn next(&mut self, r: usize) -> SLit {
        if let Some(&l) = self.ns.get(&(r as u32)) {
            return l;
        }
        let n = encode_next(self, r);
        self.ns.insert(r as u32, n);
        n
    }

    /// The literal that is 1 when obligation `r` is violated in the next state.
    fn violation(&mut self, r: usize) -> SLit {
        let n = self.next(r);
        match self.rel[r] {
            Rel::Keep => !self.ckt.tru(),
            Rel::Const(v) => {
                if v {
                    !n
                } else {
                    n
                }
            }
            Rel::Eq { rep, inv } => {
                let t = self.next(rep as usize);
                let t = if inv { !t } else { t };
                self.ckt.xor(n, t)
            }
        }
    }
}

impl FrameEnc for Enc<'_> {
    fn model(&self) -> &Model {
        self.m
    }

    fn ckt(&mut self) -> &mut Circuit {
        &mut self.ckt
    }

    fn seen_mut(&mut self) -> &mut Marks {
        &mut self.seen
    }

    fn mapped(&self, k: u32) -> Option<SLit> {
        self.map.get(&k).copied()
    }

    fn set_mapped(&mut self, k: u32, v: SLit) {
        self.map.insert(k, v);
    }

    fn resolve_lit(&mut self, l: Ll) -> SLit {
        self.lit(l)
    }

    fn reg_stored(&mut self, _r: u32, node: usize) -> SLit {
        self.stored(node)
    }
}

fn run_task(
    m: &Model,
    rel: &[Rel],
    obligations: &[u32],
    (budget, want): (Budget, bool),
    job: &Job,
) -> Result<TaskOut, Diagnostic> {
    let mut e = Enc::new(m, rel);
    let viol: Vec<SLit> = obligations
        .iter()
        .map(|&r| e.violation(r as usize))
        .collect();
    let mut out = TaskOut {
        failed: Vec::new(),
        undecided: Vec::new(),
        calls: 0,
        conflicts: 0,
        work: 0,
        witnesses: Vec::new(),
    };
    let mut done = vec![false; obligations.len()];
    let mut seen = Marks::new();
    for i in 0..obligations.len() {
        if done[i] {
            continue;
        }
        let before = e.ckt.solver_mut().stats().conflicts;
        let res = e.ckt.solver_mut().solve(&[viol[i]], budget, job)?;
        out.calls += 1;
        out.conflicts += e.ckt.solver_mut().stats().conflicts - before;
        match res {
            SatResult::Unsat(_) => {
                done[i] = true;
                e.ckt.solver_mut().add_clause(&[!viol[i]]);
            }
            SatResult::Sat(model) => {
                let mut leaves = std::collections::BTreeSet::new();
                for (j, v) in viol.iter().enumerate() {
                    if !done[j] && model.lit_value(*v) {
                        done[j] = true;
                        out.failed.push(obligations[j]);
                        if want {
                            let r = obligations[j] as usize;
                            leaves.extend(super::refine::cone_leaves(m, r, rel, &mut seen));
                            if let Rel::Eq { rep, .. } = rel[r] {
                                leaves.extend(super::refine::cone_leaves(
                                    m,
                                    rep as usize,
                                    rel,
                                    &mut seen,
                                ));
                            }
                        }
                    }
                }
                if want {
                    let mut w = e.witness(&model);
                    w.free
                        .retain(|&(key, _)| leaves.contains(&super::refine::Leaf::Free(key)));
                    w.regs
                        .retain(|&(r, _)| leaves.contains(&super::refine::Leaf::Reg(r)));
                    out.witnesses.push(w);
                }
            }
            SatResult::Exhausted => {
                done[i] = true;
                out.undecided.push(obligations[i]);
            }
        }
    }
    out.work = job.progress().done;
    Ok(out)
}

/// Runs one round on the relations `rel` and returns the obligations that did not hold and
/// those that were not decided. A round that returns none of either has proved the whole set.
/// The tasks run in waves of `WAVE_TASKS`; the counterexamples of a wave go to the refiner when
/// it is done.
fn round(
    m: &Model,
    rel: &[Rel],
    frozen: &[bool],
    budget: Budget,
    (refiner, job): (&mut Option<&mut dyn Refiner>, &Job),
    out: &mut Outcome,
) -> Result<(Vec<u32>, Vec<u32>), Diagnostic> {
    let ts = tasks(m, rel, frozen);
    out.tasks += ts.len() as u64;
    let want = refiner.is_some();
    let (mut failed, mut undecided) = (Vec::new(), Vec::new());
    for wave in ts.chunks(WAVE_TASKS) {
        let results = try_map_costed(
            wave,
            |t| t.1,
            |_, t| {
                let child = job.child(None);
                run_task(m, rel, &t.0, (budget, want), &child)
            },
        )?;
        let (mut f_wave, mut witnesses) = (Vec::new(), Vec::new());
        for r in results {
            job.charge(r.work)?;
            out.calls += r.calls;
            out.conflicts += r.conflicts;
            f_wave.extend(r.failed);
            undecided.extend(r.undecided);
            witnesses.extend(r.witnesses);
        }
        f_wave.sort_unstable();
        if let Some(rf) = refiner.as_deref_mut() {
            rf.observe(rel, &f_wave, &witnesses)?;
        }
        failed.extend(f_wave);
    }
    failed.sort_unstable();
    undecided.sort_unstable();
    Ok((failed, undecided))
}

/// The scratch of `Support::of`.
#[derive(Default)]
struct Support {
    seen_nodes: Marks,
    seen_regs: Marks,
    regs: Vec<u32>,
    extra: Vec<u32>,
    queue: Vec<u32>,
}

impl Support {
    /// The registers whose relation enters the formula of obligation `r` (the ones of `rel` that
    /// are not `skip`), sorted: those its cone reads, those the cone of its representative
    /// reads, and the representatives that the chains of all of them pass.
    fn of(&mut self, m: &Model, rel: &[Rel], skip: &[bool], r: u32) -> Vec<u32> {
        let Support {
            seen_nodes,
            seen_regs,
            regs,
            extra,
            queue,
        } = self;
        super::base::cone_regs_into(m, r as usize, seen_nodes, regs);
        if let Rel::Eq { rep, .. } = rel[r as usize] {
            super::base::cone_regs_into(m, rep as usize, seen_nodes, extra);
            regs.extend(extra.iter().copied());
        }
        regs.sort_unstable();
        regs.dedup();
        seen_regs.next();
        queue.clear();
        for &y in regs.iter() {
            seen_regs.set(y);
            queue.push(y);
        }
        while let Some(y) = queue.pop() {
            if let Rel::Eq { rep, .. } = rel[y as usize]
                && !seen_regs.is_set(rep)
            {
                seen_regs.set(rep);
                regs.push(rep);
                queue.push(rep);
            }
        }
        regs.retain(|&y| rel[y as usize] != Rel::Keep && !skip[y as usize]);
        regs.sort_unstable();
        std::mem::take(regs)
    }
}

/// For each register, the obligations whose verdict can change when the relation of that
/// register is dropped. The formula of obligation `r` is built from the relation of every
/// register that its cone reads (`cone_regs`: the data, enable and controls, and the control
/// cone of every flop with an asynchronous control that it reads), of the cone of its
/// representative, and, for a register with an equality, of the registers that its chain of
/// representatives passes. The soundness of the rounds rests on this being complete: an
/// obligation that is not asked again must have the formula it was proved with. The chain is
/// walked with a seen set, so it ends within the number of registers.
///
/// Built once per fixed point, in parallel over the tasks of `tasks` (costed by their cones),
/// from the open obligations. Memory: one `u32` per (obligation, register of its support) pair,
/// the sum of the supports of the open obligations (cva6.default, first fixed point: 24.8
/// million entries for 24681 obligations, 99 MB, the lists of the tasks held as well while the
/// map is built), held until the fixed point ends; the temporary lists of one task are bounded
/// by its obligations.
fn dependents(
    m: &Model,
    rel: &[Rel],
    skip: &[bool],
    job: &Job,
) -> Result<Vec<Vec<u32>>, Diagnostic> {
    let groups = tasks(m, rel, skip);
    let lists = try_map_costed(
        &groups,
        |t| t.1,
        |_, t| {
            job.check()?;
            let mut out: Vec<(u32, Vec<u32>)> = Vec::with_capacity(t.0.len());
            let mut scratch = Support::default();
            for &r in &t.0 {
                out.push((r, scratch.of(m, rel, skip, r)));
            }
            Ok(out)
        },
    )?;
    let mut rev: Vec<Vec<u32>> = vec![Vec::new(); rel.len()];
    for (r, regs) in lists.into_iter().flatten() {
        for y in regs {
            rev[y as usize].push(r);
        }
    }
    Ok(rev)
}

/// The greatest subset of `rel` that is closed under the step, by dropping. The relations marked
/// in `frozen` were proved by an earlier call under a subset of `rel`: they are assumed and not
/// asked again (assuming more only weakens their obligations, so they stay proved), and the
/// relations that are not frozen are proved under all of them.
///
/// A round asks only the obligations whose cone reads a register that the round before dropped
/// (`dependents`); every other one was proved with the very same formula and stays proved, so
/// the set that a round with no drop ends on is proved as a whole. A long chain of false
/// constants (the bits of a counter) is then refuted one stage a round at the cost of that
/// stage, not of the whole set. At the cap of rounds, what is dropped is the registers that
/// depend on a dropped one, through other dropped ones as far as they go; the rest was proved
/// by the round that reached the cap.
pub(super) fn fixed_point(
    m: &Model,
    mut rel: Vec<Rel>,
    frozen: &[bool],
    budget: Budget,
    ladder: &mut Ladder,
    (refiner, job): (Option<&mut dyn Refiner>, &Job),
) -> Result<(Vec<Rel>, Outcome), Diagnostic> {
    let mut refiner = refiner;
    let mut out = Outcome::default();
    let mut rev = dependents(m, &rel, frozen, job)?;
    // The obligations that are not asked in a round: frozen, or proved by an earlier one.
    let mut skip: Vec<bool> = frozen.to_vec();
    loop {
        job.check()?;
        out.rounds += 1;
        let (mut failed, mut undecided) =
            round(m, &rel, &skip, budget, (&mut refiner, job), &mut out)?;
        // What the budget left open is asked again with more, before it is dropped.
        while let Some(more) = ladder.next(undecided.len()) {
            let mut only = vec![true; rel.len()];
            for &r in &undecided {
                only[r as usize] = false;
            }
            let (f, u) = round(m, &rel, &only, more, (&mut refiner, job), &mut out)?;
            failed.extend(f);
            undecided = u;
        }
        failed.sort_unstable();
        if failed.is_empty() && undecided.is_empty() {
            return Ok((rel, out));
        }
        out.refuted += u32::try_from(failed.len()).unwrap_or(u32::MAX);
        out.undecided += u32::try_from(undecided.len()).unwrap_or(u32::MAX);
        let changes = match refiner.as_deref_mut() {
            Some(rf) => rf.cut(&rel, &failed, &undecided)?,
            None => Vec::new(),
        };
        let mut gone: Vec<u32> = Vec::new();
        for (r, why) in failed
            .iter()
            .map(|r| (r, Why::Refuted))
            .chain(undecided.iter().map(|r| (r, Why::Undecided)))
        {
            rel[*r as usize] = Rel::Keep;
            gone.push(*r);
            out.dropped.push(Dropped {
                reg: *r,
                round: out.rounds,
                why,
            });
        }
        // The relations that the classes give instead: the obligation of a new relation is in the
        // lists of the registers that it reads, itself included (`cone_regs_into`), so it is asked
        // in the next round, and again when one of them falls.
        let mut scratch = Support::default();
        for &(r, new) in &changes {
            rel[r as usize] = new;
            gone.push(r);
        }
        for &(r, new) in &changes {
            if new != Rel::Keep && !frozen[r as usize] {
                for y in scratch.of(m, &rel, frozen, r) {
                    rev[y as usize].push(r);
                }
            }
        }
        // A representative or a constant that was dropped leaves its members without a
        // reference; a member of a class whose obligations all fail is dropped by its own
        // verdict, so nothing else needs to be done here.
        if out.rounds >= MAX_ROUNDS {
            let mut queue = gone;
            while let Some(y) = queue.pop() {
                for &o in &rev[y as usize] {
                    if rel[o as usize] != Rel::Keep && !frozen[o as usize] {
                        rel[o as usize] = Rel::Keep;
                        out.capped += 1;
                        out.dropped.push(Dropped {
                            reg: o,
                            round: out.rounds,
                            why: Why::Capped,
                        });
                        queue.push(o);
                    }
                }
            }
            out.rounds += 1;
            return Ok((rel, out));
        }
        // Only the obligations that read a dropped register are asked again.
        skip.fill(true);
        for y in gone {
            for &o in &rev[y as usize] {
                if rel[o as usize] != Rel::Keep && !frozen[o as usize] {
                    skip[o as usize] = false;
                }
            }
        }
    }
}

/// What proving a set again found.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verified {
    /// Every obligation was proved.
    Proved,
    /// An obligation does not hold; the message names the first.
    Failed(String),
    /// No obligation fails but some were not decided within the budget: their registers.
    Open(Vec<u32>),
}

/// Proves a set again, with no search: every obligation is asked once, in one round. A
/// refutation is `Failed`; a call that the budget stops is `Open`, never a failure, because the
/// budget counts conflicts of one call and a second packing of the obligations can spend it
/// differently from the round that proved the set.
///
/// # Errors
/// A stopped job.
pub(super) fn verify(
    m: &Model,
    rel: &[Rel],
    budget: Budget,
    job: &Job,
) -> Result<Verified, Diagnostic> {
    let mut out = Outcome::default();
    let (failed, undecided) = round(
        m,
        rel,
        &vec![false; rel.len()],
        budget,
        (&mut None, job),
        &mut out,
    )?;
    let name = |r: u32| m.ids[m.regs[r as usize].node];
    if let Some(&r) = failed.first() {
        return Ok(Verified::Failed(format!(
            "register {} is not {} in the next state",
            name(r),
            describe(rel[r as usize])
        )));
    }
    Ok(if undecided.is_empty() {
        Verified::Proved
    } else {
        Verified::Open(undecided)
    })
}

fn describe(r: Rel) -> String {
    match r {
        Rel::Keep => "free".to_owned(),
        Rel::Const(v) => format!("the constant {}", u8::from(v)),
        Rel::Eq { rep, inv } => format!(
            "{}register {rep}",
            if inv {
                "the complement of "
            } else {
                "equal to "
            }
        ),
    }
}

#[cfg(test)]
mod tests {
    use sc_bit::{BitIr, DffSpec, Lit, SetReset};

    use sc_kernel::Job;
    use sc_sat::Budget;

    use super::{MAX_ROUNDS, Rel, TASK_COST, Why, fixed_point, ladder, tasks};
    use crate::scorr::model::Model;

    /// A flop with an asynchronous control that is a chain of `depth` gates, read by `readers`
    /// plain flops: the control is part of the cone of every reader, so the cost of the task
    /// counts its gates once and the flop that reads it, and `TASK_COST` bounds the solver.
    #[test]
    fn the_cone_of_an_asynchronous_control_is_in_the_cost_of_its_readers() {
        let depth = 50u64;
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let mut ctrl = ir.add_input(m, "i0", 0).unwrap();
        for k in 1..=depth {
            let i = ir.add_input(m, &format!("i{k}"), 0).unwrap();
            ctrl = ir.and(m, ctrl, i, None).unwrap();
        }
        let spec = |d: Lit, ctrl: Option<Lit>| DffSpec {
            clk,
            d,
            en: None,
            async_ctrl: ctrl.map(|c| (c, SetReset::Reset)),
            sync_ctrl: None,
        };
        let a = ir.dff(m, spec(clk, Some(ctrl)), "a", None).unwrap().1;
        for k in 0..3 {
            let p = ir.dff(m, spec(a, None), &format!("p{k}"), None).unwrap().1;
            ir.add_output(m, &format!("y{k}"), 0, p).unwrap();
        }
        let model = Model::new(&ir, m).unwrap();
        let rel: Vec<Rel> = (0..model.regs.len())
            .map(|r| {
                if model.regs[r].asynch.is_some() {
                    Rel::Keep
                } else {
                    Rel::Const(false)
                }
            })
            .collect();
        let frozen = vec![false; rel.len()];
        let out = tasks(&model, &rel, &frozen);
        assert_eq!(out.len(), 1, "one task");
        // The chain of the control (`depth` gates), the flop that reads it (one item, counted
        // once for the three readers) and one for each of the three obligations.
        assert_eq!(out[0].1, depth + 1 + 3);
        assert!(out[0].1 < TASK_COST);
    }

    /// A chain of false constants longer than the cap, `c0 <= x`, `c(k) <= c(k-1)`, next to a
    /// register that is a constant for real (`z <= z & x`): one stage falls a round, the cap
    /// drops the stages that are left (they read a dropped one) and keeps `z`, which no dropped
    /// register reaches.
    #[test]
    fn the_cap_of_rounds_drops_what_depends_on_a_dropped_register_and_keeps_the_rest() {
        let n = MAX_ROUNDS as usize + 10;
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let x = ir.add_input(m, "x", 0).unwrap();
        let spec = |d: Lit| DffSpec {
            clk,
            d,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        // `z` loads the constant 0: a constant for real, that reads no other register.
        let z = ir.dff(m, spec(Lit::FALSE), "z", None).unwrap().1;
        ir.add_output(m, "yz", 0, z).unwrap();
        let mut prev = x;
        for k in 0..n {
            let q = ir.dff(m, spec(prev), &format!("c{k}"), None).unwrap().1;
            ir.add_output(m, &format!("y{k}"), 0, q).unwrap();
            prev = q;
        }
        let model = Model::new(&ir, m).unwrap();
        // `z` is register 0 (made first), the chain is registers 1...
        let rel: Vec<Rel> = vec![Rel::Const(false); model.regs.len()];
        let frozen = vec![false; rel.len()];
        let (out, o) = fixed_point(
            &model,
            rel,
            &frozen,
            Budget::conflicts(1000),
            &mut ladder(Budget::conflicts(1000), 0),
            (None, &Job::default()),
        )
        .unwrap();
        assert!(
            o.dropped.iter().any(|d| d.why == Why::Capped),
            "the cap was reached"
        );
        assert!(o.rounds > MAX_ROUNDS);
        // Every chain register is dropped (refuted or capped); the cap did not keep a false one.
        for (r, x) in out.iter().enumerate().skip(1) {
            assert_eq!(*x, Rel::Keep, "register {r}");
        }
        assert_eq!(out[0], Rel::Const(false), "the true constant is kept");
    }

    fn plain(clk: Lit, d: Lit) -> DffSpec {
        DffSpec {
            clk,
            d,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        }
    }

    /// `y <= x` is a false constant that the first round drops. `a <= y` is the representative,
    /// `b <= 0` is `Eq` to it: the obligation of `b` holds only while `y` is assumed 0, and `y`
    /// is read by the cone of the representative alone, so it is asked again in the second
    /// round only if `dependents` follows the representative.
    #[test]
    fn an_equality_is_asked_again_when_only_the_cone_of_its_representative_reads_a_dropped_register()
     {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let x = ir.add_input(m, "x", 0).unwrap();
        let y = ir.dff(m, plain(clk, x), "y", None).unwrap().1;
        let a = ir.dff(m, plain(clk, y), "a", None).unwrap().1;
        let b = ir.dff(m, plain(clk, Lit::FALSE), "b", None).unwrap().1;
        ir.add_output(m, "ya", 0, a).unwrap();
        ir.add_output(m, "yb", 0, b).unwrap();
        let model = Model::new(&ir, m).unwrap();
        let rel = vec![Rel::Const(false), Rel::Keep, Rel::Eq { rep: 1, inv: false }];
        let frozen = vec![false; 3];
        let (out, _) = fixed_point(
            &model,
            rel,
            &frozen,
            Budget::conflicts(1000),
            &mut ladder(Budget::conflicts(1000), 0),
            (None, &Job::default()),
        )
        .unwrap();
        assert_eq!(
            out,
            vec![Rel::Keep; 3],
            "b is not equal to a once y is free"
        );
    }

    /// `y <= x` is dropped in the first round. `h` (frozen, so never asked) is set by `y` and
    /// loads 0; `o <= h` is constant 0 only while `y` is assumed 0. `o` reads `y` only through
    /// the cone of the asynchronous control of `h`.
    #[test]
    fn an_obligation_that_reads_a_dropped_register_through_an_asynchronous_control_is_asked_again()
    {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let x = ir.add_input(m, "x", 0).unwrap();
        let y = ir.dff(m, plain(clk, x), "y", None).unwrap().1;
        let h = ir
            .dff(
                m,
                DffSpec {
                    async_ctrl: Some((y, SetReset::Set)),
                    ..plain(clk, Lit::FALSE)
                },
                "h",
                None,
            )
            .unwrap()
            .1;
        let o = ir.dff(m, plain(clk, h), "o", None).unwrap().1;
        ir.add_output(m, "yo", 0, o).unwrap();
        let model = Model::new(&ir, m).unwrap();
        let rel = vec![Rel::Const(false); 3];
        let frozen = vec![false, true, false];
        let (out, _) = fixed_point(
            &model,
            rel,
            &frozen,
            Budget::conflicts(1000),
            &mut ladder(Budget::conflicts(1000), 0),
            (None, &Job::default()),
        )
        .unwrap();
        assert_eq!(out[0], Rel::Keep);
        assert_eq!(out[2], Rel::Keep, "o reads y through the control of h");
    }

    #[test]
    fn tasks_packs_shared_oversized_cones_into_one_task() {
        let depth = TASK_COST + 5;
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let mut cur = ir.add_input(m, "x", 0).unwrap();
        for k in 0..depth {
            let y = ir.add_input(m, &format!("i{k}"), 0).unwrap();
            cur = ir.and(m, cur, y, None).unwrap();
        }
        for r in 0..4 {
            let q = ir
                .dff(m, plain(clk, cur), &format!("q{r}"), None)
                .unwrap()
                .1;
            ir.add_output(m, &format!("o{r}"), 0, q).unwrap();
        }
        let model = Model::new(&ir, m).unwrap();
        let rel = vec![Rel::Const(false); model.regs.len()];
        let frozen = vec![false; rel.len()];
        let out = tasks(&model, &rel, &frozen);
        assert_eq!(
            out.len(),
            1,
            "shared oversized cone must pack into one task"
        );
        assert_eq!(out[0].0.len(), 4);
    }

    /// Two registers that load one parity of 14 inputs summed in a chain and in a tree: equal,
    /// and a question for a solver that needs search.
    fn parity_pair() -> (BitIr, Model) {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let xs: Vec<Lit> = (0..14)
            .map(|i| ir.add_input(m, &format!("x{i}"), 0).unwrap())
            .collect();
        let mut chain = xs[0];
        for &x in &xs[1..] {
            chain = ir.xor(m, chain, x, None).unwrap();
        }
        let mut level = xs.clone();
        while level.len() > 1 {
            level = level
                .chunks(2)
                .map(|c| match c {
                    [a, b] => ir.xor(m, *a, *b, None).unwrap(),
                    _ => c[0],
                })
                .collect();
        }
        let a = ir.dff(m, plain(clk, chain), "a", None).unwrap().1;
        let b = ir.dff(m, plain(clk, level[0]), "b", None).unwrap().1;
        ir.add_output(m, "ya", 0, a).unwrap();
        ir.add_output(m, "yb", 0, b).unwrap();
        let model = Model::new(&ir, m).unwrap();
        (ir, model)
    }

    /// An obligation that the budget leaves open is asked again with the budget doubled, within
    /// the allowance; with no allowance it is dropped as before.
    #[test]
    fn an_open_obligation_is_asked_again_with_more_budget_within_the_allowance() {
        let (_ir, model) = parity_pair();
        let rel = vec![Rel::Keep, Rel::Eq { rep: 0, inv: false }];
        let frozen = vec![false; 2];
        let run = |allowance| {
            fixed_point(
                &model,
                rel.clone(),
                &frozen,
                Budget::conflicts(8),
                &mut ladder(Budget::conflicts(8), allowance),
                (None, &Job::default()),
            )
            .unwrap()
        };
        let (out, o) = run(0);
        assert_eq!(out[1], Rel::Keep, "no allowance: dropped");
        assert_eq!(o.undecided, 1);
        let (out, o) = run(1_000_000);
        assert_eq!(out[1], rel[1], "escalated: proved");
        assert_eq!(o.undecided, 0);
        // An allowance that cannot pay the first round (2 x 8 conflicts) changes nothing.
        let (out, _) = run(15);
        assert_eq!(out[1], Rel::Keep);
    }
}
