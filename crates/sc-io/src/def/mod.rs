//! The DEF reader: a construct table and an inventory of the published references.

pub mod constructs;
pub mod model;
pub mod read;
pub mod scan;

pub use crate::codes::{
    DEF0001, DEF0002, DEF0003, DEF0004, DEF0005, DEF0006, DEF0007, DEF0008, DEF0009, DEF0010,
};
pub use constructs::{CONSTRUCTS, Version, introduced};
pub use model::{
    Blockage, Component, DEFAULT_BUSBITCHARS, DEFAULT_DIVIDERCHAR, Def, DefBlockageKind, DefDir,
    DefOrient, DefRegionKind, DefTrackDir, Group, NameBit, Net, NetConn, NetUse, Pin, Placement,
    Pt, Region, Row, Tracks,
};
pub use read::read;

/// The inventory of the DEF references: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/def-inventory.tsv");

/// The versions of the published reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["5.7", "5.8", "6.0"];
