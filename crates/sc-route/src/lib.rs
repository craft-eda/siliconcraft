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
//! - [`nthu`]: the 2D negotiation stage of NTHU-Route 3.0, `route.global.engine` `nthu`.
//! - [`schedule`]: the order and the parallel units of the nets of a maze iteration.
//! - [`router`]: [`PlacedView`], the [`GlobalRouter`] trait and [`PatternRouter`].
//! - [`access`]: pin access analysis: access points per pin, patterns and the choice per cluster.
//! - [`knobs`]: the knobs `route.estimate.*`, `route.global.*`, `route.maze.*` and
//!   `route.pin_access.*`; [`codes`]:
//!   the diagnostic codes (`RTE`).
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod access;
pub mod antenna;
pub mod codes;
pub mod connection;
pub mod cost;
pub mod detailed;
pub mod diodes;
pub mod estimator;
pub mod grid;
pub mod groute;
pub mod guide_tree;
pub mod host;
pub mod instantgr;
pub mod knobs;
pub mod masks;
pub mod maze;
pub mod negotiate;
pub mod nthu;
pub mod pattern;
pub mod router;
pub mod rows;
pub mod schedule;
pub mod search;
pub mod ta;
pub mod topology;
pub mod wire_geom;
pub mod wire_model;
pub mod wire_network;

pub use codes::CODES;
pub use cost::{CostModel, LogisticCost, NthuCost};
pub use estimator::PatternEstimator;
pub use grid::{DemandMap, GIdx, Leg, RouteGrid};
pub use host::{PatternExtra, PatternHost, PatternScope};
pub use knobs::{
    RouteDetailedKnobs, RouteEstimateKnobs, RouteGlobalKnobs, RouteMazeKnobs, RoutePinAccessKnobs,
};
pub use maze::{GVia, MazeBox};
pub use negotiate::{
    IterStat, MainEnd, MazeStore, Negotiation, NegotiationReport, PhaseWork, Stop,
};
pub use pattern::{EdgeRec, GridRun, LayerAssign, NetTree, PatternDp};
pub use router::{GlobalRouter, Mode, PatternRouter, PlacedView, RouterParts, Stage, Totals};
pub use rows::RowUnits;
pub use topology::{SteinerTopology, TopologySource, global_topology};
