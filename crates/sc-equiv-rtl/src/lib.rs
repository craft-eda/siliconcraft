//! The RTL side of the equivalence checker: the slang AST reader, the own mapping into the
//! equivalence model and the construct table.

pub mod ast;
pub mod codes;
pub mod constructs;
pub mod driver;
#[cfg(feature = "testing")]
pub mod fuzz;
pub mod json;
pub mod map;

pub use constructs::{check, constructs, inventory, support};
pub use sc_equiv_model as model;
