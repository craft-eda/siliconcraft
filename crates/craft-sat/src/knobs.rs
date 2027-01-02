//! The knob that holds the measured default of the in-process budget. `sc-app` registers it (more than one command crate reads it);
//! The stage `logic_opt` reads it as the budget of the self-check of each job.

craft_api::knobs! {
    /// Knobs of the SAT solvers.
    pub struct SatKnobs in "sat" {
        /// The most conflicts one in-process solver call may use. A call that reaches it
        /// returns an exhausted result.
        inproc_conflicts: i64 = 1000, range(1, 1_000_000_000), proposed, experimental, semantic;
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::{KnobClass, KnobValue, Knobs};

    use super::*;

    #[test]
    fn knob_default_matches_design_page() {
        let defs = SatKnobs::defs();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].name, "sat.inproc_conflicts");
        assert_eq!(defs[0].default, KnobValue::Int(1000));
        assert_eq!(defs[0].class, KnobClass::Semantic);
        assert_eq!(SatKnobs::default().inproc_conflicts, 1000);
    }
}
