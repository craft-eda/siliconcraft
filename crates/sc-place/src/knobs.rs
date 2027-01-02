//! The knob namespaces of placement: `place.global`, `place.mlg`, `place.dp` and `place.timing`.
//! [`PlaceGlobalKnobs`] and [`PlaceMlgKnobs`] declare the first two to the registry;
//! [`PlaceGlobalKnobs::global_knobs`] and [`PlaceMlgKnobs::mlg_knobs`] convert them to
//! [`GlobalKnobs`] and [`MlgKnobs`], which the engine reads and checks. [`DpKnobs`]
//! declares the third and checks its ranges, and [`PlaceTimingKnobs`] declares the fourth.

use craft_api::diag::Diagnostic;

use crate::codes::{
    BAD_DENSITY_KNOB, BAD_DP_KNOB, BAD_MIXED_KNOB, BAD_ROUTABILITY_KNOB, BAD_SOLVER_KNOB,
};
use crate::gp::spectral::BINS_MAX;

/// Knobs of `place.global` (namespace `place.global`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalKnobs {
    /// The target density `rho_t`, above 0 and at most 1 (ePlace15 section 3.2, Eqs. 4 and 13).
    /// Default 1: ePlace15 section 7.1, p. A:25, sets the density upper bound "as 100% for every
    /// benchmark" of the ISPD 2005 suite, which has no specific density constraint.
    pub target_density: f64,
    /// Whether the solver takes the target density from the default rule of the model
    /// ([`crate::gp::filler::default_density`]) and ignores `target_density`. Set by
    /// [`PlaceGlobalKnobs::global_knobs`] for a `place.global.target_density` of 0.
    pub density_auto: bool,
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
    /// The factor of the smoothing parameter of the wirelength, `gamma = gamma_scale w_b 10^(k tau + b)`
    /// (ePlace15 Eq. 38 has 8), above 0. See the design page `global-placement`.
    pub gamma_scale: f64,
    /// The factor on the first penalty factor (ePlace15 Eq. 35 has 1), above 0.
    pub lambda0_scale: f64,
    /// The most iterations. Default 3000, `k_max` of ePlace15 Algorithm 3, p. A:24.
    pub max_iters: usize,
    /// Whether the run sends its rows (`place.global.iter`) and its stop. Default off: only
    /// the `place.global` command turns it on, so that a trial placement inside another step
    /// leaves the result line of that step alone.
    pub rows: bool,
    /// The overflow `tau` at which global placement stops, from 0 to 1. Default 0.1: ePlace15
    /// section 7, p. A:25, sets `tau_min = 10%` for all benchmarks.
    pub overflow_stop: f64,
    /// The side of a block of the overflow `tau` at the target density, in row heights, from 1
    /// up (see [`crate::gp::density`]). Default 10: ePlace15 section 6.1, p. A:22, stops on the
    /// overflow of its Eq. 41, whose bins are ten placement row heights square (p. A:28).
    pub overflow_bin_rows: usize,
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
    /// The reference HPWL change per iteration, `Delta HPWL_ref`, in microns; the solver
    /// multiplies it by the DBU per micron of the model. Default 3.5e5: ePlace15 section 6.1,
    /// p. A:22, and DP21 Eq. 18, section III-C, give it in the length unit of the ISPD 2005
    /// benchmarks, which `io.read_bookshelf` loads as one micron (one DBU per micron), so the
    /// reference there is 3.5e5 DBU; on a library with 1000 DBU per micron it is 3.5e8 DBU
    /// (design page `global-placement`).
    pub hpwl_ref_um: f64,
    /// The factor of the first reference point `z = v_0 - z_step g(v_0)` that gives the first
    /// steplength (NES83 Eq. 3 leaves `z` arbitrary). Default 10, proposed: `OpenROAD` `gpl` uses
    /// 100; on adaptec1, 10 gave the lowest HPWL of 10, 100 and 1000 (design page
    /// `global-placement`).
    pub z_step: f64,
    /// The overflow at which the second global placement of the standard cells (cGP) stops,
    /// from 0 to 1. Default 0.07: ePlaceMS15 section III, p. 3, ends cGP at `tau <= 7%`.
    pub cgp_overflow_stop: f64,
    /// The factor on the penalty factor per buffering iteration at the start of cGP, from 1
    /// up. Default 1.1: ePlaceMS15 section VIII, p. 11 (`lambda` "multiplied by up to 1.1",
    /// the bound of the ePlace schedule, not the 1.05 of DP21).
    pub lambda_boost: f64,
    /// The mGP iteration count over this is the number of buffering iterations of cGP, from 1
    /// up. Default 10: ePlaceMS15 section VIII, p. 11 ("the number of mGP iterations divided
    /// by ten").
    pub buffer_div: usize,
    /// The filler-only iterations between macro legalisation and cGP. Default 20: ePlaceMS15
    /// section VIII, p. 10.
    pub filler_iters: usize,
    /// The work budget of the solver iterations, in the units of
    /// [`crate::gp::nesterov::work_per_iter`]; 0 is none. A run that has used it stops at the
    /// last whole iteration with the note `PLC0408` when the overflow is above its stop. Not a
    /// knob of `place.global`: the trial placement sets it from `synth.wire.work_per_cell` and
    /// its cell count.
    pub work_budget: u64,
    /// The units per cell that `work_budget` was made from; 0 when it was not. Only the message
    /// of `PLC0408` reads it.
    pub work_per_cell: u64,
    /// Whether mixed-size global placement runs a constructive macro legaliser when simulated
    /// annealing ends with remaining macro overlap (`O_m > 0`). Default false (`place.global`
    /// keeps `PLC0502`); set by the trial placement so buffering receives legal macro locations.
    pub macro_legalize_fallback: bool,
    /// The knobs of routability-driven placement (namespace `place.routability`).
    pub routability: RoutabilityKnobs,
    /// The knobs of macro legalisation (namespace `place.mlg`).
    pub mlg: MlgKnobs,
}

impl GlobalKnobs {
    /// Whether the run takes the pin density area adjustment ([`crate::gp::pin_density`]): the
    /// routability passes are enabled and the stop is below the check overflow. It holds whether
    /// or not a pass then runs (a run that finds RC at the target keeps the adjusted sizes).
    #[must_use]
    pub fn pin_density(&self) -> bool {
        self.routability.rounds_for(self.overflow_stop)
    }

    /// The knobs of an incremental start ([`crate::gp::Init::Incremental`]): the fillers fill the
    /// whole whitespace (target density 1), and the cells keep their sizes (no routability pass
    /// and no pin density area adjustment). Every other knob stays.
    #[must_use]
    pub fn incremental(&self) -> Self {
        let mut k = *self;
        k.target_density = 1.0;
        k.density_auto = false;
        k.routability.enabled = false;
        k
    }
}

impl Default for GlobalKnobs {
    fn default() -> Self {
        Self {
            target_density: 1.0,
            density_auto: false,
            bins_max: 1024,
            filler_trim: 0.1,
            init_noise: 0.001,
            gamma_scale: 8.0,
            lambda0_scale: 1.0,
            max_iters: 3000,
            rows: false,
            overflow_stop: 0.1,
            overflow_bin_rows: 10,
            backtrack_eps: 0.95,
            max_backtracks: 10,
            mu_min: 0.95,
            mu_max: 1.05,
            mu_decay: 0.9999,
            mu_floor: 0.98,
            hpwl_ref_um: 3.5e5,
            z_step: 10.0,
            cgp_overflow_stop: 0.07,
            lambda_boost: 1.1,
            buffer_div: 10,
            filler_iters: 20,
            work_budget: 0,
            work_per_cell: 0,
            macro_legalize_fallback: false,
            routability: RoutabilityKnobs::default(),
            mlg: MlgKnobs::default(),
        }
    }
}

impl GlobalKnobs {
    /// Checks the ranges of the knobs of mixed-size placement: the cGP knobs here and the
    /// [`MlgKnobs`].
    ///
    /// # Errors
    ///
    /// `PLC0501` naming the first knob out of range (NaN included): `cgp_overflow_stop` outside
    /// `[0, 1]`, `lambda_boost` below 1 or not finite, `buffer_div` 0, and the ranges of
    /// [`MlgKnobs::check`].
    pub fn check_mixed(&self) -> Result<(), Diagnostic> {
        let bad = |name: &str, v: String, range: &str| {
            Err(Diagnostic::new(
                BAD_MIXED_KNOB,
                format!("{name} {v} is not {range}"),
            ))
        };
        if !(0.0..=1.0).contains(&self.cgp_overflow_stop) {
            return bad(
                "cgp_overflow_stop",
                self.cgp_overflow_stop.to_string(),
                "from 0 to 1",
            );
        }
        if !(self.lambda_boost >= 1.0 && self.lambda_boost.is_finite()) {
            return bad(
                "lambda_boost",
                self.lambda_boost.to_string(),
                "at least 1 and finite",
            );
        }
        if self.buffer_div == 0 {
            return bad("buffer_div", "0".to_owned(), "at least 1");
        }
        self.mlg.check()
    }

    /// Checks the ranges of the density knobs.
    ///
    /// # Errors
    ///
    /// `PLC0312` for a target density outside `(0, 1]`, a filler trim outside `[0, 0.5)` (NaN
    /// included), a bin cap that is not a power of two in `2..=4096` or an `overflow_bin_rows` of 0.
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
        if self.overflow_bin_rows == 0 {
            return Err(Diagnostic::new(
                BAD_DENSITY_KNOB,
                "overflow_bin_rows 0 is not at least 1".to_owned(),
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
    /// outside `(0, 1]`; `mu_max` below 1 or not finite; `hpwl_ref_um` or `z_step` not above 0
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
                "hpwl_ref_um",
                self.hpwl_ref_um,
                self.hpwl_ref_um > 0.0 && self.hpwl_ref_um.is_finite(),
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

craft_api::knobs! {
    /// The knobs of global placement, as the registry declares them.
    /// [`PlaceGlobalKnobs::global_knobs`] converts them to [`GlobalKnobs`], whose fields name
    /// the sources of the defaults.
    pub struct PlaceGlobalKnobs in "place.global" {
        /// The target density, above 0 and at most 1; 0 takes the default rule: 0.60, the
        /// `PLACE_DENSITY` of the sky130 HD and ASAP7 platforms of the open reference flow,
        /// raised to the uniform density of the design plus 0.01 when the cells would not fit
        /// (`place_density_with_lb_addon` of the same flow), at most 1. The note `PLC0418` gives
        /// the value taken.
        target_density: f64 = 0.0, range(0.0, 1.0), literature("OpenROAD-flow-scripts, platforms sky130hd and asap7, config.mk, PLACE_DENSITY 0.60; scripts/util.tcl, place_density_with_lb_addon"), experimental, semantic;
        /// The largest bin count per side, a power of two from 2 to 4096.
        bins_max: i64 = 1024, range(2, 4096), literature("ePlace15 section 6.1, p. A:21"), experimental, semantic;
        /// The share of the movable cells dropped at each end of the area order before the mean that gives the filler size.
        filler_trim: f64 = 0.1, range(0.0, 0.5), literature("ePlace15 section 3.2, p. A:8"), experimental, semantic;
        /// The standard deviation of the noise of the centre start, as a share of the region width and height.
        init_noise: f64 = 0.001, range(0.0, 1.0), literature("DP19 section 3, p. 3"), experimental, semantic;
        /// The factor of the wirelength smoothing parameter, 8 in ePlace15 Eq. 38.
        gamma_scale: f64 = 8.0, range(0.01, 1000.0), literature("ePlace15 Eq. 38, p. A:23"), experimental, semantic;
        /// The factor on the first penalty factor, 1 in ePlace15 Eq. 35.
        lambda0_scale: f64 = 1.0, range(1.0e-9, 1.0e9), literature("ePlace15 Eq. 35, p. A:21"), experimental, semantic;
        /// The most iterations.
        max_iters: i64 = 3000, range(0, 1_000_000), literature("ePlace15 Algorithm 3, p. A:24"), experimental, semantic;
        /// The density overflow at which global placement stops.
        overflow_stop: f64 = 0.1, range(0.0, 1.0), literature("ePlace15 section 7, p. A:25"), experimental, semantic;
        /// The side of a block of the density overflow at the target density, in row heights.
        overflow_bin_rows: i64 = 10, range(1, 1_000_000), literature("ePlace15 section 6.1, p. A:22, and Eq. 41, p. A:28"), experimental, semantic;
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
        /// The reference HPWL change per iteration, in microns (times the DBU per micron of the design).
        hpwl_ref_um: f64 = 3.5e5, range(1.0, 1.0e12), literature("ePlace15 section 6.1, p. A:22, the ISPD 2005 unit read as one micron (our reading)"), experimental, semantic;
        /// The factor of the first reference point that gives the first steplength.
        z_step: f64 = 10.0, range(0.001, 1.0e9), proposed, experimental, semantic;
        /// The density overflow at which the second global placement of the standard cells stops (mixed size).
        cgp_overflow_stop: f64 = 0.07, range(0.0, 1.0), literature("ePlaceMS15 section III, p. 3"), experimental, semantic;
        /// The factor on the penalty factor per buffering iteration at the start of the second global placement (mixed size).
        lambda_boost: f64 = 1.1, range(1.0, 10.0), literature("ePlaceMS15 section VIII, p. 11"), experimental, semantic;
        /// The first global placement's iteration count over this is the number of buffering iterations (mixed size).
        buffer_div: i64 = 10, range(1, 1_000_000), literature("ePlaceMS15 section VIII, p. 11"), experimental, semantic;
        /// The filler-only iterations between macro legalisation and the second global placement (mixed size).
        filler_iters: i64 = 20, range(0, 1_000_000), literature("ePlaceMS15 section VIII, p. 10"), experimental, semantic;
    }
}

impl PlaceGlobalKnobs {
    /// The engine knobs. A count that does not fit `usize` becomes `usize::MAX`, a negative one
    /// 0; the registry ranges keep them in range.
    #[must_use]
    pub fn global_knobs(&self) -> GlobalKnobs {
        let count = |v: i64| usize::try_from(v).unwrap_or(if v < 0 { 0 } else { usize::MAX });
        GlobalKnobs {
            target_density: if self.target_density == 0.0 {
                1.0
            } else {
                self.target_density
            },
            density_auto: self.target_density == 0.0,
            bins_max: count(self.bins_max),
            filler_trim: self.filler_trim,
            init_noise: self.init_noise,
            gamma_scale: self.gamma_scale,
            lambda0_scale: self.lambda0_scale,
            max_iters: count(self.max_iters),
            rows: false,
            overflow_stop: self.overflow_stop,
            overflow_bin_rows: count(self.overflow_bin_rows),
            backtrack_eps: self.backtrack_eps,
            max_backtracks: count(self.max_backtracks),
            mu_min: self.mu_min,
            mu_max: self.mu_max,
            mu_decay: self.mu_decay,
            mu_floor: self.mu_floor,
            hpwl_ref_um: self.hpwl_ref_um,
            z_step: self.z_step,
            cgp_overflow_stop: self.cgp_overflow_stop,
            lambda_boost: self.lambda_boost,
            buffer_div: count(self.buffer_div),
            filler_iters: count(self.filler_iters),
            work_budget: 0,
            work_per_cell: 0,
            macro_legalize_fallback: false,
            routability: RoutabilityKnobs::default(),
            mlg: MlgKnobs::default(),
        }
    }
}

/// Knobs of routability-driven placement (namespace `place.routability`): cell inflation
/// rounds inside global placement, `RePlAce` (TCAD 2019, sections V-C and V-D, pp. 8 and 9).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoutabilityKnobs {
    /// Whether `place.global` inflates cells in congested tiles. Default off.
    pub enabled: bool,
    /// The density overflow at which the congestion is measured and the cells are inflated.
    /// Default 0.3, `gpl` `-routability_check_overflow` (`RePlAce` p. 8 starts at 0.2).
    pub check_overflow: f64,
    /// The congestion measure RC below which no cell is inflated and the passes end. Default
    /// 1.01, `gpl` `-routability_target_rc_metric` (`RePlAce` p. 9 stops at the same value).
    pub target_rc: f64,
    /// The weight of the last step in the momentum of the inflation ratio, from 0 to 1.
    /// Default 0.4, Differentiable Net-Moving and Local Congestion Mitigation, section III-B.
    pub momentum: f64,
    /// The smallest area ratio of a cell, from 0.01 to 1. Default 0.9, the same paper.
    pub ratio_min: f64,
    /// The largest area ratio of a cell, at least 1. Default 3, ours: measured against 2 (the paper)
    /// and 2.5 (`RePlAce`, Eq. 12) on the design page; `gpl` also has 3 per pass.
    pub ratio_max: f64,
    /// The most area one pass adds, net of the area it frees, as a share of the core area,
    /// above 0 and at most 1. Default 0.01, CRISP (ICCAD 2009, p. 4).
    pub pass_area: f64,
    /// The most area all passes add together, as a share of the movable area before the first
    /// pass at the sizes of the pin density adjustment, above 0 and at most 1. Default 0.3, `gpl` `-routability_max_inflation_total`.
    pub budget: f64,
    /// The most the target density may rise to (after the fillers are used up it takes the
    /// inflated area), above 0 and at most 1. Default 0.99, `gpl` `-routability_max_density`.
    pub max_density: f64,
    /// The most passes. Default 50, `gpl`.
    pub max_rounds: usize,
    /// The passes without a relative gain of `stall_gain` in RC after which the
    /// passes stop, at least 1. Default 3, `gpl`.
    pub stall_rounds: usize,
    /// The relative gain of RC that counts as a gain, from 0 to 1. Default 0.005, the value of
    /// `gpl`.
    pub stall_gain: f64,
}

impl Default for RoutabilityKnobs {
    fn default() -> Self {
        Self {
            enabled: false,
            check_overflow: 0.3,
            target_rc: 1.01,
            momentum: 0.4,
            ratio_min: 0.9,
            ratio_max: 3.0,
            pass_area: 0.01,
            budget: 0.3,
            max_density: 0.99,
            max_rounds: 50,
            stall_rounds: 3,
            stall_gain: 0.005,
        }
    }
}

impl RoutabilityKnobs {
    /// Whether `place.global` runs inflation rounds with these knobs and the solver stop
    /// `overflow_stop`: enabled, and the stop is below the check overflow. A run that stops
    /// earlier (the first global placement of a flow, stopped at 0.5) never reaches the check.
    #[must_use]
    pub fn rounds_for(&self, overflow_stop: f64) -> bool {
        self.enabled && overflow_stop < self.check_overflow
    }

    /// [`Self::check`] when the knob is on, whether or not rounds run; nothing when it is off.
    ///
    /// # Errors
    ///
    /// As [`Self::check`].
    pub fn check_if_enabled(&self) -> Result<(), Diagnostic> {
        if self.enabled { self.check() } else { Ok(()) }
    }

    /// Checks the ranges.
    ///
    /// # Errors
    ///
    /// `PLC0409` naming the first knob out of range (NaN included).
    pub fn check(&self) -> Result<(), Diagnostic> {
        let pos = |v: f64| v > 0.0 && v.is_finite();
        let checks: [(&str, f64, bool, &str); 9] = [
            (
                "check_overflow",
                self.check_overflow,
                (0.0..=1.0).contains(&self.check_overflow),
                "from 0 to 1",
            ),
            (
                "target_rc",
                self.target_rc,
                pos(self.target_rc),
                "above 0 and finite",
            ),
            (
                "momentum",
                self.momentum,
                (0.0..=1.0).contains(&self.momentum),
                "from 0 to 1",
            ),
            (
                "ratio_min",
                self.ratio_min,
                (0.01..=1.0).contains(&self.ratio_min),
                "from 0.01 to 1",
            ),
            (
                "ratio_max",
                self.ratio_max,
                self.ratio_max >= 1.0 && self.ratio_max.is_finite(),
                "at least 1 and finite",
            ),
            (
                "pass_area",
                self.pass_area,
                self.pass_area > 0.0 && self.pass_area <= 1.0,
                "above 0 and at most 1",
            ),
            (
                "budget",
                self.budget,
                self.budget > 0.0 && self.budget <= 1.0,
                "above 0 and at most 1",
            ),
            (
                "max_density",
                self.max_density,
                self.max_density > 0.0 && self.max_density <= 1.0,
                "above 0 and at most 1",
            ),
            (
                "stall_gain",
                self.stall_gain,
                (0.0..=1.0).contains(&self.stall_gain),
                "from 0 to 1",
            ),
        ];
        if let Some((name, v, _, range)) = checks.iter().find(|c| !c.2) {
            return Err(Diagnostic::new(
                BAD_ROUTABILITY_KNOB,
                format!("{name} {v} is not {range}"),
            ));
        }
        if self.stall_rounds == 0 {
            return Err(Diagnostic::new(
                BAD_ROUTABILITY_KNOB,
                "stall_rounds 0 is not at least 1".to_owned(),
            ));
        }
        Ok(())
    }
}

craft_api::knobs! {
    /// The knobs of routability-driven placement, as the registry declares them.
    /// [`PlaceRoutabilityKnobs::routability_knobs`] converts them to [`RoutabilityKnobs`],
    /// whose fields name the sources of the defaults.
    pub struct PlaceRoutabilityKnobs in "place.routability" {
        /// Whether `place.global` inflates the cells of congested tiles and places again. On by
        /// default, for a step that gives the congestion grid (`tile_um`, `min_layer`,
        /// `max_layer`) on a design with a library and no movable macro; another run goes
        /// without them, with the note `PLC0419`, unless the knob is given (then it is an error).
        enabled: bool = true, any, literature("OpenROAD-flow-scripts scripts/variables.yaml, GPL_ROUTABILITY_DRIVEN, default 1; RePlAce TCAD 2019, section V"), experimental, semantic;
        /// The density overflow at which the congestion is measured and the cells are inflated.
        check_overflow: f64 = 0.3, range(0.0, 1.0), literature("OpenROAD gpl, option -routability_check_overflow; RePlAce TCAD 2019 p. 8 uses 0.2"), experimental, semantic;
        /// The congestion measure RC at or below which no cell is inflated.
        target_rc: f64 = 1.01, range(0.0, 1.0e6), literature("OpenROAD gpl, option -routability_target_rc_metric; RePlAce TCAD 2019 p. 9"), experimental, semantic;
        /// The weight of the last step in the momentum of the inflation ratio.
        momentum: f64 = 0.4, range(0.0, 1.0), literature("Differentiable Net-Moving and Local Congestion Mitigation, section III-B, Eq. 11: alpha 0.4"), experimental, semantic;
        /// The smallest area ratio of a cell.
        ratio_min: f64 = 0.9, range(0.01, 1.0), literature("Differentiable Net-Moving and Local Congestion Mitigation, section III-B: r_min 0.9"), experimental, semantic;
        /// The largest area ratio of a cell.
        ratio_max: f64 = 3.0, range(1.0, 1.0e6), proposed, experimental, semantic;
        /// The most area one pass adds, net of the area it frees, as a share of the core area.
        pass_area: f64 = 0.01, range(0.0, 1.0), literature("CRISP, ICCAD 2009, p. 4: inflation of at most 1 percent of the core area per iteration"), experimental, semantic;
        /// The most area all passes add, as a share of the movable area before the first pass, measured on the sizes of the pin density adjustment.
        budget: f64 = 0.3, range(0.0, 1.0), literature("OpenROAD gpl, option -routability_max_inflation_total"), experimental, semantic;
        /// The most the target density may rise to.
        max_density: f64 = 0.99, range(0.0, 1.0), literature("OpenROAD gpl, option -routability_max_density"), experimental, semantic;
        /// The most inflation passes.
        max_rounds: i64 = 50, range(0, 1000), literature("OpenROAD gpl, routability pass limit"), experimental, semantic;
        /// The rounds without a relative gain of stall_gain in RC after which the rounds stop.
        stall_rounds: i64 = 3, range(1, 1000), literature("OpenROAD gpl, routability stop rule"), experimental, semantic;
        /// The relative gain of RC that resets the stall count.
        stall_gain: f64 = 0.005, range(0.0, 1.0), literature("OpenROAD gpl, routability stop rule"), experimental, semantic;
    }
}

impl PlaceRoutabilityKnobs {
    /// The engine knobs. A count that does not fit `usize` becomes `usize::MAX`, a negative one
    /// 0; the registry ranges keep them in range.
    #[must_use]
    pub fn routability_knobs(&self) -> RoutabilityKnobs {
        let count = |v: i64| usize::try_from(v).unwrap_or(if v < 0 { 0 } else { usize::MAX });
        RoutabilityKnobs {
            enabled: self.enabled,
            check_overflow: self.check_overflow,
            target_rc: self.target_rc,
            momentum: self.momentum,
            ratio_min: self.ratio_min,
            ratio_max: self.ratio_max,
            pass_area: self.pass_area,
            budget: self.budget,
            max_density: self.max_density,
            max_rounds: count(self.max_rounds),
            stall_rounds: count(self.stall_rounds),
            stall_gain: self.stall_gain,
        }
    }
}

/// Knobs of macro legalisation (namespace `place.mlg`), ePlaceMS15 section VII, p. 10.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MlgKnobs {
    /// The most mLG iterations (the outer loop, index `j`), at least 1. Default 10, proposed:
    /// ePlaceMS15 prints no limit; measured on ISPD 2005 bigblue3 (design page
    /// `global-placement`).
    pub outer_iters: usize,
    /// The annealing moves of one mLG iteration per macro: `k_max = sa_iters m` for `m`
    /// macros, at least 1. Default 100, proposed: ePlaceMS15 prints no `k_max`; measured on
    /// ISPD 2005 bigblue3 (design page `global-placement`).
    pub sa_iters: usize,
    /// The factor `beta` on `mu_O`, the radius and the temperature per mLG iteration, from 1
    /// up. Default 1.5: ePlaceMS15 section VII, p. 10.
    pub beta: f64,
    /// The radius of a move as a share of the side of a macro's sub-region (the core cut into
    /// `m` equal parts), above 0. Default 0.05: ePlaceMS15 section VII, p. 10
    /// (`r_j,0 = R_x / sqrt(m) 0.05 beta^j`).
    pub radius: f64,
    /// The cost increase, as a share of the cost, accepted with probability 1/2 at the first
    /// move of mLG iteration 0, above 0. Default 0.03: ePlaceMS15 section VII, p. 10.
    pub dfmax_start: f64,
    /// The same at the last move, above 0. Default 0.0001: ePlaceMS15 section VII, p. 10.
    pub dfmax_end: f64,
}

impl Default for MlgKnobs {
    fn default() -> Self {
        Self {
            outer_iters: 10,
            sa_iters: 100,
            beta: 1.5,
            radius: 0.05,
            dfmax_start: 0.03,
            dfmax_end: 0.0001,
        }
    }
}

impl MlgKnobs {
    /// Checks the ranges.
    ///
    /// # Errors
    ///
    /// `PLC0501` naming the first knob out of range (NaN included): `outer_iters` or
    /// `sa_iters` 0, `beta` below 1 or not finite, `radius`, `dfmax_start` or `dfmax_end` not
    /// above 0 or not finite.
    pub fn check(&self) -> Result<(), Diagnostic> {
        let pos = |v: f64| v > 0.0 && v.is_finite();
        let checks: [(&str, String, bool, &str); 6] = [
            (
                "outer_iters",
                self.outer_iters.to_string(),
                self.outer_iters >= 1,
                "at least 1",
            ),
            (
                "sa_iters",
                self.sa_iters.to_string(),
                self.sa_iters >= 1,
                "at least 1",
            ),
            (
                "beta",
                self.beta.to_string(),
                self.beta >= 1.0 && self.beta.is_finite(),
                "at least 1 and finite",
            ),
            (
                "radius",
                self.radius.to_string(),
                pos(self.radius),
                "above 0 and finite",
            ),
            (
                "dfmax_start",
                self.dfmax_start.to_string(),
                pos(self.dfmax_start),
                "above 0 and finite",
            ),
            (
                "dfmax_end",
                self.dfmax_end.to_string(),
                pos(self.dfmax_end),
                "above 0 and finite",
            ),
        ];
        match checks.iter().find(|c| !c.2) {
            Some((name, v, _, range)) => Err(Diagnostic::new(
                BAD_MIXED_KNOB,
                format!("{name} {v} is not {range}"),
            )),
            None => Ok(()),
        }
    }
}

craft_api::knobs! {
    /// The knobs of macro legalisation, as the registry declares them.
    /// [`PlaceMlgKnobs::mlg_knobs`] converts them to [`MlgKnobs`], whose fields name the
    /// sources of the defaults.
    pub struct PlaceMlgKnobs in "place.mlg" {
        /// The most macro legalisation iterations.
        outer_iters: i64 = 10, range(1, 1_000_000), proposed, experimental, semantic;
        /// The annealing moves of one macro legalisation iteration, per macro.
        sa_iters: i64 = 100, range(1, 1_000_000), proposed, experimental, semantic;
        /// The factor on the overlap penalty, the move radius and the temperature per iteration.
        beta: f64 = 1.5, range(1.0, 10.0), literature("ePlaceMS15 section VII, p. 10"), experimental, semantic;
        /// The move radius as a share of the side of a macro's share of the core.
        radius: f64 = 0.05, range(1.0e-6, 100.0), literature("ePlaceMS15 section VII, p. 10"), experimental, semantic;
        /// The cost increase, as a share of the cost, accepted with probability 1/2 at the first move.
        dfmax_start: f64 = 0.03, range(1.0e-9, 10.0), literature("ePlaceMS15 section VII, p. 10"), experimental, semantic;
        /// The same at the last move of an iteration.
        dfmax_end: f64 = 0.0001, range(1.0e-9, 10.0), literature("ePlaceMS15 section VII, p. 10"), experimental, semantic;
    }
}

impl PlaceMlgKnobs {
    /// The engine knobs. A count that does not fit `usize` becomes `usize::MAX`, a negative one
    /// 0; the registry ranges keep them in range.
    #[must_use]
    pub fn mlg_knobs(&self) -> MlgKnobs {
        let count = |v: i64| usize::try_from(v).unwrap_or(if v < 0 { 0 } else { usize::MAX });
        MlgKnobs {
            outer_iters: count(self.outer_iters),
            sa_iters: count(self.sa_iters),
            beta: self.beta,
            radius: self.radius,
            dfmax_start: self.dfmax_start,
            dfmax_end: self.dfmax_end,
        }
    }
}

/// The most cells `place.dp.ism_size` allows: the assignment matrix has its square entries.
pub const ISM_SIZE_MAX: i64 = 1024;

craft_api::knobs! {
    /// Knobs of `place.detailed` (namespace `place.dp`). The paper (Pan, Viswanathan, Chu,
    /// ICCAD 2005) prints the window size of local re-ordering and no other default: it
    /// repeats the passes "until no significant improvement" (Fig. 1, p. 2). The other
    /// defaults are swept on ISPD 2005 adaptec1 to adaptec4 (`placement-quality`); `rounds`,
    /// `min_gain`, `candidates` and `ism_window` keep fast values (the owner prefers run time).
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
        net_degree_max: i64 = 1000, range(2, 1_000_000_000), measured("ISPD 2005 adaptec1 to adaptec4, placement-quality"), experimental, semantic;
        /// Whether a pass runs global swap.
        swap: bool = true, any, measured("ISPD 2005 adaptec1 to adaptec4, placement-quality"), experimental, semantic;
        /// Whether a pass runs local re-ordering.
        reorder: bool = true, any, measured("ISPD 2005 adaptec1 to adaptec4, placement-quality"), experimental, semantic;
        /// The number of consecutive cells of a segment that local re-ordering permutes: the
        /// paper sets 3 (page 4, section III-C) and finds 2 too constrained and 4 four times
        /// slower with little more gain.
        window: i64 = 3, range(2, 4), literature("Pan, Viswanathan, Chu, ICCAD 2005, section III-C, page 4"), experimental, semantic;
        /// Whether a pass runs independent-set matching (cells of one width with no net in
        /// common are matched to each other's places by a linear assignment).
        ism: bool = true, any, measured("ISPD 2005 adaptec1 to adaptec4, placement-quality"), experimental, semantic;
        /// The most cells in one independent set. ABCDPlace (Lin et al., TCAD 2020, page 3)
        /// limits the set "usually" to around 100; NTUplace3 (Chen et al., TCAD 2008, page
        /// 1235) finds the matching fast below 100 cells.
        ism_size: i64 = 100, range(2, 1024), measured("ISPD 2005 adaptec1 to adaptec4, placement-quality"), experimental, semantic;
        /// The side of the window that gathers the cells of a set, in row heights. A set
        /// takes cells of the seed's window and the eight next to it.
        ism_window: i64 = 8, range(1, 1000), proposed, experimental, semantic;
        /// Whether `place.detailed` weights each net by its timing criticality: a timer on the
        /// legal placement gives each net `1 + c`, `c` its worst pin slack over the worst slack
        /// (0 for a net with slack 0 or more), and a move gains the weighted change of the
        /// length. Net weighting in detailed placement is named by ABCDPlace (Lin et al., TCAD
        /// 2020, section V); the transform is the first update of the momentum weights of
        /// `place.global`. Needs constraints and placed I/O pins (`PLC0809`, `PLC0810`: the run
        /// is unweighted); a timer that sees no negative slack is `PLC0811`, no constrained
        /// endpoint `PLC0813`. On: with the placement of the cells of each pass of the setup
        /// repair the corpus fronts grow on two designs and stay within 0.3 percent on the
        /// third (design page `detailed-placement`).
        timing: bool = true, any, measured("PULP corpus fronts of ibex.minimal, cvfpu.fp32_fma and serial_link.default, detailed-placement"), experimental, semantic;
        /// The most a cell may move along x from its place at the start of `place.detailed`,
        /// in row heights; 0 is no bound. Default 5: `DPO_MAX_DISPLACEMENT` of
        /// OpenROAD-flow-scripts is `5 1`, which `improve_placement -max_displacement` takes
        /// as row heights (design page `detailed-placement`).
        max_displacement_x: i64 = 5, range(0, 1_000_000), literature("OpenROAD-flow-scripts flow/scripts/variables.yaml, DPO_MAX_DISPLACEMENT, default 5 1"), experimental, semantic;
        /// The most a cell may move along y from its place at the start of `place.detailed`,
        /// in row heights; 0 is no bound. Default 1, as `max_displacement_x`.
        max_displacement_y: i64 = 1, range(0, 1_000_000), literature("OpenROAD-flow-scripts flow/scripts/variables.yaml, DPO_MAX_DISPLACEMENT, default 5 1"), experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of `place.legalize` (namespace `place.lg`).
    pub struct LgKnobs in "place.lg" {
        /// Whether `place.legalize` with `scope = all` gives each cell the weight `1 + c` of
        /// Abacus (Spindler et al., ISPD 2008, Eq. 1, p. 49: "for example one, the area, or
        /// the number of pins"), `c` the worst slack of the pins of the cell over the worst
        /// slack of a timer at the global positions (0 for slack 0 or more): a critical cell
        /// moves less in its cluster. Needs constraints and placed I/O pins (`PLC0809`,
        /// `PLC0810`: every weight 1); a timer that sees no negative slack is `PLC0811`, none
        /// with a constrained endpoint `PLC0813`;
        /// another scope does not read it (`PLC0812`). Off: on the corpus fronts it does not
        /// land (design page `legalisation`).
        timing: bool = false, any, measured("PULP corpus fronts of ibex.minimal, cvfpu.fp32_fma and serial_link.default, legalisation"), experimental, semantic;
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
        if !(0..=1_000_000).contains(&self.max_displacement_x) {
            return bad("max_displacement_x", self.max_displacement_x.to_string());
        }
        if !(0..=1_000_000).contains(&self.max_displacement_y) {
            return bad("max_displacement_y", self.max_displacement_y.to_string());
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

craft_api::knobs! {
    /// Knobs of timing-driven net weights (namespace `place.timing`). The schedule and the
    /// decay come from DREAMPlace 4.0; whether the weights are on is ours.
    pub struct PlaceTimingKnobs in "place.timing" {
        /// Whether `place.global` weights nets by timing criticality. Needs constraints
        /// (`PLC0807` is the note without them: the run is untimed). Needs a placed I/O pin for every
        /// connected port (`PLC0808` is the note without them: the run is untimed). On by default.
        enabled: bool = true, any, proposed, experimental, semantic;
        /// The first iteration of global placement at which timing may be evaluated, counted
        /// from 1; the first update is at the first iteration from here on that starts at an
        /// overflow of at most `start_overflow`. The papers start at iteration 500 of
        /// DREAMPlace, when the cells are "roughly even out by density forces" (DP4-22 section
        /// IV-B, p. 943); the designs measured here converge in fewer than 300, so the default
        /// 1 leaves the start to the overflow. Past the last iteration of every phase it is
        /// `PLC0803`. A mixed-size run counts from 1 in each phase.
        start_iter: i64 = 1, range(1, 1_000_000), proposed, experimental, semantic;
        /// The first update is at the first iteration from `start_iter` on that starts at a
        /// density overflow (ePlace15 Eq. 37) of at most this: the cells are even enough for
        /// the timing to mean something (the papers' reason for their start, DP4-22 section
        /// IV-B, p. 943). The papers give an iteration, not an overflow; the value is measured
        /// (design page): starts from iteration 1 down to 0.5 gave about the same slack (the
        /// best WNS of `ibex-small` was at iteration 1), 0.45 was not distinguishable from 0.5,
        /// and the gain dropped from 0.4 down. Two designs, one seed: neighbouring values are
        /// within the spread. A small design can be below it after one iteration and start at
        /// once. 1 starts at `start_iter` whatever the overflow. A value the run never
        /// reaches (at or below `place.global.overflow_stop`) is `PLC0805`. A mixed-size run
        /// looks for the start in each phase.
        start_overflow: f64 = 0.5, range(0.0, 1.0), measured("ibex-small and cdc-fifo-gray, commit b31114c505, design page timing-driven-placement"), experimental, semantic;
        /// Timing is evaluated and the weights updated every this many iterations after the
        /// first update (DP4-22 section IV-B, p. 943).
        /// A descent that is a routability inflation pass updates at its first iteration and
        /// every 3 iterations instead (ours, design page timing-driven-placement).
        interval: i64 = 15, range(1, 1_000_000), literature("DP4-22 section IV-B, p. 943; DP4-23 section V-B, p. 3383"), experimental, semantic;
        /// The decay `alpha` of the velocity of the log weights; the weight of the new
        /// criticality is `1 - alpha` (DP4-23 section III-C and section V-B, pp. 3379 and 3383).
        /// The paper notes the best value varies by design.
        alpha: f64 = 0.5, range(0.0, 1.0), literature("DP4-23 section V-B, p. 3383"), experimental, semantic;
        /// The largest net weight. A net that stays critical doubles per update; DP4-23
        /// (p. 3384) suggests an optional upper bound and gives no value. The value is ours,
        /// measured on the pinned designs (design page): 3 gives the most slack per unit of
        /// wirelength. Against 5 it gives up 5.3 points WNS and 6.5 TNS on `ibex-small` (HPWL
        /// +2.87 % against +5.46 %) and 8.1 points WNS and 10.9 TNS on `cdc-fifo-gray` (HPWL
        /// +3.29 % against +11.00 %). Two designs, one seed: neighbouring values are within
        /// the spread. 1 keeps every weight at 1.
        weight_max: f64 = 3.0, range(1.0, 1.0e30), measured("ibex-small and cdc-fifo-gray, commit b31114c505, design page timing-driven-placement"), experimental, semantic;
        /// The share of the constrained nets (those with a finite slack) that an update may
        /// give a criticality: the worst ones by slack. The criticality of a net is measured
        /// from the slack of the best net outside the share (at most 0) to the worst slack, so
        /// a design whose target is out of reach weights its worst nets and not every net with
        /// a negative slack. 1 is the criticality of DP4-22 Eq. 8 (from 0, every late net).
        /// `OpenROAD` `gpl` weights the worst 10 percent (design page).
        net_share: f64 = 1.0, range(0.0, 1.0), literature("DP4-22 Eq. 8, p. 941: every net with a negative slack"), experimental, semantic;
    }
}

impl PlaceTimingKnobs {
    /// The schedule as counts: a negative value cannot occur (the registry ranges), and a
    /// value above `usize::MAX` becomes `usize::MAX`.
    #[must_use]
    pub fn schedule(&self) -> (usize, usize) {
        let count = |v: i64| usize::try_from(v).unwrap_or(0);
        (count(self.start_iter), count(self.interval).max(1))
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::{KnobValues, Knobs};

    use super::*;

    #[test]
    fn registry_defaults_match() {
        let mut v = KnobValues::new();
        for d in PlaceGlobalKnobs::defs() {
            v.insert(d.name, d.default);
        }
        let k = PlaceGlobalKnobs::from_values(&v).unwrap();
        let auto = GlobalKnobs {
            density_auto: true,
            ..GlobalKnobs::default()
        };
        assert_eq!(k.global_knobs(), auto);
        assert_eq!(PlaceGlobalKnobs::default().global_knobs(), auto);
        let mut v = KnobValues::new();
        for d in PlaceMlgKnobs::defs() {
            v.insert(d.name, d.default);
        }
        let k = PlaceMlgKnobs::from_values(&v).unwrap();
        assert_eq!(k.mlg_knobs(), MlgKnobs::default());
        assert_eq!(PlaceMlgKnobs::default().mlg_knobs(), MlgKnobs::default());
    }

    #[test]
    fn start_iter_counts_from_one() {
        // `due` never accepts iteration 0 (the call before the first gradient), so 0 would
        // update first at `interval`, unlike 1: the range starts at 1.
        let d = PlaceTimingKnobs::defs()
            .into_iter()
            .find(|d| d.name == "place.timing.start_iter")
            .unwrap();
        let e = d.check(&craft_api::knob::KnobValue::Int(0)).unwrap_err();
        assert_eq!(e.code().as_str(), "API0004");
        assert!(
            e.message.contains("`place.timing.start_iter` expects"),
            "{}",
            e.message
        );
        assert!(d.check(&craft_api::knob::KnobValue::Int(1)).is_ok());
    }

    #[test]
    fn mixed_knobs_out_of_range_are_plc0501() {
        let d = GlobalKnobs::default();
        assert!(d.check_mixed().is_ok());
        let m = MlgKnobs::default();
        let bad = [
            (
                GlobalKnobs {
                    cgp_overflow_stop: 1.5,
                    ..d
                },
                "cgp_overflow_stop 1.5 ",
            ),
            (
                GlobalKnobs {
                    lambda_boost: 0.5,
                    ..d
                },
                "lambda_boost 0.5 ",
            ),
            (GlobalKnobs { buffer_div: 0, ..d }, "buffer_div 0 "),
            (
                GlobalKnobs {
                    mlg: MlgKnobs {
                        outer_iters: 0,
                        ..m
                    },
                    ..d
                },
                "outer_iters 0 ",
            ),
            (
                GlobalKnobs {
                    mlg: MlgKnobs { sa_iters: 0, ..m },
                    ..d
                },
                "sa_iters 0 ",
            ),
            (
                GlobalKnobs {
                    mlg: MlgKnobs {
                        beta: f64::NAN,
                        ..m
                    },
                    ..d
                },
                "beta NaN ",
            ),
            (
                GlobalKnobs {
                    mlg: MlgKnobs { radius: 0.0, ..m },
                    ..d
                },
                "radius 0 ",
            ),
            (
                GlobalKnobs {
                    mlg: MlgKnobs {
                        dfmax_start: -1.0,
                        ..m
                    },
                    ..d
                },
                "dfmax_start -1 ",
            ),
            (
                GlobalKnobs {
                    mlg: MlgKnobs {
                        dfmax_end: f64::INFINITY,
                        ..m
                    },
                    ..d
                },
                "dfmax_end inf ",
            ),
        ];
        for (k, want) in bad {
            let e = k.check_mixed().unwrap_err();
            assert_eq!(e.code(), BAD_MIXED_KNOB);
            assert!(e.message.starts_with(want), "{}", e.message);
        }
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
                    hpwl_ref_um: 0.0,
                    ..d
                },
                "hpwl_ref_um 0 ",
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
