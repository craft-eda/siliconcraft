//! The knobs of the timer.

sc_api::knobs! {
    /// Knobs of the timer.
    pub struct TimingKnobs in "timing" {
        /// The number of items one parallel chunk covers. The cut depends on this value and
        /// never on the thread count.
        grain: i64 = 1024, range(1, i64::MAX), proposed, experimental, non_semantic;
    }
}

#[cfg(test)]
mod tests {
    use sc_api::knob::{KnobClass, KnobValue, Knobs};

    use super::*;

    #[test]
    fn grain_default() {
        let defs = TimingKnobs::defs();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].name, "timing.grain");
        assert_eq!(defs[0].default, KnobValue::Int(1024));
        assert_eq!(defs[0].class, KnobClass::NonSemantic);
        assert_eq!(TimingKnobs::default().grain, 1024);
    }
}
