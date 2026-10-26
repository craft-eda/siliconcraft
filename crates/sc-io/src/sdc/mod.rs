//! The SDC reader: a scanner and an evaluator for the Tcl subset SDC files use, and the
//! parsers that turn the evaluated commands into the constraint model.
//!
//! The evaluator turns SDC text into commands whose arguments are evaluated words: strings
//! (numbers included), and object queries kept as unresolved patterns. There is no Tcl
//! interpreter: anything outside the subset is an error with a span.

mod cmds;
pub mod constructs;
pub mod eval;
mod read;
mod scan;
pub mod scope;
pub use constructs::{CONSTRUCTS, EVALUATED, PARSED};
pub use read::read;

/// The inventory of the SDC 2.2 application note: one line per command and argument (see the
/// file header).
pub const INVENTORY: &str = include_str!("../../data/sdc-inventory.tsv");

/// The versions of the published reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["2.2"];
