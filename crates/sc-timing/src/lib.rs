//! The timer: static timing analysis for the optimisation loop.
//!
//! - `types`: IDs, early/late and rise/fall indices and the scenario.
//! - `knobs`: [`TimingKnobs`].
//! - `codes`: the `TIM` diagnostic codes.
//! - `delay`: the packed library and the estimate and correlate delay modes.
//! - `wire`: net wiring; `wire::steiner` builds Steiner trees (FLUTE and Prim-Dijkstra).
//!
//! Results are bit-identical at any thread count. Values are `f64` in ps, fF and kOhm.

pub mod codes;
pub mod delay;
pub mod knobs;
pub mod types;
pub mod wire;

pub use codes::CODES;
pub use knobs::TimingKnobs;
pub use types::{ArcId, ClockId, El, NetIdx, Rf, Scenario, TagId, VertexId};
