//! The certificate stage of the equivalence checker. It depends on no workspace crate.
//!
//! - [`certifaiger`]: the driver and judge of the pinned reference checker.
//! - [`aiger`], [`check`], [`solver`]: the own split checker with its own minimal AIGER
//!   reader.
//! - [`cones`]: the checker of a proof by cones, which makes the claims itself and repeats the proof.

pub mod aiger;
pub mod certifaiger;
pub mod check;
pub mod cones;
pub mod solver;

mod pool;
