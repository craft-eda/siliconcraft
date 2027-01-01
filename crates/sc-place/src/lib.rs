//! Placement engines.
//!
//! - [`model`]: [`PlaceModel`], the private view of a snapshot that every engine works on:
//!   objects, the net hypergraph with pin offsets, and the row segments.
//! - [`mod@hpwl`]: exact half-perimeter wirelength, the convention of the ISPD 2005 contest.
//! - [`mod@check`]: the legality checker.
//! - [`lg`]: legalisation: Abacus on the row segments.
//! - [`dp`]: detailed placement: global swap and local re-ordering that keep the placement legal.
//! - [`gp`]: global placement: the spectral transforms of the electrostatic solver, the
//!   weighted-average wirelength and its gradient, the electrostatic density model with its
//!   fillers, the state the optimiser moves, the start, the schedules and the Nesterov solver.
//! - [`mixed`]: mixed-size global placement: mGP, macro legalisation by annealing, cGP.
//! - [`weights`]: the net weights the solver takes.
//! - [`rudy`]: RUDY wire demand per tile of an `sc_grid` tile grid and its density statistics.
//! - [`codes`]: the diagnostic codes (`PLC`).
//! - [`knobs`]: the knob namespaces: `place.global`, `place.mlg` and `place.dp`.
//!
//! Engines read a model and return new position arrays; the command layer commits them once.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod check;
pub mod codes;
pub mod dp;
pub mod gp;
pub mod hpwl;
pub mod knobs;
pub mod lg;
pub mod mixed;
pub mod model;
pub mod rudy;
pub mod source;
pub mod weights;

/// The fixtures of the integration tests, for tests of private items.
#[cfg(test)]
#[path = "../tests/it/common/mod.rs"]
mod test_common;
#[cfg(test)]
extern crate self as sc_place;

pub use check::{
    CheckReport, Violation, check, check_capped, violating_objects, violating_objects_capped,
};
pub use codes::CODES;
pub use dp::{DpStats, WEIGHT_MAX, WEIGHT_ONE, detailed, detailed_weighted};
pub use gp::{
    AfterMacros, Density, FillerPlan, Fixed, GpResult, GpState, Init, Provision, Route, global,
    global_routable, global_with, wa,
};
pub use hpwl::{HpwlSplit, HpwlSum, hpwl, hpwl_f64, hpwl_per_net, hpwl_split};
pub use lg::{
    FreeSites, LG_CHARGE_BATCH, LgStats, Scope, Window, legalize, legalize_from, legalize_weighted,
};
pub use mixed::{MixedStats, MlgStats};
pub use model::{
    ObjSrc, ObjTable, PinOrigin, PinRef, PlaceModel, PortPins, RowModel, Segment,
};
pub use sc_db::row_fit::{RowFit, same_row_fit};
pub use source::{ModelPlacement, ModelSource, SharedView};
pub use weights::{
    MomentumWeights, NetWeigher, criticality, incident_weight, momentum, rank, slack_threshold,
};
