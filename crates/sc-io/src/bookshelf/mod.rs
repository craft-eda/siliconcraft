//! The Bookshelf reader: a line scanner, a model, typed readers per file kind and a construct
//! table.

pub mod constructs;
pub mod model;
pub mod read;
pub mod scan;

pub use crate::codes::{BKS0001, BKS0002, BKS0003, BKS0004, BKS0005, BKS0006, BKS0007};
pub use constructs::CONSTRUCTS;
pub use model::{
    Aux, Bookshelf, BsOrient, FileKind, Fixed, Net, NetPin, Node, NodeKind, PinDir, Place, SclRow,
};
pub use read::{Files, read, read_aux, read_nets, read_nodes, read_pl, read_scl, read_wts};

/// The inventory of the Bookshelf grammar: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/bookshelf-inventory.tsv");

/// The versions of the benchmark formats that inventory entries cite.
pub const VERSIONS: &[&str] = &["ISPD2005", "ISPD2006", "ISPD2011", "DAC2012"];
