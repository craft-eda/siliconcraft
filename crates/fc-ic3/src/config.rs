//! The options and the limits.
//!
//! The options and their defaults are those of `IC3Config` in `src/ic3/mod.rs` of rIC3
//! (BSD-3-Clause, see `LICENSE-RIC3`). The limits are ours: they count work, never time.

/// The options of the engine. `Default` has the defaults of rIC3.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch for each option of rIC3"
)]
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Dynamic generalisation: the depth of the counterexample to generalisation search follows
    /// the activity of the successor obligation.
    pub dynamic: bool,
    /// Counterexample to generalisation.
    pub ctg: bool,
    /// The most counterexamples to generalisation blocked before a literal is kept.
    pub ctg_max: usize,
    /// How many times a counterexample to generalisation may try to block its own predecessors.
    pub ctg_limit: usize,
    /// Counterexample to propagation.
    pub ctp: bool,
    /// Drop an obligation that has been tried more than 20 times (off with `dynamic`).
    pub drop_po: bool,
    /// Order the literals of a cube so that those of the parent lemma are dropped last.
    pub parent_lemma: bool,
    /// Internal signals: the gates that no input reaches are part of the state, so a lemma may
    /// be over them ("IC3 with Internal Signals", Dureja, Gurfinkel, Ivrii and Vizel, FMCAD
    /// 2021). Not with `abs_cst`, `abs_trans` or `pred_prop`.
    pub inn: bool,
    /// Predicate property: the bad literal is taken as an assumption of every frame, and a bad
    /// state is one with a successor where the bad literal is true. The base case is a query
    /// on the initial states. Not with `inn`.
    pub pred_prop: bool,
    /// Local abstraction of the assumptions: the predecessor of an obligation is lifted over
    /// the refined assumptions only. A path to an initial state is checked by unrolling the
    /// system, and the assumptions in the core of a refusal are refined. Not with `inn`.
    pub abs_cst: bool,
    /// Local abstraction of the transition relation: the predecessor is lifted over the
    /// refined next-state functions only (the same check and refinement). Not with `inn`.
    pub abs_trans: bool,
    /// The seed of the random choices.
    pub seed: u64,
    /// Which property of the system to check.
    pub property: u32,
    /// The limits of the run.
    pub limits: Limits,
    /// Check every lift by a fresh query: every state of the lifted cube, with the inputs of the
    /// model, is allowed and goes into the target. It panics on a lift that is wrong. Off in
    /// production runs, on in the tests.
    pub self_check: bool,
    /// Ask each unsatisfiable answer of GipSAT again on the solver that the caller gives, with
    /// all clauses of the solver and the temporary clauses, and its core alone: both must be
    /// unsatisfiable. It panics on a difference. The learnt clauses of GipSAT have no proof, so
    /// this is the check of its answers. Off in production runs, on in the tests.
    pub recheck_unsat: bool,
    /// Which SAT solver the frames of the engine have.
    pub solver: SolverKind,
    /// A planted mistake, for the tests that show the tests can fail.
    #[doc(hidden)]
    pub fault: Option<Fault>,
}

/// The SAT solver under the queries of the engine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SolverKind {
    /// The solver that the caller gives (`sc_sat::SatSolver`), with temporary clauses by an
    /// activation literal, a domain by `restrict_decisions` and a lift by a second call.
    #[default]
    Bat,
    /// GipSAT, the solver of rIC3 (`gipsat`): one solver for each frame that is never built
    /// again, temporary clauses without an activation literal, the domain by dependencies,
    /// partial models (`flip_to_none`) and the lift of rIC3. The check of an invariant still
    /// runs on the solver that the caller gives.
    Gip,
}

/// A mistake of the engine that a test can switch on. Each one changes one rule of the
/// algorithm; a result of a run with a fault is not to be used.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// A lemma is taken for a fact of the frame above it as well.
    LemmaInFrameAbove,
    /// The generalisation drops a literal without the relative induction query.
    GeneraliseWithoutRelativeCheck,
    /// The relative induction query of the generalisation is asked of frame 1, whatever the
    /// frame of the lemma.
    GeneraliseAtWrongFrame,
    /// The generalisation does not check for the initial states.
    NoInitCheckInMic,
    /// A lemma is pushed to the next frame without the query.
    PushWithoutCheck,
    /// Propagation says the frames converged when one lemma is left in a frame.
    EarlyConvergence,
    /// Lifting a predecessor does not keep the assumptions.
    LiftIgnoresAssumptions,
    /// No solver has the assumptions of the system.
    TransitionWithoutAssumptions,
    /// The query for a bad state has no assumptions.
    BadWithoutAssumptions,
    /// The predicate property has no base query: a bad initial state is not found.
    PredPropNoBase,
    /// The bad state of the predicate property is looked for on a solver without the lemmas.
    PredPropBadLemmasIgnored,
    /// The bad state of the predicate property is looked for with no assumption in the second
    /// cycle.
    PredPropSecondCycleFree,
    /// An abstract path to an initial state is taken for a counterexample without the check.
    LocalAbsTrustsCex,
    /// The check of an abstract path assumes none of the unrefined parts of the system.
    LocalAbsAssumesNothing,
    /// The check of an abstract path refines nothing.
    LocalAbsNoRefine,
    /// The next-state literal of an internal signal is the signal itself.
    InnNextIsCurrent,
    /// The initial value of an internal signal that the initial values of the registers fix is
    /// the opposite one.
    InnInitFlipped,
    /// The clauses of some gates have the second operand complemented, in every solver of the
    /// engine.
    WrongGate,
    /// A call that ends without an answer counts as unsatisfiable.
    ExhaustedIsUnsat,
    /// The search does not decide on the registers that a query needs: one that nothing implies
    /// reads false in the model, and a lemma over such registers may be unsatisfied. (One
    /// variable alone may be missing: when the rest is assigned, propagation gives it its value.)
    DomainMissesRegisters,
    /// The test for the initial states takes a state for a full one: a register that the cube
    /// does not name counts as false.
    PartialStateIsFull,
    /// The core of a call with a domain is read without the assumptions of the call.
    DomainCoreWithoutAssumptions,
    /// Two nodes have one variable in a solver: a node whose number is 3 more than a multiple of
    /// 4 takes the variable of the node before it, when that one has one.
    NodesShareVariable,
    /// A core is read with the numbering of the solver of the call before.
    CoreOfAnotherMap,
    /// The gate of the bad literal is missing from the cone, in the engine and in the replay
    /// of its trace alike: only the last check, over the whole system, can refuse the trace.
    ConeMissesGate,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            dynamic: false,
            ctg: true,
            ctg_max: 3,
            ctg_limit: 1,
            ctp: false,
            drop_po: true,
            parent_lemma: true,
            inn: false,
            pred_prop: false,
            abs_cst: false,
            abs_trans: false,
            seed: 0,
            property: 0,
            limits: Limits::default(),
            self_check: false,
            recheck_unsat: false,
            solver: SolverKind::Bat,
            fault: None,
        }
    }
}

impl Config {
    /// The defaults with `dynamic` on and `drop_po` off, as rIC3 does for `--dynamic`.
    #[must_use]
    pub fn dynamic() -> Self {
        Self {
            dynamic: true,
            drop_po: false,
            ..Self::default()
        }
    }
}

/// What the run may spend. The run stops with `Unknown` at a limit. No limit reads a clock. The
/// three queries of the final check of an invariant are not under these limits: only the job
/// bounds them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The most SAT calls.
    pub max_queries: Option<u64>,
    /// The most conflicts over all calls.
    pub max_conflicts: Option<u64>,
    /// The most conflicts of one call (its `Budget`).
    pub conflicts_per_query: Option<u64>,
    /// The highest frame: the run stops when the blocking phase of this frame is done.
    pub max_frames: Option<usize>,
    /// A solver is built again after this many temporary clauses (activation literals).
    pub renew_after: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_queries: None,
            max_conflicts: None,
            conflicts_per_query: None,
            max_frames: None,
            renew_after: 1000,
        }
    }
}
