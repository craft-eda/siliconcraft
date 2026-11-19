//! GDSII stream out of a placed and routed design (`io.write_gds`): the plan and the chunked
//! encoder of the top structure. The record encoding, the layer map reader, the cell stream
//! scanner and the reader of elements for tests are the crate `sc-gds`.
//!
//! The format is the Calma GDSII Stream Format, release 6.0. The writer writes `HEADER`,
//! `BGNLIB`, `LIBNAME`, `UNITS`, structures (`BGNSTR` to `ENDSTR`) and `ENDLIB`, with
//! boundaries, structure references and texts; every time field is zero. The encoder is ours
//! (see the design page on GDS stream out for the crates that were looked at).

pub mod write;

// Crate-private aliases keep the `super::` paths of the writer valid.
pub(crate) use sc_gds::{cells, layermap, rec};

pub use write::{
    CHUNK_ROWS, ChunkStats, Placed, Stream, ViaUse, strans, structure_place, used_masters,
    used_vias,
};

pub use crate::codes::{GDS0008, GDS0009, GDS0011, GDS0012, GDS0013};
