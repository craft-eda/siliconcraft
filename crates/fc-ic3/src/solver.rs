//! One solver of the engine: the transition relation, the lemmas of one frame, and the queries
//! of IC3. The interface is `TsSolver`, which is `TranSysSolver` of rIC3
//! (`src/gipsat/ts.rs`, BSD-3-Clause, see `LICENSE-RIC3`): relative induction, the core, the
//! temporary clause, the domain, and the partial model with `flip_to_none`. Two solvers have
//! it:
//!
//! - `gipsat::TranSysSolver`: GipSAT, the solver of rIC3, as it is;
//! - `FrameSolver`: an adapter on `sc_sat::SatSolver`, which has no temporary clause, domain
//!   or partial model of its own, so the adapter makes them. What IC3 takes from it:
//!
//! - the temporary clause of a relative induction query (`constraint` of `gipsat`): a clause
//!   with a fresh activation literal, which is assumed for the call and made false after it. A
//!   solver is built again after `Limits::renew_after` of them (the clauses cannot be removed);
//! - the domain of each query: the search decides on the cone of the query and of the lemmas only
//!   (`domain.rs`, which says why the answer is right);
//! - the unsatisfiable core of the assumptions (`inductive_core`);
//! - the model of the last satisfiable call.
//!
//! The solver has a variable for each node that a query has read (`dense.rs`), not for each node
//! of the system: a solver of a frame of a large system holds the cones that its queries
//! used. Everything in this file speaks of nodes; `Dense` is the one place that knows the
//! numbers of the solver.
//!
//! The model of a call is partial: a variable outside the domain of the call (`reads`) has no
//! value that means anything, and `Model` gives false for it. The engine reads a model for
//! the variables of the query, and through the lift for the cone of the query.
//!
//! `flip_to_none` frees no variable here: the model is a copy. (`ModelSource::flips` tells the
//! engine, which then reads the whole model as before.)
//!
//! The clauses of a gate are loaded when a query first reads the gate, with the gates below it
//! (`Gates::load_cone`): the cones of the assumptions of the call, of the temporary clauses, of the
//! lemmas that are over gates, of the assumptions of the system and of the initial literals. This
//! is what the solvers of PDR do in ABC (`Pdr_ObjSatVar` in `src/proof/pdr/pdrCnf.c`: a node gets
//! its variable and its clauses when a query first names it, and a solver that is recycled
//! starts empty again) [@pdr-fmcad11]. A gate that no query has read has no clause and no
//! variable; a model gives the right value to every variable of the domain of the call, whose
//! gates are loaded first.

use std::cell::Cell;
use std::rc::Rc;

use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{Budget, Lit, SatResult, SatSolver, Var};

use crate::config::{Config, Fault, Limits, SolverKind};
use crate::ctx::Ctx;
use crate::dense::{Dense, Faults, NodeValues};
use crate::domain::{Domain, Gates};
use crate::gipsat::{self, DagCnfSolver};
use crate::litvec::dedup_in_order;

/// Why a run stops before it knows.
#[derive(Debug)]
pub(crate) enum Stop {
    /// A limit of `Limits` is used.
    Limit,
    /// The job is cancelled or over its budget.
    Job(Box<Diagnostic>),
    /// The factory gave a solver that cannot be used for a run of its own.
    Solver,
}

pub(crate) type R<T> = Result<T, Stop>;

#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch for each planted mistake that the solvers read"
)]
/// What the solvers of one run share: the factory, the limits and the counters.
pub(crate) struct Shared<S> {
    make: Rc<dyn Fn() -> S>,
    /// A solver with one variable and no use. When a later solver of the factory is the same
    /// object, its reset takes the variable away.
    probe: S,
    pub(crate) job: Job,
    pub(crate) limits: Limits,
    /// Which solver the frames have.
    kind: SolverKind,
    recheck_unsat: bool,
    /// The planted mistake `Fault::ExhaustedIsUnsat`.
    exhausted_is_unsat: bool,
    /// The planted mistake `Fault::DomainMissesRegisters`.
    domain_misses_registers: bool,
    /// The planted mistake `Fault::DomainCoreWithoutAssumptions`.
    core_without_assumptions: bool,
    /// The planted mistakes of the numbering of the solvers (`Fault::NodesShareVariable`,
    /// `Fault::CoreOfAnotherMap`).
    border: Faults,
    /// The numbering of the solver of the last call, for `Fault::CoreOfAnotherMap`.
    last_map: std::cell::RefCell<Vec<u32>>,
    pub(crate) queries: Cell<u64>,
    pub(crate) conflicts: Cell<u64>,
    pub(crate) renewed: Cell<u64>,
    pub(crate) lifted: Cell<u64>,
}

/// A solver of `make` without variables and clauses: a clause left from another use would take
/// states away from every query.
fn empty<S: SatSolver>(make: &dyn Fn() -> S) -> R<S> {
    let mut sat = make();
    sat.reset();
    if sat.num_vars() == 0 {
        Ok(sat)
    } else {
        Err(Stop::Solver)
    }
}

impl<S: SatSolver> Shared<S> {
    pub(crate) fn new(make: Rc<dyn Fn() -> S>, job: Job, cfg: &Config) -> R<Self> {
        let mut probe = empty(&*make)?;
        probe.new_var();
        Ok(Self {
            make,
            probe,
            job,
            limits: cfg.limits,
            kind: cfg.solver,
            recheck_unsat: cfg.recheck_unsat,
            exhausted_is_unsat: cfg.fault == Some(Fault::ExhaustedIsUnsat),
            domain_misses_registers: cfg.fault == Some(Fault::DomainMissesRegisters),
            core_without_assumptions: cfg.fault == Some(Fault::DomainCoreWithoutAssumptions),
            border: Faults {
                share_variables: cfg.fault == Some(Fault::NodesShareVariable),
                core_of_another_map: cfg.fault == Some(Fault::CoreOfAnotherMap),
            },
            last_map: std::cell::RefCell::new(Vec::new()),
            queries: Cell::new(0),
            conflicts: Cell::new(0),
            renewed: Cell::new(0),
            lifted: Cell::new(0),
        })
    }

    /// An empty solver, of which no other part of the run has a handle. Every solver of the
    /// engine comes from here.
    pub(crate) fn solver(&self) -> R<S> {
        let sat = empty(&*self.make)?;
        if self.probe.num_vars() == 1 {
            Ok(sat)
        } else {
            Err(Stop::Solver)
        }
    }

    pub(crate) fn recheck_unsat(&self) -> bool {
        self.recheck_unsat
    }

    pub(crate) fn kind(&self) -> SolverKind {
        self.kind
    }

    pub(crate) fn domain_misses_registers(&self) -> bool {
        self.domain_misses_registers
    }

    pub(crate) fn core_without_assumptions(&self) -> bool {
        self.core_without_assumptions
    }

    pub(crate) fn border_faults(&self) -> Faults {
        self.border
    }

    /// Keeps the numbering of a solver that is about to be called and gives the one of the
    /// call before.
    pub(crate) fn swap_last_map(&self, node: &[u32]) -> Vec<u32> {
        self.last_map.replace(node.to_vec())
    }

    /// Checks the limits before a call and counts it.
    pub(crate) fn charge(&self) -> R<()> {
        if let Some(max) = self.limits.max_queries
            && self.queries.get() >= max
        {
            return Err(Stop::Limit);
        }
        if let Some(max) = self.limits.max_conflicts
            && self.conflicts.get() >= max
        {
            return Err(Stop::Limit);
        }
        self.queries.set(self.queries.get() + 1);
        Ok(())
    }

    fn budget(&self) -> Budget {
        let per = self.limits.conflicts_per_query;
        let left = self
            .limits
            .max_conflicts
            .map(|m| m.saturating_sub(self.conflicts.get()));
        Budget {
            conflicts: match (per, left) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
        }
    }

    /// One call on `sat`, counted and limited.
    pub(crate) fn solve(&self, sat: &mut S, assumps: &[Lit]) -> R<SatResult> {
        self.charge()?;
        let before = sat.stats().conflicts;
        let res = sat
            .solve(assumps, self.budget(), &self.job)
            .map_err(|d| Stop::Job(Box::new(d)))?;
        self.conflicts
            .set(self.conflicts.get() + (sat.stats().conflicts - before));
        match res {
            SatResult::Exhausted if self.exhausted_is_unsat => {
                let mut core = assumps.to_vec();
                core.sort_unstable();
                Ok(SatResult::Unsat(core))
            }
            SatResult::Exhausted => Err(Stop::Limit),
            r => Ok(r),
        }
    }

    /// The limits of a call of GipSAT: the conflicts that its budget and the job allow.
    fn gip_limit(&self) -> Option<u64> {
        let b = self.budget().conflicts;
        match (b, self.job.remaining()) {
            (Some(a), Some(r)) => Some(a.min(r)),
            (a, r) => a.or(r),
        }
    }

    /// One call of a GipSAT solver, counted and limited as `solve` does for a `SatSolver`:
    /// the call is charged, its conflicts are counted and charged to the job, and a call that
    /// ends at its limit is `Stop::Limit` (or, with the planted mistake, unsatisfiable).
    pub(crate) fn gip_call<T>(
        &self,
        dcs: &mut DagCnfSolver,
        run: impl FnOnce(&mut DagCnfSolver) -> Option<T>,
    ) -> R<Option<T>> {
        self.charge()?;
        self.job.check().map_err(|d| Stop::Job(Box::new(d)))?;
        dcs.set_limit(self.gip_limit(), Some(self.job.clone()));
        let before = dcs.statistic().conflicts;
        let res = run(dcs);
        let used = dcs.statistic().conflicts - before;
        self.conflicts.set(self.conflicts.get() + used);
        self.job
            .charge(used.saturating_add(1))
            .map_err(|d| Stop::Job(Box::new(d)))?;
        if res.is_none() && dcs.stopped() && !self.exhausted_is_unsat {
            return Err(Stop::Limit);
        }
        Ok(res)
    }
}

/// What a solver holds besides the transition relation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Base {
    /// The initial values and the assumptions (frame 0).
    Init,
    /// The initial values only: the solver that says whether a cube has an initial state.
    InitOnly,
    /// Nothing: the lemmas of the frame are the clauses.
    Plain,
}

/// The model of the last satisfiable call of a solver, as the lift and the generalisation read
/// it (`sat_value` and `flip_to_none` of `TranSysSolver`).
pub(crate) trait ModelSource {
    /// The value of `l` in the last model. `None` for a variable that the model leaves free.
    fn sat_value(&self, l: Lit) -> Option<bool>;

    /// Takes the value of `v` out of the model when no clause needs it. True when `v` is free
    /// now. Only a solver that can do it (`flips`) does.
    fn flip_to_none(&mut self, _v: Var) -> bool {
        false
    }

    /// Whether `flip_to_none` can free a variable. The code of rIC3 that reads its answer is
    /// used then; with a solver that cannot, the code reads the whole model.
    fn flips(&self) -> bool {
        false
    }
}

/// One solver of one frame, as IC3 uses it: `TranSysSolver` of rIC3. The solver with a
/// `sc_sat::SatSolver` under it is `FrameSolver`, the one of GipSAT is `gipsat::TranSysSolver`.
/// Every literal is over the nodes of the system.
pub(crate) trait TsSolver: ModelSource {
    /// The system of the solver.
    fn ctx(&self) -> &Ctx;

    /// The cube of the last relative induction query, and where a new one is kept.
    fn relind(&self) -> &[Lit];
    fn set_relind(&mut self, cube: &[Lit]);

    /// Solves under `assumps` and the temporary clauses `temps`. True when satisfiable.
    fn solve_with(&mut self, assumps: &[Lit], temps: &[Vec<Lit>]) -> R<bool>;

    fn solve(&mut self, assumps: &[Lit]) -> R<bool> {
        self.solve_with(assumps, &[])
    }

    /// Adds the clause of a lemma.
    fn add_clause(&mut self, clause: &[Lit]);

    /// Whether the assumption `l` is in the core of the last unsatisfiable call.
    fn unsat_has(&self, l: Lit) -> bool;

    /// The assumptions of the last call.
    fn get_assump(&self) -> &[Lit];

    /// Whether the last call had `v` in its domain. The model says nothing of another variable.
    fn reads(&self, v: Var) -> bool;

    /// One domain for the calls until `unset_domain`: the cones of `lits` and of the clauses.
    fn set_domain(&mut self, lits: &[Lit]);

    /// Each call has the domain of its own literals again.
    fn unset_domain(&mut self);

    /// A solver that has the clauses and the learnt state of this one, for the next frame.
    fn next_frame(&self) -> Option<Box<dyn TsSolver>> {
        None
    }

    /// The variables of the solver.
    fn num_vars(&self) -> u32;

    /// The work of the solver so far.
    fn stats(&self) -> sc_sat::SatStats;

    /// The gates whose clauses are in the solver.
    fn gates_loaded(&self) -> usize;

    /// Drops the parts one after the other and says what each held (`Ic3::into_heap_parts`).
    fn heap_parts(self: Box<Self>, live: &dyn Fn() -> isize, h: &mut crate::heap::HeapParts);

    /// Relative induction: no state outside `cube` (when `strengthen`) goes into `cube` in one
    /// step. True when the query is unsatisfiable. The extra clauses `constraint` hold for the
    /// call only.
    fn inductive_with_constrain(
        &mut self,
        cube: &[Lit],
        strengthen: bool,
        mut constraint: Vec<Vec<Lit>>,
    ) -> R<bool> {
        self.set_relind(cube);
        let assump = self.ctx().lits_next(cube);
        if strengthen {
            constraint.push(cube.iter().map(|&l| !l).collect());
        }
        Ok(!self.solve_with(&assump, &constraint)?)
    }

    fn inductive(&mut self, cube: &[Lit], strengthen: bool) -> R<bool> {
        self.inductive_with_constrain(cube, strengthen, Vec::new())
    }

    /// The literals of the last inductive cube that are in the core, with one literal that
    /// differs from the initial values when the core has none.
    fn inductive_core(&self) -> Vec<Lit> {
        let ctx = self.ctx();
        let relind = self.relind();
        let mut ans: Vec<Lit> = relind
            .iter()
            .copied()
            .filter(|&l| self.unsat_has(ctx.next(l)))
            .collect();
        if ctx.cube_subsume_init(&ans) {
            let new = relind
                .iter()
                .copied()
                .find(|&l| ctx.init_conflict(&[l]).is_some());
            let Some(new) = new else {
                // Only initial values that are literals: the whole cube is the core.
                return relind.to_vec();
            };
            ans = relind
                .iter()
                .copied()
                .filter(|&l| self.unsat_has(ctx.next(l)) || l == new)
                .collect();
            debug_assert!(!ctx.cube_subsume_init(&ans));
        }
        ans
    }
}

/// The solver of a frame.
pub(crate) type Slv = Box<dyn TsSolver>;

impl<S: SatSolver + 'static> Shared<S> {
    /// A new solver for a frame, of the kind of `Config::solver`. `assume` false leaves the
    /// assumptions of the system out: only a planted mistake does.
    pub(crate) fn frame_solver(
        self: &Rc<Self>,
        ctx: &Rc<Ctx>,
        base: Base,
        clauses: Vec<Vec<Lit>>,
        assume: bool,
    ) -> R<Slv> {
        Ok(match self.kind {
            SolverKind::Bat => Box::new(FrameSolver::with_assumptions(
                ctx, self, base, clauses, assume,
            )?),
            SolverKind::Gip => Box::new(gipsat::TranSysSolver::new(
                ctx, self, base, &clauses, assume,
            )),
        })
    }
}

pub(crate) struct FrameSolver<S: SatSolver> {
    dense: Dense<S>,
    assume: bool,
    ctx: Rc<Ctx>,
    sh: Rc<Shared<S>>,
    base: Base,
    /// The clauses of the lemmas, to load again after a renewal.
    clauses: Vec<Vec<Lit>>,
    acts: u32,
    /// Whether the last call was satisfiable: `dense` has its values.
    has_model: bool,
    /// The literals of the last inductive cube's next-state assumptions that are in the core,
    /// sorted.
    core: Vec<Lit>,
    /// The assumptions of the last call without the activation literal.
    assump: Vec<Lit>,
    /// The cube of the last relative induction query.
    relind: Vec<Lit>,
    /// The variables that the search decides on. The fixed part has the cones of the clauses.
    domain: Domain,
    /// The domain is that of `set_domain` and holds for every call until `unset_domain`.
    domain_set: bool,
    /// The gates whose clauses are in the solver.
    gates_loaded: usize,
}

impl<S: SatSolver> FrameSolver<S> {
    /// `assume` false leaves the assumptions of the system out: only a planted mistake does.
    pub(crate) fn with_assumptions(
        ctx: &Rc<Ctx>,
        sh: &Rc<Shared<S>>,
        base: Base,
        clauses: Vec<Vec<Lit>>,
        assume: bool,
    ) -> R<Self> {
        let mut s = Self {
            assume,
            dense: Dense::new(sh, ctx.num_vars)?,
            ctx: ctx.clone(),
            sh: sh.clone(),
            base,
            clauses,
            acts: 0,
            has_model: false,
            core: Vec::new(),
            assump: Vec::new(),
            relind: Vec::new(),
            domain: Domain::new(ctx.num_vars),
            domain_set: false,
            gates_loaded: 0,
        };
        s.load();
        Ok(s)
    }

    #[cfg(test)]
    pub(crate) fn new(
        ctx: &Rc<Ctx>,
        sh: &Rc<Shared<S>>,
        base: Base,
        clauses: Vec<Vec<Lit>>,
    ) -> R<Self> {
        Self::with_assumptions(ctx, sh, base, clauses, true)
    }

    /// Loads the cones of `vars` that are not in the solver.
    fn ensure(&mut self, vars: impl IntoIterator<Item = Var>) {
        self.gates_loaded += self.ctx.load_cone(&mut self.dense, vars);
    }

    /// Loads the cones of the variables of a clause and puts them in every domain.
    fn fix(&mut self, vars: impl Iterator<Item = Var> + Clone) {
        self.ensure(vars.clone());
        self.domain.fix(&*self.ctx, vars);
    }

    /// The solver is empty: loads the assumptions, the initial values and the clauses of the
    /// lemmas, and the cones of their variables.
    fn load(&mut self) {
        self.gates_loaded = 0;
        let ctx = self.ctx.clone();
        if self.assume && self.base != Base::InitOnly {
            self.fix(ctx.assumptions.iter().map(|l| l.var()));
            ctx.load_assumptions(&mut self.dense);
        }
        if self.base != Base::Plain {
            self.fix(ctx.init_roots().into_iter());
            ctx.load_init(&mut self.dense);
        }
        let clauses = std::mem::take(&mut self.clauses);
        for c in &clauses {
            self.fix(c.iter().map(|l| l.var()));
            self.dense.add_clause(c);
        }
        self.clauses = clauses;
    }

    fn renew(&mut self) {
        let domain = self.domain_set.then(|| self.domain.vars().to_vec());
        self.dense.reset();
        self.acts = 0;
        self.load();
        if let Some(d) = domain {
            self.enter(d.into_iter());
        }
        self.sh.renewed.set(self.sh.renewed.get() + 1);
    }

    /// The domain of the next calls: the cones of `roots` and of the clauses.
    fn enter(&mut self, roots: impl Iterator<Item = Var> + Clone) {
        self.ensure(roots.clone());
        self.domain.reset();
        self.domain.extend(&*self.ctx, roots);
        if self.sh.domain_misses_registers {
            let vars = self.domain.vars().iter().copied();
            let gates: Vec<Var> = vars.filter(|&v| self.ctx.reg_index(v).is_none()).collect();
            self.dense.restrict(&gates);
            return;
        }
        self.dense.restrict(self.domain.vars());
    }

    /// The model of the last satisfiable call.
    pub(crate) fn model(&self) -> &NodeValues {
        assert!(
            self.has_model,
            "the last call of the solver was not satisfiable"
        );
        self.dense.values()
    }
}

impl<S: SatSolver> ModelSource for FrameSolver<S> {
    fn sat_value(&self, l: Lit) -> Option<bool> {
        Some(self.model().lit_value(l))
    }
}

impl<S: SatSolver + 'static> TsSolver for FrameSolver<S> {
    fn ctx(&self) -> &Ctx {
        &self.ctx
    }

    fn relind(&self) -> &[Lit] {
        &self.relind
    }

    fn set_relind(&mut self, cube: &[Lit]) {
        self.relind = cube.to_vec();
    }

    fn solve_with(&mut self, assumps: &[Lit], temps: &[Vec<Lit>]) -> R<bool> {
        if self.acts >= self.sh.limits.renew_after {
            self.renew();
        }
        let roots = assumps.iter().chain(temps.iter().flatten());
        let roots = roots.map(|l| l.var());
        if self.domain_set {
            self.ensure(roots);
        } else {
            self.enter(roots);
        }
        let full = dedup_in_order(assumps);
        self.assump.clone_from(&full);
        let act = if temps.is_empty() {
            None
        } else {
            let a = self.dense.activation();
            self.acts += 1;
            for t in temps {
                self.dense.add_temporary(a, t);
            }
            Some(a)
        };
        match self.dense.solve(&self.sh, &full, act)? {
            None => {
                self.has_model = true;
                self.core.clear();
                Ok(true)
            }
            Some(mut core) => {
                if self.sh.core_without_assumptions {
                    core.clear();
                }
                self.core = core;
                self.has_model = false;
                Ok(false)
            }
        }
    }

    fn add_clause(&mut self, clause: &[Lit]) {
        assert!(!self.domain_set, "a clause while the domain is set");
        self.fix(clause.iter().map(|l| l.var()));
        self.clauses.push(clause.to_vec());
        self.dense.add_clause(clause);
    }

    fn unsat_has(&self, l: Lit) -> bool {
        self.core.binary_search(&l).is_ok()
    }

    fn get_assump(&self) -> &[Lit] {
        &self.assump
    }

    fn reads(&self, v: Var) -> bool {
        self.domain.has(v)
    }

    fn set_domain(&mut self, lits: &[Lit]) {
        self.enter(lits.iter().map(|l| l.var()));
        self.domain_set = true;
    }

    fn unset_domain(&mut self) {
        self.domain_set = false;
    }

    /// The variables of the solver: the nodes that its queries have read and the activation
    /// variables since it was made or renewed.
    fn num_vars(&self) -> u32 {
        self.dense.num_vars()
    }

    fn gates_loaded(&self) -> usize {
        self.gates_loaded
    }

    fn stats(&self) -> sc_sat::SatStats {
        self.dense.stats()
    }

    fn heap_parts(self: Box<Self>, live: &dyn Fn() -> isize, h: &mut crate::heap::HeapParts) {
        let Self {
            dense,
            clauses,
            acts,
            core,
            assump,
            relind,
            domain,
            gates_loaded,
            ..
        } = *self;
        h.count("frame solvers", 1);
        h.count("variables of loaded gates", gates_loaded as u64);
        h.count("activation variables", u64::from(acts));
        h.count("lemma clauses", clauses.len() as u64);
        dense.heap_parts(live, h);
        h.drop_part("lemma clauses kept for renewal", live, clauses);
        h.drop_part("model, core, assumptions", live, (core, assump, relind));
        h.drop_part("domain", live, domain);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a failed expectation is the failure")]
mod tests {
    use sc_sat::BatSolver;

    use super::*;

    /// Registers 0 to 3 that keep their value, and a solver without initial values that has the
    /// clause `r0 | r1`. The literals of the registers.
    fn solver(renew_after: u32) -> (FrameSolver<BatSolver>, Vec<Lit>) {
        let mut b = fc_ts::TsBuilder::new(0, 4);
        let regs: Vec<fc_ts::Lit> = (0..4).map(|r| b.reg(r)).collect();
        let mut all = fc_ts::Lit::TRUE;
        for (r, &l) in (0..).zip(&regs) {
            b.set_next(r, l);
            all = b.and(all, l);
        }
        b.safety(all);
        let ctx = Rc::new(Ctx::new(&b.build().unwrap(), 0).unwrap());
        let mut cfg = Config::default();
        cfg.limits.renew_after = renew_after;
        let sh = Shared::new(Rc::new(BatSolver::new), Job::default(), &cfg).unwrap();
        let r: Vec<Lit> = regs.iter().map(|&l| crate::ctx::sat_lit(l)).collect();
        let clauses = vec![vec![r[0], r[1]]];
        let s = FrameSolver::new(&ctx, &Rc::new(sh), Base::Plain, clauses).unwrap();
        (s, r)
    }

    /// The clauses that a solver is made with (the lemmas of the infinite frame) are in the domain
    /// of every query, as a lemma that is added later is.
    #[test]
    fn a_model_satisfies_the_clauses_the_solver_was_made_with() {
        let (mut s, r) = solver(1000);
        assert!(s.solve(&[r[2]]).unwrap());
        assert!(s.sat_value(r[0]) == Some(true) || s.sat_value(r[1]) == Some(true));
        assert!(s.reads(r[0].var()) && s.reads(r[1].var()) && !s.reads(r[3].var()));
        s.add_clause(&[r[3], !r[2]]);
        assert!(s.solve(&[r[2]]).unwrap());
        assert!(s.sat_value(r[3]) == Some(true) && s.reads(r[3].var()));
    }

    /// A solver that is built again while a domain is set has that domain again.
    #[test]
    fn a_renewal_keeps_the_domain_that_is_set() {
        let (mut s, r) = solver(1);
        s.set_domain(&[r[2]]);
        let size = s.dense.decision_vars();
        assert_eq!(size, 3, "the clause and the literal of the domain");
        for _ in 0..3 {
            assert!(s.solve_with(&[r[2]], &[vec![r[2], r[3]]]).unwrap());
            assert_eq!(s.dense.decision_vars(), size);
            assert!(s.reads(r[2].var()) && !s.reads(r[3].var()));
        }
        assert_eq!(s.sh.renewed.get(), 2);
    }

    /// A solver has a variable for each node that a query read, not for each node of the
    /// system: the clause of the solver (2 registers) and the assumption (1), with an activation
    /// variable for a temporary clause.
    #[test]
    fn a_solver_has_the_variables_of_the_nodes_that_queries_read() {
        let (mut s, r) = solver(1000);
        assert!(
            s.ctx.num_vars > 5,
            "the system has more nodes than the query reads"
        );
        assert_eq!(s.num_vars(), 2, "the clause of the solver");
        assert!(s.solve(&[r[2]]).unwrap());
        assert_eq!(s.num_vars(), 3);
        assert!(s.solve_with(&[r[2]], &[vec![r[2], r[3]]]).unwrap());
        assert_eq!(s.num_vars(), 5, "r3 and the activation variable");
        assert!(s.solve(&[r[2]]).unwrap());
        assert_eq!(s.num_vars(), 5);
    }

    /// A model is in the numbers of the nodes, and the core too, whatever order the variables of
    /// the solver were made in.
    #[test]
    fn a_core_and_a_model_are_over_nodes() {
        let (mut s, r) = solver(1000);
        s.add_clause(&[!r[3], !r[2]]);
        assert!(!s.solve(&[r[3], r[2], r[1]]).unwrap());
        assert!(s.unsat_has(r[3]) && s.unsat_has(r[2]) && !s.unsat_has(r[1]));
        assert!(s.solve(&[r[3]]).unwrap());
        assert!(s.sat_value(r[3]) == Some(true) && s.sat_value(r[2]) == Some(false));
    }
}
