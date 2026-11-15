//! GDSII stream out of a placed and routed design (`io.write_gds`): the record encoding, the
//! layer map reader, the cell stream scanner and the chunked encoder of the top structure.
//!
//! The format is the Calma GDSII Stream Format, release 6.0. The writer writes `HEADER`,
//! `BGNLIB`, `LIBNAME`, `UNITS`, structures (`BGNSTR` to `ENDSTR`) and `ENDLIB`, with
//! boundaries, structure references and texts; every time field is zero. The encoder is ours
//! (see the design page on GDS stream out for the crates that were looked at).

pub mod cells;
pub mod constructs;
pub mod layermap;
pub mod parse;
pub mod rec;
pub mod write;

pub use cells::{CellFile, CellLib, stand_in};
pub use constructs::CONSTRUCTS;
pub use layermap::{LayerMap, LayerType, MAX_LAYER, Purpose, read as read_layer_map};
pub use write::{
    CHUNK_ROWS, ChunkStats, Placed, Stream, ViaUse, strans, structure_place, used_masters,
    used_vias,
};

pub use crate::codes::{
    GDS0001, GDS0002, GDS0003, GDS0004, GDS0005, GDS0006, GDS0007, GDS0008, GDS0009, GDS0010,
    GDS0011, GDS0012, GDS0013,
};

/// The inventory of the layer map reader: one line per element (see the file header).
pub const INVENTORY: &str = include_str!("../../data/gds-layermap-inventory.tsv");

/// The versions of the references that inventory entries cite.
pub const VERSIONS: &[&str] = &["ORFS"];
