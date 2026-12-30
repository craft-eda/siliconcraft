//! The tile grid of a design and the routing capacity on it, shared by placement and routing.
//!
//! - [`tiles`]: [`TileGrid`], a grid of tiles over the die with one edge array per axis
//!   (uniform, from edges, or coarsened), and the index type [`Tile`].
//! - [`analysis`]: a congestion provider as an analysis of the typed store (`CongestionAnalysis`).
//! - [`usable`]: the usable capacity of a routing step (layers, blockers, merge, reserve).
//! - [`capacity`]: free tracks per tile and layer from track patterns and blocking shapes
//!   ([`CapacityMap`]), coarsened views, and the overflow of a demand map over it.
//! - [`layers`]: the routing layers of a design with their tracks, and the shapes that block
//!   them (routing blockages, obstructions, special wiring).
//! - [`rank`]: ranking the tiles of a map and the mean of its highest shares.
//! - [`reserve`]: the capacity reserve for pins and local wiring (soft capacity).
//! - [`resource`]: the resource model, capacity, charges, units and the one use function.
//! - [`congestion`]: the congestion estimator interface (`PlacedView`, `DemandView`,
//!   `CongestionEstimator`) and ACE.
//! - [`rudy`]: the RUDY wire demand and the provider `rudy`.
//! - [`items`]: [`ItemGrid`], a parallel spatial grid index of point-and-reach items.
//! - [`codes`]: the diagnostic codes (`GRD`).

pub mod analysis;
pub mod capacity;
pub mod codes;
pub mod congestion;
pub mod items;
pub mod layers;
pub mod rank;
pub mod rates;
pub mod reserve;
pub mod resource;
pub mod rudy;
pub mod tiles;
pub mod usable;

pub use analysis::{
    Change, CongestionAnalysis, Host, Hosting, Opened, PlacementSource, SourceFactory, change_of,
};
pub use capacity::CapacityMap;
pub use codes::CODES;
pub use items::ItemGrid;
pub use resource::ResourceModel;
pub use tiles::{Tile, TileGrid};
