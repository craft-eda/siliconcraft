//! The certificate stage of the equivalence checker. It depends on no workspace crate.
//!
//! - [`certifaiger`]: the driver and judge of the pinned reference checker.
//! - [`aiger`], [`check`], [`solver`]: the own split checker with its own minimal AIGER
//!   reader.

pub mod aiger;
pub mod certifaiger;
pub mod check;
pub mod solver;

mod pool;
