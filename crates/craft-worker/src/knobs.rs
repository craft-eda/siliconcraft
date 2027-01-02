//! The knobs of the worker runner.

craft_api::knobs! {
    /// Knobs of worker processes.
    pub struct WorkerKnobs in "worker" {
        /// The wall-clock limit of one worker job, in seconds. Reaching it fails the step.
        hang_guard: i64 = 3600, range(1, 1_000_000), proposed, experimental, non_semantic;
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::{KnobClass, KnobValue, Knobs};

    use super::*;

    #[test]
    fn knob_default_matches_spec() {
        let defs = WorkerKnobs::defs();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].name, "worker.hang_guard");
        assert_eq!(defs[0].default, KnobValue::Int(3600));
        assert_eq!(defs[0].class, KnobClass::NonSemantic);
        assert_eq!(WorkerKnobs::default().hang_guard, 3600);
    }
}
