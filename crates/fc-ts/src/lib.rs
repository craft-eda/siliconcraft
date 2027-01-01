//! The transition system that the engines of `FormalCraft` share.
//!
//! One [`Ts`] per design, read-only: and-inverter nodes with complemented literals, inputs,
//! registers (next literal, initial value), assumptions, safety properties (a bad literal)
//! and liveness properties (justice sets and fairness, as AIGER 1.9). Names are in
//! [`Names`], beside the arrays.
//!
//! - Built with [`TsBuilder`] or from a parsed `sc_aiger::Aig` ([`Ts::from_aig`]).
//! - [`Cone`], [`ConeWork`]: the cone of influence of a set of properties (the assumptions, the
//!   fairness literals and the initial literals included) as one sorted list of node ids with
//!   offsets for inputs, registers and ANDs. A [`ConeWork`] is reused for many cones: its mark
//!   is stamped with an epoch, the cone of the assumptions is computed once, and
//!   [`ConeWork::local`] is a constant-time lookup. Node ids and register or input indices are
//!   different numbers: the methods say which.
//! - [`Trace`] and [`replay`] ([`Replayer`] for many traces): a counterexample and the decision,
//!   by evaluation alone, whether it is one. A trace lists the registers and inputs it gives
//!   values for; replay evaluates the cone only and refuses a trace that leaves out a register
//!   or an input of the cone. [`Trace::extend`] adds the rest with allowed values.
//! - [`Outcome`], [`Proof`]: the answer of an engine and its evidence, the same for every engine.
//!
//! # Semantics
//!
//! As AIGER 1.9 ("AIGER 1.9 and Beyond", FMV Technical Report 11/2, JKU Linz, 2011): reset is 0,
//! 1 or uninitialised (section 1), a constraint holds from the first cycle up to and including
//! the bad cycle (section 3), a justice witness is an infinite path with every justice and
//! fairness literal true infinitely often, and the fairness literals are shared by all justice
//! properties and do not apply to safety properties (section 4). The report does not say what
//! outputs mean beside bad or justice properties; here they are bad states only when there is
//! neither a bad nor a justice property (section 2), and are dropped with a note otherwise.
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
//!   trace of such a path is a lasso. It closes on the registers of the cone of the property:
//!   what the property cannot read may be in another state when the loop comes round (the
//!   continuation exists, because the loop is then repeated on the cone, and the values of the
//!   rest need not repeat).
//! - With a literal initial value ([`Init::Lit`]) the initial states are not a cube: the value
//!   of one register follows others.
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
pub use cone::{Cone, ConeWork, Roots};
pub use eval::{ShapeError, lit_value};
pub use lit::Lit;
pub use outcome::{Invariant, KInduction, Outcome, Proof};
pub use trace::{ReplayError, Replayer, Target, Trace, replay};
pub use ts::{Init, NameKind, Names, NodeKind, Remap, Ts, TsBuilder};
