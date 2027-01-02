//! Floorplan constraints over a hierarchy: blocks (hierarchy paths with a shape, a position, an
//! orientation and a routing policy), masters that blocks share, blockages, macro rules and
//! macro arrays, in the `sc.blocks` TOML format; and `resolve`, which turns them with a netlist
//! part and a base floorplan part into a new floorplan part of the placement bundle.
//!
//! - [`Constraints::read`] reads a constraint file; [`Model::build`] checks it against the
//!   clusters of a netlist part and the die of a base floorplan part.
//! - [`resolve::resolve`] gives the columns of the new floorplan part; [`Resolved::write`]
//!   writes them.
//!
//! The reference page is `formats/blocks` of the docs; the design page is
//! `design/placement/blocks`.

mod arrays;
pub mod check;
pub mod codes;
mod cover;
pub mod dbu;
pub mod file;
pub mod fit;
pub mod model;
pub mod resolve;
pub mod shape;
pub mod union;

pub use arrays::Placed;
pub use check::{MBlock, Model};
pub use codes::CODES;
pub use model::{
    Anchor, ArrayMirror, Block, Blockage, Constraints, Corner, FORMAT, Island, MacroArray,
    MacroRule, Master, VERSION,
};
pub use resolve::{BlockUtil, NodeChunk, Refused, Resolved, resolve};

/// The diagnostic type of this crate.
pub type Diag = craft_api::diag::Diagnostic;
