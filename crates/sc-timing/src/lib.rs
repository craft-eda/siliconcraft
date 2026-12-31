//! The timer: static timing analysis for the optimisation loop.
//!
//! - `types`: IDs, early/late and rise/fall indices and the scenario.
//! - `knobs`: [`TimingKnobs`].
//! - `codes`: the `TIM` diagnostic codes.
//! - `delay`: the packed library and the estimate and correlate delay modes.
//! - `wire`: net wiring: the unit-RC model, Elmore delay, the pi model and the effective-capacitance driver model.
//! - `para`: the parasitics estimator: a net specification in, the wire model of the net out.
//! - `source`: the [`TimingSource`] contract and the netlist source.
//! - `graph`: the levelised pin graph and the arrays of values.
//! - `cons`: the stored constraints resolved against a source: clocks, I/O delays, loads and
//!   drives, and the clock network (`cons::clocks`).
//! - `prop`: tags and the forward and backward passes.
//! - `checks`: the setup and hold relation of clock edges and the required times at endpoints.
//! - `constants`: the constant nets of tie cells and tied nets, whose arcs are disabled.
//! - `timer`: [`Timer`], which owns a graph with its constraints and values.
//! - `incr`: [`Timer::sync`], the lazy incremental update from the change log of the database.
//! - `path`: paths, endpoint summaries and cones of a [`Timer`].
//! - `report`: text views of paths and summaries.
//! - `sdf`: the delays and checks of a timer as an SDF file.
//! - `skew`: the clock latency and skew queries.
//!
//! Results are bit-identical at any thread count. Values are `f64` in ps, fF and kOhm.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod annot;
#[cfg(test)]
mod annot_tests;
pub mod boundary;
pub mod build;
pub mod checks;
pub mod codes;
pub mod cons;
pub mod constants;
pub mod ctx;
pub mod delay;
pub mod drc;
pub mod figures;
pub mod graph;
#[cfg(test)]
mod ideal_tests;
pub mod incr;
pub mod io_latency;
pub mod knobs;
pub mod para;
pub mod path;
pub mod prop;
pub mod ready;
pub mod regime;
pub mod report;
pub mod scenario;
#[cfg(test)]
mod scenario_tests;
pub mod sdf;
pub mod skew;
pub mod source;
pub mod stage;
pub mod table_source;
#[cfg(test)]
mod testdb;
pub mod timer;
pub mod types;
pub mod view;
pub mod wire;

pub use annot::{ClockSinkKey, Entry, Kind, LATENCY_ANNOTATIONS, LatencyAnnotations, Writer};
pub use boundary::{
    BlockConstraints, Boundary, BoundarySeeds, ClockSig, Exchange, MAX_ROUNDS, PortTimes, Seeding,
    SinkFanout, Through, block_constraints, block_constraints_within, block_rule_constraints,
    block_slew_constraints, exchange, exchange_rounds,
};
pub use codes::CODES;
pub use graph::Graph;
pub use incr::cone::{ConeStats, Delta, Move, StopAt};
pub use incr::seeded_rebuilds;
pub use knobs::{HfnKnobs, SdfKnobs, TimingKnobs, WireKnobs};
pub use para::{BufWireKind, Estimator, ParaStats};
pub use path::{Path, PathFilter};
pub use prop::wire::Buffered;
pub use ready::{SlackFigures, TimingGuard, TimingReady};
pub use regime::{Regime, regime};
pub use source::TimingSource;
pub use table_source::{TableSource, TableSources};
pub use timer::{SharedPack, Timer};
pub use types::{ArcId, ClockId, El, NetIdx, Rf, Scenario, TagId, VertexId};
pub use view::{
    BoundaryTimes, Figures, GainView, PlacedRegions, PlacedView, RegionTimer, Rules, Timing,
    TimingKey,
};
