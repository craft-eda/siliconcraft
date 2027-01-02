//! One solver of the engine: the transition relation, the lemmas of one frame, and the queries
//! of IC3 on top of `sc_sat::SatSolver`.
//!
//! Source: `src/gipsat/ts.rs` (`TranSysSolver`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`); its
//! SAT solver (`src/gipsat`) is not ported. What IC3 takes from it:
//!
//! - the temporary clause of a relative induction query (`constraint` of `gipsat`): a clause
//!   with a fresh activation literal, which is assumed for the call and made false after it. A
//!   solver is built again after `Limits::renew_after` of them (the clauses cannot be removed);
//! - the domain of each query: the search decides on the cone of the query and of the lemmas only
//!   (`domain.rs`, which says why the answer is right);
//! - the unsatisfiable core of the assumptions (`inductive_core`);
//! - the model of the last satisfiable call.
//!
//! The model of a call is partial: a variable outside the domain of the call (`reads`) has no
//! value that means anything, and `Model` gives false for it. The engine reads a model for
//! the variables of the query, and through the lift for the cone of the query.
//!
//! Not taken: `flip_to_none`, which frees more variables of a model inside the solver.
//!
//! The clauses of a gate are loaded when a query first reads the gate, with the gates below it
//! (`Gates::load_cone`): the cones of the assumptions of the call, of the temporary clauses, of the
//! lemmas that are over gates, of the assumptions of the system and of the initial literals. This
//! is what the solvers of PDR do in ABC (`Pdr_ObjSatVar` in `src/proof/pdr/pdrCnf.c`: a node gets
//! its variable and its clauses when a query first names it, and a solver that is recycled
//! starts empty again) [@pdr-fmcad11]. A gate that no query has read has no clause, so the
//! solver may assign its variable freely; a model gives the right value to every variable of
//! the domain of the call, whose gates are loaded first.

use std::cell::Cell;
use std::rc::Rc;

use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{Budget, Lit, Model, SatResult, SatSolver, Var};

use crate::config::{Config, Fault, Limits};
use crate::ctx::Ctx;
use crate::domain::{Domain, Gates};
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
    /// The planted mistake `Fault::DomainMissesRegisters`.
    domain_misses_registers: bool,
    /// The planted mistake `Fault::DomainCoreWithoutAssumptions`.
    core_without_assumptions: bool,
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
            domain_misses_registers: cfg.fault == Some(Fault::DomainMissesRegisters),
            core_without_assumptions: cfg.fault == Some(Fault::DomainCoreWithoutAssumptions),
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
    /// The variables that the search decides on. The fixed part has the cones of the clauses.
    domain: Domain,
    /// The domain is that of `set_domain` and holds for every call until `unset_domain`.
    domain_set: bool,
    /// The variables whose cone is in the solver (`Gates::load_cone`).
    loaded: Vec<bool>,
    /// The gates whose clauses are in the solver.
    gates_loaded: usize,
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
            domain: Domain::new(ctx.num_vars),
            domain_set: false,
            loaded: vec![false; ctx.num_vars as usize],
            gates_loaded: 0,
        };
        s.load();
        Ok(s)
    }

    /// Loads the cones of `vars` that are not in the solver.
    fn ensure(&mut self, vars: impl IntoIterator<Item = Var>) {
        self.gates_loaded += self.ctx.load_cone(&mut self.sat, &mut self.loaded, vars);
    }

    /// Loads the cones of the variables of a clause and puts them in every domain.
    fn fix(&mut self, vars: impl Iterator<Item = Var> + Clone) {
        self.ensure(vars.clone());
        self.domain.fix(&*self.ctx, vars);
    }

    fn load(&mut self) {
        self.ctx.load_vars(&mut self.sat);
        self.loaded.fill(false);
        self.gates_loaded = 0;
        let ctx = self.ctx.clone();
        if self.assume && self.base != Base::InitOnly {
            self.fix(ctx.assumptions.iter().map(|l| l.var()));
            ctx.load_assumptions(&mut self.sat);
        }
        if self.base != Base::Plain {
            self.fix(ctx.init_roots().into_iter());
            ctx.load_init(&mut self.sat);
        }
        let clauses = std::mem::take(&mut self.clauses);
        for c in &clauses {
            self.fix(c.iter().map(|l| l.var()));
            self.sat.add_clause(c);
        }
        self.clauses = clauses;
    }

    fn renew(&mut self) {
        let domain = self.domain_set.then(|| self.domain.vars().to_vec());
        self.sat.reset();
        self.acts = 0;
        self.load();
        if let Some(d) = domain {
            self.enter(d.into_iter());
        }
        self.sh.renewed.set(self.sh.renewed.get() + 1);
    }

    /// The gates whose clauses are in the solver.
    pub(crate) fn gates_loaded(&self) -> usize {
        self.gates_loaded
    }

    /// Drops the parts one after the other and says what each held (`Ic3::into_heap_parts`).
    pub(crate) fn heap_parts(self, live: &dyn Fn() -> isize, h: &mut crate::heap::HeapParts) {
        let Self {
            sat,
            clauses,
            acts,
            model,
            core,
            assump,
            relind,
            domain,
            loaded,
            gates_loaded,
            ..
        } = self;
        h.count("frame solvers", 1);
        h.count("solver variables", u64::from(sat.num_vars()));
        h.count("variables of loaded gates", gates_loaded as u64);
        h.count("activation variables", u64::from(acts));
        h.count("nodes of the system", loaded.len() as u64);
        h.count("lemma clauses", clauses.len() as u64);
        h.drop_part("sat solver", live, sat);
        h.drop_part("lemma clauses kept for renewal", live, clauses);
        h.drop_part(
            "model, core, assumptions",
            live,
            (model, core, assump, relind),
        );
        h.drop_part("domain", live, domain);
        h.drop_part("loaded marks", live, loaded);
    }

    /// Adds the clause of a lemma.
    pub(crate) fn add_clause(&mut self, clause: &[Lit]) {
        assert!(!self.domain_set, "a clause while the domain is set");
        self.fix(clause.iter().map(|l| l.var()));
        self.clauses.push(clause.to_vec());
        self.sat.add_clause(clause);
    }

    /// The domain of the next calls: the cones of `roots` and of the clauses.
    fn enter(&mut self, roots: impl Iterator<Item = Var> + Clone) {
        self.ensure(roots.clone());
        self.domain.reset();
        self.domain.extend(&*self.ctx, roots);
        if self.sh.domain_misses_registers {
            let vars = self.domain.vars().iter().copied();
            let gates: Vec<Var> = vars.filter(|&v| self.ctx.reg_index(v).is_none()).collect();
            self.sat.restrict_decisions(&gates);
            return;
        }
        self.sat.restrict_decisions(self.domain.vars());
    }

    /// Solves under `assumps` and the temporary clauses `temps`. True when satisfiable.
    pub(crate) fn solve_with(&mut self, assumps: &[Lit], temps: &[Vec<Lit>]) -> R<bool> {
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
        let mut full = dedup_in_order(assumps);
        full.reserve(1);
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
                if self.sh.core_without_assumptions {
                    core.clear();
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

    /// Whether the last call had `v` in its domain. The model says nothing of another variable.
    pub(crate) fn reads(&self, v: Var) -> bool {
        self.domain.has(v)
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

    /// One domain for the calls until `unset_domain`: the cones of `lits` and of the clauses.
    pub(crate) fn set_domain(&mut self, lits: &[Lit]) {
        self.enter(lits.iter().map(|l| l.var()));
        self.domain_set = true;
    }

    /// Each call has the domain of its own literals again.
    pub(crate) fn unset_domain(&mut self) {
        self.domain_set = false;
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
        assert!(s.sat_value(r[0]) || s.sat_value(r[1]));
        assert!(s.reads(r[0].var()) && s.reads(r[1].var()) && !s.reads(r[3].var()));
        s.add_clause(&[r[3], !r[2]]);
        assert!(s.solve(&[r[2]]).unwrap());
        assert!(s.sat_value(r[3]) && s.reads(r[3].var()));
    }

    /// A solver that is built again while a domain is set has that domain again.
    #[test]
    fn a_renewal_keeps_the_domain_that_is_set() {
        let (mut s, r) = solver(1);
        s.set_domain(&[r[2]]);
        let size = s.sat.decision_vars();
        assert_eq!(size, 3, "the clause and the literal of the domain");
        for _ in 0..3 {
            assert!(s.solve_with(&[r[2]], &[vec![r[2], r[3]]]).unwrap());
            assert_eq!(s.sat.decision_vars(), size);
            assert!(s.reads(r[2].var()) && !s.reads(r[3].var()));
        }
        assert_eq!(s.sh.renewed.get(), 2);
    }
}
