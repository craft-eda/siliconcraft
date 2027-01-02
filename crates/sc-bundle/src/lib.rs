//! The placement bundle: a library-free exchange of a placement problem and its result.
//!
//! A part is one JSON manifest plus raw little-endian column files. Each column entry
//! names its file, dtype, length and blake3 hash. Three parts:
//!
//! - the netlist part ([`Netlist`], `sc.place.netlist` v1): node sizes, kinds and
//!   clusters, nets as CSR into pins, pin offsets from the lower-left corner;
//! - the floorplan part ([`Floorplan`], `sc.place.floorplan` v1): die, rows, blocks,
//!   start and fixed positions, per-node boxes, blockages, pin offsets of mirrored macros;
//! - the result part ([`PlaceResult`], `sc.place.result` v1): placed positions, metrics.
//!
//! The parts hash separately, so a new floorplan does not resend the netlist. Node order
//! is the source order and is the identity in every part. Lengths are integer database
//! units; the netlist part states `dbu_per_um`.
//!
//! Readers check every column against its manifest (dtype, length, file size, hash) before
//! any value is used, and allocate by the size of the file on disk, never by a count alone.
//! The columns of a part are read at once and each hash runs on all threads; the memory of an
//! open part is its columns, as on disk. The format pages are `formats/placement-bundle` of the
//! docs; the design page is `design/placement/placement-bundle`.

pub mod codes;
pub mod column;
pub mod floorplan;
mod manifest;
pub mod netlist;
pub mod result;

pub use column::{ColumnEntry, ColumnWriter, Dtype, hex, parse_hex, read_column};
pub use floorplan::{
    Block, BlockKind, FLOORPLAN_FILE, FLOORPLAN_FORMAT, FLOORPLAN_VERSION, Floorplan,
    FloorplanHeader, FloorplanInfo, FloorplanWriter, ORIENT_CODES, Routing, Rows, orient_code,
    orient_of_code,
};
pub use manifest::MANIFEST_CAP;
pub use netlist::{
    Cluster, Counts, NETLIST_FILE, NETLIST_FORMAT, NETLIST_VERSION, Netlist, NetlistHeader,
    NetlistWriter, NodeColumns, NodeNames, kind,
};
pub use result::{
    FileEntry, PlaceResult, RESULT_FILE, RESULT_FORMAT, RESULT_VERSION, ResultInfo, ResultWriter,
};

/// The diagnostic type of this crate.
pub type Diag = craft_api::diag::Diagnostic;

/// A blake3 hash.
pub type Hash = [u8; 32];
