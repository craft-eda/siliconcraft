//! Structural Verilog: a scanner, a model, a reader and a construct table. The loader and the
//! writer, which use the database, are in `sc-io`.

pub mod codes;
pub mod constructs;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod model;
pub mod read;
pub mod scan;

pub use codes::{CODES, VLG0001, VLG0002, VLG0003, VLG0004, VLG0005, VLG0006, VLG0007};
pub use constructs::CONSTRUCTS;
pub use model::{Assign, Bit, Conns, Decl, DeclKind, Expr, Instance, Module, Name, Netlist, Sel};
pub use read::{
    ConstBits, ForEach, Outline, Part, PartNotes, finish_parts, outline, read, read_in, read_part,
};

/// The inventory of IEEE Std 1800-2023: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../data/verilog-inventory.tsv");

/// The versions of the published reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["1800-2023"];
