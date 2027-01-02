//! The engine: frames, solvers, and the loop of blocking and propagation.
//!
//! Source: `src/ic3/mod.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`), without the time limit,
//! the end bound, the bandit, the tracer and the user interface. After Bradley, "SAT-Based
//! Model Checking without Unrolling" (VMCAI 2011) and Een, Mishchenko and Brayton, "Efficient
//! Implementation of Property Directed Reachability" (FMCAD 2011).

use std::rc::Rc;

use fc_ts::{Lit as TsLit, NodeKind, Outcome, Proof, Trace, Ts, replay};
use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{Lit, SatSolver};

use crate::activity::Activity;
use crate::block::BlockResult;
use crate::certify::{InvariantError, check_invariant, clauses_of_cubes};
use crate::config::{Config, Fault};
use crate::ctx::{Ctx, ts_lit};
use crate::frame::Frames;
use crate::lift::Lifter;
use crate::localabs::LocalAbs;
use crate::predprop::PredProp;
use crate::proofoblig::{PoArena, PoId, ProofObligation, ProofObligationQueue};
use crate::solver::{Base, FrameSolver, R, Shared, Stop};
use crate::unroll::Unroll;
use crate::utils::{Rng, Statistic};

/// What can go wrong besides a limit: the answer of the engine was refused by a check, or the
/// job was stopped.
#[derive(Debug)]
pub enum Ic3Error {
    /// The job was cancelled or used its budget.
    Job(Diagnostic),
    /// The property does not exist or the system is not one the engine reads.
    BadInput(&'static str),
    /// The trace of a failure is not a counterexample: an error of the engine.
    TraceRejected(fc_ts::ReplayError),
    /// The invariant failed one of the three queries: an error of the engine.
    InvariantRejected(InvariantError),
}

impl std::fmt::Display for Ic3Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ic3Error::Job(d) => write!(f, "job stopped: {}", d.message),
            Ic3Error::BadInput(s) => write!(f, "bad input: {s}"),
            Ic3Error::TraceRejected(e) => write!(f, "the trace is not a counterexample: {e}"),
            Ic3Error::InvariantRejected(e) => write!(f, "the invariant is refused: {e:?}"),
        }
    }
}

impl std::error::Error for Ic3Error {}

/// The counters of a finished run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// SAT calls of the engine (not of the final check).
    pub queries: u64,
    /// Conflicts of those calls.
    pub conflicts: u64,
    /// The highest frame.
    pub frames: usize,
    /// The counters of the generalisation.
    pub statistic: Statistic,
}

pub struct Ic3<S: SatSolver> {
    pub(crate) cfg: Config,
    pub(crate) ts: Ts,
    pub(crate) ctx: Rc<Ctx>,
    pub(crate) sh: Rc<Shared<S>>,
    pub(crate) solvers: Vec<FrameSolver<S>>,
    pub(crate) inf_solver: FrameSolver<S>,
    pub(crate) inf_clauses: Vec<Vec<Lit>>,
    pub(crate) init_check: FrameSolver<S>,
    pub(crate) lift: Lifter<S>,
    pub(crate) predprop: Option<PredProp<S>>,
    pub(crate) localabs: Option<LocalAbs<S>>,
    pub(crate) frame: Frames,
    pub(crate) pos: PoArena,
    pub(crate) obligations: ProofObligationQueue,
    pub(crate) activity: Activity,
    pub(crate) statistic: Statistic,
    pub(crate) rng: Rng,
    completed_depth: Option<usize>,
    cex_po: Option<PoId>,
    make: Rc<dyn Fn() -> S>,
}

/// Runs the engine on property `cfg.property` of `ts`. Every `Fails` is replayed on the system
/// and every `Holds` is checked by three queries on a fresh solver before it is returned.
///
/// # Errors
///
/// [`Ic3Error`]: a job that stopped, an input the engine does not read, or an answer that a
/// check refused (an error of the engine).
pub fn check<S: SatSolver + 'static>(
    ts: &Ts,
    cfg: &Config,
    make: impl Fn() -> S + 'static,
    job: &Job,
) -> Result<(Outcome, Report), Ic3Error> {
    let mut ic3 = Ic3::new(ts, cfg, make, job)?;
    let outcome = ic3.check()?;
    Ok((outcome, ic3.report()))
}

impl<S: SatSolver + 'static> Ic3<S> {
    /// # Errors
    ///
    /// `BadInput` when the property does not exist.
    pub fn new(
        ts: &Ts,
        cfg: &Config,
        make: impl Fn() -> S + 'static,
        job: &Job,
    ) -> Result<Self, Ic3Error> {
        if cfg.inn && (cfg.pred_prop || cfg.abs_cst || cfg.abs_trans) {
            return Err(Ic3Error::BadInput(
                "internal signals do not go with local abstraction or the predicate property",
            ));
        }
        let mut ctx =
            Ctx::new(ts, cfg.property).ok_or(Ic3Error::BadInput("no such safety property"))?;
        if cfg.inn {
            let mut u = Unroll::new(&Rc::new(ctx));
            u.unroll();
            ctx = u.internal_signals(cfg.fault);
        }
        let ctx = Rc::new(ctx);
        let make: Rc<dyn Fn() -> S> = Rc::new(make);
        let factory = make.clone();
        let sh = Rc::new(Shared::new(
            Box::new(move || factory()),
            job.clone(),
            cfg.limits,
        ));
        let assume = cfg.fault != Some(Fault::TransitionWithoutAssumptions);
        let inf_solver = FrameSolver::with_assumptions(&ctx, &sh, Base::Plain, Vec::new(), assume);
        let init_check = FrameSolver::new(&ctx, &sh, Base::InitOnly, Vec::new());
        let lift = Lifter::new(&ctx, &sh);
        let predprop = cfg
            .pred_prop
            .then(|| PredProp::new(&ctx, &sh, cfg.fault));
        let localabs = (cfg.abs_cst || cfg.abs_trans).then(|| LocalAbs::new(&ctx, cfg, &sh));
        Ok(Self {
            frame: Frames::new(&ctx),
            activity: Activity::new(&ctx),
            rng: Rng::new(cfg.seed),
            cfg: cfg.clone(),
            ts: ts.clone(),
            ctx,
            sh,
            solvers: Vec::new(),
            inf_solver,
            inf_clauses: Vec::new(),
            init_check,
            lift,
            predprop,
            localabs,
            pos: PoArena::default(),
            obligations: ProofObligationQueue::new(),
            statistic: Statistic::default(),
            completed_depth: None,
            cex_po: None,
            make,
        })
    }

    #[must_use]
    pub fn report(&self) -> Report {
        let mut statistic = self.statistic;
        statistic.num_renew = self.sh.renewed.get();
        statistic.num_lift = self.sh.lifted.get();
        statistic.num_inn = self.ctx.num_internal() as u64;
        Report {
            queries: self.sh.queries.get(),
            conflicts: self.sh.conflicts.get(),
            frames: self.solvers.len(),
            statistic,
        }
    }

    pub(crate) fn level(&self) -> usize {
        self.solvers.len() - 1
    }

    pub(crate) fn fault(&self, f: Fault) -> bool {
        self.cfg.fault == Some(f)
    }

    /// Adds the solver of the next frame.
    fn extend(&mut self) {
        let nl = self.solvers.len();
        let base = if nl == 0 { Base::Init } else { Base::Plain };
        let clauses = self.inf_clauses.clone();
        let assume = !self.fault(Fault::TransitionWithoutAssumptions);
        self.solvers
            .push(FrameSolver::with_assumptions(&self.ctx, &self.sh, base, clauses, assume));
        self.frame.extend();
        if let Some(pp) = self.predprop.as_mut() {
            pp.extend(nl == 0, &self.inf_clauses);
        }
        if self.level() == 0 {
            for c in self.ctx.init_cubes() {
                self.add_lemma(0, vec![c], false, None);
            }
        }
    }

    /// Whether the cube has an initial state in it: the test of every place that keeps a
    /// lemma away from the initial states. With initial values that are literals it is a query.
    pub(crate) fn intersects_init(&mut self, cube: &[Lit]) -> R<bool> {
        if !self.ctx.cube_subsume_init(cube) {
            return Ok(false);
        }
        if !self.ctx.has_lit_init {
            return Ok(true);
        }
        self.init_check.solve(cube)
    }

    /// Runs to an answer.
    ///
    /// # Errors
    ///
    /// See [`check`].
    pub fn check(&mut self) -> Result<Outcome, Ic3Error> {
        match self.run() {
            Ok(Done::Fails(po)) => {
                self.cex_po = Some(po);
                let trace = match self.build_trace(po) {
                    Ok(t) => t,
                    Err(Stop::Limit) => return Ok(self.unknown()),
                    Err(Stop::Job(d)) => return Err(Ic3Error::Job(*d)),
                };
                replay(&self.ts, fc_ts::Target::Safety(self.cfg.property), &trace)
                    .map_err(Ic3Error::TraceRejected)?;
                Ok(Outcome::Fails(trace))
            }
            Ok(Done::Holds) => {
                let cubes = match self.inner_invariant() {
                    Ok(c) => c,
                    Err(Stop::Limit) => return Ok(self.unknown()),
                    Err(Stop::Job(d)) => return Err(Ic3Error::Job(*d)),
                };
                let mut inv = clauses_of_cubes(&cubes);
                if self.predprop.is_some() {
                    // The frames hold states where the bad literal is false: it is part of
                    // the invariant.
                    inv.clauses.push(vec![ts_lit(!self.ctx.bad)]);
                }
                let make = self.make.clone();
                check_invariant(&self.ts, self.cfg.property, &inv, &*make, &self.sh.job)
                    .map_err(Ic3Error::InvariantRejected)?;
                Ok(Outcome::Holds(Proof::Invariant(inv)))
            }
            Ok(Done::Bound(d)) => Ok(Outcome::Unknown { bound: Some(d) }),
            Err(Stop::Limit) => Ok(self.unknown()),
            Err(Stop::Job(d)) => Err(Ic3Error::Job(*d)),
        }
    }

    fn unknown(&self) -> Outcome {
        Outcome::Unknown {
            bound: self.completed_depth,
        }
    }

    fn run(&mut self) -> R<Done> {
        if self.predprop.is_some() {
            if let Some(po) = self.prep_prop_base()? {
                return Ok(Done::Fails(po));
            }
            self.completed_depth = Some(0);
            if self.cfg.limits.max_frames.is_some_and(|m| m == 0) {
                return Ok(Done::Bound(0));
            }
        }
        // With the predicate property a frame also has no state with a bad successor.
        let ahead = usize::from(self.predprop.is_some());
        self.extend();
        loop {
            loop {
                match self.block()? {
                    BlockResult::Failure(po) => return Ok(Done::Fails(po)),
                    BlockResult::Proved => return Ok(Done::Holds),
                    BlockResult::Success => {}
                }
                if let Some((bad, mut inputs)) = self.get_bad()? {
                    let state = crate::litvec::LitOrdVec::new(bad);
                    let depth = inputs.len().saturating_sub(1);
                    let tail = inputs.split_off(1.min(inputs.len()));
                    let input = inputs.pop().unwrap_or_default();
                    let mut po = ProofObligation::new(self.level(), state, input, depth, None);
                    po.tail = tail;
                    let id = self.pos.alloc(po);
                    self.add_obligation(id);
                } else {
                    break;
                }
            }
            let depth = self.level() + ahead;
            self.completed_depth = Some(depth);
            if self.cfg.limits.max_frames.is_some_and(|m| depth >= m) {
                return Ok(Done::Bound(depth));
            }
            self.extend();
            if self.propagate(None)? {
                return Ok(Done::Holds);
            }
            self.propagate_to_inf()?;
        }
    }

    /// The trace of the chain of obligations from `start` (a state with an initial state in
    /// it) to the bad state.
    fn build_trace(&mut self, start: PoId) -> R<Trace> {
        if let Some(cex) = self.localabs.as_ref().and_then(LocalAbs::cex) {
            // The path of the abstraction is not a counterexample; the unrolling gave one.
            let first = cex.state.into_iter().next().unwrap_or_default();
            return self.trace_of(&first, &cex.input);
        }
        let mut inputs_seq = Vec::new();
        let mut cur = Some(start);
        while let Some(id) = cur {
            let po = self.pos.get(id);
            inputs_seq.push(po.input.clone());
            inputs_seq.extend(po.tail.iter().cloned());
            cur = po.next;
        }
        let cube = self.pos.get(start).state.to_vec();
        self.trace_of(&cube, &inputs_seq)
    }

    /// The trace that starts in a state of `cube` (with an initial state in it) and has the
    /// inputs of each cycle.
    fn trace_of(&mut self, cube: &[Lit], inputs_seq: &[Vec<Lit>]) -> R<Trace> {
        let mut init = vec![false; self.ts.num_regs() as usize];
        if self.ctx.has_lit_init {
            assert!(
                self.init_check.solve(cube)?,
                "the first state of a counterexample has no initial state"
            );
            for &r in &self.ctx.regs {
                if let Some(i) = self.ctx.system_reg(r) {
                    init[i as usize] = self.init_check.sat_value(Lit::pos(r));
                }
            }
        } else {
            for &l in cube {
                if let Some(i) = self.ctx.system_reg(l.var()) {
                    init[i as usize] = !l.is_neg();
                }
            }
        }
        // Fixed values first; an initial literal reads registers that are not one, so the second
        // pass has the right values.
        for _ in 0..2 {
            let Ok(forced) = self.ts.forced_init(&init) else {
                panic!("the initial state has one value for each register");
            };
            for (i, f) in forced.into_iter().enumerate() {
                if let Some(v) = f {
                    init[i] = v;
                }
            }
        }
        let reg_ids: Vec<u32> = self
            .ctx
            .regs
            .iter()
            .filter_map(|&r| self.ctx.system_reg(r))
            .collect();
        let init = reg_ids.iter().map(|&r| init[r as usize]).collect();
        let input_ids: Vec<u32> = self
            .ctx
            .inputs
            .iter()
            .filter_map(|&v| match self.ts.kind(v.0) {
                Some(NodeKind::Input(i)) => Some(i),
                _ => None,
            })
            .collect();
        let inputs = inputs_seq
            .iter()
            .map(|lits| {
                input_ids
                    .iter()
                    .map(|&i| {
                        let node = self.ts.input_node(i);
                        lits.iter().any(|l| l.var().0 == node && !l.is_neg())
                    })
                    .collect()
            })
            .collect();
        Ok(Trace {
            reg_ids,
            init,
            input_ids,
            inputs,
            loop_start: None,
        })
    }

    pub(crate) fn add_obligation(&mut self, id: PoId) {
        self.obligations.add(&self.pos, id);
    }

    /// The literal of a system literal, for the callers that hand in clauses.
    #[must_use]
    pub fn sat_lit(l: TsLit) -> Lit {
        crate::ctx::sat_lit(l)
    }
}

enum Done {
    Fails(PoId),
    Holds,
    Bound(usize),
}
