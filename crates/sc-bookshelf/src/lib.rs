//! The Bookshelf reader: a line scanner, a model, typed readers per file kind, the masters of a
//! design and a construct table. The loader and the writer, which use the database, are in
//! `sc-io`.

pub mod advice;
pub mod codes;
pub mod constructs;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod masters;
pub mod model;
pub mod read;
pub mod scan;

pub use advice::{scale_advice, scale_advice_counted};
pub use codes::{
    BKS0001, BKS0002, BKS0003, BKS0004, BKS0005, BKS0006, BKS0007, BKS0110, BKS0111, BKS0112,
    BKS0118, CODES,
};
pub use constructs::CONSTRUCTS;
pub use masters::{Masters, NodeMaster, masters};
pub use model::{
    Aux, Bookshelf, BsOrient, FileKind, Fixed, Net, NetPin, Node, NodeKind, PinDir, Place, SclRow,
};
pub use read::{Files, read, read_aux, read_nets, read_nodes, read_pl, read_scl, read_wts};

/// The inventory of the Bookshelf grammar: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../data/bookshelf-inventory.tsv");

/// The versions of the references that inventory entries cite.
pub const VERSIONS: &[&str] = &["Limbo", "DAC2012"];
