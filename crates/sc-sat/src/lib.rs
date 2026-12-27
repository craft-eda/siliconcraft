//! SAT solving behind one trait, with work budgets and cancellation.
//!
//! - [`SatSolver`]: add clauses once, then solve many times under assumptions. A call gives
//!   [`SatResult::Sat`] with a [`Model`], [`SatResult::Unsat`] with a core of assumptions, or
//!   [`SatResult::Exhausted`] when its conflict [`Budget`] ran out.
//! - [`BatSolver`]: the in-process engine.
//! - Budgets count conflicts, never time. Each call also charges its work to an
//!   `sc_kernel::Job`, which can cancel it or limit the total.
//! - [`circuit`]: a circuit builder with folds and shared gates, on the gate clauses of [`gates`].
//! - [`gates`]: the clauses of an AND and an XOR gate, for any circuit type.
//! - [`benchset`]: generated query sets used to measure the budget default.
//!
//! The same clauses, calls and budgets give the same results at any thread count: a solver
//! is single-threaded and parallel callers use one solver per task.

pub mod batsat_backend;
pub mod benchset;
pub mod circuit;
pub mod codes;
pub mod gates;
pub mod knobs;
pub mod ladder;
pub mod solver;
pub mod types;

pub use batsat_backend::BatSolver;
pub use circuit::{BadNode, Circuit, Wide};
pub use codes::CODES;
pub use knobs::SatKnobs;
pub use ladder::{ESCALATE_FACTOR, Ladder};
pub use solver::{Budget, SatResult, SatSolver, SatStats};
pub use types::{Lit, Model, Var};
