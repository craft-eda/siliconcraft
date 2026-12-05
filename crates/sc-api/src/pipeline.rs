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
    /// The options of the default pipeline: the lowest layer. A value of the flow, the step or
    /// `--set` wins over one; they are not given, so one that the pass does not read raises
    /// nothing.
    pub defaults: Vec<(String, KnobValue)>,
}

/// The passes a command runs in a step, in order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PipelinePlan {
    /// The passes.
    pub passes: Vec<PassPlan>,
}

impl PipelinePlan {
    /// The plan of a default pipeline of passes with no options: the passes in order.
    #[must_use]
    pub fn of_names(names: &[&str]) -> PipelinePlan {
        PipelinePlan {
            passes: names
                .iter()
                .map(|n| PassPlan {
                    name: (*n).to_owned(),
                    options: Vec::new(),
                    defaults: Vec::new(),
                })
                .collect(),
        }
    }

    /// The knob values the pass at position `i` reads: `base` with the options of that entry,
    /// which win for that pass only and are marked as given, over the default options of the
    /// entry, which only fill what no table gave. The copy records which options were read. Options bind to the entry they are written on, never to the first pass of a name.
    #[must_use]
    pub fn values_at(&self, i: usize, base: &KnobValues) -> KnobValues {
        match self.passes.get(i) {
            Some(p) => {
                let base = if p.defaults.is_empty() {
                    base.clone()
                } else {
                    base.with_defaults(&p.defaults)
                };
                if p.options.is_empty() {
                    base
                } else {
                    base.with_options(&p.options)
                }
            }
            None => base.clone(),
        }
    }

    /// The position of the first entry that names `pass`: for a pass that is not repeatable,
    /// the only one.
    #[must_use]
    pub fn position(&self, pass: &str) -> Option<usize> {
        self.passes.iter().position(|p| p.name == pass)
    }

    /// How many entries before position `i` name the pass at `i`: 0 for the first occurrence
    /// of a pass, 1 for the second. Metric keys and phase names carry it.
    #[must_use]
    pub fn occurrence(&self, i: usize) -> u32 {
        let Some(p) = self.passes.get(i) else {
            return 0;
        };
        let n = self.passes[..i].iter().filter(|q| q.name == p.name).count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// True when the pipeline runs the pass.
    #[must_use]
    pub fn has(&self, pass: &str) -> bool {
        self.passes.iter().any(|p| p.name == pass)
    }
}
