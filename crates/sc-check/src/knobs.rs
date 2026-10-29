//! The knobs of the self-checks. No command reads them yet, so the app does not register
//! them.

sc_api::knobs! {
    /// Knobs of the simulation and SAT self-checks.
    pub struct CheckKnobs in "check" {
        /// The number of 64-pattern words that simulation runs before SAT is asked. More
        /// words separate more false candidates before they cost a SAT call.
        sim_words: i64 = 16, range(1, 65_536), proposed, experimental, semantic;
    }
}

#[cfg(test)]
mod tests {
    use sc_api::knob::{KnobClass, KnobValue, Knobs};

    use super::*;

    #[test]
    fn knob_default_matches_design_page() {
        let defs = CheckKnobs::defs();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].name, "check.sim_words");
        assert_eq!(defs[0].default, KnobValue::Int(16));
        assert_eq!(defs[0].class, KnobClass::Semantic);
        assert_eq!(CheckKnobs::default().sim_words, 16);
    }
}
