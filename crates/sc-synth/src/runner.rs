//! The pass runner: the one way a synthesis pass runs.
//!
//! [`run_pass`] does, in order:
//!
//! 1. verifies the input ([`Subject::verify`]), and refuses a bad one with `SYN0006`;
//! 2. runs the [`Pass`];
//! 3. verifies the result, and refuses a bad one with `SYN0001`;
//! 4. self-checks the result against the input through a [`Refinement`], on
//!    `synth.self_check_patterns` fixed-seed patterns, unless `synth.self_check` is off
//!    (`SYN0005`);
//! 5. records the size metrics before and after, and the work, and charges the job.
//!
//! Any failure restores the subject to its state before the call. The self-check is a check of
//! our own work. Sign-off is the external checker.
//!
//! A pass has no clock: its cost is work units, which are the same on every machine.

use sc_api::diag::{Diagnostic, Severity};
use sc_kernel::Env;

use crate::codes::{SYN0001, SYN0002, SYN0005, SYN0006};
use crate::knobs::SynthKnobs;
use sc_api::knob::Knobs as _;

/// The IR a pass edits, with what the runner needs to know about it.
pub trait Subject: Clone {
    /// The diagnostics of the IR verifier. Errors make the IR bad.
    fn verify(&self) -> Vec<Diagnostic>;

    /// Size metrics, as `(name, value)` in a fixed order. The runner records them before and
    /// after the pass as `synth.<pass>.<name>_before` and `synth.<pass>.<name>_after`.
    fn metrics(&self) -> Vec<(&'static str, f64)>;

    /// The size of the IR in work units. One run of the IR on one pattern costs this much.
    fn work(&self) -> u64;
}

/// A synthesis pass.
pub trait Pass<S> {
    /// The name of the pass, used in metric names and messages: lower case, no dots.
    fn name(&self) -> &'static str;

    /// Edits `subject` in place.
    ///
    /// # Errors
    /// Any diagnostic that makes the pass fail. The runner restores the subject.
    fn run(&mut self, subject: &mut S, env: &mut Env) -> Result<(), Diagnostic>;
}

/// One value that does not refine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    /// The unit that was compared, such as a module name.
    pub unit: String,
    /// What was compared inside the unit, such as an output name.
    pub what: String,
    /// The index of the first pattern that shows it.
    pub pattern: u32,
    /// The value before the pass, as text.
    pub before: String,
    /// The value after the pass, as text.
    pub after: String,
}

/// The self-check of one kind of IR: whether the result refines the input.
pub trait Refinement<S> {
    /// Compares `after` with `before` on `patterns` patterns drawn from `env`.
    ///
    /// Returns the values that do not refine (empty when `after` refines `before`), in a
    /// fixed order.
    ///
    /// # Errors
    /// `SYN0003` when the two sides cannot be paired, `SYN0004` when one cannot be evaluated.
    fn check(
        &self,
        before: &S,
        after: &S,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic>;
}

/// What a pass run did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassReport {
    /// The name of the pass.
    pub pass: &'static str,
    /// The number of patterns of the self-check, 0 when it was off.
    pub patterns: u32,
    /// The work units charged to the job.
    pub work: u64,
}

/// The most mismatches a failed self-check reports.
const MAX_REPORTED: usize = 16;

/// Runs `pass` on `subject` as the module docs say.
///
/// # Errors
/// `SYN0006` when the input is bad, `SYN0001` when the result is bad, `SYN0002` when the
/// result does not refine the input (the first mismatch is the error, the others are
/// emitted), `SYN0003` or `SYN0004` when the self-check cannot run, `KRN0002` or `KRN0003`
/// from the job, `API0003` for a bad knob value, and whatever the pass returns. On any
/// error `subject` is as it was before the call.
pub fn run_pass<S, P, R>(
    env: &mut Env,
    pass: &mut P,
    subject: &mut S,
    refinement: &R,
) -> Result<PassReport, Diagnostic>
where
    S: Subject,
    P: Pass<S>,
    R: Refinement<S>,
{
    let name = pass.name();
    let knobs = SynthKnobs::from_values(&env.knobs)?;
    env.job.check()?;
    let input_errors = errors(&subject.verify());
    if !input_errors.is_empty() {
        return Err(refuse(env, input_errors, name, "input", SYN0006));
    }
    let before = subject.clone();
    match run_checked(env, pass, subject, &before, refinement, &knobs) {
        Ok(report) => Ok(report),
        Err(e) => {
            *subject = before;
            Err(e)
        }
    }
}

fn run_checked<S, P, R>(
    env: &mut Env,
    pass: &mut P,
    subject: &mut S,
    before: &S,
    refinement: &R,
    knobs: &SynthKnobs,
) -> Result<PassReport, Diagnostic>
where
    S: Subject,
    P: Pass<S>,
    R: Refinement<S>,
{
    let name = pass.name();
    pass.run(subject, env)?;
    let output_errors = errors(&subject.verify());
    if !output_errors.is_empty() {
        return Err(refuse(env, output_errors, name, "result", SYN0001));
    }
    let cost = before.work().saturating_add(subject.work());
    env.job.charge(cost)?;
    let mut work = cost;
    let mut patterns = 0u32;
    if knobs.self_check {
        patterns = u32::try_from(knobs.self_check_patterns).unwrap_or(u32::MAX);
        let check_cost = cost.saturating_mul(u64::from(patterns));
        env.job.charge(check_cost)?;
        work = work.saturating_add(check_cost);
        let mut found = refinement.check(before, subject, env, patterns)?;
        if !found.is_empty() {
            found.truncate(MAX_REPORTED);
            let mut diags = found.iter().map(|m| mismatch_diag(name, m));
            let first = diags.next();
            for d in diags {
                env.emit(d);
            }
            if let Some(first) = first {
                return Err(first);
            }
        }
    } else {
        env.emit(Diagnostic::new(
            SYN0005,
            format!("pass {name} was not compared with its input"),
        ));
    }
    record(env, name, before, subject, patterns, work);
    Ok(PassReport {
        pass: name,
        patterns,
        work,
    })
}

fn errors(diags: &[Diagnostic]) -> Vec<Diagnostic> {
    diags
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .cloned()
        .collect()
}

/// Emits the verifier errors and gives the runner error that summarises them.
fn refuse(
    env: &mut Env,
    errs: Vec<Diagnostic>,
    pass: &str,
    side: &str,
    code: sc_api::diag::Code,
) -> Diagnostic {
    let n = errs.len();
    for d in errs {
        env.emit(d);
    }
    Diagnostic::new(
        code,
        format!("the {side} of pass {pass} fails the verifier with {n} errors"),
    )
    .with_payload(serde_json::json!({ "pass": pass, "errors": n }))
}

fn mismatch_diag(pass: &str, m: &Mismatch) -> Diagnostic {
    Diagnostic::new(
        SYN0002,
        format!(
            "pass {pass} changed {} of {} on pattern {}: before {}, after {}",
            m.what, m.unit, m.pattern, m.before, m.after
        ),
    )
    .with_payload(serde_json::json!({
        "pass": pass,
        "unit": m.unit,
        "what": m.what,
        "pattern": m.pattern,
        "before": m.before,
        "after": m.after,
    }))
}

fn record<S: Subject>(env: &mut Env, pass: &str, before: &S, after: &S, patterns: u32, work: u64) {
    for (n, v) in before.metrics() {
        env.events
            .metric(None, &format!("synth.{pass}.{n}_before"), v);
    }
    for (n, v) in after.metrics() {
        env.events
            .metric(None, &format!("synth.{pass}.{n}_after"), v);
    }
    env.events.metric(
        None,
        &format!("synth.{pass}.self_check_patterns"),
        f64::from(patterns),
    );
    // Work units are exact in a float up to 2^53, far above any budget.
    #[allow(clippy::cast_precision_loss)]
    env.events
        .metric(None, &format!("synth.{pass}.work"), work as f64);
}
