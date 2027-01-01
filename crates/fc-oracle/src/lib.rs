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
//! - [`Checker`], [`is_counterexample`]: a second trace checker, written apart from `fc_ts::replay`.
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
mod rng;
mod search;
pub mod systems;
pub mod transform;

use fc_ts::{Target, Trace, Ts};

pub use rng::Rng;
pub use systems::{Family, Generated, generate};

/// What the search may take on.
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

/// The second trace checker, written apart from `fc_ts::replay`: it first computes the state of
/// every cycle, then tests the rules. It keeps the flattened system, so many traces of one
/// system cost one set-up.
pub struct Checker {
    m: model::Model,
    initial: Vec<u32>,
}

impl Checker {
    /// A checker for `ts`. At most 24 registers are supported; a trace of a larger system is refused.
    #[must_use]
    pub fn new(ts: &Ts) -> Checker {
        let m = model::Model::new(ts);
        let initial = if m.n_reg <= 24 {
            m.initial_states()
        } else {
            Vec::new()
        };
        Checker { m, initial }
    }

    /// Whether `trace` is a counterexample of `target`.
    #[must_use]
    pub fn is_counterexample(&self, target: Target, trace: &Trace) -> bool {
        let m = &self.m;
        let cycles = trace.inputs.len();
        if cycles == 0
            || trace.init.len() != m.n_reg
            || trace.inputs.iter().any(|r| r.len() != m.n_in)
        {
            return false;
        }
        let pack = |bits: &[bool]| {
            bits.iter()
                .enumerate()
                .fold(0u32, |a, (i, &b)| a | u32::from(b) << i)
        };
        let s0 = pack(&trace.init);
        if self.initial.binary_search(&s0).is_err() {
            return false;
        }
        let mut states = vec![s0];
        let mut frames: Vec<Vec<bool>> = Vec::new();
        for (t, row) in trace.inputs.iter().enumerate() {
            let mut v = Vec::new();
            m.frame(states[t], pack(row), &mut v);
            states.push(m.next_state(&v));
            frames.push(v);
        }
        if !frames.iter().all(|v| m.allowed(v)) {
            return false;
        }
        match (target, trace.loop_start) {
            (Target::Safety(k), None) => m
                .bad
                .get(k as usize)
                .is_some_and(|&b| model::Model::val(&frames[cycles - 1], b)),
            (Target::Justice(k), Some(l)) => {
                let Some(j) = m.justice.get(k as usize) else {
                    return false;
                };
                l < cycles
                    && states[cycles] == states[l]
                    && j.iter()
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
