//! DEF reader: scanner, parse model, wiring and scan-chain readers, construct table, inventory
//! and reader codes (`DEF0001` to `DEF0019`).
//!
//! No database: the loader, annotator, route loader and writer live in `sc-io`.

pub mod codes;
mod components;
pub mod constructs;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod model;
pub mod read;
pub mod scan;
pub mod wires;

// Crate-private aliases keep the `crate::` paths of the reader modules valid.
pub(crate) use craft_format::{ReadResult, Span, Spanned, coverage, folds, lefdef};
pub(crate) use craft_text::num;

pub use codes::{
    CODES, DEF0001, DEF0002, DEF0003, DEF0004, DEF0005, DEF0006, DEF0007, DEF0008, DEF0009,
    DEF0010, DEF0011, DEF0012, DEF0013, DEF0014, DEF0015, DEF0016, DEF0017, DEF0018, DEF0019,
};
pub use constructs::{CONSTRUCTS, INTRODUCED, Version, introduced};
pub use model::{
    Blockage, CompName, Component, Components, DEFAULT_BUSBITCHARS, DEFAULT_DIVIDERCHAR, Def,
    DefBlockageKind, DefDir, DefOrient, DefRegionKind, DefScanChain, DefTrackDir, DefVia,
    DefViaRule, GcellLine, Group, NameBit, Net, NetConn, NetUse, NonDefaultRule, PathItems, Pin,
    PinPort, Placement, Pt, Region, Row, ScanChains, ScanItem, SpecialNet, SpecialSupply, Tracks,
    Wire, WireItem, WireStatus,
};
pub use read::{NetBatch, Streamed, read, read_released, read_streamed};
pub use wires::{SpillingWires, WireIter, WireNames, Wires, WiresBuilder};

/// The inventory of the DEF references: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../data/def-inventory.tsv");

/// The versions that inventory entries may cite in their version column: the Language Reference
/// that has the construct. A file may declare `VERSION` 5.7, 5.8 or 6.0 (`Version`); 5.7 is
/// read with the 5.8 rules without the 5.8 additions, so no entry cites it.
pub const VERSIONS: &[&str] = &["5.8", "6.0"];
