//! A solver for quantifier-free bit-vector formulas (`QF_BV` of SMT-LIB 2).
//!
//! # Use
//!
//! Build a formula in an [`Arena`] (or read it with [`parse::parse`]), ask [`solve()`] for an
//! answer with any `craft_sat::SatSolver`, and read the model. A model was checked on the formula as
//! it was made.
//!
//! ```
//! use craft_bv::{Answer, Arena, Bv, solve};
//! use craft_kernel::Job;
//! use craft_sat::{BatSolver, Budget};
//!
//! // x + 200 = 7 over 8 bits.
//! let mut a = Arena::default();
//! let x = a.var("x", 8);
//! let (k, seven) = (a.small(8, 200), a.small(8, 7));
//! let sum = a.mk_add(x, k);
//! let goal = a.mk_eq(sum, seven);
//!
//! let mut sat = BatSolver::default();
//! let out = solve(&a, &[goal], &mut sat, Budget::UNLIMITED, &Job::default()).unwrap();
//! let Answer::Sat(model) = out.answer else { panic!("{:?}", out.answer) };
//! assert_eq!(model[0], Bv::from_u64(8, 63));
//! ```
//!
//! # Interface
//!
//! - [`term`]: the [`Arena`] of terms and its `mk_*` constructors, each equal to its operator for
//!   all values.
//! - [`value`]: [`Bv`], a bit-vector value of any width.
//! - [`parse`] and [`mod@print`]: SMT-LIB 2 in and out.
//! - [`eval`]: the meaning of every operator on concrete values.
//! - [`mod@solve`]: the whole procedure, with [`Options`], [`Answer`] and the codes `SBV0003` and
//!   `SBV0004`.
//! - [`limits`]: the limits of the counts, in [`Options::caps`].
//! - [`cadical`]: `CaDiCaL` as a process behind `craft_sat::SatSolver`, with an LRAT proof checked by `craft-lrat`.
//!   [`solve_certified`] with [`Encoding::Proved`] solves the formally proved clauses of `craft-blast` instead
//!   of those of `blast` and `aig`, and [`Outcome::proof`] says what an `unsat` was checked from.
//!
//! The steps inside are not part of the interface (they are hidden in the documentation and
//! used by the tests and the benchmark): `build` (rewriting), `normalize` and `simplify`,
//! `aig` and `blast` (circuits and clauses), `store` (the walk to the clauses of `craft-blast`), `abstraction` (wide products, quotients and
//! remainders get fresh bits and are refined by lemmas), `sls` (propagation-based local search,
//! run with a small limit before the circuits) and `generate` (random formulas).
//!
//! The LRAT proof covers the clauses. With [`Encoding::Own`] the rewriting and the bit-blasting before
//! it are not part of the proof; with [`Encoding::Proved`] the bit-blasting is (the walk in `store` is
//! trusted, see its docs), and the rewriting still is not.
#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "widths and ids are u32 by construction, and the circuits use the names of the literature"
)]

#[doc(hidden)]
pub mod abstraction;
#[doc(hidden)]
pub mod aig;
#[doc(hidden)]
pub mod blast;
mod build;
pub mod cadical;
mod cases;
pub mod eval;
#[doc(hidden)]
pub mod generate;
pub mod limits;
#[doc(hidden)]
pub mod normalize;
pub mod parse;
pub mod print;
#[doc(hidden)]
pub mod simplify;
#[doc(hidden)]
pub mod sls;
pub mod solve;
#[doc(hidden)]
pub mod store;
pub mod term;
pub mod value;
mod wide;

pub use abstraction::Config;
pub use limits::Caps;
pub use sls::Limits;
pub use solve::{
    Answer, Encoding, Options, Outcome, Proof, ProvedStats, Stats, solve, solve_certified,
    solve_with,
};
pub use term::{Arena, Op, TermId};
pub use value::Bv;
