//! The knobs of the prototyping placer (namespace `floorplan.macro_re2map`).

craft_api::knobs! {
    /// The knobs of the prototyping macro placer, as the registry declares them.
    /// [`MacroRe2mapKnobs::settings`] converts them to [`Settings`].
    pub struct MacroRe2mapKnobs in "floorplan.macro_re2map" {
        /// The ratio of the cluster size thresholds of the macro groups and cell clusters, one level.
        coarsening_ratio: f64 = 10.0, range(2.0, 1000.0), literature("OpenROAD mpl README, -coarsening_ratio"), experimental, semantic;
        /// Split a macro group above the maximum macro count of a cluster into equal parts in name order, after the bipartition of a large cluster in Hier-RTLMP (which splits by standard cells; the count of macros and the name order are ours).
        split_groups: bool = true, any, measured("design page automatic-macro-placement, snitch_cluster.minimal sky130: on against off"), experimental, semantic;
        /// Nets with more pins than this are left out of the connection matrix (clock, reset).
        large_net: i64 = 50, range(2, 1_000_000), literature("OpenROAD mpl README, -large_net_threshold"), experimental, semantic;
        /// Where the first prototype starts: `center` (the centre of the core, a new placement as in the papers) or `current` (the positions of the design, a mixed-size placement made before the macro placement).
        start: String = "center", one_of("center", "current"), literature("Re2MaP section II-B, a mixed-size prototype each round"), experimental, semantic;
        /// The rounds the schedules are spread over: at least a ceiling of the macros over this many are placed in each round, and the target density and the ellipse shrink by the root of this order.
        rounds: i64 = 10, range(1, 1000), literature("Re2MaP section III, N_min and the per-iteration decay rates with the 10th root"), experimental, semantic;
        /// The density overflow at which a prototype stops; the other settings of the prototype are those of `place.global`.
        overflow_stop: f64 = 0.3, range(0.01, 1.0), measured("design page automatic-macro-placement, cva6.default sky130: 0.3 against 0.1"), experimental, semantic;
        /// The target density of the first prototype.
        density_init: f64 = 0.92, range(0.05, 1.0), literature("Re2MaP section III, TD_init = 0.92"), experimental, semantic;
        /// The target density the prototypes reach after `rounds` rounds.
        density_finish: f64 = 0.5, range(0.05, 1.0), literature("Re2MaP section III, TD_finish = 0.5"), experimental, semantic;
        /// The semi-axes of the first ellipse as a share of the half core sides.
        beta_init: f64 = 0.9, range(0.01, 1.0), literature("Re2MaP section III, beta_init = 0.9"), experimental, semantic;
        /// The share the ellipse reaches after `rounds` rounds.
        beta_finish: f64 = 0.5, range(0.01, 1.0), literature("Re2MaP section III, beta_finish = 0.5"), experimental, semantic;
        /// The weight of the overlap of macros on the ellipse (square microns) against the connection cost (microns times normalised connections).
        lambda: f64 = 0.02, range(0.0, 1.0e9), literature("Re2MaP section III, lambda = 0.02"), experimental, semantic;
        /// The gradient steps of the optimisation on the ellipse.
        angle_steps: i64 = 200, range(0, 1_000_000), proposed, experimental, semantic;
        /// The largest change of an angle in the first step, in radians; the step shrinks linearly to 0.
        angle_step: f64 = 0.05, range(0.0, 3.2), proposed, experimental, semantic;
        /// The probability of one more mutation in a mutation sequence.
        mutation_p: f64 = 0.666_666_666_666_666_6, range(0.0, 0.99), literature("Re2MaP section III, p = 2/3"), experimental, semantic;
        /// The evaluations of the evolutionary search of one assignment.
        evals_total: i64 = 100, range(0, 1_000_000), literature("Re2MaP section III, N_total = 100"), experimental, semantic;
        /// The evaluations per candidate slot of one assignment.
        evals_slot: i64 = 20, range(1, 1_000_000), literature("Re2MaP section III, N_eps = 20"), experimental, semantic;
        /// The population of the evolutionary search.
        population: i64 = 5, range(1, 255), literature("Re2MaP section III, N_pop = 5"), experimental, semantic;
        /// The weight of the area of the macro group in the preference of a group for a corner.
        pref_area: f64 = 5.0, range(0.0, 1.0e9), literature("Re2MaP section III, alpha_1 = 5.0"), experimental, semantic;
        /// The weight of the area already used in the corner.
        pref_used: f64 = 0.5, range(0.0, 1.0e9), literature("Re2MaP section III, alpha_2 = 0.5"), experimental, semantic;
        /// The weight of the share of the I/O pins in the quarter of the core at the corner.
        pref_io: f64 = 4.0, range(0.0, 1.0e9), literature("Re2MaP section III, alpha_3 = 4.0"), experimental, semantic;
        /// The weight of the distance of the group from the corner.
        pref_dist: f64 = 1.0, range(0.0, 1.0e9), literature("Re2MaP section III, alpha_4 = 1.0"), experimental, semantic;
        /// The weight of the displacement of the group's macros from the ellipse.
        w_disp: f64 = 0.4, range(0.0, 1.0e9), literature("Re2MaP section III, w_1 = 0.4"), experimental, semantic;
        /// The weight of the connection cost of the group to the placed macros and the cell clusters.
        w_conn: f64 = 0.4, range(0.0, 1.0e9), literature("Re2MaP section III, w_2 = 0.4"), experimental, semantic;
        /// The weight of the distance of the group's macros from the core boundary.
        w_peri: f64 = 1.0, range(0.0, 1.0e9), literature("Re2MaP section III, w_3 = 1.0"), experimental, semantic;
        /// The weight of the bounding box area of the group.
        w_group_bb: f64 = 1.6, range(0.0, 1.0e9), literature("Re2MaP section III, w_4 = 1.6"), experimental, semantic;
        /// The weight of the bounding box areas of the four corners.
        w_corner_bb: f64 = 1.6, range(0.0, 1.0e9), literature("Re2MaP section III, w_5 = 1.6"), experimental, semantic;
    }
}

/// The settings of a run of the prototyping placer, checked by the knob ranges, with the
/// settings of the mixed-size prototype (`place.global`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// See [`MacroRe2mapKnobs`].
    pub coarsening_ratio: f64,
    /// See [`MacroRe2mapKnobs`].
    pub split_groups: bool,
    /// See [`MacroRe2mapKnobs`].
    pub large_net: usize,
    /// The first prototype starts from the positions of the design (`start = current`).
    pub start_current: bool,
    /// See [`MacroRe2mapKnobs`].
    pub rounds: usize,
    /// See [`MacroRe2mapKnobs`].
    pub overflow_stop: f64,
    /// Target density of the first prototype and after `rounds` rounds.
    pub density: [f64; 2],
    /// The ellipse share at the first round and after `rounds` rounds.
    pub beta: [f64; 2],
    /// See [`MacroRe2mapKnobs`].
    pub lambda: f64,
    /// See [`MacroRe2mapKnobs`].
    pub angle_steps: usize,
    /// See [`MacroRe2mapKnobs`].
    pub angle_step: f64,
    /// See [`MacroRe2mapKnobs`].
    pub mutation_p: f64,
    /// See [`MacroRe2mapKnobs`].
    pub evals_total: usize,
    /// See [`MacroRe2mapKnobs`].
    pub evals_slot: usize,
    /// See [`MacroRe2mapKnobs`].
    pub population: usize,
    /// The preference weights: group area, corner use, I/O share, distance.
    pub pref: [f64; 4],
    /// The cost weights: displacement, connection, periphery, group box, corner boxes.
    pub cost: [f64; 5],
    /// The knobs of the mixed-size prototype (`place.global`); the target density is set per
    /// round.
    pub global: sc_place::knobs::GlobalKnobs,
}

impl MacroRe2mapKnobs {
    /// The settings, with `global` the knobs of the prototype.
    #[must_use]
    pub fn settings(&self, global: sc_place::knobs::GlobalKnobs) -> Settings {
        let count = |v: i64| usize::try_from(v).unwrap_or(0);
        Settings {
            coarsening_ratio: self.coarsening_ratio,
            split_groups: self.split_groups,
            large_net: count(self.large_net),
            start_current: self.start == "current",
            rounds: count(self.rounds).max(1),
            overflow_stop: self.overflow_stop,
            density: [self.density_init, self.density_finish],
            beta: [self.beta_init, self.beta_finish],
            lambda: self.lambda,
            angle_steps: count(self.angle_steps),
            angle_step: self.angle_step,
            mutation_p: self.mutation_p,
            evals_total: count(self.evals_total),
            evals_slot: count(self.evals_slot).max(1),
            population: count(self.population).max(1),
            pref: [self.pref_area, self.pref_used, self.pref_io, self.pref_dist],
            cost: [
                self.w_disp,
                self.w_conn,
                self.w_peri,
                self.w_group_bb,
                self.w_corner_bb,
            ],
            global,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        MacroRe2mapKnobs::default().settings(sc_place::knobs::GlobalKnobs::default())
    }
}
