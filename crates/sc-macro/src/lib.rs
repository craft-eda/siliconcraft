//! Automatic macro placement: the interface every placer implements and the placers.
//!
//! [`Problem::build`] reads a snapshot into the problem every placer gets: the macros to
//! place with their masters and pin sides, the fixed obstacles, the core, the halo and the
//! channel, the logical hierarchy and the placement model of the netlist. A placer
//! ([`Placer`]) returns one corner and one orientation per macro; [`verify`] checks the
//! result. [`placer`] selects a placer by its name; the command `floorplan.place_macros`
//! of `sc-app` takes the name as a required parameter, so no placer is chosen by default.
//!
//! Placers:
//! - `hier` ([`hier::HierPlacer`]): one level of clusters from the logical hierarchy,
//!   sequence pair annealing of the clusters and macro tiles in parallel runs, tiles pushed
//!   to the core edges and mirrored on real pins (Hier-RTLMP family).

#![allow(
    clippy::many_single_char_names,
    reason = "geometry and annealing: x, y, w, h, the problem p, the settings s"
)]

pub mod codes;
pub mod hier;
pub mod problem;
pub mod seqpair;

pub use codes::CODES;
pub use problem::{
    Macro, MacroMaster, Outcome, Placement, Placer, Problem, Request, Scope, verify,
};

/// The names of the placers, in the order of [`placer`].
pub const PLACERS: &[&str] = &["hier"];

/// The placer named `name` with the settings `hier` for the hierarchical one, or `None` for
/// an unknown name.
#[must_use]
pub fn placer(name: &str, hier: hier::Settings) -> Option<Box<dyn Placer>> {
    match name {
        "hier" => Some(Box::new(hier::HierPlacer { settings: hier })),
        _ => None,
    }
}
