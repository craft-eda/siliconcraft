//! The knobs of the power analysis.

sc_api::knobs! {
    /// Knobs of the power analysis.
    pub struct PowerKnobs in "power" {
        /// The activity of an input port that has no value of its own, in transitions per
        /// cycle of the fastest clock. The published default of the reference timer.
        input_activity: f64 = 0.1, range(0.0, 1000.0), literature("OpenSTA command reference, set_power_activity: default input activity 0.1 transitions per minimum clock period"), experimental, semantic;
        /// The duty of an input port that has no value of its own: the probability that it is
        /// 1. The inputs are equiprobable, the assumption of the published methods.
        input_duty: f64 = 0.5, range(0.0, 1.0), literature("OpenSTA command reference, set_power_activity: default input duty 0.5; equiprobable inputs, Najm 1993 and Ghosh et al. 1992"), experimental, semantic;
        /// The most passes over the design to settle the activities of register outputs, which
        /// depend on their own fan-in. A pass that changes no probability and no density by more
        /// than the tolerance (0.01) ends the run.
        max_passes: i64 = 50, range(1, 1000), proposed, experimental, semantic;
    }
}
