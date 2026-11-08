//! Automatic macro placement: the interface every placer implements and the placers.
//!
//! [`Problem::build`] reads a snapshot into the problem every placer gets: the macros to
//! place with their masters and pin sides, the fixed obstacles, the core, the halo and the
//! channel, the logical hierarchy and the placement model of the netlist. A placer
//! ([`Placer`]) returns one corner and one orientation per macro; [`verify`] checks the
//! result. [`placer`] selects a placer by its name; the command `floorplan.place_macros`
//! of `sc-app` takes the name as a required parameter, so no placer is chosen by default.

#![allow(
    clippy::many_single_char_names,
    reason = "geometry and annealing: x, y, w, h, the problem p, the settings s"
)]

pub mod codes;
pub mod problem;

pub use codes::CODES;
pub use problem::{
    Macro, MacroMaster, Outcome, Placement, Placer, Problem, Request, Scope, verify,
};

/// The names of the placers, in the order of [`placer`].
pub const PLACERS: &[&str] = &[];

/// The placer named `name`, or `None` for an unknown name.
#[must_use]
pub fn placer(name: &str) -> Option<Box<dyn Placer>> {
    let _ = name;
    None
}
