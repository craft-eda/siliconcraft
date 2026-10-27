//! Placement engines.
//!
//! - [`model`]: [`PlaceModel`], the private view of a snapshot that every engine works on:
//!   objects, the net hypergraph with pin offsets, and the row segments.
//! - [`mod@hpwl`]: exact half-perimeter wirelength, the convention of the ISPD 2005 contest.
//! - [`mod@check`]: the legality checker.
//! - [`lg`]: legalisation: Abacus on the row segments.
//! - [`gp`]: global placement: the spectral transforms of the electrostatic solver, the
//!   weighted-average wirelength and its gradient, the electrostatic density model with its
//!   fillers, and the state the optimiser moves.
//! - [`codes`]: the diagnostic codes (`PLC`).
//! - [`knobs`]: the knob namespaces; only `place.global` has knobs so far (the density ones).
//!
//! Engines read a model and return new position arrays; the command layer commits them once.

pub mod check;
pub mod codes;
pub mod gp;
pub mod hpwl;
pub mod knobs;
pub mod lg;
pub mod model;

pub use check::{
    CheckReport, Violation, check, check_capped, violating_objects, violating_objects_capped,
};
pub use codes::CODES;
pub use gp::{Density, FillerPlan, GpState, wa};
pub use hpwl::{HpwlSum, hpwl, hpwl_f64, hpwl_per_net};
pub use lg::{LG_CHARGE_BATCH, LgStats, Scope, legalize};
pub use model::{ObjSrc, ObjTable, PinRef, PlaceModel, RowModel, Segment};
