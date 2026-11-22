//! The DEF reader and writer: a construct table and an inventory of the published references.

mod annotate;
pub mod constructs;
pub mod load;
mod load_route;
pub mod model;
pub mod read;
pub mod scan;
pub mod write;

pub use crate::codes::{
    DEF0001, DEF0002, DEF0003, DEF0004, DEF0005, DEF0006, DEF0007, DEF0008, DEF0009, DEF0010,
};
pub use constructs::{CONSTRUCTS, Version, WRITTEN, introduced};
pub use load::{DefSummary, LoadOptions, Mode, load};
pub use model::{
    Blockage, Component, DEFAULT_BUSBITCHARS, DEFAULT_DIVIDERCHAR, Def, DefBlockageKind, DefDir,
    DefOrient, DefRegionKind, DefScanChain, DefTrackDir, DefVia, DefViaRule, GcellLine, Group,
    NameBit, Net, NetConn, NetUse, Pin, PinPort, Placement, Pt, Region, Row, ScanChains, ScanItem,
    SpecialNet, SpecialSupply, Tracks,
    Wire, WireItem, WireStatus,
};
pub use read::read;
pub use write::{
    RingNet, SpecialViaForm, SupplyNet, SupplyUse, WriteOptions, Written, write, write_opts,
    write_ring, write_with,
};

/// The inventory of the DEF references: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/def-inventory.tsv");

/// The versions that inventory entries may cite in their version column: the Language Reference
/// that has the construct. A file may declare `VERSION` 5.7, 5.8 or 6.0 (`Version`); 5.7 is
/// read with the 5.8 rules without the 5.8 additions, so no entry cites it.
pub const VERSIONS: &[&str] = &["5.8", "6.0"];
