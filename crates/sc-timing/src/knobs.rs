//! The knobs of the timer.

sc_api::knobs! {
    /// Knobs of the timer.
    pub struct TimingKnobs in "timing" {
        /// The number of items one parallel chunk covers. The cut depends on this value and
        /// never on the thread count.
        grain: i64 = 1024, range(1, i64::MAX), proposed, experimental, non_semantic;
        /// How cell delays are computed: `estimate` uses the fitted plane and slew line of each
        /// arc, clamped to the fit range, for placement and optimisation loops; `correlate`
        /// reads the NLDM tables, with linear extrapolation outside them, for correlation and
        /// reports. Proposed; not measured.
        delay_calc: String = "estimate", one_of("estimate", "correlate"), proposed, experimental, semantic;
    }
}

#[cfg(test)]
mod tests {
    use sc_api::knob::{KnobClass, KnobValue, Knobs};

    use super::*;

    #[test]
    fn grain_default() {
        let defs = TimingKnobs::defs();
        assert_eq!(defs[0].name, "timing.grain");
        assert_eq!(defs[0].default, KnobValue::Int(1024));
        assert_eq!(defs[0].class, KnobClass::NonSemantic);
        assert_eq!(TimingKnobs::default().grain, 1024);
    }

    #[test]
    fn delay_calc_default_and_choices() {
        let defs = TimingKnobs::defs();
        let d = defs.iter().find(|d| d.name == "timing.delay_calc").unwrap();
        assert_eq!(d.default, KnobValue::Str("estimate".into()));
        assert_eq!(d.class, KnobClass::Semantic);
        assert_eq!(TimingKnobs::default().delay_calc, "estimate");
        for v in ["estimate", "correlate"] {
            assert!(crate::delay::DelayMode::from_knob(v).is_some(), "{v}");
        }
    }
}
