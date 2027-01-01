//! What an engine answers for one property, and the evidence that a checker reads.
//!
//! These are plain data. Nothing here is checked: a [`Trace`] is a counterexample only when
//! [`crate::replay`] accepts it, and a [`Proof`] is one only when a checker that shares no code
//! with the engine accepts it.

use crate::{Lit, Trace};

/// The answer of an engine for one safety property.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The property holds in every allowed reachable state.
    Holds(Proof),
    /// The property fails, with a counterexample.
    Fails(Trace),
    /// The engine stopped before it knew.
    Unknown {
        /// No failure at this depth or below it. `None`: nothing is known, not even depth 0.
        bound: Option<usize>,
    },
}

/// Why a property holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proof {
    /// An inductive invariant.
    Invariant(Invariant),
    /// An argument by k-induction.
    KInduction(KInduction),
}

/// Clauses over register literals. Their conjunction is true in every initial state, is kept by
/// every allowed cycle, and excludes an allowed cycle in which the bad literal is true. No
/// clause means that the assumptions alone exclude the bad literal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Invariant {
    /// Each clause is a disjunction of register literals.
    pub clauses: Vec<Vec<Lit>>,
}

/// The property is true in the first `k` cycles of every allowed path (base), and no allowed
/// path of `k + 1` cycles, from any state, has the bad literal false in the first `k` cycles and
/// true in the last one (step).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KInduction {
    /// The number of cycles of the base, at least 1.
    pub k: usize,
    /// Whether the step takes only paths on which no two states are equal.
    pub simple_path: bool,
    /// Clauses over register literals that the step assumes in every state. They need a proof of
    /// their own.
    pub facts: Vec<Vec<Lit>>,
}
