//! A bit-blaster, **formally proved**: it turns operators on words of literals into gates, and gates
//! into clauses. For the module [`proved`], Lean checks the theorem
//!
//! ```text
//! theorem blast_sound {I W P g} (h : Run I W P g) (value : I32 → Bool) :
//!     ∃ a, (∀ l ∈ I, bit a l = value l) ∧ (∀ k ∈ W, Satisfies a k) ∧ ∀ f ∈ P, f a
//! ```
//!
//! In words: for each value of the inputs there is an assignment that satisfies every clause written,
//! and in which the result of each operator has the value of the operator. So a formula that has a
//! model still has one as clauses, and a proof that the clauses have none is a proof for the formula.
//! `lean/ScBlast/Theorems.lean` has this theorem and the others, `lean/ScBlast/Spec.lean` defines each
//! word in them, and `cargo xtask proof prove craft-blast` checks them against `src/proved.rs`.
//!
//! The proof says nothing about the other direction: that the clauses are strong enough to refute what
//! is false is tested, not proved.
//!
//! ```
//! use craft_blast::proved::{BlastError, Gates, Sink};
//!
//! struct Clauses(Vec<Vec<i32>>);
//! impl Sink for Clauses {
//!     fn clause(&mut self, clause: &[i32]) -> bool {
//!         self.0.push(clause.to_vec());
//!         true
//!     }
//! }
//!
//! # fn main() -> Result<(), BlastError> {
//! let mut gates = Gates::new();
//! let x = [gates.input()?, gates.input()?]; // the lowest bit first
//! let y = [gates.input()?, gates.input()?];
//! let sum = gates.add(&x, &y)?;
//! assert_eq!(sum.len(), 2);
//! let vars: Vec<u32> = (1..=gates.vars()).collect();
//! let mut clauses = Clauses(Vec::new());
//! gates.write(&vars, &mut clauses)?;
//! assert_eq!(clauses.0[0], [1]); // the variable 1 is true
//! # Ok(())
//! # }
//! ```

mod error;
pub mod proved;
