//! Placement engines.
//!
//! - [`model`]: [`PlaceModel`], the private view of a snapshot that every engine works on:
//!   objects, the net hypergraph with pin offsets, and the row segments.
//! - [`mod@hpwl`]: exact half-perimeter wirelength, the convention of the ISPD 2005 contest.
//! - [`mod@check`]: the legality checker.
//! - [`codes`]: the diagnostic codes (`PLC`).
//! - [`knobs`]: the knob namespaces, empty for now.
//!
//! Engines read a model and return new position arrays; the command layer commits them once.

pub mod check;
pub mod codes;
pub mod hpwl;
pub mod knobs;
pub mod model;

pub use check::{CheckReport, Violation, check, check_capped};
pub use codes::CODES;
pub use hpwl::{HpwlSum, hpwl, hpwl_f64, hpwl_per_net};
pub use model::{ObjSrc, ObjTable, PinRef, PlaceModel, RowModel, Segment, oriented2, sideways};
