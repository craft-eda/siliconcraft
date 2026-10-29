//! The Word IR side of the equivalence checker: an own reader of the Word IR text form, written
//! from the format page only, and the mapping into the equivalence model.

pub mod ast;
pub mod codes;
pub mod fuzz;
pub mod lex;
pub mod parse;
pub mod to_model;

pub use sc_equiv_model as model;

/// The constructs of the text form this reader supports, as (name, support note).
pub const CONSTRUCTS: &[(&str, &str)] = &[];
