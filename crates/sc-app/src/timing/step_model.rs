//! The timing model of a flow step (design page "Mapping with timing", step 2).
//!
//! One place names what a step's provider and its region covers read, so the timer that judges
//! a round and the arc model that the mapper covers with cannot drift apart. [`StepModel::M1`]
//! is the model of the synthesis step that remaps the critical region: the gain mode of the
//! timer (the fitted delay of each arc at its actual gain, unclamped; a net whose load is above
//! `timing.gain_target` times the input capacitance of the largest cell of its driver's sizing
//! family is an ideal tree of the smallest buffer, [Sutherland, Sproull and Harris 1999], and
//! any other net is timed unbuffered at its real gain; a flop output reads its table, or a
//! tree where that is faster, and the output slew follows the input slew), no wire, no
//! buffered-net model. A region cover prices an arc with [`CellLine`] at
//! `timing.gain_target`, with the fanout term.
//!
//! The model fixes `map.gain`, `map.fanout_term`, `timing.buffered`, `timing.delay_calc` and
//! `timing.wire`; a step that is given one of them says so with `APP1439` and times with the
//! model's value.

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValue, KnobValues};
use sc_db::LibSet;
use sc_synth::{CellLine, DelayMode, MatchLib, NoWire, TimerError, WireModel};
use sc_timing::TimingKnobs;

use crate::codes::STEP_MODEL_FIXES;

/// The timing model of a flow step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepModel {
    /// Step 2: gain mode (the fitted planes at the actual gain, unclamped; a net above
    /// `timing.gain_target` times the input capacitance of the largest cell of its driver's
    /// sizing family is an ideal tree of the smallest buffer, any other net is timed
    /// unbuffered at its real gain; a flop output reads its table, or a tree where that is
    /// faster), no wire, no buffered-net model; region covers price arcs with [`CellLine`] at
    /// `timing.gain_target` with the fanout term.
    M1,
}

impl StepModel {
    /// The name of the model, in notes and in the output of the step.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            StepModel::M1 => "m1",
        }
    }

    /// The delay mode of the provider.
    #[must_use]
    pub fn delay_mode(self) -> DelayMode {
        match self {
            StepModel::M1 => DelayMode::Gain,
        }
    }

    /// The wire model of the provider.
    #[must_use]
    pub fn wire(self) -> Box<dyn WireModel> {
        match self {
            StepModel::M1 => Box::new(NoWire),
        }
    }

    /// The arc model of a region cover: `CellLine::new(libs, lib, timing.gain_target, true)`.
    #[must_use]
    pub fn region_model(self, libs: &LibSet, lib: &MatchLib, timing: &TimingKnobs) -> CellLine {
        match self {
            StepModel::M1 => CellLine::new(libs, lib, timing.gain_target, true),
        }
    }

    /// One `APP1439` note per knob the step was given that the model fixes, in the order
    /// `map.gain`, `map.fanout_term`, `timing.buffered`, `timing.delay_calc`, `timing.wire`. A
    /// knob given the value of the model gets none: the value it is given is the one that is
    /// used. `timing` holds the gain target the step reads (its default when it is not given).
    #[must_use]
    pub fn notes(self, knobs: &KnobValues, timing: &TimingKnobs) -> Vec<Diagnostic> {
        let target = show(&KnobValue::Float(timing.gain_target));
        let fixed: [(&str, KnobValue, String); 5] = match self {
            StepModel::M1 => [
                (
                    "map.gain",
                    KnobValue::Float(timing.gain_target),
                    format!("`timing.gain_target` = {target}"),
                ),
                ("map.fanout_term", KnobValue::Bool(true), "true".to_owned()),
                (
                    "timing.buffered",
                    KnobValue::Str("off".to_owned()),
                    "\"off\"".to_owned(),
                ),
                (
                    "timing.delay_calc",
                    KnobValue::Str("gain".to_owned()),
                    "\"gain\"".to_owned(),
                ),
                (
                    "timing.wire",
                    KnobValue::Str("none".to_owned()),
                    "\"none\"".to_owned(),
                ),
            ],
        };
        let mut out = Vec::new();
        for (name, value, text) in fixed {
            if !knobs.is_given(name) {
                continue;
            }
            let Some(given) = knobs.get(name) else {
                continue;
            };
            if *given == value {
                continue;
            }
            out.push(
                Diagnostic::new(
                    STEP_MODEL_FIXES,
                    format!(
                        "the step times with the model `{}`, which fixes `{name}` at {text}; the value `{}` given for the step is not used",
                        self.name(),
                        show(given)
                    ),
                )
                .with_payload(serde_json::json!({
                    "model": self.name(), "knob": name, "given": show(given), "fixed": text,
                })),
            );
        }
        out
    }

    /// The error of the timer of this model as one distance in ps: `None`. The error of M1
    /// against the judge is a bias that grows with the path (the design page gives the
    /// measurements); a fixed band of its largest value takes whole designs into one region and
    /// loses area and period, so the epsilon of `wns_range` stays `map.critical_range` times the
    /// worst slack (`SYN0465`).
    #[must_use]
    pub fn measured_error(self) -> Option<TimerError> {
        match self {
            StepModel::M1 => None,
        }
    }
}

/// The text of a knob value in a message.
fn show(v: &KnobValue) -> String {
    match v {
        KnobValue::Bool(b) => b.to_string(),
        KnobValue::Int(i) => i.to_string(),
        KnobValue::Float(f) => f.to_string(),
        KnobValue::Str(s) => s.clone(),
        KnobValue::Map(m) => format!("{m:?}"),
        KnobValue::List(l) => l.join(","),
        KnobValue::Unset => "unset".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m1_is_the_gain_mode_without_a_wire() {
        assert_eq!(StepModel::M1.name(), "m1");
        assert_eq!(StepModel::M1.delay_mode(), DelayMode::Gain);
        assert_eq!(StepModel::M1.wire().name(), "none");
        assert!(StepModel::M1.measured_error().is_none());
    }

    #[test]
    fn a_knob_at_the_value_of_the_model_gets_no_note() {
        let mut k = KnobValues::new();
        k.insert("timing.gain_target".into(), KnobValue::Float(4.0));
        k.insert("map.gain".into(), KnobValue::Float(4.0));
        k.insert("map.fanout_term".into(), KnobValue::Bool(true));
        k.insert("timing.buffered".into(), KnobValue::Str("off".into()));
        let notes = StepModel::M1.notes(&k, &TimingKnobs::default());
        assert_eq!(notes, Vec::<Diagnostic>::new());
    }
}
