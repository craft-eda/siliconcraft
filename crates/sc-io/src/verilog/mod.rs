//! The structural Verilog reader: a scanner, a model, a reader and a construct table.

pub mod constructs;
pub mod model;
pub mod read;
pub mod scan;

pub use crate::codes::{VLG0001, VLG0002, VLG0003, VLG0004, VLG0005, VLG0006};
pub use constructs::CONSTRUCTS;
pub use model::{Assign, Bit, Conns, Decl, DeclKind, Expr, Instance, Module, Netlist, Sel};
pub use read::read;
