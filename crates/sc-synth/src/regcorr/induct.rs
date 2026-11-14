//! The induction of the register correspondence.
//!
//! The relations are the candidates of the simulation: a register is a constant, or equal to or
//! the complement of the representative of its class. A set of relations is proved when, in the
//! next state, every relation holds under the assumption that all of them hold in the current
//! state [@vaneijk00, Definition 2, second condition; @mishchenko08, Fig. 3.2, with k = 1]. Each
//! obligation is one SAT query on the combinational cone of the next-state functions with the
//! registers replaced by their representative or constant, the speculative reduction of
//! [@mishchenko08, section 3.2]: the assumption is the substitution, so the clauses of the
//! assumptions are never added.
//!
//! There is no base case. A register without a reset starts at any value and a register with
//! a reset is compared from the end of the reset phase on, so a state in which the relations
//! hold is a start of the design (design page "Semantics", rules "Free start" and "Paired
//! start": the implementation is checked against every one of its starts, so removing starts of
//! the design only removes obligations). A relation set that is closed under the step therefore
//! describes a subset of the starts of the input, and the result refines the input.
//!
//! The fixed point drops every refuted or undecided obligation and runs again, until a round
//! drops nothing [@vaneijk00, section IV: greatest fixed point; @mishchenko08, Fig. 3.2]. A
//! round whose obligations are all proved is proved against the very set it was run on, so the
//! set that is applied is always one that a round proved as a whole.
//!
//! Partitions [@mishchenko08, section 3.3]: the obligations are cut into tasks by the cost of
//! their cones (the cone size, a count that a table gives without a walk per obligation) and
//! every task assumes all relations (they are substituted in its cones) and proves its own
//! obligations, so the tasks are independent and run in parallel, one solver and one child job
//! each. A counterexample drops every obligation of its task that it violates [@mishchenko08,
//! section 3.2: counter-examples refine the classes].
//!
//! Bounds: a task holds one solver over the cones of at most `TASK_COST` gates (a cone is
//! counted without sharing, so this over-counts) plus the cone of one obligation, and at most
//! `threads` tasks run at once, so peak memory is `threads * (TASK_COST + largest cone)`. The
//! serial parts are the cost table (one pass over the gates), the cutting into tasks (one pass
//! over the obligations) and the merge of the verdicts (one pass over the obligations).

use std::collections::HashMap;

use sc_api::diag::Diagnostic;
use sc_kernel::{Job, try_map_costed};
use sc_sat::{BatSolver, Budget, Lit as SLit, SatResult, SatSolver};

use super::model::{Kind, Ll, Model};

/// The cost of the cones in one task, in gates counted without sharing.
pub(super) const TASK_COST: u64 = 40_000;
/// The most obligations of one task.
pub(super) const TASK_OBLIGATIONS: usize = 4_096;
/// The cap of the cone size of one node in the cost table.
const CAP: u64 = 1 << 20;
/// The most rounds of the fixed point. A round that reaches the cap with drops left drops
/// everything that is still open, which is sound and loses what the next rounds would keep.
pub(super) const MAX_ROUNDS: u32 = 64;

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
}

/// The verdict of one task.
struct TaskOut {
    failed: Vec<u32>,
    undecided: Vec<u32>,
    calls: u64,
    conflicts: u64,
    work: u64,
}

/// The cone size of every node, capped, over the gates in order.
pub(super) fn sizes(m: &Model) -> Vec<u32> {
    let mut s = vec![0u32; m.kind.len()];
    for &g in &m.order {
        let g = g as usize;
        let [a, b] = m.fan[g];
        let t = 1 + u64::from(s[a.node()]) + u64::from(s[b.node()]);
        s[g] = u32::try_from(t.min(CAP)).unwrap_or(u32::MAX);
    }
    s
}

fn cost_of(m: &Model, size: &[u32], r: usize) -> u64 {
    let g = &m.regs[r];
    let mut c = 1 + u64::from(size[g.d.node()]);
    for l in
        g.en.into_iter()
            .chain(g.sync.map(|x| x.0))
            .chain(g.asynch.map(|x| x.0))
    {
        c += u64::from(size[l.node()]);
    }
    c
}

/// The obligations cut into tasks by cost, in register order.
fn tasks(m: &Model, size: &[u32], rel: &[Rel]) -> Vec<(Vec<u32>, u64)> {
    let mut out: Vec<(Vec<u32>, u64)> = Vec::new();
    let mut cur: (Vec<u32>, u64) = (Vec::new(), 0);
    for (r, x) in rel.iter().enumerate() {
        if *x == Rel::Keep {
            continue;
        }
        let mut c = cost_of(m, size, r);
        if let Rel::Eq { rep, .. } = *x {
            c += cost_of(m, size, rep as usize);
        }
        if !cur.0.is_empty() && (cur.1 + c > TASK_COST || cur.0.len() >= TASK_OBLIGATIONS) {
            out.push(std::mem::take(&mut cur));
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
struct Enc<'a> {
    m: &'a Model,
    rel: &'a [Rel],
    s: BatSolver,
    tru: SLit,
    map: HashMap<u32, SLit>,
    ns: HashMap<u32, SLit>,
}

impl<'a> Enc<'a> {
    fn new(m: &'a Model, rel: &'a [Rel]) -> Enc<'a> {
        let mut s = BatSolver::new();
        let v = s.new_var();
        let tru = SLit::pos(v);
        s.add_clause(&[tru]);
        Enc {
            m,
            rel,
            s,
            tru,
            map: HashMap::new(),
            ns: HashMap::new(),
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

    /// The solver literal of a node whose gates are already encoded (leaves are made here).
    fn leaf(&mut self, k: usize) -> SLit {
        if let Some(&l) = self.map.get(&(k as u32)) {
            return l;
        }
        let l = match self.m.kind[k] {
            Kind::Const => !self.tru,
            Kind::Reg => match self.rel[self.m.reg_of[k] as usize] {
                Rel::Keep => self.fresh(),
                Rel::Const(v) => {
                    if v {
                        self.tru
                    } else {
                        !self.tru
                    }
                }
                Rel::Eq { rep, inv } => {
                    let l = self.leaf(self.m.regs[rep as usize].node);
                    if inv { !l } else { l }
                }
            },
            _ => self.fresh(),
        };
        self.map.insert(k as u32, l);
        l
    }

    /// Encodes the cones of `roots`: the gates below them in order, then the leaves they
    /// read, with an explicit stack.
    fn cone(&mut self, roots: &[Ll]) {
        let mut stack: Vec<usize> = Vec::new();
        let mut gates: Vec<usize> = Vec::new();
        let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for r in roots {
            stack.push(r.node());
        }
        while let Some(k) = stack.pop() {
            if self.map.contains_key(&(k as u32)) || !seen.insert(k) {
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
            let (x, y) = (self.lit(a), self.lit(b));
            let v = if self.m.kind[g] == Kind::And {
                self.and(x, y)
            } else {
                self.xor(x, y)
            };
            self.map.insert(g as u32, v);
        }
    }

    fn lit(&mut self, l: Ll) -> SLit {
        let v = self.leaf(l.node());
        if l.neg() { !v } else { v }
    }

    /// The next-state literal of register `r`: asynchronous control over synchronous control
    /// over enable over data, as the simulation computes it.
    fn next(&mut self, r: usize) -> SLit {
        if let Some(&l) = self.ns.get(&(r as u32)) {
            return l;
        }
        let g = self.m.regs[r].clone();
        let mut roots = vec![g.d];
        roots.extend(g.en);
        roots.extend(g.sync.map(|c| c.0));
        roots.extend(g.asynch.map(|c| c.0));
        self.cone(&roots);
        let q = self.leaf(g.node);
        let d = self.lit(g.d);
        let mut n = match g.en {
            Some(e) => {
                let e = self.lit(e);
                self.mux(e, d, q)
            }
            None => d,
        };
        for c in [g.sync, g.asynch].into_iter().flatten() {
            let a = self.lit(c.0);
            let val = if c.1 { self.tru } else { !self.tru };
            n = self.mux(a, val, n);
        }
        self.ns.insert(r as u32, n);
        n
    }

    /// The literal that is 1 when obligation `r` is violated in the next state.
    fn violation(&mut self, r: usize) -> SLit {
        let n = self.next(r);
        match self.rel[r] {
            Rel::Keep => !self.tru,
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
                self.xor(n, t)
            }
        }
    }
}

fn run_task(
    m: &Model,
    rel: &[Rel],
    obligations: &[u32],
    budget: Budget,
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
    };
    let mut done = vec![false; obligations.len()];
    for i in 0..obligations.len() {
        if done[i] {
            continue;
        }
        let before = e.s.stats().conflicts;
        let res = e.s.solve(&[viol[i]], budget, job)?;
        out.calls += 1;
        out.conflicts += e.s.stats().conflicts - before;
        match res {
            SatResult::Unsat(_) => {
                done[i] = true;
                e.s.add_clause(&[!viol[i]]);
            }
            SatResult::Sat(model) => {
                for (j, v) in viol.iter().enumerate() {
                    if !done[j] && model.lit_value(*v) {
                        done[j] = true;
                        out.failed.push(obligations[j]);
                    }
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
fn round(
    m: &Model,
    size: &[u32],
    rel: &[Rel],
    budget: Budget,
    job: &Job,
    out: &mut Outcome,
) -> Result<(Vec<u32>, Vec<u32>), Diagnostic> {
    let ts = tasks(m, size, rel);
    out.tasks += ts.len() as u64;
    let results = try_map_costed(
        &ts,
        |t| t.1,
        |_, t| {
            let child = job.child(None);
            run_task(m, rel, &t.0, budget, &child)
        },
    )?;
    let (mut failed, mut undecided) = (Vec::new(), Vec::new());
    for r in results {
        job.charge(r.work)?;
        out.calls += r.calls;
        out.conflicts += r.conflicts;
        failed.extend(r.failed);
        undecided.extend(r.undecided);
    }
    failed.sort_unstable();
    undecided.sort_unstable();
    Ok((failed, undecided))
}

/// The greatest subset of `rel` that is closed under the step, by dropping.
pub(super) fn fixed_point(
    m: &Model,
    mut rel: Vec<Rel>,
    budget: Budget,
    job: &Job,
) -> Result<(Vec<Rel>, Outcome), Diagnostic> {
    let size = sizes(m);
    let mut out = Outcome::default();
    loop {
        job.check()?;
        out.rounds += 1;
        let (failed, undecided) = round(m, &size, &rel, budget, job, &mut out)?;
        if failed.is_empty() && undecided.is_empty() {
            return Ok((rel, out));
        }
        out.refuted += u32::try_from(failed.len()).unwrap_or(u32::MAX);
        out.undecided += u32::try_from(undecided.len()).unwrap_or(u32::MAX);
        for r in failed.iter().chain(&undecided) {
            rel[*r as usize] = Rel::Keep;
        }
        // A representative or a constant that was dropped leaves its members without a
        // reference; a member of a class whose obligations all fail is dropped by its own
        // verdict, so nothing else needs to be done here.
        if out.rounds >= MAX_ROUNDS {
            for x in &mut rel {
                if *x != Rel::Keep {
                    out.capped += 1;
                    *x = Rel::Keep;
                }
            }
            out.rounds += 1;
            return Ok((rel, out));
        }
    }
}

/// Proves a set again, with no search: every obligation must hold in one round.
///
/// # Errors
/// The message of the first obligation that is not proved.
pub(super) fn verify(
    m: &Model,
    rel: &[Rel],
    budget: Budget,
    job: &Job,
) -> Result<Result<(), String>, Diagnostic> {
    let size = sizes(m);
    let mut out = Outcome::default();
    let (failed, undecided) = round(m, &size, rel, budget, job, &mut out)?;
    if let Some(&r) = failed.first() {
        return Ok(Err(format!(
            "register {} is not {} in the next state",
            m.ids[m.regs[r as usize].node],
            describe(rel[r as usize])
        )));
    }
    if let Some(&r) = undecided.first() {
        return Ok(Err(format!(
            "register {} is not decided again within the budget",
            m.ids[m.regs[r as usize].node]
        )));
    }
    Ok(Ok(()))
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
