//! Inductive invariants of a Word IR module, found by a model checker and checked by Lean. See
//! `AGENTS.md`.

pub mod codes;
pub mod invariant;
pub mod lean;
pub mod lake;
pub mod model;
pub mod ric3;
mod chain;

pub use chain::{Outcome, Proof, prove};
pub use invariant::{Invariant, Node, from_certificate};
pub use model::{InvModel, InvSpec, ResetPort, StateBit, build};
