//! The base of the induction of the register correspondence, at the reference point.
//!
//! The relations hold from the end of the reset phase on: step `N = equiv.reset_steps`, the
//! state after `N` steps from any start, with the listed resets at their active level in those
//! steps and every other input free (design page "Semantics": free start, reset phase, paired
//! start). The step of the induction (`induct.rs`) shows that a set of relations that holds in
//! a state also holds in the next one; this base shows that the set holds at the reference
//! point, whatever the start was. Together they give the relations in every state from step `N`
//! on. The papers check the first frames from a designated initial state [@mishchenko08,
//! Figure 3.2]; our designs have none, and the reset phase plays its role. The base is one
//! frame (k = 1) at the reference point, reached by `N` steps.
//!
//! One query per relation: the cones of the registers behind the relation are unrolled `N`
//! steps from free register variables (a register of the first step that nothing in the cone
//! reads is not made), the listed resets are constants in every step, other inputs are fresh
//! in every step, and the relation is violated at step `N`. A relation that is not violated in
//! any run is proved. With `N = 0` the state is the free start itself, so every relation fails.
//!
//! Parallel: the relations are cut into tasks by the cost of their cones as in `induct.rs`
//! (`induct::tasks`), one solver and one child job each. Memory: threads times one task, whose
//! size is `N` times the cones of its relations.

use std::collections::{HashMap, HashSet};

use sc_api::diag::Diagnostic;
use sc_kernel::{Job, try_map_costed};
use sc_sat::{BatSolver, Budget, Lit as SLit, SatResult, SatSolver};

use super::induct::{Rel, roots_of, tasks};
use super::model::{Kind, Ll, Model};

/// The base of one module: the steps and the input nodes (local numbers) that are constants in
/// the reset phase.
#[derive(Clone, Debug, Default)]
pub(super) struct BaseCtx {
    /// The steps of the reset phase.
    pub steps: u32,
    /// The local input nodes with the value they have while their reset is active.
    pub forced: Vec<(u32, bool)>,
    /// Relations of earlier runs of the pass, taken as true in every step of the unrolling: a
    /// run proves its relations on the circuit that the runs before it left, so the check
    /// asks the base of a run the same way. Indexed by register, `Keep` for none; empty for
    /// none at all. A relation here names a root that has no relation of its own.
    pub sub: Vec<Rel>,
}

impl BaseCtx {
    /// The context of module `m` of `ir` under `spec`: the input nodes that follow a listed
    /// reset port get the value that the port's active level gives them (a fact of
    /// `Facts::compute`).
    pub(super) fn new(
        spec: &crate::hold::HoldInputs,
        facts: &crate::hold::facts::Facts,
        ir: &sc_bit::BitIr,
        m: sc_bit::BModuleId,
        model: &Model,
    ) -> BaseCtx {
        let mut forced = Vec::new();
        for (k, kind) in model.kind.iter().enumerate() {
            if *kind != Kind::Free || ir.node_kind(model.ids[k]) != sc_bit::NodeKind::Input {
                continue;
            }
            let f = facts.of_lit(ir, m, sc_bit::Lit::new(model.ids[k], false));
            if let Some(r) = f.reset {
                // The node is 1 at the active level unless the fact is inverted.
                forced.push((u32::try_from(k).unwrap_or(u32::MAX), !r.inverted));
            }
        }
        BaseCtx {
            steps: spec.reset_steps,
            forced,
            sub: Vec::new(),
        }
    }
}

/// The registers (indices) of the relations whose base fails, and those that were not decided.
pub(super) type Verdicts = (Vec<u32>, Vec<u32>);

impl BaseCtx {
    /// The register whose value stands for register `r` (with the complement), or the
    /// constant: `r` itself without a relation of an earlier run.
    fn canon(&self, r: u32) -> (Option<u32>, bool, bool) {
        match self.sub.get(r as usize).copied().unwrap_or(Rel::Keep) {
            Rel::Keep => (Some(r), false, false),
            Rel::Const(v) => (None, v, false),
            Rel::Eq { rep, inv } => (Some(rep), false, inv),
        }
    }
}

/// The registers that a step of the next-state function of `r` reads, `r` included (the hold of
/// the enable reads the register itself).
fn cone_regs(m: &Model, r: usize) -> Vec<u32> {
    let mut seen: HashSet<usize> = HashSet::new();
    let mut stack: Vec<usize> = roots_of(m, r).collect();
    let mut out = vec![u32::try_from(r).unwrap_or(u32::MAX)];
    while let Some(k) = stack.pop() {
        if !seen.insert(k) {
            continue;
        }
        match m.kind[k] {
            Kind::And | Kind::Xor => {
                let [a, b] = m.fan[k];
                stack.push(a.node());
                stack.push(b.node());
            }
            Kind::Reg => out.push(m.reg_of[k]),
            _ => {}
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The encoder of one task: `steps` frames of the next-state functions from a free state.
struct Unroll<'a> {
    m: &'a Model,
    s: BatSolver,
    tru: SLit,
    forced: HashMap<u32, bool>,
    ctx: &'a BaseCtx,
    /// The literal of every gate and free source of each frame, made on demand.
    vals: Vec<HashMap<u32, SLit>>,
    /// The literal of each needed register at each step.
    regs: Vec<HashMap<u32, SLit>>,
}

impl<'a> Unroll<'a> {
    fn new(m: &'a Model, ctx: &'a BaseCtx) -> Unroll<'a> {
        let mut s = BatSolver::new();
        let v = s.new_var();
        let tru = SLit::pos(v);
        s.add_clause(&[tru]);
        let frames = ctx.steps as usize + 1;
        Unroll {
            m,
            s,
            tru,
            forced: ctx.forced.iter().copied().collect(),
            ctx,
            vals: vec![HashMap::new(); frames],
            regs: vec![HashMap::new(); frames],
        }
    }

    fn fresh(&mut self) -> SLit {
        SLit::pos(self.s.new_var())
    }

    fn and(&mut self, a: SLit, b: SLit) -> SLit {
        let v = self.fresh();
        self.s.add_clause(&[!v, a]);
        self.s.add_clause(&[!v, b]);
        self.s.add_clause(&[v, !a, !b]);
        v
    }

    fn xor(&mut self, a: SLit, b: SLit) -> SLit {
        let v = self.fresh();
        self.s.add_clause(&[!v, a, b]);
        self.s.add_clause(&[!v, !a, !b]);
        self.s.add_clause(&[v, !a, b]);
        self.s.add_clause(&[v, a, !b]);
        v
    }

    fn mux(&mut self, s: SLit, a: SLit, b: SLit) -> SLit {
        let v = self.fresh();
        self.s.add_clause(&[!s, !a, v]);
        self.s.add_clause(&[!s, a, !v]);
        self.s.add_clause(&[s, !b, v]);
        self.s.add_clause(&[s, b, !v]);
        v
    }

    /// The literal of a leaf (not a gate) at step `t`.
    fn leaf(&mut self, t: usize, k: usize) -> SLit {
        if let Some(&l) = self.vals[t].get(&(k as u32)) {
            return l;
        }
        let l = match self.m.kind[k] {
            Kind::Const => !self.tru,
            Kind::Reg => self.reg_lit(t, self.m.reg_of[k]),
            _ => match self.forced.get(&(k as u32)) {
                Some(true) => self.tru,
                Some(false) => !self.tru,
                None => self.fresh(),
            },
        };
        self.vals[t].insert(k as u32, l);
        l
    }

    /// The literal of register `r` at step `t`, through the relations of earlier runs.
    fn reg_lit(&mut self, t: usize, r: u32) -> SLit {
        let (root, v, inv) = self.ctx.canon(r);
        match root {
            None => {
                if v {
                    self.tru
                } else {
                    !self.tru
                }
            }
            Some(q) => {
                let l = match self.regs[t].get(&q) {
                    Some(&l) => l,
                    // Not needed by construction; a free value is the safe side.
                    None => self.fresh(),
                };
                if inv { !l } else { l }
            }
        }
    }

    fn lit(&mut self, t: usize, l: Ll) -> SLit {
        let v = self.node(t, l.node());
        if l.neg() { !v } else { v }
    }

    fn node(&mut self, t: usize, k: usize) -> SLit {
        if let Some(&l) = self.vals[t].get(&(k as u32)) {
            return l;
        }
        self.leaf(t, k)
    }

    /// Encodes the gates below `roots` at step `t`, with an explicit stack.
    fn cone(&mut self, t: usize, roots: &[Ll]) {
        let mut stack: Vec<usize> = roots.iter().map(|r| r.node()).collect();
        let mut gates: Vec<usize> = Vec::new();
        let mut seen: HashSet<usize> = HashSet::new();
        while let Some(k) = stack.pop() {
            if self.vals[t].contains_key(&(k as u32)) || !seen.insert(k) {
                continue;
            }
            if matches!(self.m.kind[k], Kind::And | Kind::Xor) {
                gates.push(k);
                let [a, b] = self.m.fan[k];
                stack.push(a.node());
                stack.push(b.node());
            }
        }
        gates.sort_by_key(|&g| self.m.pos[g]);
        for g in gates {
            let [a, b] = self.m.fan[g];
            let (x, y) = (self.lit(t, a), self.lit(t, b));
            let v = if self.m.kind[g] == Kind::And {
                self.and(x, y)
            } else {
                self.xor(x, y)
            };
            self.vals[t].insert(g as u32, v);
        }
    }

    /// The value of register `r` at step `t + 1` from the frame `t`: asynchronous control over
    /// synchronous control over enable over data, as the induction computes it.
    fn next(&mut self, t: usize, r: usize) -> SLit {
        let g = self.m.regs[r].clone();
        let mut roots = vec![g.d];
        roots.extend(g.en);
        roots.extend(g.sync.map(|c| c.0));
        roots.extend(g.asynch.map(|c| c.0));
        self.cone(t, &roots);
        let q = self.leaf(t, g.node);
        let d = self.lit(t, g.d);
        let mut n = match g.en {
            Some(e) => {
                let e = self.lit(t, e);
                self.mux(e, d, q)
            }
            None => d,
        };
        for c in [g.sync, g.asynch].into_iter().flatten() {
            let a = self.lit(t, c.0);
            let val = if c.1 { self.tru } else { !self.tru };
            n = self.mux(a, val, n);
        }
        n
    }
}

/// The relations of `obligations` at step `ctx.steps`: for each, whether it is violated in some
/// run, by one SAT call.
fn run_task(
    m: &Model,
    rel: &[Rel],
    obligations: &[u32],
    ctx: &BaseCtx,
    budget: Budget,
    job: &Job,
) -> Result<(Verdicts, u64), Diagnostic> {
    let n = ctx.steps as usize;
    // The registers needed at each step, from the last back.
    let mut need: Vec<Vec<u32>> = vec![Vec::new(); n + 1];
    for &r in obligations {
        need[n].extend(ctx.canon(r).0);
        if let Rel::Eq { rep, .. } = rel[r as usize] {
            need[n].extend(ctx.canon(rep).0);
        }
    }
    need[n].sort_unstable();
    need[n].dedup();
    let mut cones: HashMap<u32, Vec<u32>> = HashMap::new();
    for t in (1..=n).rev() {
        let mut prev: Vec<u32> = Vec::new();
        for &r in &need[t] {
            let c = cones
                .entry(r)
                .or_insert_with(|| cone_regs(m, r as usize))
                .clone();
            prev.extend(c.into_iter().filter_map(|q| ctx.canon(q).0));
        }
        prev.sort_unstable();
        prev.dedup();
        need[t - 1] = prev;
    }
    let mut u = Unroll::new(m, ctx);
    for &r in &need[0] {
        let l = u.fresh();
        u.regs[0].insert(r, l);
    }
    for t in 0..n {
        for &r in &need[t + 1].clone() {
            let l = u.next(t, r as usize);
            u.regs[t + 1].insert(r, l);
        }
    }
    let mut viol: Vec<SLit> = Vec::with_capacity(obligations.len());
    for &r in obligations {
        let x = u.reg_lit(n, r);
        let v = match rel[r as usize] {
            Rel::Keep => !u.tru,
            Rel::Const(v) => {
                if v {
                    !x
                } else {
                    x
                }
            }
            Rel::Eq { rep, inv } => {
                let y = u.reg_lit(n, rep);
                let y = if inv { !y } else { y };
                u.xor(x, y)
            }
        };
        viol.push(v);
    }
    let mut failed = Vec::new();
    let mut undecided = Vec::new();
    let mut done = vec![false; obligations.len()];
    for i in 0..obligations.len() {
        if done[i] {
            continue;
        }
        match u.s.solve(&[viol[i]], budget, job)? {
            SatResult::Unsat(_) => {
                done[i] = true;
                u.s.add_clause(&[!viol[i]]);
            }
            SatResult::Sat(model) => {
                for (j, v) in viol.iter().enumerate() {
                    if !done[j] && model.lit_value(*v) {
                        done[j] = true;
                        failed.push(obligations[j]);
                    }
                }
            }
            SatResult::Exhausted => {
                done[i] = true;
                undecided.push(obligations[i]);
            }
        }
    }
    Ok(((failed, undecided), job.progress().done))
}

/// The relations of `rel` (those not `Keep` and not `frozen`) whose base fails, and those that
/// are not decided within `budget`, both sorted.
///
/// # Errors
/// The errors of the job.
pub(super) fn failing(
    m: &Model,
    rel: &[Rel],
    frozen: &[bool],
    ctx: &BaseCtx,
    budget: Budget,
    job: &Job,
) -> Result<Verdicts, Diagnostic> {
    let ts = tasks(m, rel, frozen);
    let results = try_map_costed(
        &ts,
        |t| t.1,
        |_, t| {
            let child = job.child(None);
            run_task(m, rel, &t.0, ctx, budget, &child)
        },
    )?;
    let (mut failed, mut undecided) = (Vec::new(), Vec::new());
    for ((f, u), work) in results {
        job.charge(work)?;
        failed.extend(f);
        undecided.extend(u);
    }
    failed.sort_unstable();
    undecided.sort_unstable();
    Ok((failed, undecided))
}
