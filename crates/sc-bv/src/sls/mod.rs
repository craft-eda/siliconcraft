//! Propagation-based local search for satisfiable formulas.
//!
//! The search keeps a value for every term and works on a false assertion. A target value goes
//! down from the assertion to a variable, one operand at a time: the operand is the one that
//! must change (an essential one first), and its target is an inverse value of the operator,
//! or else a consistent one. The variable takes the value, and only the terms above it are
//! evaluated again. The search can only answer satisfiable: the caller evaluates the values on
//! the formula as read.
//!
//! It is the engine of Niemetz, Preiner and Biere, "Propagation based local search for
//! bit-precise reasoning" (FMSD 2017) in the form of `src/lib/ls/ls.cpp` of Bitwuzla 0.9.1 (MIT,
//! see `LICENSE-BITWUZLA`), without constant bits and bounds.
//!
//! - [`ops`]: inverse and consistent values of each operator.
//! - [`rng`]: the random numbers.
//! - [`search`]: the engine.
//!
//! The work is counted in propagation steps and in value updates, never in time; the same
//! formula, seed and limits give the same result. The search is serial: it is one walk over
//! values, and one propagation step is small.

mod engine;
pub mod ops;
pub mod rng;

pub use engine::{Limits, search};
