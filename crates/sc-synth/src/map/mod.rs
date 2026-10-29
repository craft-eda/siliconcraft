//! Technology mapping: priority cuts of the Bit IR, their matches to library cells and the
//! cover of a module for minimum area.

pub mod cover;
pub mod cuts;

pub use cover::{Cover, Gate, cover, cover_passes};
pub use cuts::{Cut, CutMatcher, Cuts, cut_matches, enumerate, enumerate_priced};
