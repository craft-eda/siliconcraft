//! Technology mapping: priority cuts of the Bit IR, their matches to library cells, the
//! cover of a module for minimum area and the mapping of flops, latches and clock gates.

pub mod cover;
pub mod cuts;
pub mod seq;

pub use cover::{Cover, Gate, cover, cover_demands, cover_passes};
pub use cuts::{Cut, CutMatcher, Cuts, cut_matches, enumerate, enumerate_priced};
pub use seq::{DFF_NODES, GATE_NODES, PinBind, SeqBinding, SeqMap, map_seq, map_seq_within};
