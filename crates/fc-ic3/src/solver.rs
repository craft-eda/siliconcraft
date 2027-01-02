//! One solver of the engine: the transition relation, the lemmas of one frame, and the queries
//! of IC3 on top of `sc_sat::SatSolver`.
//!
//! Source: `src/gipsat/ts.rs` (`TranSysSolver`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`); its
//! SAT solver (`src/gipsat`) is not ported. What IC3 takes from it:
//!
//! - the temporary clause of a relative induction query (`constraint` of `gipsat`): a clause
//!   with a fresh activation literal, which is assumed for the call and made false after it. A
//!   solver is built again after `Limits::renew_after` of them (the clauses cannot be removed);
//! - decisions limited to a cone (`set_domain`): `SatSolver::restrict_decisions`;
//! - the unsatisfiable core of the assumptions (`inductive_core`);
//! - the model of the last satisfiable call.
//!
//! Not taken: a partial model (`flip_to_none`); a total model is used.

use std::cell::Cell;
use std::rc::Rc;

use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{Budget, Lit, Model, SatResult, SatSolver, Var};

use crate::config::{Config, Fault, Limits};
use crate::ctx::Ctx;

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

/// What the solvers of one run share: the factory, the limits and the counters.
pub(crate) struct Shared<S> {
    make: Rc<dyn Fn() -> S>,
    /// A solver with one variable and no use. When a later solver of the factory is the same
    /// object, its reset takes the variable away.
    probe: S,
    pub(crate) job: Job,
    pub(crate) limits: Limits,
    /// The planted mistake `Fault::ExhaustedIsUnsat`.
    exhausted_is_unsat: bool,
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
            exhausted_is_unsat: cfg.fault == Some(Fault::ExhaustedIsUnsat),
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

pub(crate) struct FrameSolver<S: SatSolver> {
    sat: S,
    assume: bool,
    ctx: Rc<Ctx>,
    sh: Rc<Shared<S>>,
    base: Base,
    /// The clauses of the lemmas, to load again after a renewal.
    clauses: Vec<Vec<Lit>>,
    acts: u32,
    model: Option<Model>,
    core: Vec<Lit>,
    /// The assumptions of the last call without the activation literal.
    assump: Vec<Lit>,
    /// The cube of the last relative induction query.
    relind: Vec<Lit>,
    domain: Option<Vec<Var>>,
}

impl<S: SatSolver> FrameSolver<S> {
    pub(crate) fn new(
        ctx: &Rc<Ctx>,
        sh: &Rc<Shared<S>>,
        base: Base,
        clauses: Vec<Vec<Lit>>,
    ) -> R<Self> {
        Self::with_assumptions(ctx, sh, base, clauses, true)
    }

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
            sat: sh.solver()?,
            ctx: ctx.clone(),
            sh: sh.clone(),
            base,
            clauses,
            acts: 0,
            model: None,
            core: Vec::new(),
            assump: Vec::new(),
            relind: Vec::new(),
            domain: None,
        };
        s.load();
        Ok(s)
    }

    fn load(&mut self) {
        self.ctx.load_trans(&mut self.sat);
        if self.assume && self.base != Base::InitOnly {
            self.ctx.load_assumptions(&mut self.sat);
        }
        if self.base != Base::Plain {
            self.ctx.load_init(&mut self.sat);
        }
        for c in &self.clauses {
            self.sat.add_clause(c);
        }
    }

    fn renew(&mut self) {
        self.sat.reset();
        self.acts = 0;
        self.load();
        if let Some(d) = &self.domain {
            self.sat.restrict_decisions(d);
        }
        self.sh.renewed.set(self.sh.renewed.get() + 1);
    }

    /// Adds the clause of a lemma.
    pub(crate) fn add_clause(&mut self, clause: &[Lit]) {
        self.clauses.push(clause.to_vec());
        self.sat.add_clause(clause);
    }

    /// Solves under `assumps` and the temporary clauses `temps`. True when satisfiable.
    pub(crate) fn solve_with(&mut self, assumps: &[Lit], temps: &[Vec<Lit>]) -> R<bool> {
        if self.acts >= self.sh.limits.renew_after {
            self.renew();
        }
        let mut full: Vec<Lit> = Vec::with_capacity(assumps.len() + 1);
        for &a in assumps {
            if !full.contains(&a) {
                full.push(a);
            }
        }
        self.assump.clone_from(&full);
        let act = if temps.is_empty() {
            None
        } else {
            let a = Lit::pos(self.sat.new_var());
            self.acts += 1;
            for t in temps {
                let mut c = Vec::with_capacity(t.len() + 1);
                c.push(!a);
                c.extend_from_slice(t);
                self.sat.add_clause(&c);
            }
            full.push(a);
            Some(a)
        };
        let res = self.sh.solve(&mut self.sat, &full);
        if let Some(a) = act {
            self.sat.add_clause(&[!a]);
        }
        match res? {
            SatResult::Sat(m) => {
                self.model = Some(m);
                self.core.clear();
                Ok(true)
            }
            SatResult::Unsat(mut core) => {
                if let Some(a) = act {
                    core.retain(|&l| l != a);
                }
                self.core = core;
                self.model = None;
                Ok(false)
            }
            SatResult::Exhausted => Err(Stop::Limit),
        }
    }

    pub(crate) fn solve(&mut self, assumps: &[Lit]) -> R<bool> {
        self.solve_with(assumps, &[])
    }

    /// Takes the model and the assumptions of the last call of `other`.
    pub(crate) fn swap_model_from(&mut self, other: &FrameSolver<S>) {
        self.model.clone_from(&other.model);
        self.assump.clone_from(&other.assump);
    }

    /// The assumptions of the last call.
    pub(crate) fn get_assump(&self) -> &[Lit] {
        &self.assump
    }

    /// The model of the last satisfiable call.
    pub(crate) fn model(&self) -> &Model {
        match &self.model {
            Some(m) => m,
            None => panic!("the last call of the solver was not satisfiable"),
        }
    }

    pub(crate) fn sat_value(&self, l: Lit) -> bool {
        self.model().lit_value(l)
    }

    pub(crate) fn unsat_has(&self, l: Lit) -> bool {
        self.core.binary_search(&l).is_ok()
    }

    /// Relative induction: no state outside `cube` (when `strengthen`) goes into `cube` in one
    /// step. True when the query is unsatisfiable. The extra clauses `constraint` hold for the
    /// call only.
    pub(crate) fn inductive_with_constrain(
        &mut self,
        cube: &[Lit],
        strengthen: bool,
        mut constraint: Vec<Vec<Lit>>,
    ) -> R<bool> {
        self.relind = cube.to_vec();
        let assump = self.ctx.lits_next(cube);
        if strengthen {
            constraint.push(cube.iter().map(|&l| !l).collect());
        }
        Ok(!self.solve_with(&assump, &constraint)?)
    }

    pub(crate) fn inductive(&mut self, cube: &[Lit], strengthen: bool) -> R<bool> {
        self.inductive_with_constrain(cube, strengthen, Vec::new())
    }

    /// The literals of the last inductive cube that are in the core, with one literal that
    /// differs from the initial values when the core has none.
    pub(crate) fn inductive_core(&self) -> Vec<Lit> {
        let mut ans: Vec<Lit> = self
            .relind
            .iter()
            .copied()
            .filter(|&l| self.unsat_has(self.ctx.next(l)))
            .collect();
        if self.ctx.cube_subsume_init(&ans) {
            let new = self
                .relind
                .iter()
                .copied()
                .find(|&l| self.ctx.init_conflict(&[l]).is_some());
            let Some(new) = new else {
                // Only initial values that are literals: the whole cube is the core.
                return self.relind.clone();
            };
            ans = self
                .relind
                .iter()
                .copied()
                .filter(|&l| self.unsat_has(self.ctx.next(l)) || l == new)
                .collect();
            debug_assert!(!self.ctx.cube_subsume_init(&ans));
        }
        ans
    }

    /// Limits the decisions to the cones of `lits` (and the registers and the assumptions).
    pub(crate) fn set_domain(&mut self, lits: impl IntoIterator<Item = Lit>) {
        let d = self.ctx.domain(lits.into_iter().map(Lit::var));
        self.sat.restrict_decisions(&d);
        self.domain = Some(d);
    }

    pub(crate) fn unset_domain(&mut self) {
        self.sat.lift_decisions();
        self.domain = None;
    }
}
