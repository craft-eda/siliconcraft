//! The Bookshelf reader: a line scanner, a model, typed readers per file kind and a construct
//! table.

pub mod constructs;
pub mod load;
pub mod masters;
pub mod model;
pub mod read;
pub mod scan;
pub mod write;

pub use crate::codes::{
    BKS0001, BKS0002, BKS0003, BKS0004, BKS0005, BKS0006, BKS0007, BKS0101, BKS0102, BKS0103,
    BKS0104, BKS0105, BKS0106, BKS0107, BKS0108, BKS0109, BKS0110, BKS0111, BKS0112, BKS0113,
    BKS0114, BKS0115, BKS0116, BKS0117, BKS0118, BKS0201, BKS0202, BKS0203, BKS0204, BKS0205,
    BKS0206, BKS0207, BKS0208, BKS0209, BKS0210, BKS0211, BKS0212,
};
pub use constructs::CONSTRUCTS;
pub use load::{AdviceCache, BookshelfSummary, load, scale_advice, site_size};
pub use masters::{Masters, NodeMaster, masters};
pub use model::{
    Aux, Bookshelf, BsOrient, FileKind, Fixed, Net, NetPin, Node, NodeKind, PinDir, Place, SclRow,
};
pub use read::{Files, read, read_aux, read_nets, read_nodes, read_pl, read_scl, read_wts};
pub use write::{FileNames, WRITTEN, Written, write};

/// The inventory of the Bookshelf grammar: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/bookshelf-inventory.tsv");

/// The versions of the references that inventory entries cite.
pub const VERSIONS: &[&str] = &["Limbo", "DAC2012"];
