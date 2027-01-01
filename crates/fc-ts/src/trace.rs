//! Traces and their replay.

use crate::Ts;
use crate::eval::lit_value;
use std::fmt;

/// A run of the system: the initial state, the inputs of each cycle, and for a liveness
/// counterexample the cycle where the loop starts.
///
/// Cycle `t` has the registers `state(t)` and the inputs `inputs[t]`; `state(0)` is `init` and
/// `state(t + 1)` comes from the next-state literals in cycle `t`. A lasso has `inputs.len() = T`
/// cycles, and the state after cycle `T - 1` must equal `state(loop_start)`: the cycles
/// `loop_start..T` repeat forever.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Trace {
    /// The value of every register in cycle 0: one entry per register, also for the registers
    /// whose initial value is fixed (replay refuses a wrong entry).
    pub init: Vec<bool>,
    /// The inputs of each cycle: `num_inputs` entries each.
    pub inputs: Vec<Vec<bool>>,
    /// For a lasso: the first cycle of the loop. `None` for a safety trace.
    pub loop_start: Option<usize>,
}

impl Trace {
    /// The number of cycles.
    #[must_use]
    pub fn cycles(&self) -> usize {
        self.inputs.len()
    }
}

/// The property a trace is a counterexample of.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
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
    /// `init` has not one entry per register.
    InitLength,
    /// Cycle `cycle` has not one entry per input.
    InputWidth {
        /// The cycle.
        cycle: usize,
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
    /// A safety trace has a loop start.
    UnexpectedLoop,
    /// A justice trace has no loop start.
    MissingLoop,
    /// The loop start is not a cycle of the trace.
    LoopStartRange,
    /// The state after the last cycle is not the state at the loop start.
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
            ReplayError::InitLength => write!(f, "the initial state has the wrong length"),
            ReplayError::InputWidth { cycle } => {
                write!(f, "cycle {cycle} has the wrong input width")
            }
            ReplayError::InitValue { reg } => {
                write!(f, "register {reg} does not start at its initial value")
            }
            ReplayError::Assumption { cycle, index } => {
                write!(f, "assumption {index} is false in cycle {cycle}")
            }
            ReplayError::NotBad => write!(f, "the bad literal is false in the last cycle"),
            ReplayError::UnexpectedLoop => write!(f, "a safety trace has a loop start"),
            ReplayError::MissingLoop => write!(f, "a justice trace has no loop start"),
            ReplayError::LoopStartRange => write!(f, "the loop start is not a cycle"),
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

/// Decides, by evaluation alone, whether `trace` is a real counterexample of `target`.
///
/// Rules, in the order they are checked: the property exists; the trace has a cycle and the
/// right shape; the initial state is allowed (every register has its initial value, a free one
/// any); in every cycle up to and including the last one every assumption is true; for safety
/// the bad literal is true in the last cycle and there is no loop start; for justice the state
/// after the last cycle equals the state at the loop start and each justice and fairness
/// literal is true in some cycle from the loop start on. The cost is the cycles times the
/// design.
///
/// # Errors
///
/// The first rule that the trace breaks.
pub fn replay(ts: &Ts, target: Target, trace: &Trace) -> Result<(), ReplayError> {
    match target {
        Target::Safety(k) if k as usize >= ts.safety.len() => {
            return Err(ReplayError::UnknownProperty);
        }
        Target::Justice(k) if k >= ts.num_justice() => return Err(ReplayError::UnknownProperty),
        _ => {}
    }
    let cycles = trace.inputs.len();
    if cycles == 0 {
        return Err(ReplayError::NoCycle);
    }
    if trace.init.len() != ts.reg_next.len() {
        return Err(ReplayError::InitLength);
    }
    if let Some(cycle) = trace
        .inputs
        .iter()
        .position(|row| row.len() != ts.num_inputs as usize)
    {
        return Err(ReplayError::InputWidth { cycle });
    }
    match (target, trace.loop_start) {
        (Target::Safety(_), Some(_)) => return Err(ReplayError::UnexpectedLoop),
        (Target::Justice(_), None) => return Err(ReplayError::MissingLoop),
        (Target::Justice(_), Some(l)) if l >= cycles => return Err(ReplayError::LoopStartRange),
        _ => {}
    }
    for (r, forced) in ts.forced_init(&trace.init).into_iter().enumerate() {
        if forced.is_some_and(|v| v != trace.init[r]) {
            return Err(ReplayError::InitValue { reg: r as u32 });
        }
    }
    let (justice, fairness) = match target {
        Target::Justice(k) => (ts.justice(k), ts.fairness()),
        Target::Safety(_) => (&[][..], &[][..]),
    };
    let from = trace.loop_start.unwrap_or(0);
    let mut justice_seen = vec![false; justice.len()];
    let mut fairness_seen = vec![false; fairness.len()];
    let mut state = trace.init.clone();
    let mut loop_state = Vec::new();
    let mut values = Vec::new();
    for (t, row) in trace.inputs.iter().enumerate() {
        if t == from {
            loop_state.clone_from(&state);
        }
        ts.eval(&state, row, &mut values);
        if let Some(index) = ts.assumptions.iter().position(|&l| !lit_value(&values, l)) {
            return Err(ReplayError::Assumption {
                cycle: t,
                index: index as u32,
            });
        }
        if let Target::Safety(k) = target
            && t == cycles - 1
            && !lit_value(&values, ts.safety[k as usize])
        {
            return Err(ReplayError::NotBad);
        }
        if t >= from {
            for (seen, &l) in justice_seen.iter_mut().zip(justice) {
                *seen |= lit_value(&values, l);
            }
            for (seen, &l) in fairness_seen.iter_mut().zip(fairness) {
                *seen |= lit_value(&values, l);
            }
        }
        state = ts.next_state(&values);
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
