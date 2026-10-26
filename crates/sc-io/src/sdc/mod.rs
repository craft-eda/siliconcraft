//! The SDC reader: a scanner and an evaluator for the Tcl subset SDC files use.
//!
//! The evaluator turns SDC text into commands whose arguments are evaluated words: strings
//! (numbers included), and object queries kept as unresolved patterns. There is no Tcl
//! interpreter: anything outside the subset is an error with a span.

pub mod constructs;
pub mod eval;
mod scan;
pub use constructs::{CONSTRUCTS, EVALUATED, PARSED};
