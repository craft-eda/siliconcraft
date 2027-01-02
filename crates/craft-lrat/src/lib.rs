//! An LRAT proof checker for the answer `unsatisfiable` of a SAT solver, **formally proved**: for the
//! module [`proved`], Lean checks the theorem
//!
//! ```text
//! theorem refuted_sound {F A c} (h : Run F A c) (r : proved.Checker.is_refuted c = ok true) :
//!     Unsatisfiable F
//! ```
//!
//! In words: when the checker says that the problem is refuted, the clauses that it was given as the
//! problem have no satisfying assignment. `lean/ScLrat/Theorems.lean` has this theorem and the
//! others, `lean/ScLrat/Spec.lean` defines each word in them, and `cargo xtask proof prove craft-lrat`
//! checks them against `src/proved.rs`.
//!
//! The proved part ends at the functions of [`proved`]. The module [`reader`] is not proved. It needs
//! no trust either: it only calls [`proved::Checker::add_derived`] and [`proved::Checker::delete`],
//! so whatever it misreads is a step that the checker checks. What has to be trusted is the caller,
//! who gives the clauses of the problem, and the tools: Lean, Charon and Aeneas with its models of the
//! Rust library, and `rustc`.
//!
//! ```
//! use craft_lrat::proved::Checker;
//!
//! # fn main() -> Result<(), craft_lrat::proved::Error> {
//! let mut checker = Checker::new(2)?;
//! for clause in [[1, 2], [1, -2], [-1, 2], [-1, -2]] {
//!     checker.add_problem(&clause)?; // the clauses 1 to 4
//! }
//! checker.add_derived(5, &[1], &[1, 2])?;
//! checker.follows(&[1, 2], &[5])?; // the clause 5 is contained in this one
//! checker.add_derived(6, &[], &[5, 3, 4])?;
//! assert!(checker.is_refuted());
//! # Ok(())
//! # }
//! ```

mod error;
pub mod proved;
pub mod reader;
