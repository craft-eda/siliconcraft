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
use crate::certify::{InvariantError, check_invariant, check_trace, clauses_of_cubes};
use crate::config::{Config, Fault};
use crate::ctx::{Ctx, ts_lit, without_bad_gate};
use crate::frame::Frames;
use crate::lift::{Lifting, lifting};
use crate::localabs::LocalAbs;
use crate::predprop::PredProp;
use crate::proofoblig::{InputBits, PoArena, PoId, PoStats, ProofObligation, ProofObligationQueue};
use crate::solver::{Base, R, Shared, Slv, Stop};
use crate::unroll::Unroll;
use crate::utils::{Rng, Statistic};

/// What can go wrong besides a limit: the answer of the engine was refused by a check, or the
/// job was stopped.
#[derive(Debug)]
pub enum Ic3Error {
    /// The job was cancelled or used its budget.
    Job(Box<Diagnostic>),
    /// The property does not exist or the system is not one the engine reads.
    BadInput(&'static str),
    /// The trace of a failure is not a counterexample: an error of the engine.
    TraceRejected(fc_ts::ReplayError),
    /// The factory gave a solver that is not empty after a reset, or the same solver twice.
    SolverNotEmpty,
    /// The invariant failed one of the three queries: an error of the engine.
    InvariantRejected(InvariantError),
}

impl std::fmt::Display for Ic3Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ic3Error::Job(d) => write!(f, "job stopped: {}", d.message),
            Ic3Error::BadInput(s) => write!(f, "bad input: {s}"),
            Ic3Error::SolverNotEmpty => {
                write!(
                    f,
                    "the factory gave a solver that is not empty or is in use"
                )
            }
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
    /// How many frames there are, frame 0 too.
    pub frames: usize,
    /// The counters of the generalisation.
    pub statistic: Statistic,
}

pub struct Ic3<S: SatSolver> {
    pub(crate) cfg: Config,
    /// The system that the engine reads and its replay checks.
    pub(crate) ts: Ts,
    /// The system as it is, when the planted mistake `ConeMissesGate` makes `ts` another one.
    truth: Option<Ts>,
    pub(crate) ctx: Rc<Ctx>,
    pub(crate) sh: Rc<Shared<S>>,
    pub(crate) solvers: Vec<Slv>,
    pub(crate) inf_solver: Slv,
    pub(crate) inf_clauses: Vec<Vec<Lit>>,
    /// The solver that says whether a cube has an initial state: only when an initial value is a
    /// literal (`Ctx::has_lit_init`), else the fixed values say.
    pub(crate) init_check: Option<Slv>,
    pub(crate) lift: Box<dyn Lifting>,
    pub(crate) predprop: Option<PredProp<S>>,
    pub(crate) localabs: Option<LocalAbs<S>>,
    pub(crate) frame: Frames,
    pub(crate) pos: PoArena,
    pub(crate) obligations: ProofObligationQueue,
    pub(crate) activity: Activity,
    pub(crate) statistic: Statistic,
    pub(crate) rng: Rng,
    /// How many frames, from 0 on, have no bad state left. Frame `i` holds every state that an
    /// allowed path of `i` steps reaches, so no failure is at a depth below this count.
    clear_frames: usize,
    /// Whether the base query of the predicate property is done.
    base_done: bool,
    make: Rc<dyn Fn() -> S>,
}

/// Runs the engine on property `cfg.property` of `ts`. Every `Fails` is replayed on the system,
/// then checked over the whole system by `check_trace`, and every `Holds` is checked by three queries on a fresh solver before it is returned.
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
        let (engine_ts, truth) = match cfg.fault {
            Some(Fault::ConeMissesGate) => match without_bad_gate(ts, cfg.property) {
                Some(spoiled) => (spoiled, Some(ts.clone())),
                None => (ts.clone(), None),
            },
            _ => (ts.clone(), None),
        };
        let mut ctx = Ctx::new(&engine_ts, cfg.property)
            .ok_or(Ic3Error::BadInput("no such safety property"))?;
        if cfg.fault == Some(Fault::WrongGate) {
            ctx.spoil_gates();
        }
        if cfg.fault == Some(Fault::NodesShareVariable) {
            ctx.share_gip_variables();
        }
        if cfg.inn {
            let mut u = Unroll::new(&Rc::new(ctx));
            u.unroll();
            ctx = u.internal_signals(cfg.fault);
        }
        let ctx = Rc::new(ctx);
        let make: Rc<dyn Fn() -> S> = Rc::new(make);
        let sh = Rc::new(Shared::new(make.clone(), job.clone(), cfg).map_err(set_up)?);
        let assume = cfg.fault != Some(Fault::TransitionWithoutAssumptions);
        let inf_solver = sh
            .frame_solver(&ctx, Base::Plain, Vec::new(), assume)
            .map_err(set_up)?;
        let init_check = if ctx.has_lit_init {
            Some(
                sh.frame_solver(&ctx, Base::InitOnly, Vec::new(), true)
                    .map_err(set_up)?,
            )
        } else {
            None
        };
        let lift = lifting(&ctx, &sh).map_err(set_up)?;
        let predprop = if cfg.pred_prop {
            Some(PredProp::new(&ctx, &sh, cfg.fault).map_err(set_up)?)
        } else {
            None
        };
        let localabs = if cfg.abs_cst || cfg.abs_trans {
            Some(LocalAbs::new(&ctx, cfg, &sh).map_err(set_up)?)
        } else {
            None
        };
        Ok(Self {
            frame: Frames::new(&ctx),
            activity: Activity::new(&ctx),
            rng: Rng::new(cfg.seed),
            cfg: cfg.clone(),
            ts: engine_ts,
            truth,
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
            clear_frames: 0,
            base_done: false,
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

    /// The work of the SAT solvers of the run: the frames, the infinite frame, the test for the
    /// initial states and the lift. The counts of the final check are not in it.
    #[must_use]
    pub fn solver_stats(&self) -> sc_sat::SatStats {
        let mut t = sc_sat::SatStats::default();
        let parts = self
            .solvers
            .iter()
            .chain(std::iter::once(&self.inf_solver).chain(&self.init_check))
            .map(|s| s.stats())
            .chain([self.lift.stats()]);
        for s in parts {
            t.calls += s.calls;
            t.conflicts += s.conflicts;
            t.propagations += s.propagations;
            t.decisions += s.decisions;
        }
        t
    }

    /// What the proof obligations of the run hold.
    #[must_use]
    pub fn po_stats(&self) -> PoStats {
        self.pos.stats()
    }

    /// The gates whose clauses are in the solvers of the frames, and the gates the solvers
    /// would have with the whole cone loaded in each.
    #[must_use]
    pub fn frame_gates(&self) -> (usize, usize) {
        let loaded = self.solvers.iter().map(|s| s.gates_loaded()).sum();
        (loaded, self.solvers.len() * self.ctx.gates.len())
    }

    /// Takes the engine apart, one part after the other, and says what each held, in bytes that
    /// `live` reports (for a measurement: the caller installs the counting allocator). The
    /// counts say what the bytes are made of.
    #[doc(hidden)]
    #[must_use]
    pub fn into_heap_parts(self, live: &dyn Fn() -> isize) -> crate::heap::HeapParts {
        let mut h = crate::heap::HeapParts::default();
        let Self {
            ts,
            truth,
            ctx,
            sh,
            solvers,
            inf_solver,
            inf_clauses,
            init_check,
            lift,
            predprop,
            localabs,
            frame,
            pos,
            obligations,
            activity,
            ..
        } = self;
        for s in solvers {
            s.heap_parts(live, &mut h);
        }
        inf_solver.heap_parts(live, &mut h);
        if let Some(s) = init_check {
            s.heap_parts(live, &mut h);
        }
        lift.heap_parts(live, &mut h);
        h.drop_part("other engines", live, (predprop, localabs));
        h.drop_part("lemmas of the frames", live, frame);
        h.drop_part("obligations", live, (pos, obligations));
        h.drop_part("lemma clauses of the infinite frame", live, inf_clauses);
        h.drop_part("activity", live, activity);
        h.drop_part("copy of the system", live, (ts, truth));
        h.drop_part("cone of the property", live, (ctx, sh));
        h
    }

    /// The variables of the solvers of the frames, and the variables that a variable for every
    /// node of the cone would make.
    #[must_use]
    pub fn frame_variables(&self) -> (usize, usize) {
        let made = self.solvers.iter().map(|s| s.num_vars() as usize).sum();
        (made, self.solvers.len() * self.ctx.num_vars as usize)
    }

    pub(crate) fn level(&self) -> usize {
        self.solvers.len() - 1
    }

    pub(crate) fn fault(&self, f: Fault) -> bool {
        self.cfg.fault == Some(f)
    }

    /// Adds the solver of the next frame.
    fn extend(&mut self) -> R<()> {
        let nl = self.solvers.len();
        let base = if nl == 0 { Base::Init } else { Base::Plain };
        let clauses = self.inf_clauses.clone();
        let assume = !self.fault(Fault::TransitionWithoutAssumptions);
        // The solver of rIC3 is a copy of the solver of the infinite frame, with what it learnt.
        let copy = if nl > 0 {
            self.inf_solver.next_frame()
        } else {
            None
        };
        let solver = match copy {
            Some(s) => s,
            None => self.sh.frame_solver(&self.ctx, base, clauses, assume)?,
        };
        self.solvers.push(solver);
        self.frame.extend();
        if let Some(pp) = self.predprop.as_mut() {
            pp.extend(nl == 0, &self.inf_clauses)?;
        }
        if self.level() == 0 {
            for c in self.ctx.init_cubes() {
                self.add_lemma(0, vec![c], false, None);
            }
        }
        Ok(())
    }

    /// Whether the cube has an initial state in it: the test of every place that keeps a
    /// lemma away from the initial states. With initial values that are literals it is a query.
    pub(crate) fn intersects_init(&mut self, cube: &[Lit]) -> R<bool> {
        if self.fault(Fault::PartialStateIsFull) {
            let named: std::collections::BTreeSet<_> = cube.iter().map(|l| l.var()).collect();
            let free = self.ctx.regs.iter().filter(|r| !named.contains(r));
            let full: Vec<Lit> = free.map(|&r| Lit::neg(r)).chain(cube.to_vec()).collect();
            if !self.ctx.cube_subsume_init(&full) {
                return Ok(false);
            }
        }
        if !self.ctx.cube_subsume_init(cube) {
            return Ok(false);
        }
        if !self.ctx.has_lit_init {
            return Ok(true);
        }
        self.init_solver()?.solve(cube)
    }

    fn init_solver(&mut self) -> R<&mut Slv> {
        match &mut self.init_check {
            Some(s) => Ok(s),
            None => Err(Stop::Solver),
        }
    }

    /// Runs to an answer. A call after `Unknown` goes on with the frames there are; when the run
    /// stopped at `max_frames`, it opens the next one. The counts of work go on as well.
    ///
    /// # Errors
    ///
    /// See [`check`].
    pub fn check(&mut self) -> Result<Outcome, Ic3Error> {
        match self.run().and_then(|done| self.evidence(done)) {
            Ok(answer) => answer,
            Err(stop) => self.stopped(stop),
        }
    }

    /// The outcome of a run with its evidence, checked. The outer error is a stop of the run.
    fn evidence(&mut self, done: Done) -> R<Result<Outcome, Ic3Error>> {
        Ok(match done {
            Done::Fails(po) => {
                let trace = self.build_trace(po)?;
                let target = fc_ts::Target::Safety(self.cfg.property);
                // The last check reads the whole system, with nothing of the cone.
                let truth = self.truth.as_ref().unwrap_or(&self.ts);
                replay(&self.ts, target, &trace)
                    .and_then(|()| check_trace(truth, self.cfg.property, &trace))
                    .map_err(Ic3Error::TraceRejected)
                    .map(|()| Outcome::Fails(trace))
            }
            Done::Holds => {
                let mut inv = clauses_of_cubes(&self.inner_invariant()?);
                if self.predprop.is_some() {
                    // The frames hold states where the bad literal is false: it is part of
                    // the invariant.
                    inv.clauses.push(vec![ts_lit(!self.ctx.bad)]);
                }
                let make = self.make.clone();
                match check_invariant(&self.ts, self.cfg.property, &inv, &*make, &self.sh.job) {
                    Ok(()) => Ok(Outcome::Holds(Proof::Invariant(inv))),
                    Err(InvariantError::NoAnswer) => return Err(Stop::Limit),
                    Err(InvariantError::Job(d)) => return Err(Stop::Job(d)),
                    Err(InvariantError::SolverNotEmpty) => return Err(Stop::Solver),
                    Err(e) => Err(Ic3Error::InvariantRejected(e)),
                }
            }
            Done::Bound => Ok(self.unknown()),
        })
    }

    /// What a run that stopped before it knew gives.
    fn stopped(&self, stop: Stop) -> Result<Outcome, Ic3Error> {
        match stop {
            Stop::Limit => Ok(self.unknown()),
            Stop::Job(d) => Err(Ic3Error::Job(d)),
            Stop::Solver => Err(Ic3Error::SolverNotEmpty),
        }
    }

    fn unknown(&self) -> Outcome {
        Outcome::Unknown {
            // With the predicate property a cleared frame has no bad state one step ahead either.
            bound: if self.predprop.is_none() {
                self.clear_frames.checked_sub(1)
            } else {
                self.base_done.then_some(self.clear_frames)
            },
        }
    }

    /// Blocks and propagates until an answer. It goes on from the frames of an earlier call, if
    /// any.
    fn run(&mut self) -> R<Done> {
        if self.predprop.is_some() && !self.base_done {
            if let Some(po) = self.prep_prop_base()? {
                return Ok(Done::Fails(po));
            }
            self.base_done = true;
        }
        loop {
            if self.clear_frames == self.solvers.len() {
                self.extend()?;
                if self.level() > 0 {
                    if self.propagate(None)? {
                        return Ok(Done::Holds);
                    }
                    self.propagate_to_inf()?;
                }
            }
            loop {
                match self.block()? {
                    BlockResult::Failure(po) => return Ok(Done::Fails(po)),
                    BlockResult::Proved => return Ok(Done::Holds),
                    BlockResult::Success => {}
                }
                let Some((bad, mut inputs)) = self.get_bad()? else {
                    break;
                };
                let state = crate::litvec::LitOrdVec::new(bad);
                let depth = inputs.len().saturating_sub(1);
                let tail = inputs.split_off(1.min(inputs.len()));
                let bits = |lits: &[Lit]| InputBits::from_lits(&self.ctx.inputs, lits);
                let input = bits(&inputs.pop().unwrap_or_default());
                let mut po = ProofObligation::new(self.level(), state, input, depth, None);
                po.tail = tail.iter().map(|t| bits(t)).collect();
                let id = self.pos.alloc(po);
                self.add_obligation(id);
                self.pos.release(id);
            }
            self.clear_frames = self.solvers.len();
            if let Some(highest) = self.cfg.limits.max_frames
                && highest < self.clear_frames
            {
                return Ok(Done::Bound);
            }
        }
    }

    /// The trace of the chain of obligations from `start` (a state with an initial state in
    /// it) to the bad state.
    fn build_trace(&mut self, start: PoId) -> R<Trace> {
        if let Some(cex) = self.localabs.as_ref().and_then(LocalAbs::cex) {
            // The path of the abstraction is not a counterexample; the unrolling gave one.
            let first = cex.state.into_iter().next().unwrap_or_default();
            let inputs: Vec<InputBits> = cex
                .input
                .iter()
                .map(|c| InputBits::from_lits(&self.ctx.inputs, c))
                .collect();
            return self.trace_of(&first, &inputs);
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
    fn trace_of(&mut self, cube: &[Lit], inputs_seq: &[InputBits]) -> R<Trace> {
        let mut init = vec![false; self.ts.num_regs() as usize];
        if self.ctx.has_lit_init {
            assert!(
                self.init_solver()?.solve(cube)?,
                "the first state of a counterexample has no initial state"
            );
            let ctx = self.ctx.clone();
            let solver = self.init_solver()?;
            for &r in &ctx.regs {
                if let Some(i) = ctx.system_reg(r) {
                    init[i as usize] = solver.sat_value(Lit::pos(r)).unwrap_or(false);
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
        // The system input and the position in `Ctx::inputs` of each input that the trace lists.
        let cols: Vec<(u32, usize)> = self
            .ctx
            .inputs
            .iter()
            .enumerate()
            .filter_map(|(pos, &v)| match self.ts.kind(v.0) {
                Some(NodeKind::Input(i)) => Some((i, pos)),
                _ => None,
            })
            .collect();
        let input_ids: Vec<u32> = cols.iter().map(|&(i, _)| i).collect();
        let inputs = inputs_seq
            .iter()
            .map(|bits| cols.iter().map(|&(_, pos)| bits.get(pos)).collect())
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
        self.obligations.add(&mut self.pos, id);
    }

    /// The literal of a system literal, for the callers that hand in clauses.
    #[must_use]
    pub fn sat_lit(l: TsLit) -> Lit {
        crate::ctx::sat_lit(l)
    }
}

#[derive(Clone, Copy)]
enum Done {
    Fails(PoId),
    Holds,
    /// The blocking phase of the highest frame that the limits allow is done.
    Bound,
}

/// The error of a stop while the solvers of a run are made.
fn set_up(stop: Stop) -> Ic3Error {
    match stop {
        Stop::Job(d) => Ic3Error::Job(d),
        Stop::Solver | Stop::Limit => Ic3Error::SolverNotEmpty,
    }
}
