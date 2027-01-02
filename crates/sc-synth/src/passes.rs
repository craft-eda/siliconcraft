//! What the synthesis subjects (`WordSubject`, `BitSubject`) tell the pass runner of `craft-pass`:
//! their codes and their self-check knobs.

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValues, Knobs as _};
use craft_pass::{SelfCheck, SubjectCodes};

use crate::codes::{SYN0001, SYN0002, SYN0005, SYN0006};
use crate::knobs::SynthKnobs;

/// The runner codes of both synthesis IRs. The metrics of a pass are `synth.<pass>.*`.
#[must_use]
pub fn runner_codes() -> SubjectCodes {
    SubjectCodes {
        metric_prefix: "synth",
        bad_input: SYN0006,
        bad_result: SYN0001,
        mismatch: SYN0002,
        unchecked: SYN0005,
    }
}

/// The self-check of `run.self_check` and `synth.self_check_patterns`.
///
/// # Errors
/// `API0003` for a knob that is missing or has a bad value.
pub(crate) fn self_check(knobs: &KnobValues) -> Result<SelfCheck, Diagnostic> {
    let k = SynthKnobs::from_values(knobs)?;
    Ok(SelfCheck {
        on: crate::knobs::self_check_on(knobs)?,
        patterns: u32::try_from(k.self_check_patterns).unwrap_or(u32::MAX),
    })
}
