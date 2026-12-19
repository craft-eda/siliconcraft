//! Inductive invariants of a Word IR module, found by a model checker and checked by Lean. See
//! `AGENTS.md`.

mod chain;
pub mod codes;
pub mod invariant;
pub mod lake;
pub mod lean;
pub mod model;
pub mod monitor;
pub mod ric3;

pub use chain::{Outcome, Proof, prove};
pub use invariant::{Invariant, Node, from_certificate};
pub use model::{InvModel, InvSpec, Property, ResetPort, StateBit, build};
pub use monitor::{Monitor, MonitorInfo};
