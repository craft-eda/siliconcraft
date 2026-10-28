//! The knob namespaces of placement: `place.global` and `place.dp`.
//! [`PlaceGlobalKnobs`] declares the first to the registry and
//! [`PlaceGlobalKnobs::global_knobs`] converts them to [`GlobalKnobs`], which the engine reads
//! and checks. [`DpKnobs`] declares the second and checks its ranges.

use sc_api::diag::Diagnostic;

use crate::codes::{BAD_DENSITY_KNOB, BAD_DP_KNOB, BAD_SOLVER_KNOB};
use crate::gp::spectral::BINS_MAX;

/// Knobs of `place.global` (namespace `place.global`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalKnobs {
    /// The target density `rho_t`, above 0 and at most 1 (ePlace15 section 3.2, Eqs. 4 and 13).
    /// Default 1: ePlace15 section 7.1, p. A:25, sets the density upper bound "as 100% for every
    /// benchmark" of the ISPD 2005 suite, which has no specific density constraint.
    pub target_density: f64,
    /// The largest bin count per side, a power of two from 2 to 4096. Default 1024, the upper
    /// bound of ePlace15 section 6.1, p. A:21.
    pub bins_max: usize,
    /// The share of the movable cells, by count, dropped at each end of the area order before
    /// the mean that gives the filler size, from 0 up to but not including 0.5. Default 0.1:
    /// ePlace15 section 3.2, p. A:8, drops the top and bottom 10 percent.
    pub filler_trim: f64,
    /// The standard deviation of the Gaussian noise of the centre start, as a share of the
    /// region width (for `x`) and height (for `y`), from 0 to 1. Default 0.001: DP19 section 3,
    /// p. 3, sets the noise "to 0.1% of the width and height of the placement region".
    pub init_noise: f64,
    /// The most iterations. Default 3000, `k_max` of ePlace15 Algorithm 3, p. A:24.
    pub max_iters: usize,
    /// The overflow `tau` at which global placement stops, from 0 to 1. Default 0.1: ePlace15
    /// section 7, p. A:25, sets `tau_min = 10%` for all benchmarks.
    pub overflow_stop: f64,
    /// The factor `epsilon` of the backtracking test, above 0 and at most 1. Default 0.95:
    /// ePlaceMS15 section V-D, p. 8.
    pub backtrack_eps: f64,
    /// The most backtracks per iteration. Default 10, proposed from the measurement on ISPD 2005
    /// on the design page `global-placement`.
    pub max_backtracks: usize,
    /// The least multiplier of the penalty factor, `mu_min`. Default 0.95, DP21 Eq. 18, section III-C.
    pub mu_min: f64,
    /// The greatest multiplier of the penalty factor, `mu_max`. Default 1.05, DP21 Eq. 18, section III-C.
    pub mu_max: f64,
    /// The decay per iteration of `mu_max` when the HPWL falls. Default 0.9999, DP21 section
    /// III-C (`mu_max max(0.9999^k, 0.98)`).
    pub mu_decay: f64,
    /// The floor of that decay. Default 0.98, DP21 section III-C.
    pub mu_floor: f64,
    /// The reference HPWL change per iteration, `Delta HPWL_ref`, in DBU of the design (the
    /// length unit of the model). Default 3.5e5: ePlace15 section 6.1, p. A:22, and DP21 Eq. 18,
    /// section III-C, give it in the length units of the ISPD 2005 benchmarks, which
    /// `io.read_bookshelf` loads at one DBU per Bookshelf unit.
    pub hpwl_ref_dbu: f64,
    /// The factor of the first reference point `z = v_0 - z_step g(v_0)` that gives the first
    /// steplength (NES83 Eq. 3 leaves `z` arbitrary). Default 10, proposed: `OpenROAD` `gpl` uses
    /// 100; on adaptec1, 10 gave the lowest HPWL of 10, 100 and 1000 (design page
    /// `global-placement`).
    pub z_step: f64,
}

impl Default for GlobalKnobs {
    fn default() -> Self {
        Self {
            target_density: 1.0,
            bins_max: 1024,
            filler_trim: 0.1,
            init_noise: 0.001,
            max_iters: 3000,
            overflow_stop: 0.1,
            backtrack_eps: 0.95,
            max_backtracks: 10,
            mu_min: 0.95,
            mu_max: 1.05,
            mu_decay: 0.9999,
            mu_floor: 0.98,
            hpwl_ref_dbu: 3.5e5,
            z_step: 10.0,
        }
    }
}

impl GlobalKnobs {
    /// Checks the ranges of the density knobs.
    ///
    /// # Errors
    ///
    /// `PLC0312` for a target density outside `(0, 1]`, a filler trim outside `[0, 0.5)` (NaN
    /// included) or a bin cap that is not a power of two in `2..=4096`.
    pub fn check_density(&self) -> Result<(), Diagnostic> {
        if !(self.target_density > 0.0 && self.target_density <= 1.0) {
            return Err(Diagnostic::new(
                BAD_DENSITY_KNOB,
                format!(
                    "target_density {} is not above 0 and at most 1",
                    self.target_density
                ),
            ));
        }
        if !(0.0..0.5).contains(&self.filler_trim) {
            return Err(Diagnostic::new(
                BAD_DENSITY_KNOB,
                format!(
                    "filler_trim {} is not from 0 up to but not including 0.5",
                    self.filler_trim
                ),
            ));
        }
        if !self.bins_max.is_power_of_two() || !(2..=BINS_MAX).contains(&self.bins_max) {
            return Err(Diagnostic::new(
                BAD_DENSITY_KNOB,
                format!(
                    "bins_max {} is not a power of two in 2..={BINS_MAX}",
                    self.bins_max
                ),
            ));
        }
        Ok(())
    }

    /// Checks the ranges of the solver knobs.
    ///
    /// # Errors
    ///
    /// `PLC0406` naming the first knob out of range (NaN included): `init_noise` and
    /// `overflow_stop` outside `[0, 1]`; `backtrack_eps`, `mu_min`, `mu_decay` and `mu_floor`
    /// outside `(0, 1]`; `mu_max` below 1 or not finite; `hpwl_ref_dbu` or `z_step` not above 0
    /// or not finite.
    pub fn check_solver(&self) -> Result<(), Diagnostic> {
        let unit = |v: f64| (0.0..=1.0).contains(&v);
        let open_unit = |v: f64| v > 0.0 && v <= 1.0;
        let checks: [(&str, f64, bool, &str); 9] = [
            (
                "init_noise",
                self.init_noise,
                unit(self.init_noise),
                "from 0 to 1",
            ),
            (
                "overflow_stop",
                self.overflow_stop,
                unit(self.overflow_stop),
                "from 0 to 1",
            ),
            (
                "backtrack_eps",
                self.backtrack_eps,
                open_unit(self.backtrack_eps),
                "above 0 and at most 1",
            ),
            (
                "mu_min",
                self.mu_min,
                open_unit(self.mu_min),
                "above 0 and at most 1",
            ),
            (
                "mu_max",
                self.mu_max,
                self.mu_max >= 1.0 && self.mu_max.is_finite(),
                "at least 1 and finite",
            ),
            (
                "mu_decay",
                self.mu_decay,
                open_unit(self.mu_decay),
                "above 0 and at most 1",
            ),
            (
                "mu_floor",
                self.mu_floor,
                open_unit(self.mu_floor),
                "above 0 and at most 1",
            ),
            (
                "hpwl_ref_dbu",
                self.hpwl_ref_dbu,
                self.hpwl_ref_dbu > 0.0 && self.hpwl_ref_dbu.is_finite(),
                "above 0 and finite",
            ),
            (
                "z_step",
                self.z_step,
                self.z_step > 0.0 && self.z_step.is_finite(),
                "above 0 and finite",
            ),
        ];
        match checks.iter().find(|c| !c.2) {
            Some((name, v, _, range)) => Err(Diagnostic::new(
                BAD_SOLVER_KNOB,
                format!("{name} {v} is not {range}"),
            )),
            None => Ok(()),
        }
    }
}

sc_api::knobs! {
    /// The knobs of global placement, as the registry declares them.
    /// [`PlaceGlobalKnobs::global_knobs`] converts them to [`GlobalKnobs`], whose fields name
    /// the sources of the defaults.
    pub struct PlaceGlobalKnobs in "place.global" {
        /// The target density, above 0 and at most 1.
        target_density: f64 = 1.0, range(0.0, 1.0), literature("ePlace15 section 7.1, p. A:25"), experimental, semantic;
        /// The largest bin count per side, a power of two from 2 to 4096.
        bins_max: i64 = 1024, range(2, 4096), literature("ePlace15 section 6.1, p. A:21"), experimental, semantic;
        /// The share of the movable cells dropped at each end of the area order before the mean that gives the filler size.
        filler_trim: f64 = 0.1, range(0.0, 0.5), literature("ePlace15 section 3.2, p. A:8"), experimental, semantic;
        /// The standard deviation of the noise of the centre start, as a share of the region width and height.
        init_noise: f64 = 0.001, range(0.0, 1.0), literature("DP19 section 3, p. 3"), experimental, semantic;
        /// The most iterations.
        max_iters: i64 = 3000, range(0, 1_000_000), literature("ePlace15 Algorithm 3, p. A:24"), experimental, semantic;
        /// The density overflow at which global placement stops.
        overflow_stop: f64 = 0.1, range(0.0, 1.0), literature("ePlace15 section 7, p. A:25"), experimental, semantic;
        /// The factor epsilon of the steplength backtracking test.
        backtrack_eps: f64 = 0.95, range(0.0, 1.0), literature("ePlaceMS15 section V-D, p. 8"), experimental, semantic;
        /// The most steplength backtracks per iteration.
        max_backtracks: i64 = 10, range(0, 1000), proposed, experimental, semantic;
        /// The least multiplier of the penalty factor per iteration.
        mu_min: f64 = 0.95, range(0.0, 1.0), literature("DP21 Eq. 18, section III-C"), experimental, semantic;
        /// The greatest multiplier of the penalty factor per iteration.
        mu_max: f64 = 1.05, range(1.0, 10.0), literature("DP21 Eq. 18, section III-C"), experimental, semantic;
        /// The decay per iteration of the greatest multiplier when the HPWL falls.
        mu_decay: f64 = 0.9999, range(0.0, 1.0), literature("DP21 section III-C"), experimental, semantic;
        /// The floor of that decay.
        mu_floor: f64 = 0.98, range(0.0, 1.0), literature("DP21 section III-C"), experimental, semantic;
        /// The reference HPWL change per iteration, in DBU of the design.
        hpwl_ref_dbu: f64 = 3.5e5, range(1.0, 1.0e12), literature("ePlace15 section 6.1, p. A:22, in ISPD 2005 benchmark units"), experimental, semantic;
        /// The factor of the first reference point that gives the first steplength.
        z_step: f64 = 10.0, range(0.001, 1.0e9), proposed, experimental, semantic;
    }
}

impl PlaceGlobalKnobs {
    /// The engine knobs. A count that does not fit `usize` becomes `usize::MAX`, a negative one
    /// 0; the registry ranges keep them in range.
    #[must_use]
    pub fn global_knobs(&self) -> GlobalKnobs {
        let count = |v: i64| usize::try_from(v).unwrap_or(if v < 0 { 0 } else { usize::MAX });
        GlobalKnobs {
            target_density: self.target_density,
            bins_max: count(self.bins_max),
            filler_trim: self.filler_trim,
            init_noise: self.init_noise,
            max_iters: count(self.max_iters),
            overflow_stop: self.overflow_stop,
            backtrack_eps: self.backtrack_eps,
            max_backtracks: count(self.max_backtracks),
            mu_min: self.mu_min,
            mu_max: self.mu_max,
            mu_decay: self.mu_decay,
            mu_floor: self.mu_floor,
            hpwl_ref_dbu: self.hpwl_ref_dbu,
            z_step: self.z_step,
        }
    }
}

/// Knobs of macro legalisation (namespace `place.mlg`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MlgKnobs;

/// The most cells `place.dp.ism_size` allows: the assignment matrix has its square entries.
pub const ISM_SIZE_MAX: i64 = 1024;

sc_api::knobs! {
    /// Knobs of `place.detailed` (namespace `place.dp`). The paper (Pan, Viswanathan, Chu,
    /// ICCAD 2005) prints the window size of local re-ordering and no other default: it
    /// repeats the passes "until no significant improvement" (Fig. 1, p. 2). The other
    /// defaults are `proposed` until measured on the benchmark designs.
    pub struct DpKnobs in "place.dp" {
        /// The most passes. A pass proposes moves in parallel against the placement at its
        /// start and commits those that do not conflict; 0 changes nothing.
        rounds: i64 = 10, range(0, 1000), proposed, experimental, semantic;
        /// The run stops after a pass whose committed gain is below this fraction of the
        /// wirelength at the start of the pass.
        min_gain: f64 = 0.001, range(0.0, 1.0), proposed, experimental, semantic;
        /// The most candidates (cells, spaces and the cell's own slot) that global swap
        /// evaluates for one cell in one pass. The paper takes the first candidate with a
        /// positive benefit (page 4); here the best of these wins.
        candidates: i64 = 16, range(1, 4096), proposed, experimental, semantic;
        /// Nets with more pins than this are left out of the optimal region, of the gain and
        /// of the conflicts between moves, so one clock net does not serialise a pass. The
        /// reported gain is exact for the other nets.
        net_degree_max: i64 = 1000, range(2, 1_000_000_000), proposed, experimental, semantic;
        /// Whether a pass runs global swap.
        swap: bool = true, any, proposed, experimental, semantic;
        /// Whether a pass runs local re-ordering.
        reorder: bool = true, any, proposed, experimental, semantic;
        /// The number of consecutive cells of a segment that local re-ordering permutes: the
        /// paper sets 3 (page 4, section III-C) and finds 2 too constrained and 4 four times
        /// slower with little more gain.
        window: i64 = 3, range(2, 4), literature("Pan, Viswanathan, Chu, ICCAD 2005, section III-C, page 4"), experimental, semantic;
        /// Whether a pass runs independent-set matching (cells of one width with no net in
        /// common are matched to each other's places by a linear assignment).
        ism: bool = true, any, proposed, experimental, semantic;
        /// The most cells in one independent set. ABCDPlace (Lin et al., TCAD 2020, page 3)
        /// limits the set "usually" to around 100; NTUplace3 (Chen et al., TCAD 2008, page
        /// 1235) finds the matching fast below 100 cells.
        ism_size: i64 = 100, range(2, 1024), proposed, experimental, semantic;
        /// The side of the window that gathers the cells of a set, in row heights. A set
        /// takes cells of the seed's window and the eight next to it.
        ism_window: i64 = 8, range(1, 1000), proposed, experimental, semantic;
    }
}

impl DpKnobs {
    /// Checks the ranges, which the registry checks for a value set through it.
    ///
    /// # Errors
    /// `PLC0703` naming the first knob out of range.
    pub fn check(&self) -> Result<(), Diagnostic> {
        let bad = |name: &str, v: String| {
            Err(Diagnostic::new(
                BAD_DP_KNOB,
                format!("knob `place.dp.{name}` is {v}, which is out of range"),
            ))
        };
        if !(0..=1000).contains(&self.rounds) {
            return bad("rounds", self.rounds.to_string());
        }
        if !(0.0..=1.0).contains(&self.min_gain) {
            return bad("min_gain", self.min_gain.to_string());
        }
        if !(1..=4096).contains(&self.candidates) {
            return bad("candidates", self.candidates.to_string());
        }
        if !(2..=1_000_000_000).contains(&self.net_degree_max) {
            return bad("net_degree_max", self.net_degree_max.to_string());
        }
        if !(2..=4).contains(&self.window) {
            return bad("window", self.window.to_string());
        }
        if !(2..=ISM_SIZE_MAX).contains(&self.ism_size) {
            return bad("ism_size", self.ism_size.to_string());
        }
        if !(1..=1000).contains(&self.ism_window) {
            return bad("ism_window", self.ism_window.to_string());
        }
        Ok(())
    }
}

/// Knobs of timing-driven net weights (namespace `place.timing`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimingKnobs;

/// Knobs of `place.legalize` (namespace `place.lg`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LgKnobs;

#[cfg(test)]
mod tests {
    use sc_api::knob::{KnobValues, Knobs};

    use super::*;

    #[test]
    fn registry_defaults_match() {
        let mut v = KnobValues::new();
        for d in PlaceGlobalKnobs::defs() {
            v.insert(d.name, d.default);
        }
        let k = PlaceGlobalKnobs::from_values(&v).unwrap();
        assert_eq!(k.global_knobs(), GlobalKnobs::default());
        assert_eq!(
            PlaceGlobalKnobs::default().global_knobs(),
            GlobalKnobs::default()
        );
    }

    #[test]
    fn solver_knobs_out_of_range_are_plc0406() {
        let d = GlobalKnobs::default();
        assert!(d.check_solver().is_ok());
        let bad = [
            (
                GlobalKnobs {
                    init_noise: -0.1,
                    ..d
                },
                "init_noise -0.1 ",
            ),
            (
                GlobalKnobs {
                    overflow_stop: f64::NAN,
                    ..d
                },
                "overflow_stop NaN ",
            ),
            (
                GlobalKnobs {
                    backtrack_eps: 0.0,
                    ..d
                },
                "backtrack_eps 0 ",
            ),
            (GlobalKnobs { mu_min: 1.5, ..d }, "mu_min 1.5 "),
            (GlobalKnobs { mu_max: 0.9, ..d }, "mu_max 0.9 "),
            (GlobalKnobs { mu_decay: 0.0, ..d }, "mu_decay 0 "),
            (GlobalKnobs { mu_floor: 2.0, ..d }, "mu_floor 2 "),
            (
                GlobalKnobs {
                    hpwl_ref_dbu: 0.0,
                    ..d
                },
                "hpwl_ref_dbu 0 ",
            ),
            (GlobalKnobs { z_step: -1.0, ..d }, "z_step -1 "),
        ];
        for (k, want) in bad {
            let e = k.check_solver().unwrap_err();
            assert_eq!(e.code(), BAD_SOLVER_KNOB);
            assert!(e.message.starts_with(want), "{}", e.message);
        }
    }
}
