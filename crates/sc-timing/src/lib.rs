//! The timer: static timing analysis for the optimisation loop.
//!
//! - `types`: IDs, early/late and rise/fall indices and the scenario.
//! - `knobs`: [`TimingKnobs`].
//! - `codes`: the `TIM` diagnostic codes.
//! - `delay`: the packed library and the estimate and correlate delay modes.
//! - `wire`: net wiring: Steiner trees (`wire::steiner`), the unit-RC model, Elmore delay, the pi model and the effective-capacitance driver model.
//! - `source`: the [`TimingSource`] contract and the netlist source.
//! - `graph`: the levelised pin graph and the arrays of values.
//! - `cons`: the stored constraints resolved against a source: clocks, I/O delays, loads and
//!   drives.
//!
//! Results are bit-identical at any thread count. Values are `f64` in ps, fF and kOhm.

pub mod codes;
pub mod cons;
pub mod delay;
pub mod graph;
pub mod knobs;
pub mod source;
#[cfg(test)]
mod testdb;
pub mod types;
pub mod wire;

pub use codes::CODES;
pub use graph::Graph;
pub use knobs::{TimingKnobs, WireKnobs};
pub use source::TimingSource;
pub use types::{ArcId, ClockId, El, NetIdx, Rf, Scenario, TagId, VertexId};
