//! The routing estimate: a Steiner tree per net, 3D pattern routing with layer assignment on
//! the `GCell` grid of `sc-grid`, and the congestion map and per-layer lengths it gives.
//!
//! - [`grid`]: the router's view of the capacity map ([`RouteGrid`]), the [`GIdx`] index, the
//!   legs of a route and the demand per `GCell` and layer ([`DemandMap`]).
//! - [`cost`]: the [`CostModel`] trait with integer lookup tables and [`LogisticCost`].
//! - [`topology`]: the [`TopologySource`] trait and the trees of `sc-steiner`.
//! - [`pattern`]: the [`LayerAssign`] trait and the pattern dynamic program [`PatternDp`].
//! - [`router`]: [`PlacedView`], the [`GlobalRouter`] trait and [`PatternRouter`].
//! - [`knobs`]: the knobs `route.estimate.*`; [`codes`]: the diagnostic codes (`RTE`).

pub mod codes;
pub mod cost;
pub mod grid;
pub mod knobs;
pub mod pattern;
pub mod router;
pub mod topology;

pub use codes::CODES;
pub use cost::{CostModel, LogisticCost};
pub use grid::{DemandMap, GIdx, Leg, RouteGrid};
pub use knobs::RouteEstimateKnobs;
pub use pattern::{EdgeRec, LayerAssign, NetTree, PatternDp};
pub use router::{GlobalRouter, Mode, PatternRouter, PlacedView, RouterParts, Totals};
pub use topology::{SteinerTopology, TopologySource};
