//! Traces and their replay.

use crate::eval::lit_value;
use crate::{Cone, ConeWork, Init, Roots, Ts};
use std::fmt;

/// A run of the system over the part of it that a property depends on.
///
/// A trace lists the registers and the inputs it gives values for, by index among the
/// registers and inputs of the system (`reg_ids`, `input_ids`: strictly increasing). What it
/// does not list is irrelevant: [`replay`] looks at the cone of the property only, and refuses
/// a trace that leaves out a register or an input of that cone. [`Trace::extend`] makes a
/// trace over the whole design.
///
/// Cycle `t` has the registers `state(t)` and the inputs `inputs[t]`; `state(0)` is `init` and
/// `state(t + 1)` comes from the next-state literals in cycle `t`. A lasso has
/// `inputs.len() = T` cycles, and the state after cycle `T - 1` must equal `state(loop_start)`
/// **on the registers of the cone**: the cycles `loop_start..T` then repeat, and the rest of
/// the design can follow any input.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Trace {
    /// The registers that `init` gives values for: indices, strictly increasing.
    pub reg_ids: Vec<u32>,
    /// The value of each listed register in cycle 0, parallel to `reg_ids`. A register with a
    /// fixed initial value must have it (replay refuses another), a free one any.
    pub init: Vec<bool>,
    /// The inputs that each row of `inputs` gives values for: indices, strictly increasing.
    pub input_ids: Vec<u32>,
    /// The values of the listed inputs in each cycle, parallel to `input_ids`.
    pub inputs: Vec<Vec<bool>>,
    /// For a lasso: the first cycle of the loop. `None` for a safety trace.
    pub loop_start: Option<usize>,
}

impl Trace {
    /// A trace that lists the registers `0..init.len()` and the inputs `0..width` of the first
    /// cycle's row, for an engine that holds whole vectors.
    #[must_use]
    pub fn full(init: Vec<bool>, inputs: Vec<Vec<bool>>, loop_start: Option<usize>) -> Trace {
        let width = inputs.first().map_or(0, Vec::len);
        Trace {
            reg_ids: (0..init.len() as u32).collect(),
            init,
            input_ids: (0..width as u32).collect(),
            inputs,
            loop_start,
        }
    }

    /// The number of cycles.
    #[must_use]
    pub fn cycles(&self) -> usize {
        self.inputs.len()
    }

    /// The trace over the whole design: the registers and inputs that it lists keep their
    /// values, the others get an allowed one. An unlisted register with a fixed initial value
    /// takes it (an initial literal is computed from the others), a free one takes 0; an
    /// unlisted input takes 0.
    ///
    /// A counterexample stays one: the assumptions and the property read the cone only, which
    /// the trace has to list. A lasso closes on the registers of the cone, as before; the
    /// registers outside it are not made to close. Ids out of range are dropped.
    #[must_use]
    pub fn extend(&self, ts: &Ts) -> Trace {
        let (nr, ni) = (ts.num_regs() as usize, ts.num_inputs() as usize);
        let mut init: Vec<Option<bool>> = vec![None; nr];
        for (&r, &v) in self.reg_ids.iter().zip(&self.init) {
            if let Some(slot) = init.get_mut(r as usize) {
                *slot = Some(v);
            }
        }
        // Fixed values first, then the literal ones, which read the others.
        let mut state: Vec<bool> = (0..nr)
            .map(|r| match (init[r], ts.reg_init[r]) {
                (Some(v), _) => v,
                (None, Init::One) => true,
                _ => false,
            })
            .collect();
        let mut values = Vec::new();
        if ts.eval(&state, &vec![false; ni], &mut values).is_ok() {
            for r in 0..nr {
                if let (None, Init::Lit(l)) = (init[r], ts.reg_init[r]) {
                    state[r] = lit_value(&values, l);
                }
            }
        }
        let rows = self
            .inputs
            .iter()
            .map(|row| {
                let mut full = vec![false; ni];
                for (&i, &v) in self.input_ids.iter().zip(row) {
                    if let Some(slot) = full.get_mut(i as usize) {
                        *slot = v;
                    }
                }
                full
            })
            .collect();
        Trace {
            reg_ids: (0..nr as u32).collect(),
            init: state,
            input_ids: (0..ni as u32).collect(),
            inputs: rows,
            loop_start: self.loop_start,
        }
    }
}

/// The property a trace is a counterexample of.
#[derive(Copy, Clone, Eq, PartialEq, Debug, Hash)]
pub enum Target {
    /// Safety property `k`: the bad literal is true in the last cycle.
    Safety(u32),
    /// Justice property `k`: a lasso on which each justice and fairness literal is true in some
    /// cycle of the loop.
    Justice(u32),
}

/// The first rule that a trace breaks.
#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub enum ReplayError {
    /// The property does not exist.
    UnknownProperty,
    /// The trace has no cycle.
    NoCycle,
    /// `reg_ids` and `init` have not the same length.
    InitLength,
    /// Row `cycle` of `inputs` has not one entry per listed input.
    InputWidth {
        /// The cycle.
        cycle: usize,
    },
    /// `reg_ids` or `input_ids` is not strictly increasing, or names a register or input that
    /// the system does not have.
    BadIndex,
    /// A safety trace has a loop start.
    UnexpectedLoop,
    /// A justice trace has no loop start.
    MissingLoop,
    /// The loop start is not a cycle of the trace.
    LoopStartRange,
    /// The cone of the property reads register `reg`, which the trace does not list.
    MissingReg {
        /// The register index.
        reg: u32,
    },
    /// The cone of the property reads input `input`, which the trace does not list.
    MissingInput {
        /// The input index.
        input: u32,
    },
    /// The entry of register `reg` is not its initial value.
    InitValue {
        /// The register.
        reg: u32,
    },
    /// Assumption `index` is false in cycle `cycle`.
    Assumption {
        /// The cycle.
        cycle: usize,
        /// The assumption.
        index: u32,
    },
    /// The bad literal is false in the last cycle.
    NotBad,
    /// The state of the cone after the last cycle is not the state at the loop start.
    LoopNotClosed,
    /// Justice literal `index` is false in every cycle of the loop.
    JusticeNotMet {
        /// The position in the justice set.
        index: u32,
    },
    /// Fairness literal `index` is false in every cycle of the loop.
    FairnessNotMet {
        /// The fairness literal.
        index: u32,
    },
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplayError::UnknownProperty => write!(f, "the property does not exist"),
            ReplayError::NoCycle => write!(f, "the trace has no cycle"),
            ReplayError::InitLength => write!(f, "reg_ids and init differ in length"),
            ReplayError::InputWidth { cycle } => {
                write!(f, "cycle {cycle} has the wrong input width")
            }
            ReplayError::BadIndex => write!(f, "an index list is not increasing or out of range"),
            ReplayError::UnexpectedLoop => write!(f, "a safety trace has a loop start"),
            ReplayError::MissingLoop => write!(f, "a justice trace has no loop start"),
            ReplayError::LoopStartRange => write!(f, "the loop start is not a cycle"),
            ReplayError::MissingReg { reg } => {
                write!(f, "register {reg} is in the cone but not in the trace")
            }
            ReplayError::MissingInput { input } => {
                write!(f, "input {input} is in the cone but not in the trace")
            }
            ReplayError::InitValue { reg } => {
                write!(f, "register {reg} does not start at its initial value")
            }
            ReplayError::Assumption { cycle, index } => {
                write!(f, "assumption {index} is false in cycle {cycle}")
            }
            ReplayError::NotBad => write!(f, "the bad literal is false in the last cycle"),
            ReplayError::LoopNotClosed => write!(f, "the last state is not the loop start state"),
            ReplayError::JusticeNotMet { index } => {
                write!(f, "justice literal {index} is never true in the loop")
            }
            ReplayError::FairnessNotMet { index } => {
                write!(f, "fairness literal {index} is never true in the loop")
            }
        }
    }
}

impl std::error::Error for ReplayError {}

/// Replays traces of one system. It keeps the work space of the cones, so many traces cost one
/// set-up; [`replay`] makes one for a single trace (two arrays of one entry per node).
#[derive(Debug)]
pub struct Replayer<'a> {
    ts: &'a Ts,
    work: ConeWork,
}

/// `ids` is strictly increasing and below `count`.
fn ids_ok(ids: &[u32], count: u32) -> bool {
    ids.windows(2).all(|w| w[0] < w[1]) && ids.last().is_none_or(|&l| l < count)
}

impl<'a> Replayer<'a> {
    /// A replayer for `ts`.
    #[must_use]
    pub fn new(ts: &'a Ts) -> Replayer<'a> {
        Replayer {
            ts,
            work: ConeWork::new(ts),
        }
    }

    /// The cone that a replay of `target` reads, or `None` for a property that does not exist.
    pub fn cone(&mut self, target: Target) -> Option<Cone> {
        let roots = match target {
            Target::Safety(k) => Roots {
                safety: vec![k],
                justice: vec![],
            },
            Target::Justice(k) => Roots {
                safety: vec![],
                justice: vec![k],
            },
        };
        self.work.cone(self.ts, &roots).ok()
    }

    /// Decides, by evaluation alone, whether `trace` is a real counterexample of `target`.
    ///
    /// Rules, in the order they are checked: the property exists; the trace has a cycle and the
    /// right shape; the loop start fits the kind of property; the trace lists every register
    /// and input of the cone of the property; the initial state is allowed (every register of
    /// the cone has its initial value, a free one any); in every cycle up to and including the
    /// last one every assumption is true; for safety the bad literal is true in the last cycle;
    /// for justice the state of the cone after the last cycle equals the state at the loop
    /// start and each justice and fairness literal is true in some cycle from the loop start
    /// on. The cost is the cycles times the cone.
    ///
    /// # Errors
    ///
    /// The first rule that the trace breaks.
    #[allow(
        clippy::missing_panics_doc,
        reason = "indices are checked before they are used"
    )]
    pub fn replay(&mut self, target: Target, trace: &Trace) -> Result<(), ReplayError> {
        let ts = self.ts;
        let Some(cone) = self.cone(target) else {
            return Err(ReplayError::UnknownProperty);
        };
        let cycles = trace.inputs.len();
        if cycles == 0 {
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
        if !ids_ok(&trace.reg_ids, ts.num_regs()) || !ids_ok(&trace.input_ids, ts.num_inputs()) {
            return Err(ReplayError::BadIndex);
        }
        match (target, trace.loop_start) {
            (Target::Safety(_), Some(_)) => return Err(ReplayError::UnexpectedLoop),
            (Target::Justice(_), None) => return Err(ReplayError::MissingLoop),
            (Target::Justice(_), Some(l)) if l >= cycles => {
                return Err(ReplayError::LoopStartRange);
            }
            _ => {}
        }
        // Where each register and input of the cone is in the trace.
        let mut reg_col = Vec::with_capacity(cone.reg_nodes().len());
        for r in cone.reg_indices() {
            match trace.reg_ids.binary_search(&r) {
                Ok(c) => reg_col.push(c),
                Err(_) => return Err(ReplayError::MissingReg { reg: r }),
            }
        }
        let mut in_col = Vec::with_capacity(cone.input_nodes().len());
        for i in cone.input_indices() {
            match trace.input_ids.binary_search(&i) {
                Ok(c) => in_col.push(c),
                Err(_) => return Err(ReplayError::MissingInput { input: i }),
            }
        }
        let work = &self.work;
        let (n_in, n_reg) = (in_col.len(), reg_col.len());
        let first_and = 1 + ts.num_inputs + ts.num_regs();
        let val = |vals: &[bool], l: crate::Lit| -> bool {
            if l.node() == 0 {
                l.is_compl()
            } else {
                vals[work.local(l.node()).unwrap_or(0) as usize] ^ l.is_compl()
            }
        };
        let (justice, fairness) = match target {
            Target::Justice(k) => (ts.justice(k).unwrap_or(&[]), ts.fairness()),
            Target::Safety(_) => (&[][..], &[][..]),
        };
        let from = trace.loop_start.unwrap_or(0);
        let mut justice_seen = vec![false; justice.len()];
        let mut fairness_seen = vec![false; fairness.len()];
        let mut state: Vec<bool> = reg_col.iter().map(|&c| trace.init[c]).collect();
        let mut loop_state: Vec<bool> = Vec::new();
        let mut vals = vec![false; cone.len()];
        for (t, row) in trace.inputs.iter().enumerate() {
            if t == from {
                loop_state.clone_from(&state);
            }
            for (j, &c) in in_col.iter().enumerate() {
                vals[j] = row[c];
            }
            vals[n_in..n_in + n_reg].copy_from_slice(&state);
            for (p, &n) in cone.and_nodes().iter().enumerate() {
                let f = ts.ands[(n - first_and) as usize];
                let v = val(&vals, f[0]) && val(&vals, f[1]);
                vals[n_in + n_reg + p] = v;
            }
            if t == 0 {
                for (j, r) in cone.reg_indices().enumerate() {
                    let forced = match ts.reg_init[r as usize] {
                        Init::Zero => Some(false),
                        Init::One => Some(true),
                        Init::Free => None,
                        Init::Lit(l) => Some(val(&vals, l)),
                    };
                    if forced.is_some_and(|f| f != state[j]) {
                        return Err(ReplayError::InitValue { reg: r });
                    }
                }
            }
            if let Some(index) = ts.assumptions.iter().position(|&l| !val(&vals, l)) {
                return Err(ReplayError::Assumption {
                    cycle: t,
                    index: index as u32,
                });
            }
            if let Target::Safety(k) = target
                && t == cycles - 1
                && !val(&vals, ts.safety[k as usize])
            {
                return Err(ReplayError::NotBad);
            }
            if t >= from {
                for (seen, &l) in justice_seen.iter_mut().zip(justice) {
                    *seen |= val(&vals, l);
                }
                for (seen, &l) in fairness_seen.iter_mut().zip(fairness) {
                    *seen |= val(&vals, l);
                }
            }
            for (j, r) in cone.reg_indices().enumerate() {
                state[j] = val(&vals, ts.reg_next[r as usize]);
            }
        }
        if matches!(target, Target::Justice(_)) {
            if state != loop_state {
                return Err(ReplayError::LoopNotClosed);
            }
            if let Some(index) = justice_seen.iter().position(|&s| !s) {
                return Err(ReplayError::JusticeNotMet {
                    index: index as u32,
                });
            }
            if let Some(index) = fairness_seen.iter().position(|&s| !s) {
                return Err(ReplayError::FairnessNotMet {
                    index: index as u32,
                });
            }
        }
        Ok(())
    }
}

/// [`Replayer::replay`] for one trace.
///
/// # Errors
///
/// The first rule that the trace breaks.
pub fn replay(ts: &Ts, target: Target, trace: &Trace) -> Result<(), ReplayError> {
    Replayer::new(ts).replay(target, trace)
}
