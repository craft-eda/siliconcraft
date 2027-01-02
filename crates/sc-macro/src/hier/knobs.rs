//! The knobs of the hierarchical placer (namespace `floorplan.macro_hier`).

use craft_api::diag::Diagnostic;

use crate::codes;

craft_api::knobs! {
    /// The knobs of the hierarchical macro placer, as the registry declares them.
    /// [`MacroHierKnobs::settings`] checks them and converts them to [`Settings`].
    pub struct MacroHierKnobs in "floorplan.macro_hier" {
        /// The ratio of the cluster size thresholds between levels; one level uses it once.
        coarsening_ratio: f64 = 10.0, range(2.0, 1000.0), literature("OpenROAD mpl README, -coarsening_ratio"), experimental, semantic;
        /// Nets with more pins than this are left out of the wirelength (clock, reset).
        large_net: i64 = 50, range(2, 1_000_000), literature("OpenROAD mpl README, -large_net_threshold"), experimental, semantic;
        /// The least aspect ratio (height over width) of a standard cell cluster; the largest is its inverse.
        min_ar: f64 = 0.33, range(0.01, 1.0), literature("Hier-RTLMP section V, min_ar"), experimental, semantic;
        /// The shapes a standard cell cluster may take, aspect ratios spaced evenly on a log scale between the bounds.
        soft_shapes: i64 = 9, range(1, 99), proposed, experimental, semantic;
        /// The temperature steps of one annealing run.
        steps: i64 = 200, range(1, 1_000_000), literature("Hier-RTLMP section V, 200 iterations"), experimental, semantic;
        /// The moves of one temperature step.
        moves: i64 = 500, range(1, 1_000_000), literature("Hier-RTLMP section V, 500 moves per iteration"), experimental, semantic;
        /// The probability of accepting the mean uphill move at the first step.
        init_accept: f64 = 0.9, range(0.01, 0.999), literature("Hier-RTLMP section V, initial acceptance probability 0.9"), experimental, semantic;
        /// The temperature of the last step; the cooling is geometric down to it.
        min_temp: f64 = 1.0e-10, range(1.0e-300, 1.0), literature("Hier-RTLMP section V, minimum temperature"), experimental, semantic;
        /// The annealing runs per dead space value, each from its own random stream (multi-start).
        starts: i64 = 10, range(1, 10_000), literature("Hier-RTLMP section VI-A, multi-start with 10 threads"), experimental, semantic;
        /// The step of the dead space sweep: from this value up to 1 in steps of it, until a run fits.
        dead_space_step: f64 = 0.05, range(0.001, 1.0), literature("Hier-RTLMP section VII, t_dead_space from 0.05 to 1.0 with step 0.05"), experimental, semantic;
        /// The weight of the area of the packing.
        area_weight: f64 = 0.1, range(0.0, 1.0e9), literature("OpenROAD mpl README, -area_weight"), experimental, semantic;
        /// The weight of the half-perimeter wirelength.
        wirelength_weight: f64 = 100.0, range(0.0, 1.0e9), literature("OpenROAD mpl README, -wirelength_weight"), experimental, semantic;
        /// The weight of the excess of the packing over the core.
        outline_weight: f64 = 100.0, range(0.0, 1.0e9), literature("OpenROAD mpl README, -outline_weight"), experimental, semantic;
        /// The weight of the distance of the macro tiles from the core boundary.
        boundary_weight: f64 = 50.0, range(0.0, 1.0e9), literature("OpenROAD mpl README, -boundary_weight"), experimental, semantic;
        /// The weight of the width of each macro tile times its distance from the bottom or top edge of the core, the nearer: wide macros away from those edges cut vertical routes on a stack whose layers above the macros run horizontally. Off by default; see the design page.
        wide_weight: f64 = 0.0, range(0.0, 1.0e9), proposed, experimental, semantic;
        /// The probability of a swap in the first sequence.
        p_pos: f64 = 0.3, range(0.0, 1.0), literature("Hier-RTLMP section V, Op1"), experimental, semantic;
        /// The probability of a swap in the second sequence.
        p_neg: f64 = 0.3, range(0.0, 1.0), literature("Hier-RTLMP section V, Op2"), experimental, semantic;
        /// The probability of a swap in both sequences.
        p_both: f64 = 0.3, range(0.0, 1.0), literature("Hier-RTLMP section V, Op3"), experimental, semantic;
        /// The probability of a new shape for one cluster.
        p_shape: f64 = 0.1, range(0.0, 1.0), literature("Hier-RTLMP section V, Op4"), experimental, semantic;
    }
}

/// The settings of a run of the hierarchical placer, checked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// See [`MacroHierKnobs`].
    pub coarsening_ratio: f64,
    /// See [`MacroHierKnobs`].
    pub large_net: usize,
    /// See [`MacroHierKnobs`].
    pub min_ar: f64,
    /// See [`MacroHierKnobs`].
    pub soft_shapes: usize,
    /// See [`MacroHierKnobs`].
    pub steps: usize,
    /// See [`MacroHierKnobs`].
    pub moves: usize,
    /// See [`MacroHierKnobs`].
    pub init_accept: f64,
    /// See [`MacroHierKnobs`].
    pub min_temp: f64,
    /// See [`MacroHierKnobs`].
    pub starts: usize,
    /// See [`MacroHierKnobs`].
    pub dead_space_step: f64,
    /// Weights: area, wirelength, outline, boundary, wide.
    pub weights: [f64; 5],
    /// Move probabilities: pos, neg, both, shape; normalised to a sum of 1.
    pub moves_p: [f64; 4],
}

impl MacroHierKnobs {
    /// The checked settings.
    ///
    /// # Errors
    /// `MAC0006` when the move probabilities add up to 0.
    pub fn settings(&self) -> Result<Settings, Diagnostic> {
        let count = |v: i64| usize::try_from(v).unwrap_or(0);
        let p = [self.p_pos, self.p_neg, self.p_both, self.p_shape];
        let sum: f64 = p.iter().sum();
        if sum <= 0.0 || !sum.is_finite() {
            return Err(Diagnostic::new(
                codes::BAD_KNOB,
                format!(
                    "the move probabilities of `floorplan.macro_hier` add up to {sum}; at least one must be above 0"
                ),
            ));
        }
        Ok(Settings {
            coarsening_ratio: self.coarsening_ratio,
            large_net: count(self.large_net),
            min_ar: self.min_ar,
            soft_shapes: count(self.soft_shapes),
            steps: count(self.steps),
            moves: count(self.moves),
            init_accept: self.init_accept,
            min_temp: self.min_temp,
            starts: count(self.starts),
            dead_space_step: self.dead_space_step,
            weights: [
                self.area_weight,
                self.wirelength_weight,
                self.outline_weight,
                self.boundary_weight,
                self.wide_weight,
            ],
            moves_p: p.map(|v| v / sum),
        })
    }
}

impl Default for Settings {
    fn default() -> Self {
        MacroHierKnobs::default()
            .settings()
            .unwrap_or_else(|_| unreachable!("the defaults are in range"))
    }
}
