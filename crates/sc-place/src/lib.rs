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
//! - [`weights`]: the net weights the solver takes.
//! - [`codes`]: the diagnostic codes (`PLC`).
//! - [`knobs`]: the knob namespaces: `place.global` and `place.dp`.
//!
//! Engines read a model and return new position arrays; the command layer commits them once.

pub mod check;
pub mod codes;
pub mod dp;
pub mod gp;
pub mod hpwl;
pub mod knobs;
pub mod lg;
pub mod model;
pub mod weights;

pub use check::{
    CheckReport, Violation, check, check_capped, violating_objects, violating_objects_capped,
};
pub use codes::CODES;
pub use dp::{DpStats, detailed};
pub use gp::{Density, FillerPlan, GpResult, GpState, Init, global, wa};
pub use hpwl::{HpwlSum, hpwl, hpwl_f64, hpwl_per_net};
pub use lg::{LG_CHARGE_BATCH, LgStats, Scope, legalize};
pub use model::{ObjSrc, ObjTable, PinRef, PlaceModel, RowModel, Segment};
pub use weights::NetWeigher;
