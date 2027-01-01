//! The transition system that the engines of `FormalCraft` share.
//!
//! One [`Ts`] per design, read-only: and-inverter nodes with complemented literals, inputs,
//! registers (next literal, initial value), assumptions, safety properties (a bad literal)
//! and liveness properties (justice sets and fairness, as AIGER 1.9 (Biere, Heljanko, Wieringa, 2011)). Names are in
//! [`Names`], beside the arrays.
//!
//! - Built with [`TsBuilder`] or from a parsed `sc_aiger::Aig` ([`Ts::from_aig`]).
//! - [`Cone`]: the cone of influence of a set of properties, as sorted id lists with a dense
//!   local index; its cost follows the cone.
//! - [`Trace`] and [`replay`]: a counterexample and the decision, by evaluation alone, whether
//!   it is one.
//! - [`Outcome`], [`Proof`]: the answer of an engine and its evidence, the same for every engine.
//!
//! # Semantics
//!
//! As AIGER 1.9 ("AIGER 1.9 and Beyond", FMV Technical Report 11/2, JKU Linz, 2011).
//!
//! - A *cycle* has a state (the registers) and the inputs. It is *allowed* when every assumption
//!   (an AIGER invariant constraint) is true in it. A path is a run of allowed cycles from an
//!   initial state; the state after a cycle comes from the next-state literals.
//! - A safety property fails at depth `d` when a path of `d + 1` allowed cycles ends in a cycle
//!   where the bad literal is true (assumptions hold up to and including the failing cycle).
//!   The failing cycle need not have a successor.
//! - A justice property fails when an infinite path of allowed cycles makes every literal of
//!   its set true infinitely often and every fairness literal true infinitely often. A finite
//!   prefix that cannot be extended (a state with no allowed successor) is no such path. A
//!   trace of such a path is a lasso.
//! - When no initial state has an allowed cycle, every property holds (vacuous); the oracle
//!   reports it.
//!
//! # The literal
//!
//! [`Lit`] has the encoding of AIGER and of `sc_logic::LocalLit` (`node << 1 | complement`,
//! node 0 the constant 0), so a conversion is `from_raw(raw())`. It is a type of this crate
//! because `sc-logic` is a layer 3 crate with the solvers and the optimiser below it, and the
//! transition system is the base of the engines and must stay small; a `Network` view of a
//! [`Ts`] belongs to the crate that needs both.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "counts are bounded below 2^30 when a system is made (checked on entry), and the names of the AIGER format (`i`, `l`, `a`, `k`) and of gates (`a`, `b`, `s`) are the symbols of the domain"
)]

mod aig;
pub mod codes;
mod cone;
mod eval;
mod lit;
mod outcome;
mod trace;
mod ts;

pub use codes::CODES;
pub use cone::{Cone, Roots};
pub use eval::lit_value;
pub use lit::Lit;
pub use outcome::{Invariant, KInduction, Outcome, Proof};
pub use trace::{ReplayError, Target, Trace, replay};
pub use ts::{Init, NameKind, Names, NodeKind, Ts, TsBuilder};
