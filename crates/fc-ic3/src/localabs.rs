//! Local abstraction.
//!
//! Source: `src/ic3/localabs.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). The predecessor
//! of an obligation is lifted over the refined part of the system only (`Ic3::get_pred`), so it
//! is a state of the abstraction: the next-state functions of the registers (`abs_trans`) or
//! the assumptions (`abs_cst`) that are not in `refine` are cut. When an obligation reaches an
//! initial state, the path is checked by an unrolling of the whole system to the depth of the
//! obligation, on one solver with the parts that are not refined as assumptions. A model is a
//! counterexample. Else the parts of the core are refined, the obligations are dropped and the
//! blocking goes on.
//!
//! The bad literal of the check is that of the depth of the obligation, not that of the deepest
//! cycle that was unrolled before: rIC3 takes the deepest, which asks for a path that is longer
//! than the one that is being checked. The solver may have cycles after that depth, from the
//! check of a longer path. Their assumptions are switched off (`Unroll::enable_guards`): a
//! counterexample ends at its bad cycle, and the state after it may have no allowed cycle.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use sc_sat::{Lit, Model, SatResult, SatSolver, Var};

use crate::config::{Config, Fault};
use crate::ctx::Ctx;
use crate::ic3::Ic3;
use crate::solver::{R, Shared};
use crate::unroll::{Cex, Unroll};

pub(crate) struct LocalAbs<S: SatSolver> {
    refine: BTreeSet<Var>,
    uts: Unroll,
    solver: S,
    /// The last cycle whose clauses the solver has.
    kslv: usize,
    /// The variable of a function or an assumption for each activation variable.
    opt_rev: BTreeMap<Var, Var>,
    abs_cst: bool,
    /// The model of the counterexample and its depth.
    found: Option<(Model, usize)>,
}

impl<S: SatSolver> LocalAbs<S> {
    pub(crate) fn new(ctx: &Rc<Ctx>, cfg: &Config, sh: &Shared<S>) -> R<Self> {
        let mut refine = BTreeSet::new();
        refine.insert(Var(0));
        refine.insert(ctx.bad.var());
        if !cfg.abs_cst {
            refine.extend(ctx.assumptions.iter().map(|l| l.var()));
        }
        if !cfg.abs_trans {
            refine.extend(ctx.next.iter().map(|l| l.var()));
        }
        let mut uts = Unroll::new(ctx);
        if cfg.abs_trans {
            uts.enable_optional_connect();
        }
        if cfg.abs_cst {
            uts.enable_optional_constraint();
        }
        uts.enable_guards();
        let mut solver = sh.solver()?;
        uts.load_trans(&mut solver, 0, !cfg.abs_cst);
        uts.load_init(&mut solver);
        let opt_rev: BTreeMap<Var, Var> = uts.opt.iter().map(|(k, v)| (*v, *k)).collect();
        for r in &refine {
            if let Some(o) = uts.opt.get(r) {
                solver.add_clause(&[Lit::pos(*o)]);
            }
        }
        Ok(Self {
            refine,
            uts,
            solver,
            kslv: 0,
            opt_rev,
            abs_cst: cfg.abs_cst,
            found: None,
        })
    }

    /// The counterexample that the check found: the inputs and the registers of each cycle.
    pub(crate) fn cex(&self) -> Option<Cex> {
        let (model, depth) = self.found.as_ref()?;
        let mut cex = self.uts.cex(model);
        cex.input.truncate(depth + 1);
        cex.state.truncate(depth + 1);
        Some(cex)
    }

    pub(crate) fn refine_has(&self, x: Var) -> bool {
        self.refine.contains(&x)
    }
}

impl<S: SatSolver + 'static> Ic3<S> {
    /// Whether the abstract path of `depth` steps to an initial state is a counterexample of the
    /// system. When it is not, the parts of the system that the core names are refined.
    pub(crate) fn check_cex_by_bmc(&mut self, depth: usize) -> R<bool> {
        let Some(la) = self.localabs.as_mut() else {
            panic!("no local abstraction");
        };
        self.statistic.abs_cex += 1;
        la.uts.unroll_to(depth);
        for k in la.kslv + 1..=depth {
            la.uts.load_trans(&mut la.solver, k, !la.abs_cst);
        }
        la.kslv = la.kslv.max(depth);
        let mut assump: Vec<Lit> = Vec::new();
        if self.cfg.fault != Some(Fault::LocalAbsAssumesNothing) {
            for (k, v) in &la.uts.opt {
                if !la.refine.contains(k) {
                    assump.push(Lit::pos(*v));
                }
            }
        }
        self.rng.shuffle(&mut assump);
        let mut full = assump.clone();
        full.extend(la.uts.guard(depth));
        full.push(la.uts.lit_next(self.ctx.bad, depth));
        match self.sh.solve(&mut la.solver, &full)? {
            SatResult::Sat(model) => {
                la.found = Some((model, depth));
                Ok(true)
            }
            SatResult::Unsat(core) => {
                let mut refined = 0;
                for l in assump {
                    if core.binary_search(&l).is_ok() {
                        let var = la.opt_rev[&l.var()];
                        assert!(!la.refine.contains(&var));
                        if self.cfg.fault != Some(Fault::LocalAbsNoRefine) {
                            la.refine.insert(var);
                            la.solver.add_clause(&[l]);
                        }
                        refined += 1;
                    }
                }
                assert!(
                    refined > 0,
                    "an abstract path is refused with nothing to refine"
                );
                self.statistic.abs_refine += refined;
                Ok(false)
            }
            SatResult::Exhausted => Err(crate::solver::Stop::Limit),
        }
    }
}
