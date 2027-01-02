//! The switch of the self-checks of a run, `run.self_check`.
//!
//! It lives here, below the crates that read it (the synthesis passes, the optimisers, the
//! timer), so that each reads the one definition.

craft_api::knobs! {
    /// The switch of the self-checks of a run.
    pub struct RunSelfCheck in "run" {
        /// Run the self-checks of our own work: the check of every pass against its input on
        /// random patterns, the verifiers of the IRs between passes, the comparison of the
        /// lowering with the reference evaluator, the read-back of the netlist and the checks
        /// of the optimizers. A self-check that runs rejects the result on a proven difference.
        /// Off by default: a production run does not pay for them. Tests, CI and the benchmarks
        /// set it on. Turning it off gives the note `SYN0005` for each pass. This is a check of
        /// our own work, not sign-off. The proofs that decide a merge or a replacement are the
        /// algorithm, not a self-check, and run whatever this says.
        self_check: bool = false, any, proposed, experimental, semantic;
    }
}

/// True when the self-checks run: the knob `run.self_check`.
///
/// # Errors
/// `API0003` for a knob that is missing or has a bad value.
pub fn self_check_on(
    knobs: &craft_api::knob::KnobValues,
) -> Result<bool, craft_api::diag::Diagnostic> {
    use craft_api::knob::Knobs as _;
    Ok(RunSelfCheck::from_values(knobs)?.self_check)
}

/// Whether the self-checks run, for a value that the commands of many contracts hold (the
/// timer): the knob when the command names it (`run.self_check` is in its knob list), off
/// when it does not. A command that does not name the knob runs no self-check; the default of
/// the knob is off as well.
///
/// # Errors
/// `API0003` for a knob that has a bad value.
pub fn self_check_requested(
    knobs: &craft_api::knob::KnobValues,
) -> Result<bool, craft_api::diag::Diagnostic> {
    if knobs.get("run.self_check").is_none() {
        return Ok(false);
    }
    self_check_on(knobs)
}
