//! BLIF: read Berkeley Logic Interchange Format files.
//!
//! The format is defined by "Berkeley Logic Interchange Format (BLIF)", University of
//! California Berkeley, July 28, 1992. The reader takes the first model of a file, with its
//! `.names` covers and its latches, and reports every construct it skips as a note. A
//! combinational model converts to an [`craft_aiger::Aig`] with [`to_aig`]. The construct table
//! is [`CONSTRUCTS`].

mod aig;
pub mod codes;
mod constructs;
mod model;
mod read;

#[cfg(test)]
mod tests;

pub use aig::to_aig;
pub use codes::CODES;
pub use constructs::{CONSTRUCTS, INVENTORY, VERSIONS};
pub use model::{Blif, Latch, LatchKind, Model, Node};
pub use read::read;
