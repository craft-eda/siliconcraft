//! The sizing bound model: the fitted Liberty lines with the size of every cell as a continuous
//! coordinate, and the timing of a placed netlist in that model. See `AGENTS.md`.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_lossless,
    clippy::too_many_lines,
    clippy::needless_range_loop,
    clippy::manual_midpoint,
    clippy::similar_names,
    reason = "numeric model code: the names are the symbols of the fitted lines and of Elmore's sums, and pin, net and sample counts are far below 2^32"
)]

pub mod codes;
pub mod fit;
#[cfg(test)]
mod fit_tests;
pub mod group;
pub mod lp;
pub mod network;

pub use codes::CODES;
pub use group::{Edge, Group, Member, Model, TableErrors};
pub use network::{Cell, Net, Network, Pin, Source, Timing, Wire};
