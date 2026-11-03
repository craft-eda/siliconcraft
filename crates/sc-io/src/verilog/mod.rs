//! Structural Verilog: a scanner, a model, a reader, a construct table and a loader.

pub mod constructs;
pub mod load;
pub mod model;
pub mod read;
pub mod scan;
pub mod write;

pub use crate::codes::{
    VLG0001, VLG0002, VLG0003, VLG0004, VLG0005, VLG0006, VLG0101, VLG0102, VLG0103, VLG0104,
    VLG0105, VLG0106, VLG0107, VLG0108, VLG0109, VLG0110, VLG0111, VLG0112, VLG0113, VLG0114,
    VLG0115, VLG0116, VLG0117, VLG0118, VLG0119, VLG0120, VLG0121, VLG0201, VLG0202, VLG0203,
    VLG0204, VLG0205, VLG0206, VLG0207, VLG0208,
};
pub use constructs::CONSTRUCTS;
pub use load::{LoadSummary, load};
pub use model::{Assign, Bit, Conns, Decl, DeclKind, Expr, Instance, Module, Name, Netlist, Sel};
pub use read::read;
pub use write::{WRITTEN, write, write_counted};

/// The inventory of IEEE Std 1800-2023: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/verilog-inventory.tsv");

/// The versions of the published reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["1800-2023"];
