//! The reader of `OpenRCX` extraction rules files and the table lookup of the extractor.
//!
//! [`fn@read`] reads the pattern tables of a rules file (`rcx_patterns.rules`) into [`Rules`];
//! [`Rules::lookup`] gives the row for a metal, a context, a wire width and a spacing, as
//! `OpenRCX` does. Units inside the model: um, fF, kOhm (see [`Row`]).

pub mod codes;
mod constructs;
mod expect;
pub mod fuzz;
mod lookup;
pub mod model;
mod read;

pub use constructs::{CONSTRUCTS, INVENTORY, VERSIONS, find};
pub use expect::{
    DIAG_COUPLE_FF, Expect, Fill, GROUPS, MetalGeom, TermSums, WINDOW_TRACKS, group_of,
};
pub use model::{Context, Row, Rules, SectionCounts, Table};
pub use read::{MAX_ERRORS, read};
