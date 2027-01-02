//! The shared proof engine: it decides claims about small AND/XOR graphs.
//!
//! - [`cone`] holds [`Cone`], the graph of a question: two sides over shared free leaves, with
//!   its own numbering.
//! - [`task`] holds [`Task`] (a cone, goals, hints and an effort) and [`Outcome`] (a verdict for
//!   each goal, and the proof).
//! - [`sweep`] holds [`prove`], SAT sweeping on one solver, and [`simulate`], patterns only.
//! - [`shared`] holds [`prove_shared`], the same sweep in parallel tasks that share what they
//!   prove.
//! - [`mod@patterns`] holds random patterns, 64 per word.
//! - [`proof`] holds [`Proof`], the proved equalities in order with what proves each, and
//!   [`parity`] the equations of a proof by equal parities, and [`word`] those of a proof that
//!   two words are one integer.
//! - [`linear`] holds integers modulo a power of 2 and linear forms over them.
//! - [`local`] holds the bounds of the matching by truth tables.
//!
//! The engine knows cones and nothing else: no circuit, name, clock, unknown value or diagnostic
//! code. The caller copies its logic in and translates the answer back.
//!
//! The engine is not trusted. A caller that needs a verdict to rest on something else replays a
//! [`Verdict::Refuted`] on its own circuit, and repeats [`Outcome::proof`] with a checker of its
//! own.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and nodes read best as a, b, n, x, y"
)]

mod adders;
mod algebra;
mod classes;
mod cnf;
pub mod cone;
mod copies;
mod hash;
pub mod linear;
pub mod local;
pub mod low_sums;
mod miter;
pub mod parity;
pub mod patterns;
pub mod proof;
mod rolling;
pub mod shared;
mod sim;
mod split;
pub mod sweep;
pub mod task;
pub mod word;

pub use cone::{Cone, ConeError, Lit};
pub use craft_sat::Budget;
pub use local::Cut;
pub use low_sums::add_low_sums;
pub use parity::{Linear, Parity};
pub use patterns::{Patterns, keyed, patterns};
pub use proof::{Proof, Rule, Step};
pub use shared::{Carries, SharedOpts, Stopped, prove_shared, prove_shared_so_far};
pub use sweep::{prove, simulate};
pub use task::{
    Assignment, Cause, Conflicts, Goal, Hint, HintCounts, MEMBER_TRIES, Outcome, ProveError,
    ProveOpts, Spent, Stats, Task, Verdict,
};
pub use word::{Adder, Output, WordProof};
