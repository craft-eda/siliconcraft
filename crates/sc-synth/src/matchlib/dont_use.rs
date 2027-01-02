//! The cells that synthesis must not choose: the Liberty `dont_use` flag and the knob
//! `synth.dont_use`.
//!
//! A pattern of the knob is a name pattern with `*` for any run of characters, `?` for one
//! character and `\` to make the next character plain (the matcher of `craft_text::glob`). A
//! pattern matches the whole cell name. An empty pattern and a pattern that ends in a lone
//! `\` are not valid.

use craft_api::diag::{API0003, Diagnostic};
use craft_api::knob::{KnobValue, KnobValues};
use craft_db::library::Master;
use craft_text::glob::Pattern;

use crate::codes::{SYN0302, SYN0303, SYN0305};

/// The compiled patterns of `synth.dont_use`.
#[derive(Clone, Debug, Default)]
pub struct DontUse {
    patterns: Vec<Pattern>,
}

/// Why a cell is not usable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// A pattern of `synth.dont_use` matches the name: the user's own choice.
    Pattern,
    /// The Liberty `dont_use` flag is set.
    Flag,
    /// The cell has a special purpose (isolation, level shifting, always-on supply, retention,
    /// power switching or a backup supply pin), so it is no general-purpose cell.
    Special,
}

impl Reason {
    /// The reason as it reads in a message.
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Reason::Pattern => "a pattern of `synth.dont_use` matches it",
            Reason::Flag => "its Liberty `dont_use` flag is set",
            Reason::Special => {
                "it is a special-purpose cell: isolation, level shifter, always-on, retention, power switch or backup supply"
            }
        }
    }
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
        match values.get(name) {
            Some(KnobValue::List(l)) => DontUse::new(l),
            Some(_) => Err(vec![Diagnostic::new(
                API0003,
                format!("knob `{name}` has a value of the wrong type"),
            )]),
            None => Err(vec![Diagnostic::new(
                API0003,
                format!("knob `{name}` has no value"),
            )]),
        }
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

    /// The note `SYN0302` when a cell that the RTL instantiates by name is not usable because of
    /// the Liberty flag or a pattern, `SYN0305` when it has a special purpose, else `None`. The
    /// cell stays in the design, because an explicit choice wins over `dont_use`; `instance`
    /// names the RTL instance for the message.
    #[must_use]
    #[doc(hidden)]
    pub fn fixed_cell_note(&self, m: &Master, instance: &str) -> Option<Diagnostic> {
        let why = unusable_reason(m, self)?;
        let code = if why == Reason::Special {
            SYN0305
        } else {
            SYN0302
        };
        Some(Diagnostic::new(
            code,
            format!(
                "instance `{instance}` of the RTL is the cell `{}`, which is not usable ({}); it stays as written",
                m.name,
                why.text()
            ),
        ))
    }
}

pub(crate) fn invalid(g: &str) -> Option<&'static str> {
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

/// Why synthesis may not choose the cell, or `None` when it may. A pattern of the knob comes
/// before the Liberty flag as the reason, because it is the user's own choice, and the flag
/// before the special purposes of the cell.
#[must_use]
pub fn unusable_reason(m: &Master, d: &DontUse) -> Option<Reason> {
    if d.matches(&m.name) {
        Some(Reason::Pattern)
    } else if m.dont_use {
        Some(Reason::Flag)
    } else if !m.special.is_empty() {
        Some(Reason::Special)
    } else {
        None
    }
}

/// Whether synthesis may choose the cell: its Liberty `dont_use` flag is off, no pattern of
/// the knob matches its name and it has no special purpose (`Master::special`).
#[must_use]
pub fn usable(m: &Master, d: &DontUse) -> bool {
    unusable_reason(m, d).is_none()
}
