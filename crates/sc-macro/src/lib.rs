//! Automatic macro placement: the interface every placer implements and the placers.
//!
//! [`Problem::build`] reads a snapshot into the problem every placer gets: the macros to
//! place with their masters and pin sides, the fixed obstacles, the core, the halo and the
//! channel, the logical hierarchy and the placement model of the netlist. A placer
//! ([`Placer`]) returns one corner and one orientation per macro; [`verify`] checks the
//! result. [`placer`] selects a placer by the variant of [`Settings`]; the command `floorplan.place_macros`
//! of `sc-app` takes the name as a required parameter, so no placer is chosen by default.
//!
//! Placers:
//! - `hier` ([`hier::HierPlacer`]): one level of clusters from the logical hierarchy,
//!   sequence pair annealing of the clusters and macro tiles in parallel runs, tiles pushed
//!   to the core edges and mirrored on real pins (Hier-RTLMP family).
//! - `re2map` ([`re2map::Re2mapPlacer`]): rounds of a mixed-size prototype, the macros left
//!   on an ellipse and macro groups packed into four corner trees (`Re2MaP` family).

#![allow(
    clippy::many_single_char_names,
    reason = "geometry and annealing: x, y, w, h, the problem p, the settings s"
)]

pub mod codes;
pub mod hier;
pub mod problem;
pub mod re2map;
pub mod seqpair;

pub use codes::CODES;
pub use problem::{
    Macro, MacroMaster, Outcome, Placement, Placer, Problem, Request, Scope, verify,
};

/// The names of the placers, in the order of the variants of [`Settings`].
pub const PLACERS: &[&str] = &["hier", "re2map"];

/// A placer and its settings: the variant chooses the placer.
#[allow(
    clippy::large_enum_variant,
    reason = "made once per command; Copy keeps the settings plain values"
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Settings {
    /// The hierarchical placer `hier`.
    Hier(hier::Settings),
    /// The prototyping placer `re2map`.
    Re2map(re2map::Settings),
}

impl Settings {
    /// The name of the placer, one of [`PLACERS`].
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Settings::Hier(_) => "hier",
            Settings::Re2map(_) => "re2map",
        }
    }
}

/// The placer that `settings` chooses, with those settings.
#[must_use]
pub fn placer(settings: &Settings) -> Box<dyn Placer> {
    match *settings {
        Settings::Hier(s) => Box::new(hier::HierPlacer { settings: s }),
        Settings::Re2map(s) => Box::new(re2map::Re2mapPlacer { settings: s }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The placer of each variant has the name of the variant, and that name is in `PLACERS`.
    #[test]
    fn each_variant_chooses_the_placer_of_its_name() {
        for s in [
            Settings::Hier(hier::Settings::default()),
            Settings::Re2map(re2map::Settings::default()),
        ] {
            assert!(PLACERS.contains(&s.name()), "{} not in PLACERS", s.name());
            assert_eq!(placer(&s).name(), s.name());
        }
    }
}
