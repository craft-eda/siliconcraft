//! Global routing: a Steiner tree per net, 3D pattern routing with layer assignment on the
//! `GCell` grid of `sc-grid` (the estimate), then 3D maze rip-up and reroute under negotiated
//! congestion, and the congestion map and per-layer lengths they give.
//!
//! - [`grid`]: the router's view of the capacity map ([`RouteGrid`]), the [`GIdx`] index, the
//!   legs of a route and the demand per `GCell` and layer ([`DemandMap`]).
//! - [`cost`]: the [`CostModel`] trait with integer lookup tables and [`LogisticCost`].
//! - [`topology`]: the [`TopologySource`] trait and the trees of `sc-steiner`.
//! - [`pattern`]: the [`LayerAssign`] trait and the pattern dynamic program [`PatternDp`].
//! - [`maze`]: 3D maze routing of one net with a bucket queue.
//! - [`negotiate`]: rip-up and reroute by maze under negotiated congestion, the `full` mode.
//! - [`router`]: [`PlacedView`], the [`GlobalRouter`] trait and [`PatternRouter`].
//! - [`knobs`]: the knobs `route.estimate.*`, `route.global.*` and `route.maze.*`; [`codes`]:
//!   the diagnostic codes (`RTE`).

pub mod codes;
pub mod cost;
pub mod grid;
pub mod knobs;
pub mod maze;
pub mod negotiate;
pub mod pattern;
pub mod router;
pub mod topology;

pub use codes::CODES;
pub use cost::{CostModel, LogisticCost, NegotiatedCost};
pub use grid::{DemandMap, GIdx, Leg, RouteGrid};
pub use knobs::{RouteEstimateKnobs, RouteGlobalKnobs, RouteMazeKnobs};
pub use maze::{GVia, MazeBox};
pub use negotiate::{IterStat, Negotiation, NegotiationReport, Stop};
pub use pattern::{EdgeRec, GridRun, LayerAssign, NetTree, PatternDp};
pub use router::{GlobalRouter, Mode, PatternRouter, PlacedView, RouterParts, Totals};
pub use topology::{SteinerTopology, TopologySource};
