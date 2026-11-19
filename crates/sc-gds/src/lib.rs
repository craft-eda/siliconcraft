//! The GDSII stream parts that do not use the database: the record encoding, the layer map
//! reader (the KLayout technology file), the cell stream scanner and a reader of elements for
//! tests. The writer of the stream of a design is in `sc-io` (`gds/write.rs`).
//!
//! The format is the Calma GDSII Stream Format, release 6.0.

pub mod cells;
pub mod codes;
pub mod constructs;
pub mod layermap;
pub mod parse;
pub mod rec;

pub use cells::{CellFile, CellLib, stand_in};
pub use codes::{
    CODES, GDS0001, GDS0002, GDS0003, GDS0004, GDS0005, GDS0006, GDS0007, GDS0010,
};
pub use constructs::CONSTRUCTS;
pub use layermap::{LayerMap, LayerType, MAX_LAYER, Purpose, read as read_layer_map};

/// The inventory of the layer map reader: one line per element (see the file header).
pub const INVENTORY: &str = include_str!("../data/gds-layermap-inventory.tsv");

/// The versions of the references that inventory entries cite.
pub const VERSIONS: &[&str] = &["ORFS"];
