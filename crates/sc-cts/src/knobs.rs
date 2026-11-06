//! The knobs of clock tree building, registered by `sc-app`.

sc_api::knobs! {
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
        /// The tree builder: `greedy_dme` merges clusters pair by pair with buffers per merge,
        /// `level_cluster` clusters the buffers of each level again up to the root.
        builder: String = "level_cluster", one_of("greedy_dme", "level_cluster"), measured("bench cts-compare, corpus Ibex"), experimental, semantic;
    }
}

sc_api::knobs! {
    /// Knobs of the leaf clusters of clock tree synthesis.
    pub struct CtsClusterKnobs in "cts.cluster" {
        /// The most sinks of a leaf cluster.
        size: i64 = 32, range(1, 1_000_000), proposed, experimental, semantic;
        /// The largest rectilinear diameter of a leaf cluster (half the perimeter of the
        /// bounding box of its sinks) in um.
        diameter_um: f64 = 60.0, range(0.001, 1.0e9), proposed, experimental, semantic;
    }
}

#[cfg(test)]
mod tests {
    use sc_api::knob::Knobs;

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
                "cts.builder"
            ]
        );
        let names: Vec<String> = CtsClusterKnobs::defs()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, ["cts.cluster.size", "cts.cluster.diameter_um"]);
    }
}
