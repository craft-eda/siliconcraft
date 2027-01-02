//! The knobs of clock tree building, registered by `sc-app`.

craft_api::knobs! {
    /// Knobs of clock tree synthesis.
    pub struct CtsKnobs in "cts" {
        /// The buffers clock tree synthesis may insert, as library cell names. The library marks
        /// no cell for clock use, so the list has no default: an empty list is `CTS0001`, a name
        /// that is no cell `CTS0002`, a cell that is no buffer `CTS0003`, a `dont_use` cell
        /// `CTS0004`.
        cells: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// The slew limit of the clock nets in ps; -1 is unset. The limit used is the tighter
        /// of this value and the Liberty `max_transition` of the output pins of the cells
        /// (else the library `default_max_transition`); with neither the build is `CTS0005`.
        max_slew_ps: f64 = -1.0, range(-1.0, 1.0e9), proposed, experimental, semantic;
        /// The share of the slew and capacitance limits that a built stage may use.
        limit_share: f64 = 0.9, range(0.01, 1.0), proposed, experimental, semantic;
        /// The skew the merges may leave in ps; 0 builds zero skew under the Elmore delay.
        skew_target_ps: f64 = 0.0, range(0.0, 1.0e9), literature("chao92"), experimental, semantic;
        /// The most wire in um that one merge may add beyond the distance of its two subtrees
        /// to balance their delays (a detour); the skew left is reported.
        max_detour_um: f64 = 50.0, range(0.0, 1.0e9), proposed, experimental, semantic;
        /// The farthest in um, rectilinear, that a clock cell may land from its planned point
        /// where the point has no site; -1 is unset: no bound. The moves are reported either way
        /// (`CTS0028`, or `CTS0020` when the clock cells went to free sites); a move above the
        /// bound is `CTS0029` (`CTS0021`).
        max_buffer_move_um: f64 = -1.0, range(-1.0, 1.0e9), proposed, experimental, semantic;
        /// The tree builder: `greedy_dme` merges clusters pair by pair with buffers per merge,
        /// `level_cluster` clusters the buffers of each level again up to the root.
        builder: String = "level_cluster", one_of("greedy_dme", "level_cluster"), measured("bench cts-compare at a48708fa8c (command removed), corpus Ibex"), experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the leaf clusters of clock tree synthesis.
    pub struct CtsClusterKnobs in "cts.cluster" {
        /// The most sinks of a leaf cluster.
        size: i64 = 32, range(1, 1_000_000), proposed, experimental, semantic;
        /// The largest rectilinear diameter of a leaf cluster (half the perimeter of the
        /// bounding box of its sinks) in um.
        diameter_um: f64 = 60.0, range(0.001, 1.0e9), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of clock tree refinement.
    pub struct CtsRefineKnobs in "cts.refine" {
        /// How far below the latest latency the model predicts for a pass of sizing for latency
        /// or relocation that pass may leave a subtree, in ps (the floor of its moves); -1 is the
        /// global skew of the trees when the command starts.
        max_skew_ps: f64 = -1.0, range(-1.0, 1.0e9), proposed, experimental, semantic;
        /// The most rounds of the passes (sizing for latency, relocation, repeaters, sizing
        /// for area); refinement also stops after a round that keeps no pass or does not lower
        /// the tracking error.
        iterations: i64 = 3, range(0, 1000), measured("bench cts-compare at a48708fa8c (command removed), corpus Ibex"), experimental, semantic;
        /// The places tried for each buffer on the way to the centroid of its loads; 0 turns
        /// relocation off.
        relocate_points: i64 = 4, range(0, 64), proposed, experimental, semantic;
        /// The step in um between the candidate places of a repeater on a clock net, as
        /// `opt.buffer.dp_step_um` for data nets; 0 turns repeaters off, the default (measured
        /// on the design page of refinement: never kept on the corpus designs measured).
        repeater_step_um: f64 = 0.0, range(0.0, 1.0e9), measured("cts.refine, corpus opope, ibex.full, cvfpu.full"), experimental, semantic;
        /// Clear the planned detours of the trees when the timer's skew is within
        /// `cts.refine.max_skew_ps` at the end: the timer does not count them, so the skew it
        /// gives holds without them.
        remove_detours: bool = true, any, proposed, experimental, semantic;
        /// The share of the worst tracking error at the start of a round that the round must
        /// take off for refinement to run another; 0 runs on while a round lowers it at all.
        min_round_gain: f64 = 0.1, range(0.0, 1.0), measured("cts.refine, corpus opope, ibex.full, cvfpu.full"), experimental, semantic;
        /// The tracking error that is good enough, in percent of the latest latency when the
        /// command starts. After the rounds, sizing for area goes on while the error stays below
        /// it, with the skew within `cts.refine.max_skew_ps`. 0 is no target: any rise of the
        /// error refuses a pass that saves area.
        track_target_pct: f64 = 5.0, range(0.0, 100.0), measured("bench corpus pnr --to cts, sky130, corpus ibex.minimal, cv32e40p, serial_link, ibex.full, cva6"), experimental, semantic;
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::Knobs;

    use super::*;

    #[test]
    fn names_and_defaults() {
        let names: Vec<String> = CtsKnobs::defs().into_iter().map(|d| d.name).collect();
        assert_eq!(
            names,
            [
                "cts.cells",
                "cts.max_slew_ps",
                "cts.limit_share",
                "cts.skew_target_ps",
                "cts.max_detour_um",
                "cts.max_buffer_move_um",
                "cts.builder"
            ]
        );
        let names: Vec<String> = CtsClusterKnobs::defs()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, ["cts.cluster.size", "cts.cluster.diameter_um"]);
        let names: Vec<String> = CtsRefineKnobs::defs().into_iter().map(|d| d.name).collect();
        assert_eq!(
            names,
            [
                "cts.refine.max_skew_ps",
                "cts.refine.iterations",
                "cts.refine.relocate_points",
                "cts.refine.repeater_step_um",
                "cts.refine.remove_detours",
                "cts.refine.min_round_gain",
                "cts.refine.track_target_pct"
            ]
        );
    }
}
