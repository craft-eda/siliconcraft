//! The check of an invariant by three queries, each on a fresh solver, written apart from the
//! engine: it uses no `Ctx`, no cone, no encoder and no solver of the run.
//!
//! An *allowed* cycle is one in which every assumption is true. An invariant `I` is a set of
//! clauses over nodes of the system, so a clause may depend on the inputs of its cycle. `I` is
//! accepted when
//!
//! 1. an allowed cycle from an initial state satisfies `I`,
//! 2. an allowed cycle that satisfies `I`, followed by an allowed cycle with inputs of its own,
//!    gives one that satisfies `I`,
//! 3. an allowed cycle that satisfies `I` has the bad literal false.
//!
//! Every cycle of a path that counts is allowed, the failing one too, so by induction over the
//! cycles each of them satisfies `I` and none is bad. `I` says nothing of a cycle that is not
//! allowed. The role of `src/transys/certify.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).

use fc_ts::{Init, Invariant, Lit as TsLit, ReplayError, Trace, Ts, lit_value};
use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{Budget, Lit, SatResult, SatSolver, Var};

use crate::ctx::ts_lit;

/// Why an invariant is refused.
#[derive(Debug, PartialEq)]
pub enum InvariantError {
    /// A literal of a clause names no node of the system.
    NotANode,
    /// The safety property does not exist.
    NoProperty,
    /// An allowed cycle from an initial state does not satisfy the invariant.
    InitNotIncluded,
    /// An allowed cycle after one that satisfies the invariant does not satisfy it.
    NotInductive,
    /// An allowed cycle that satisfies the invariant has the bad literal true.
    NotSafe,
    /// A query ended without an answer.
    NoAnswer,
    /// A solver of the factory is not empty after a reset.
    SolverNotEmpty,
    /// The job stopped the check.
    Job(Box<Diagnostic>),
}

/// The clauses of the invariant that the cubes of the lemmas give.
pub(crate) fn clauses_of_cubes(cubes: &[Vec<Lit>]) -> Invariant {
    Invariant {
        clauses: cubes
            .iter()
            .map(|c| c.iter().map(|&l| ts_lit(!l)).collect())
            .collect(),
    }
}

/// The clauses of some cycles of a whole system, made here from the arrays of `Ts`: no cone, no
/// part of the engine, no shared gate encoder. Each cycle has variables of its own. A node of a
/// cycle gets a variable when a constraint names it, and then its definition: the clauses of a
/// gate, the link of a register to the next-state literal of the cycle before (from cycle 1 on),
/// the initial value of a register of cycle 0 (when the cycles start in the initial states), and
/// the constant. So the solver has the part of the system that the assumptions, the clauses of
/// the invariant and the bad literal reach, through gates and registers, and nothing else: a
/// node that no constraint reaches has no effect on whether the clauses are satisfiable.
struct Cycles<'a, S> {
    ts: &'a Ts,
    sat: S,
    /// For each cycle and node: 0 or the variable plus one.
    slot: Vec<Vec<u32>>,
    /// The nodes that have a variable and no definition yet, with their cycle.
    pending: Vec<(u32, u32)>,
    /// The registers of cycle 0 have their initial values.
    start: bool,
}

impl<'a, S: SatSolver> Cycles<'a, S> {
    /// `count` cycles in a row, with the assumptions of the system in each of them, on a solver
    /// of `make` that is emptied first: a clause of another use would exclude cycles.
    fn new(
        ts: &'a Ts,
        count: u32,
        start: bool,
        make: &dyn Fn() -> S,
    ) -> Result<Self, InvariantError> {
        let mut sat = make();
        sat.reset();
        if sat.num_vars() != 0 {
            return Err(InvariantError::SolverNotEmpty);
        }
        let mut s = Self {
            ts,
            sat,
            slot: vec![vec![0; ts.num_nodes() as usize]; count as usize],
            pending: Vec::new(),
            start,
        };
        for c in 0..count {
            for &a in ts.assumptions() {
                let a = s.lit(c, a);
                s.sat.add_clause(&[a]);
            }
        }
        Ok(s)
    }

    /// The literal of `l` in cycle `cycle`; a node that has no variable gets one and is to be
    /// defined.
    fn lit(&mut self, cycle: u32, l: TsLit) -> Lit {
        let entry = &mut self.slot[cycle as usize][l.node() as usize];
        if *entry == 0 {
            let v = self.sat.new_var();
            *entry = v.0 + 1;
            self.pending.push((cycle, l.node()));
        }
        Lit::new(Var(*entry - 1), !l.is_compl())
    }

    /// The definitions of the nodes that have a variable and none yet, and of the nodes that
    /// they name.
    fn define(&mut self) {
        let first_reg = 1 + self.ts.num_inputs();
        while let Some((cycle, node)) = self.pending.pop() {
            let o = self.lit(cycle, TsLit::new(node, false));
            if node == 0 {
                self.sat.add_clause(&[!o]);
            } else if let Some([x, y]) = self.ts.and_fanins(node) {
                let (x, y) = (self.lit(cycle, x), self.lit(cycle, y));
                self.sat.add_clause(&[x, !o]);
                self.sat.add_clause(&[y, !o]);
                self.sat.add_clause(&[!x, !y, o]);
            } else if node >= first_reg && node - first_reg < self.ts.num_regs() {
                let r = (node - first_reg) as usize;
                if cycle > 0 {
                    let before = self.lit(cycle - 1, self.ts.reg_nexts()[r]);
                    self.equal(o, before);
                } else if self.start {
                    match self.ts.reg_inits()[r] {
                        Init::Zero => self.sat.add_clause(&[!o]),
                        Init::One => self.sat.add_clause(&[o]),
                        Init::Free => {}
                        Init::Lit(l) => {
                            let value = self.lit(0, l);
                            self.equal(o, value);
                        }
                    }
                }
            }
        }
    }

    fn equal(&mut self, a: Lit, b: Lit) {
        self.sat.add_clause(&[!a, b]);
        self.sat.add_clause(&[a, !b]);
    }

    /// Every clause of `inv` is true in `cycle`.
    fn satisfies(&mut self, cycle: u32, inv: &Invariant) {
        for clause in &inv.clauses {
            let c: Vec<Lit> = clause.iter().map(|&l| self.lit(cycle, l)).collect();
            self.sat.add_clause(&c);
        }
    }

    /// Some clause of `inv` is false in `cycle`: a selector for each clause implies that all its
    /// literals are false, and one selector is true.
    fn violates(&mut self, cycle: u32, inv: &Invariant) {
        let mut selectors = Vec::with_capacity(inv.clauses.len());
        for clause in &inv.clauses {
            let selector = Lit::pos(self.sat.new_var());
            for &l in clause {
                let l = self.lit(cycle, l);
                self.sat.add_clause(&[!selector, !l]);
            }
            selectors.push(selector);
        }
        self.sat.add_clause(&selectors);
    }

    /// `refused` when the clauses are satisfiable. Only the answer "unsatisfiable" passes.
    fn excluded(mut self, refused: InvariantError, job: &Job) -> Result<(), InvariantError> {
        self.define();
        match self.sat.solve(&[], Budget::UNLIMITED, job) {
            Ok(SatResult::Unsat(_)) => Ok(()),
            Ok(SatResult::Sat(_)) => Err(refused),
            Ok(SatResult::Exhausted) => Err(InvariantError::NoAnswer),
            Err(d) => Err(InvariantError::Job(Box::new(d))),
        }
    }
}

/// Checks `inv` for safety property `property` of `ts` by three queries, each on a fresh
/// solver of `make`. The literals of the clauses may be over any node of the system.
///
/// # Errors
///
/// The first query that fails, or that has no answer.
pub fn check_invariant<S: SatSolver>(
    ts: &Ts,
    property: u32,
    inv: &Invariant,
    make: &dyn Fn() -> S,
    job: &Job,
) -> Result<(), InvariantError> {
    let bad = *ts
        .safety()
        .get(property as usize)
        .ok_or(InvariantError::NoProperty)?;
    if !inv.clauses.iter().flatten().all(|&l| ts.has_lit(l)) {
        return Err(InvariantError::NotANode);
    }
    let mut first = Cycles::new(ts, 1, true, make)?;
    first.violates(0, inv);
    first.excluded(InvariantError::InitNotIncluded, job)?;

    let mut step = Cycles::new(ts, 2, false, make)?;
    step.satisfies(0, inv);
    step.violates(1, inv);
    step.excluded(InvariantError::NotInductive, job)?;

    let mut last = Cycles::new(ts, 1, false, make)?;
    last.satisfies(0, inv);
    let bad = last.lit(0, bad);
    last.sat.add_clause(&[bad]);
    last.excluded(InvariantError::NotSafe, job)
}

/// The witness system of a certificate for `certifaiger` (Yu, Biere and Heljanko), as rIC3
/// writes it (`Ic3::proof`): the system itself, with one property that is true in a cycle
/// where the bad literal is true, or an assumption is false, or the invariant is false. The
/// model is `ts` and the witness is this system; the witness has the property `0` only.
///
/// `Proof` of the system: when the invariant is right, no allowed reachable cycle makes this
/// property true.
///
/// # Errors
///
/// A diagnostic when `ts` has no such property, a literal of a clause names no node, or the system cannot be built (an initial value that is a literal has no AIGER
/// form).
pub fn witness(ts: &Ts, property: u32, inv: &Invariant) -> Result<Ts, Diagnostic> {
    use fc_ts::TsBuilder;
    let err = |m: &str| Diagnostic::new(fc_ts::codes::FCT0001, m.to_owned());
    let bad = *ts
        .safety()
        .get(property as usize)
        .ok_or_else(|| err("no such property"))?;
    let mut b = TsBuilder::new(ts.num_inputs(), ts.num_regs());
    for node in 1 + ts.num_inputs() + ts.num_regs()..ts.num_nodes() {
        if let Some([x, y]) = ts.and_fanins(node) {
            b.and(x, y);
        }
    }
    for r in 0..ts.num_regs() {
        b.set_next(r, ts.reg_nexts()[r as usize]);
        b.set_init(r, ts.reg_inits()[r as usize]);
    }
    for &a in ts.assumptions() {
        b.assume(a);
    }
    let mut any = bad;
    for &a in ts.assumptions() {
        any = b.or(any, !a);
    }
    for clause in &inv.clauses {
        let mut cube = fc_ts::Lit::TRUE;
        for &l in clause {
            if !ts.has_lit(l) {
                return Err(err("a literal of a clause names no node"));
            }
            cube = b.and(cube, !l);
        }
        any = b.or(any, cube);
    }
    b.safety(any);
    b.build()
        .map_err(|ds| ds.into_iter().next().unwrap_or_else(|| err("bad witness")))
}

/// The last check of a counterexample, written apart from the engine and from `fc_ts::replay`:
/// no cone, no `Ctx`. The trace is extended over the whole system (`Trace::extend`: what it
/// does not list takes an allowed value), and the whole system is evaluated with `Ts::eval` in
/// every cycle. The registers have their initial values, every assumption is true in every
/// cycle up to and including the last, and the bad literal is true in the last one. A gate
/// that a cone leaves out of the engine and of `replay` alike is evaluated here.
///
/// # Errors
///
/// The first rule that the trace breaks, as `fc_ts::replay` names it.
pub fn check_trace(ts: &Ts, property: u32, trace: &Trace) -> Result<(), ReplayError> {
    let Some(&bad) = ts.safety().get(property as usize) else {
        return Err(ReplayError::UnknownProperty);
    };
    if trace.loop_start.is_some() {
        return Err(ReplayError::UnexpectedLoop);
    }
    if trace.inputs.is_empty() {
        return Err(ReplayError::NoCycle);
    }
    if trace.reg_ids.len() != trace.init.len() {
        return Err(ReplayError::InitLength);
    }
    if let Some(cycle) = trace
        .inputs
        .iter()
        .position(|row| row.len() != trace.input_ids.len())
    {
        return Err(ReplayError::InputWidth { cycle });
    }
    let full = trace.extend(ts);
    let listed = |r: usize| trace.reg_ids.binary_search(&(r as u32)).is_ok();
    let mut state = full.init.clone();
    let mut values = Vec::new();
    let last = full.inputs.len() - 1;
    for (t, row) in full.inputs.iter().enumerate() {
        ts.eval(&state, row, &mut values)
            .map_err(|_| ReplayError::BadIndex)?;
        if t == 0 {
            for (r, init) in ts.reg_inits().iter().enumerate() {
                // An unlisted register with an initial literal was set by `extend`.
                let forced = match *init {
                    Init::Zero => Some(false),
                    Init::One => Some(true),
                    Init::Free => None,
                    Init::Lit(l) => listed(r).then(|| lit_value(&values, l)),
                };
                if forced.is_some_and(|f| f != state[r]) {
                    return Err(ReplayError::InitValue { reg: r as u32 });
                }
            }
        }
        if let Some(index) = ts
            .assumptions()
            .iter()
            .position(|&l| !lit_value(&values, l))
        {
            return Err(ReplayError::Assumption {
                cycle: t,
                index: index as u32,
            });
        }
        if t == last && !lit_value(&values, bad) {
            return Err(ReplayError::NotBad);
        }
        state = ts.next_state(&values);
    }
    Ok(())
}
