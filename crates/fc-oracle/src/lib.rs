//! The right answer for small transition systems, for the tests of the engines.
//!
//! A test-only crate: use it as a dev-dependency. It uses no solver and no engine code, and it
//! evaluates with code of its own (its model is private), not with the evaluator of
//! `fc_ts::replay`, so the two check each other.
//!
//! - [`check`]: a breadth-first search of every reachable state with every input. For each safety
//!   property the verdict is [`Verdict::Holds`] or [`Verdict::Fails`] with the minimal depth and
//!   a trace; for each justice property [`LiveVerdict::Holds`] or a lasso, found by a search of a
//!   strongly connected component of the reachable graph that holds all justice and fairness
//!   literals. Systems over [`Limits`] are refused with an [`OracleError`], never answered.
//! - [`check_aig`]: the same search on a parsed AIGER model, with a reading of its own, to check
//!   `fc_ts::Ts::from_aig` and `to_aig`.
//! - [`Checker`], [`is_counterexample`]: a second trace checker, written apart from `fc_ts::replay`.
//!   A loop closes on the registers of the cone of the property.
//! - [`mutant`]: wrong readings of a system, to measure what a generator can tell apart.
//! - [`generate`]: a seeded generator of small systems ([`Family`]).
//! - [`transform`]: rewrites that must not change a verdict.
//!
//! # Assumptions, vacuity and dead ends
//!
//! As AIGER 1.9 ("AIGER 1.9 and Beyond", FMV Technical Report 11/2, JKU Linz, 2011), the
//! invariant constraints: a cycle is *allowed* when every assumption is true in it.
//!
//! - Only allowed cycles make a path. A state is reachable when an allowed cycle leads to it.
//! - Safety fails at the minimal depth `d` at which an allowed cycle with a true bad literal can
//!   end a path of `d + 1` allowed cycles. That cycle needs no successor.
//! - A justice property fails when a path of allowed cycles that never ends (a lasso over
//!   reachable states) has every justice literal of the property and every fairness literal true
//!   in some cycle of the loop. A reachable state with no allowed cycle (a *dead end*) ends every
//!   path that reaches it, so it is on no lasso; it is counted in [`Report::dead_end_states`].
//! - When no initial state has an allowed cycle ([`Report::vacuous`]) no path exists: every
//!   safety and justice property holds.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "the states are at most 24 bits and the counts far below 2^32 by the limits, and the names are the symbols of the domain"
)]

mod model;
pub mod mutant;
mod rng;
mod search;
pub mod systems;
pub mod transform;

use fc_ts::{Target, Trace, Ts};

pub use rng::Rng;
pub use systems::{Family, Generated, generate};

/// The most registers the search takes whatever [`Limits`] says: the states are an array of
/// `2^bits` entries and a state is a `u32`.
pub const HARD_STATE_BITS: u32 = 24;
/// The most inputs the search takes whatever [`Limits`] says: each state tries `2^bits` inputs.
pub const HARD_INPUT_BITS: u32 = 20;
/// The most registers or inputs a [`Checker`] takes: a state or an input vector is a `u32`.
pub const CHECKER_BITS: usize = 31;

/// What the search may take on. The hard caps [`HARD_STATE_BITS`] and [`HARD_INPUT_BITS`] hold
/// whatever these say.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Limits {
    /// The most registers.
    pub max_state_bits: u32,
    /// The most inputs.
    pub max_input_bits: u32,
    /// The most (state, input) pairs a liveness search holds, as a count.
    pub max_edges: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_state_bits: 16,
            max_input_bits: 10,
            max_edges: 1 << 22,
        }
    }
}

/// Why the oracle gave no answer.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum OracleError {
    /// More registers than [`Limits::max_state_bits`].
    TooManyStateBits {
        /// The registers of the system.
        bits: u32,
        /// The limit.
        max: u32,
    },
    /// More inputs than [`Limits::max_input_bits`].
    TooManyInputBits {
        /// The inputs of the system.
        bits: u32,
        /// The limit.
        max: u32,
    },
    /// A liveness search needs more (state, input) pairs than [`Limits::max_edges`].
    TooManyEdges {
        /// The pairs.
        edges: u64,
        /// The limit.
        max: u64,
    },
    /// More than 128 justice and fairness literals.
    TooManyLiveLits {
        /// The literals.
        lits: u32,
    },
    /// An AIGER model that [`check_aig`] cannot read: a literal nothing defines, a cycle of
    /// gates, or more than 64 inputs or latches or 4096 gates.
    BadAig,
}

/// The answer for a safety property.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// No reachable allowed cycle has the bad literal true.
    Holds,
    /// The bad literal is true at depth `depth`, which is the smallest.
    Fails {
        /// The failing cycle (0 for the first).
        depth: usize,
        /// A trace with `depth + 1` cycles.
        trace: Trace,
    },
}

/// The answer for a justice property.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LiveVerdict {
    /// No fair cycle makes the justice literals true.
    Holds,
    /// A lasso (no shortest one is promised).
    Fails {
        /// The trace, with its loop start.
        trace: Trace,
    },
}

/// The answers for a system.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Report {
    /// One verdict for each safety property.
    pub safety: Vec<Verdict>,
    /// One verdict for each justice property.
    pub liveness: Vec<LiveVerdict>,
    /// No initial state has an allowed cycle: everything holds.
    pub vacuous: bool,
    /// The states that an allowed path reaches.
    pub reachable_states: u32,
    /// The reachable states with no allowed cycle.
    pub dead_end_states: u32,
}

/// Searches `ts`.
///
/// # Errors
///
/// [`OracleError`] when `ts` is over `limits`.
pub fn check(ts: &Ts, limits: &Limits) -> Result<Report, OracleError> {
    let m = model::Model::new(ts);
    search::Search::run(&m, limits)
}

/// Searches an AIGER model directly, with a reading of its own (not `fc_ts::Ts::from_aig`), so
/// that the import can be compared with it. Inputs, latches, bad states, constraints, justice
/// properties and fairness literals keep their positions; the traces of the report are in the
/// same positions.
///
/// # Errors
///
/// [`OracleError`] when the model is over `limits` or cannot be read.
pub fn check_aig(aig: &sc_aiger::Aig, limits: &Limits) -> Result<Report, OracleError> {
    let m = model::Model::from_aig(aig)?;
    search::Search::run(&m, limits)
}

/// The second trace checker, written apart from `fc_ts::replay`: it first computes the state of
/// every cycle, then tests the rules. It keeps the flattened system, so many traces cost one
/// set-up. It refuses a system with more than [`CHECKER_BITS`] registers or inputs.
pub struct Checker {
    m: model::Model,
}

impl Checker {
    /// A checker for `ts`.
    #[must_use]
    pub fn new(ts: &Ts) -> Checker {
        Checker {
            m: model::Model::new(ts),
        }
    }

    /// Whether `trace` is a counterexample of `target`: the rules of `fc_ts::replay`, with the
    /// loop closed on the registers of the cone of the property.
    #[must_use]
    pub fn is_counterexample(&self, target: Target, trace: &Trace) -> bool {
        let m = &self.m;
        if m.n_reg > CHECKER_BITS || m.n_in > CHECKER_BITS {
            return false;
        }
        let Some(cone) = m.cone(target) else {
            return false;
        };
        let cycles = trace.inputs.len();
        let increasing = |v: &[u32], count: usize| {
            v.windows(2).all(|w| w[0] < w[1]) && v.iter().all(|&i| (i as usize) < count)
        };
        if cycles == 0
            || trace.reg_ids.len() != trace.init.len()
            || trace
                .inputs
                .iter()
                .any(|r| r.len() != trace.input_ids.len())
            || !increasing(&trace.reg_ids, m.n_reg)
            || !increasing(&trace.input_ids, m.n_in)
        {
            return false;
        }
        match (target, trace.loop_start) {
            (Target::Safety(_), None) => {}
            (Target::Justice(_), Some(l)) if l < cycles => {}
            _ => return false,
        }
        let mut listed_regs = 0u32;
        let mut s0 = 0u32;
        for (&r, &v) in trace.reg_ids.iter().zip(&trace.init) {
            listed_regs |= 1 << r;
            s0 |= u32::from(v) << r;
        }
        let mut listed_inputs = 0u32;
        for &i in &trace.input_ids {
            listed_inputs |= 1 << i;
        }
        let mut cone_regs = 0u32;
        for (r, &c) in cone.regs.iter().enumerate() {
            cone_regs |= u32::from(c) << r;
        }
        let cone_inputs = cone
            .inputs
            .iter()
            .enumerate()
            .fold(0u32, |a, (i, &c)| a | u32::from(c) << i);
        if cone_regs & !listed_regs != 0 || cone_inputs & !listed_inputs != 0 {
            return false;
        }
        let mut states = vec![s0];
        let mut frames: Vec<Vec<bool>> = Vec::new();
        for (t, row) in trace.inputs.iter().enumerate() {
            let mut mask = 0u32;
            for (&i, &v) in trace.input_ids.iter().zip(row) {
                mask |= u32::from(v) << i;
            }
            let mut v = Vec::new();
            m.frame(states[t], mask, &mut v);
            states.push(m.next_state(&v));
            frames.push(v);
        }
        for r in (0..m.n_reg).filter(|&r| cone.regs[r]) {
            let bit = s0 >> r & 1 == 1;
            let ok = match m.init_rule(r) {
                (fc_ts::Init::Zero, _) => !bit,
                (fc_ts::Init::One, _) => bit,
                (fc_ts::Init::Free, _) => true,
                (fc_ts::Init::Lit(_), Some(l)) => model::Model::val(&frames[0], l) == bit,
                (fc_ts::Init::Lit(_), None) => false,
            };
            if !ok {
                return false;
            }
        }
        if !frames.iter().all(|v| m.allowed(v)) {
            return false;
        }
        match (target, trace.loop_start) {
            (Target::Safety(k), None) => model::Model::val(&frames[cycles - 1], m.bad[k as usize]),
            (Target::Justice(k), Some(l)) => {
                (states[cycles] ^ states[l]) & cone_regs == 0
                    && m.justice[k as usize]
                        .iter()
                        .chain(&m.fairness)
                        .all(|&lit| frames[l..].iter().any(|v| model::Model::val(v, lit)))
            }
            _ => false,
        }
    }
}

/// [`Checker::is_counterexample`] for one trace.
#[must_use]
pub fn is_counterexample(ts: &Ts, target: Target, trace: &Trace) -> bool {
    Checker::new(ts).is_counterexample(target, trace)
}
