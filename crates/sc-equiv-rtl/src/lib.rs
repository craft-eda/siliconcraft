//! The RTL side of the equivalence checker: the slang AST reader, the own mapping into the
//! equivalence model and the construct table.

pub mod ast;
pub mod codes;
pub mod constructs;
pub mod driver;
pub mod fuzz;
pub mod json;
pub mod map;

pub use constructs::{constructs, support};
pub use sc_equiv_model as model;
