//! The passes a step runs, as the command reads them: the checked form of the `pipeline` key of
//! a flow step.

use crate::knob::{KnobValue, KnobValues};

/// One pass of a pipeline and its options.
#[derive(Debug, Clone, PartialEq)]
pub struct PassPlan {
    /// The pass id.
    pub name: String,
    /// The options: the full name of the knob and its checked value, in the order of the knob
    /// names.
    pub options: Vec<(String, KnobValue)>,
}

/// The passes a command runs in a step, in order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PipelinePlan {
    /// The passes.
    pub passes: Vec<PassPlan>,
}

impl PipelinePlan {
    /// The plan of the default pipeline: the passes in order, with no options.
    #[must_use]
    pub fn of_names(names: &[&str]) -> PipelinePlan {
        PipelinePlan {
            passes: names
                .iter()
                .map(|n| PassPlan {
                    name: (*n).to_owned(),
                    options: Vec::new(),
                })
                .collect(),
        }
    }

    /// The knob values a pass reads: `base` with the options of the pass, which win for that
    /// pass only and are marked as given. The copy records which options were read.
    #[must_use]
    pub fn values_of(&self, pass: &str, base: &KnobValues) -> KnobValues {
        match self.passes.iter().find(|p| p.name == pass) {
            Some(p) if !p.options.is_empty() => base.with_options(&p.options),
            _ => base.clone(),
        }
    }

    /// True when the pipeline runs the pass.
    #[must_use]
    pub fn has(&self, pass: &str) -> bool {
        self.passes.iter().any(|p| p.name == pass)
    }
}
