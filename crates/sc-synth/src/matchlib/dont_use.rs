//! The cells that synthesis must not choose: the Liberty `dont_use` flag and the knob
//! `synth.dont_use`.
//!
//! A pattern of the knob is a name pattern with `*` for any run of characters, `?` for one
//! character and `\` to make the next character plain (the matcher of `sc_io::glob`). A
//! pattern matches the whole cell name. An empty pattern and a pattern that ends in a lone
//! `\` are not valid.

use sc_api::diag::{API0003, Diagnostic};
use sc_api::knob::{KnobValue, KnobValues};
use sc_db::library::{Function, Master, PinDirection, PinUse};
use sc_io::glob::Pattern;

use crate::codes::{SYN0302, SYN0303};

/// The compiled patterns of `synth.dont_use`.
#[derive(Clone, Debug, Default)]
pub struct DontUse {
    patterns: Vec<Pattern>,
}

impl DontUse {
    /// No pattern: only the Liberty flag keeps a cell out.
    #[must_use]
    pub fn none() -> DontUse {
        DontUse::default()
    }

    /// Compiles the patterns of the knob.
    ///
    /// # Errors
    /// `SYN0303` for each pattern that is empty or ends in a lone `\`; the message names the
    /// position and the text.
    pub fn new(globs: &[String]) -> Result<DontUse, Vec<Diagnostic>> {
        let mut patterns = Vec::with_capacity(globs.len());
        let mut diags = Vec::new();
        for (i, g) in globs.iter().enumerate() {
            match invalid(g) {
                Some(why) => diags.push(
                    Diagnostic::new(
                        SYN0303,
                        format!(
                            "entry {i} of `synth.dont_use`, `{g}`, is not a valid pattern: {why}"
                        ),
                    )
                    .with_payload(serde_json::json!({ "index": i, "pattern": g })),
                ),
                None => patterns.push(Pattern::parse(g)),
            }
        }
        if diags.is_empty() {
            Ok(DontUse { patterns })
        } else {
            Err(diags)
        }
    }

    /// Reads the knob `synth.dont_use` from resolved knob values. A command that uses only this
    /// knob of the `synth` namespace declares just `synth.dont_use`, so the other knobs of
    /// `SynthKnobs` may be absent.
    ///
    /// # Errors
    /// `API0003` when the knob has no value or not a list, else the errors of [`DontUse::new`].
    pub fn from_knobs(values: &KnobValues) -> Result<DontUse, Vec<Diagnostic>> {
        let name = "synth.dont_use";
        let list = match values.get(name) {
            Some(KnobValue::List(l)) => l,
            Some(_) => {
                return Err(vec![Diagnostic::new(
                    API0003,
                    format!("knob `{name}` has a value of the wrong type"),
                )]);
            }
            None => {
                return Err(vec![Diagnostic::new(
                    API0003,
                    format!("knob `{name}` has no value"),
                )]);
            }
        };
        DontUse::new(list)
    }

    /// Whether a pattern matches the cell name.
    #[must_use]
    pub fn matches(&self, name: &str) -> bool {
        // The budget cannot run out in practice; running out would count as no match.
        let mut steps = u64::MAX;
        self.patterns
            .iter()
            .any(|p| p.matches(name, &mut steps) == Some(true))
    }

    /// The note `SYN0302` when a cell that the RTL instantiates by name is not usable, else
    /// `None`. The cell stays in the design; `instance` names the RTL instance for the message.
    #[must_use]
    pub fn fixed_cell_note(&self, m: &Master, instance: &str) -> Option<Diagnostic> {
        if usable(m, self) {
            return None;
        }
        let why = if m.dont_use {
            "its Liberty dont_use flag is set"
        } else {
            "a pattern of `synth.dont_use` matches it"
        };
        Some(Diagnostic::new(
            SYN0302,
            format!(
                "instance `{instance}` of the RTL is the cell `{}`, which is not usable ({why}); it stays",
                m.name
            ),
        ))
    }
}

fn invalid(g: &str) -> Option<&'static str> {
    if g.is_empty() {
        return Some("it is empty");
    }
    let mut chars = g.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.next().is_none() {
            return Some("it ends in a lone `\\`");
        }
    }
    None
}

/// Whether synthesis may choose the cell: its Liberty `dont_use` flag is off and no pattern of
/// the knob matches its name.
#[must_use]
pub fn usable(m: &Master, d: &DontUse) -> bool {
    !m.dont_use && !d.matches(&m.name)
}

/// The output pin of a cell without signal inputs that is constant `value`, as an index into
/// `Master::pins`. A cell with a signal or clock input, a sequential cell, a three-state
/// output and any output that is not constant do not qualify.
#[must_use]
pub fn tie_output(m: &Master, value: bool) -> Option<usize> {
    let has_input = m.pins.iter().any(|p| {
        matches!(p.direction, PinDirection::Input | PinDirection::Inout)
            && matches!(p.use_, PinUse::Signal | PinUse::Clock)
    });
    if has_input || m.seq.is_some() {
        return None;
    }
    m.pins.iter().position(|p| {
        p.direction == PinDirection::Output
            && p.use_ == PinUse::Signal
            && p.three_state.is_none()
            && p.function.as_ref().and_then(constant_of) == Some(value)
    })
}

/// The constant that a function gives, if it has no variable.
fn constant_of(f: &Function) -> Option<bool> {
    match f {
        Function::TruthTable { vars, bits } if vars.is_empty() => Some(bits & 1 == 1),
        _ => None,
    }
}
