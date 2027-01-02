//! The regime the timer reads for a view of a netlist: the delay model and the wire model that
//! one [`crate::view::Timing`] is built with.
//!
//! The gain regime times each arc with the fitted line at its actual stage gain, unclamped; a
//! net whose load is above `timing.gain_target` times the input capacitance of the largest cell
//! of its driver's sizing family is an ideal tree of the smallest buffer (Sutherland, Sproull and
//! Harris 1999), and any other net is timed unbuffered at its real gain; a flop output reads its
//! table, or a tree where that is faster, and the output slew follows the input slew. It has no
//! wire and no buffered-net model. A netlist with no position is read in this regime.
//!
//! The placed regime takes the timer knobs as the reader gives them; a view is placed when a
//! cell has a position at the placement it is read at ([`regime`]).

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValue, KnobValues};
use craft_core::id::InstId;
use craft_db::{Design, MasterRef, PlacementView};

use crate::TimingKnobs;
use crate::codes::STEP_MODEL_FIXES;

/// The name of the model of the gain regime, in notes and in the output of a step.
pub const GAIN_MODEL: &str = "m1";

/// A knob that a model fixes: the value it is fixed at and the text that names it in a note.
#[derive(Clone, Debug, PartialEq)]
pub struct Fixed {
    /// The knob.
    pub name: &'static str,
    /// The value the model uses.
    pub value: KnobValue,
    /// How the note names the value.
    pub text: String,
}

/// One `APP1439` note per knob of `fixed` that `knobs` gives another value than the model's,
/// in the order of `fixed`. A knob that is not given, or given the value of the model, gets
/// none: the value it has is the one that is used.
#[must_use]
pub fn fixed_notes(model: &str, knobs: &KnobValues, fixed: &[Fixed]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for f in fixed {
        if !knobs.is_given(f.name) {
            continue;
        }
        let Some(given) = knobs.get(f.name) else {
            continue;
        };
        if *given == f.value {
            continue;
        }
        let shown = show(given);
        out.push(
            Diagnostic::new(
                STEP_MODEL_FIXES,
                format!(
                    "the step times with the model `{model}`, which fixes `{}` at {}; the value `{shown}` given for the step is not used",
                    f.name, f.text
                ),
            )
            .with_payload(serde_json::json!({
                "model": model, "knob": f.name, "given": shown, "fixed": f.text,
            })),
        );
    }
    out
}

/// The text of a knob value in a message.
#[must_use]
pub fn show(v: &KnobValue) -> String {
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

/// The name of the model of the placed regime, in notes and in the output of a step.
pub const PLACED_MODEL: &str = "placed";

/// The regime of a view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Regime {
    /// The gain mode of the timer, no wire, no buffered-net model.
    Gain,
    /// The timer knobs as the reader gives them (the delays from the tables, the wire from the
    /// positions): what the repair commands read.
    Placed,
}

/// The regime of a view of `d` at the positions of `at`: the placed regime when a cell has a
/// position there, the gain regime otherwise. It scans the instances until the first position.
#[must_use]
pub fn regime(d: &Design, at: &dyn PlacementView) -> Regime {
    let placed = (0..d.insts.len()).any(|i| {
        *d.insts.alive.get(i)
            && matches!(*d.insts.master.get(i), MasterRef::LibCell(_))
            && at.inst_place(InstId::new(i)).is_some()
    });
    if placed { Regime::Placed } else { Regime::Gain }
}

impl Regime {
    /// The name of the model of the regime.
    #[must_use]
    pub fn model(self) -> &'static str {
        match self {
            Regime::Gain => GAIN_MODEL,
            Regime::Placed => PLACED_MODEL,
        }
    }

    /// The knobs of the timer that the regime fixes, in the order `timing.buffered`,
    /// `timing.delay_calc`, `timing.wire`: the one list of them (`Regime::knobs` applies the
    /// last two; the timer is built without the buffered-net model).
    #[must_use]
    pub fn fixed(self) -> Vec<Fixed> {
        match self {
            Regime::Gain => ["off", "gain", "none"]
                .into_iter()
                .zip(["timing.buffered", "timing.delay_calc", "timing.wire"])
                .map(|(v, name)| Fixed {
                    name,
                    value: KnobValue::Str(v.to_owned()),
                    text: format!("\"{v}\""),
                })
                .collect(),
            Regime::Placed => Vec::new(),
        }
    }

    /// The knobs of the region cover that the gain regime fixes: `map.gain` at
    /// `timing.gain_target` (`gain_target` is the value the step reads) and `map.fanout_term`
    /// at true, in that order.
    #[must_use]
    pub fn cover_fixed(gain_target: f64) -> Vec<Fixed> {
        vec![
            Fixed {
                name: "map.gain",
                value: KnobValue::Float(gain_target),
                text: format!(
                    "`timing.gain_target` = {}",
                    show(&KnobValue::Float(gain_target))
                ),
            },
            Fixed {
                name: "map.fanout_term",
                value: KnobValue::Bool(true),
                text: "true".to_owned(),
            },
        ]
    }

    /// The `APP1439` notes of a view in this regime: one per knob it fixes that `knobs` gives
    /// another value.
    #[must_use]
    pub fn notes(self, knobs: &KnobValues) -> Vec<Diagnostic> {
        fixed_notes(self.model(), knobs, &self.fixed())
    }

    /// The knobs of the timer of this regime: `timing.delay_calc` and `timing.wire` are the
    /// regime's, every other knob is the caller's.
    #[must_use]
    pub fn knobs(self, knobs: &TimingKnobs) -> TimingKnobs {
        let mut k = knobs.clone();
        match self {
            Regime::Gain => {
                "none".clone_into(&mut k.wire);
                "gain".clone_into(&mut k.delay_calc);
            }
            Regime::Placed => {}
        }
        k
    }
}
