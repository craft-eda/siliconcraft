//! The tile grid of a design and the routing capacity on it, shared by placement and routing.
//!
//! - [`tiles`]: [`TileGrid`], a grid of tiles over the die with one edge array per axis
//!   (uniform, from edges, or coarsened), and the index type [`Tile`].
//! - [`capacity`]: free tracks per tile and layer from track patterns and blocking shapes
//!   ([`CapacityMap`]), coarsened views, and the overflow of a demand map over it.
//! - [`layers`]: the routing layers of a design with their tracks, and the shapes that block
//!   them (routing blockages, obstructions, special wiring).
//! - [`rank`]: ranking the tiles of a map and the mean of its highest shares.
//! - [`codes`]: the diagnostic codes (`GRD`).

pub mod capacity;
pub mod codes;
pub mod layers;
pub mod rank;
pub mod tiles;

pub use capacity::CapacityMap;
pub use codes::CODES;
pub use tiles::{Tile, TileGrid};
