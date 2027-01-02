//! The pass runner: the one way a pass runs.
//!
//! [`run_pass`] does, in order:
//!
//! 1. verifies the input ([`Subject::verify`]), and refuses a bad one with the code
//!    `bad_input` of the subject. The verifiers are self-checks: they and the comparison of
//!    step 5 run with `run.self_check` only, which is off by default. A pass that needs a
//!    property of its input (an acyclic Bit IR, say) tests it itself;
//! 2. keeps the input as an explicit value ([`Subject::save`], a clone unless the subject says
//!    otherwise): the input of a pass is
//!    never read from a journal, because several passes of a command run on one working
//!    subject and the command commits once;
//! 3. runs the [`Pass`];
//! 4. verifies the result (with the self-check on), and refuses a bad one with `bad_result`. The whole subject is
//!    verified, unless [`Subject::touched`] names no unit: the result then holds the rows of
//!    the input, which passed, so the verifier is not run (a debug build runs it and asserts);
//! 5. checks the result against the input through a [`Check`], on the pattern count of the
//!    self-check knobs of the subject, unless the self-check is off (the `unchecked` note says
//!    that the verifiers and the comparison were skipped) or the pass is [`CheckKind::Exempt`];
//! 6. records the size metrics before and after, and the work, and charges the job.
//!
//! Any failure restores the subject to its state before the call. The check is a check of our
//! own work. Sign-off is the external checker.
//!
//! A pass has no clock: its cost is work units, which are the same on every machine.

use craft_api::diag::{Code, Diagnostic, Severity};
use craft_api::knob::KnobValues;
use craft_kernel::Env;

use crate::meta::{CheckKind, PassMeta};

/// The codes a subject gives the runner. The runner knows no IR, so the IR names its own.
#[derive(Debug, Clone)]
pub struct SubjectCodes {
    /// The prefix of the metrics of a pass: `<prefix>.<pass>.<name>`.
    pub metric_prefix: &'static str,
    /// The input fails the verifier.
    pub bad_input: Code,
    /// The result fails the verifier.
    pub bad_result: Code,
    /// The result does not refine the input.
    pub mismatch: Code,
    /// Note: the result was not compared with the input.
    pub unchecked: Code,
}

/// Whether and how a subject is compared with its input, from the knobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfCheck {
    /// Compare the result with the input.
    pub on: bool,
    /// The number of patterns of the comparison.
    pub patterns: u32,
}

/// The IR a pass edits, with what the runner needs to know about it.
pub trait Subject: Clone {
    /// The diagnostics of the IR verifier. Errors make the IR bad.
    fn verify(&self) -> Vec<Diagnostic>;

    /// Size metrics, as `(name, value)` in a fixed order. The runner records them before and
    /// after the pass as `<prefix>.<pass>.<name>_before` and `<prefix>.<pass>.<name>_after`.
    fn metrics(&self) -> Vec<(&'static str, f64)>;

    /// The size of the subject in work units. One run of the subject on one pattern costs this
    /// much, and the whole subject is charged, not the part a pass touched.
    fn work(&self) -> u64;

    /// The units of the subject that differ from `since`, an older clone of it, sorted, or
    /// `None` when they are not known (then the whole subject counts as touched). A unit is
    /// a chunk of rows of the IR (`craft_db::unit`), by construction of the copy-on-write storage:
    /// a unit that is not listed holds the same rows in both values. Everything the verifier
    /// reads must be covered: a subject that holds more than the IR (region tables, library
    /// sets, options) returns `None` when one of them differs.
    fn touched(&self, since: &Self) -> Option<Vec<u32>>;

    /// The codes of the runner for this IR.
    fn codes() -> SubjectCodes;

    /// The self-check settings from the knob values of the step.
    ///
    /// # Errors
    /// `API0003` for a knob that is missing or has a bad value.
    fn self_check(knobs: &KnobValues) -> Result<SelfCheck, Diagnostic>;

    /// Whether the subject holds an op of one of `kinds` (the names of op kinds of its IR). The
    /// runner asks it for a pass that declares `PassMeta::input_kinds`, and does not run the
    /// pass when the answer is no. The default says yes, so a subject that does not answer
    /// never skips a pass. An implementation scans in parallel per unit of the subject and
    /// answers the same at any thread count.
    fn holds_kinds(&self, _kinds: &[&str]) -> bool {
        true
    }

    /// The value the runner keeps as the input of a pass, for the check and for a restore.
    /// A subject whose clone is the whole input keeps the default, a clone. A subject that
    /// edits a store with a journal (the netlist in the database) pins the journal here, so
    /// that [`Subject::restore`] can take the edit back, and returns a frozen copy to compare
    /// with.
    #[must_use]
    fn save(&mut self) -> Self {
        self.clone()
    }

    /// Puts the subject back as it was when [`Subject::save`] gave `saved`, after a failed
    /// pass. The default replaces the subject by the saved value.
    ///
    /// # Errors
    /// A diagnostic when the subject could not be put back; the runner adds it to the error of
    /// the pass, so no message promises a rollback that failed.
    fn restore(&mut self, saved: Self) -> Result<(), Diagnostic> {
        *self = saved;
        Ok(())
    }

    /// The pass was kept: lets go of what [`Subject::save`] pinned. The default has nothing
    /// to release.
    ///
    /// # Errors
    /// A diagnostic when what `save` pinned could not be released; the runner fails the pass
    /// with it.
    fn keep(&mut self, _saved: Self) -> Result<(), Diagnostic> {
        Ok(())
    }
}

/// A pass on a subject.
pub trait Pass<S: Subject> {
    /// What the pass hands to the check of its own result: the facts it proved and applied, the
    /// edits it made. It is returned by one run and read by the check of that run only, so a
    /// record of an earlier run cannot be read. `()` for a pass whose check needs nothing.
    type Evidence;

    /// The static description of the pass.
    fn meta(&self) -> PassMeta;

    /// Edits `subject` in place and returns the evidence of the check.
    ///
    /// # Errors
    /// Any diagnostic that makes the pass fail. The runner restores the subject.
    fn run(&mut self, subject: &mut S, env: &mut Env) -> Result<Self::Evidence, Diagnostic>;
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

/// The check of the result of a pass: whether the result refines the input.
///
/// `T` is the subject of the result: the same as `S` for a pass that edits its subject, another
/// one for a [`Transition`], which changes the IR.
pub trait Check<S, T = S> {
    /// The evidence of the pass that this check reads; the runner takes it from the same run.
    type Evidence;

    /// Compares `after` with `before` on `patterns` patterns drawn from `env`, given the
    /// `evidence` of the run that made `after`.
    ///
    /// Returns the values that do not refine (empty when `after` refines `before`), in a
    /// fixed order. An output that stays open within the budget is a note or warning the check
    /// emits itself and no mismatch.
    ///
    /// # Errors
    /// The codes of the subject for a pair that cannot be paired or an output that cannot be
    /// evaluated, and the error of a claim that is open or refuted.
    fn check(
        &self,
        before: &S,
        after: &T,
        evidence: &Self::Evidence,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic>;

    /// The work of the check in work units, which the runner charges to the job once, before
    /// [`Check::check`] runs (a check never charges its own work). `charged` is the work the
    /// runner charged for the pass and `patterns` the pattern count of the self-check. The
    /// default is every pattern costing as much as the pass, `charged` times `patterns`; a
    /// check whose pattern count is a knob of its own (`check.sim_words`) or whose size is
    /// not the one of the pass says so here.
    ///
    /// # Errors
    /// `API0003` for a knob that is missing or has a bad value.
    fn cost(
        &self,
        _before: &S,
        _after: &T,
        charged: u64,
        patterns: u32,
        _env: &Env,
    ) -> Result<u64, Diagnostic> {
        Ok(charged.saturating_mul(u64::from(patterns)))
    }
}

/// The check of a pass whose meta says [`CheckKind::Exempt`]: the runner never calls it, so it
/// finds nothing. It is the value to give `run_pass` for a pass with no evidence.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCheck;

impl<S, T> Check<S, T> for NoCheck {
    type Evidence = ();

    fn check(
        &self,
        _before: &S,
        _after: &T,
        (): &(),
        _env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        Ok(Vec::new())
    }
}

/// A pass that changes the IR: its input is a subject of one IR and its result a subject of
/// another (`lower`: Word to Bit, `techmap`: Bit to netlist). The runner is the one of
/// [`run_pass`] ([`run_transition`] shares its verifier, check, metrics and charge, through
/// `settle`): the input is verified, the pass runs, the result is verified and checked against
/// the input, and a failure takes back what the pass committed outside its result
/// ([`Transition::undo`]). The input is only read, so it is never restored.
pub trait Transition<S: Subject, T: Subject> {
    /// What the pass hands to the check of its own result, as [`Pass::Evidence`].
    type Evidence;

    /// The static description of the pass.
    fn meta(&self) -> PassMeta;

    /// The codes of the runner for this pass: the input is a subject of one IR and the result
    /// one of another, so the pass says which code each case raises.
    fn codes(&self) -> SubjectCodes;

    /// Makes the result from `from` and returns it with the evidence of the check. A result
    /// that lives in a store with a journal (the netlist) is either left pending and committed
    /// by [`Transition::keep`], or committed here and taken back by [`Transition::undo`]; the
    /// first leaves no trace of a failed pass.
    ///
    /// # Errors
    /// Any diagnostic that makes the pass fail. Nothing stays committed.
    fn run(&mut self, from: &S, env: &mut Env) -> Result<(T, Self::Evidence), Diagnostic>;

    /// The result was verified and checked: makes it final (commits what `run` left pending, or
    /// lets go of what it pinned). The default has nothing to do.
    ///
    /// # Errors
    /// A diagnostic when it could not be done; the runner takes the result back and fails.
    fn keep(&mut self, _to: &mut T, _env: &mut Env) -> Result<(), Diagnostic> {
        Ok(())
    }

    /// The pass failed after `run` made `to`: drops what `run` left pending and takes back what
    /// it committed. The default drops the result.
    ///
    /// # Errors
    /// A diagnostic when it could not be taken back; the runner adds it to the error.
    fn undo(&mut self, to: T) -> Result<(), Diagnostic> {
        drop(to);
        Ok(())
    }
}

/// What a pass run did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassReport {
    /// The name of the pass.
    pub pass: &'static str,
    /// The number of patterns of the check, 0 when it was off.
    pub patterns: u32,
    /// The work units charged to the job.
    pub work: u64,
    /// The number of units the pass changed ([`Subject::touched`]), `None` when not known.
    pub touched: Option<usize>,
    /// The pass did not run: the subject holds none of its `PassMeta::input_kinds`.
    pub skipped: bool,
}

/// The most mismatches a failed check reports.
const MAX_REPORTED: usize = 16;

/// Runs `pass` on `subject` as the module docs say.
///
/// # Errors
/// The `bad_input` code when the input is bad, `bad_result` when the result is bad,
/// `mismatch` when the result does not refine the input (the first mismatch is the error, the
/// others are emitted), whatever the check returns, `KRN0002` or `KRN0003` from the job,
/// `API0003` for a bad knob value, and whatever the pass returns. On any error `subject` is
/// as it was before the call.
pub fn run_pass<S, P, C>(
    env: &mut Env,
    pass: &mut P,
    subject: &mut S,
    check: &C,
) -> Result<PassReport, Diagnostic>
where
    S: Subject,
    P: Pass<S>,
    C: Check<S, S, Evidence = P::Evidence>,
{
    run_pass_at(env, 0, pass, subject, check)
}

/// [`run_pass`] for the pass at occurrence `occurrence` of its name in the pipeline (the one
/// [`craft_kernel::Env::pass_knobs_at`] gave): its metrics are `<prefix>.<pass>.<occurrence>.*`, the
/// first occurrence (0) keeps `<prefix>.<pass>.*`. Nothing about the occurrence stays in `env`.
///
/// # Errors
/// As [`run_pass`].
pub fn run_pass_at<S, P, C>(
    env: &mut Env,
    occurrence: u32,
    pass: &mut P,
    subject: &mut S,
    check: &C,
) -> Result<PassReport, Diagnostic>
where
    S: Subject,
    P: Pass<S>,
    C: Check<S, S, Evidence = P::Evidence>,
{
    let meta = pass.meta();
    if !meta.input_kinds.is_empty() && !subject.holds_kinds(meta.input_kinds) {
        // Nothing to do: no run, no metric, no event.
        return Ok(PassReport {
            pass: meta.name,
            patterns: 0,
            work: 0,
            touched: Some(0),
            skipped: true,
        });
    }
    let codes = S::codes();
    let self_check = S::self_check(&env.knobs)?;
    env.job.check()?;
    guard_input(env, subject, meta.name, &codes, self_check)?;
    let before = subject.save();
    match run_checked(
        env, occurrence, pass, &meta, subject, &before, check, &codes, self_check,
    ) {
        Ok(report) => {
            subject.keep(before)?;
            Ok(report)
        }
        Err(mut e) => {
            if let Err(r) = subject.restore(before) {
                e.message = format!(
                    "{}; the subject could not be put back: {}",
                    e.message, r.message
                );
                env.emit(r);
            }
            Err(e)
        }
    }
}

/// Runs the transition `pass` on `from` and returns the result with the report. The steps are
/// those of [`run_pass`] (they share `settle`); the result is another value, so no unit of it
/// is known to be untouched ([`PassReport::touched`] is `None`).
///
/// # Errors
/// As [`run_pass`]. On any error nothing the pass made stays: its result is handed to
/// [`Transition::undo`].
pub fn run_transition<S, T, P, C>(
    env: &mut Env,
    pass: &mut P,
    from: &S,
    check: &C,
) -> Result<(T, PassReport), Diagnostic>
where
    S: Subject,
    T: Subject,
    P: Transition<S, T>,
    C: Check<S, T, Evidence = P::Evidence>,
{
    run_transition_at(env, 0, pass, from, check)
}

/// [`run_transition`] for the pass at occurrence `occurrence` of its name ([`run_pass_at`]).
///
/// # Errors
/// As [`run_pass`].
pub fn run_transition_at<S, T, P, C>(
    env: &mut Env,
    occurrence: u32,
    pass: &mut P,
    from: &S,
    check: &C,
) -> Result<(T, PassReport), Diagnostic>
where
    S: Subject,
    T: Subject,
    P: Transition<S, T>,
    C: Check<S, T, Evidence = P::Evidence>,
{
    let meta = pass.meta();
    let codes = pass.codes();
    let self_check = S::self_check(&env.knobs)?;
    env.job.check()?;
    guard_input(env, from, meta.name, &codes, self_check)?;
    let (mut to, evidence) = pass.run(from, env)?;
    // The work of a transition is the work of its input: the result is made by that work.
    let settled = settle(
        env, occurrence, &meta, from, &to, None, false, &evidence, check, &codes, self_check,
    )
    .and_then(|report| pass.keep(&mut to, env).map(|()| report));
    match settled {
        Ok(report) => Ok((to, report)),
        Err(mut e) => {
            if let Err(r) = pass.undo(to) {
                e.message = format!(
                    "{}; the result could not be taken back: {}",
                    e.message, r.message
                );
                env.emit(r);
            }
            Err(e)
        }
    }
}

/// Verifies the input of a pass (with the self-check on) and refuses a bad one.
fn guard_input<S: Subject>(
    env: &mut Env,
    subject: &S,
    pass: &str,
    codes: &SubjectCodes,
    self_check: SelfCheck,
) -> Result<(), Diagnostic> {
    // The verifiers of the contract are self-checks: they run with `run.self_check` only.
    let input_errors = if self_check.on {
        errors(&subject.verify())
    } else {
        Vec::new()
    };
    if input_errors.is_empty() {
        Ok(())
    } else {
        Err(refuse(env, input_errors, pass, "input", &codes.bad_input))
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the private step of run_pass with its already resolved inputs"
)]
fn run_checked<S, P, C>(
    env: &mut Env,
    occurrence: u32,
    pass: &mut P,
    meta: &PassMeta,
    subject: &mut S,
    before: &S,
    check: &C,
    codes: &SubjectCodes,
    self_check: SelfCheck,
) -> Result<PassReport, Diagnostic>
where
    S: Subject,
    P: Pass<S>,
    C: Check<S, S, Evidence = P::Evidence>,
{
    let evidence = pass.run(subject, env)?;
    let touched = subject.touched(before);
    settle(
        env, occurrence, meta, before, subject, touched, true, &evidence, check, codes, self_check,
    )
}

/// The steps after the pass ran, for a pass that edits its subject and for a transition: the
/// verifier of the result, the charge, the check against the input, the metrics. `touched` is
/// the units the pass changed, when the IR is the same on both sides and they are known.
/// `charge_result` adds the work of the result to the charge: a pass that edits its subject
/// does, a transition does not.
#[allow(
    clippy::too_many_arguments,
    reason = "the private step of both runners with their already resolved inputs"
)]
fn settle<S, T, E, C>(
    env: &mut Env,
    occurrence: u32,
    meta: &PassMeta,
    before: &S,
    after: &T,
    touched: Option<Vec<u32>>,
    charge_result: bool,
    evidence: &E,
    check: &C,
    codes: &SubjectCodes,
    self_check: SelfCheck,
) -> Result<PassReport, Diagnostic>
where
    S: Subject,
    T: Subject,
    C: Check<S, T, Evidence = E>,
{
    let name = meta.name;
    let output_errors = if !self_check.on {
        Vec::new()
    } else if matches!(&touched, Some(units) if units.is_empty()) {
        // The rows are those of the verified input.
        debug_assert!(
            errors(&after.verify()).is_empty(),
            "pass {name} touched no unit"
        );
        Vec::new()
    } else {
        errors(&after.verify())
    };
    if !output_errors.is_empty() {
        return Err(refuse(
            env,
            output_errors,
            name,
            "result",
            &codes.bad_result,
        ));
    }
    let cost = before
        .work()
        .saturating_add(if charge_result { after.work() } else { 0 });
    if !meta.charges_own_work {
        env.job.charge(cost)?;
    }
    let mut work = cost;
    let mut patterns = 0u32;
    let structural = matches!(meta.check, CheckKind::Structural);
    if matches!(meta.check, CheckKind::Exempt { .. }) {
        // The reason is in help; there is nothing to compare and nothing to note.
    } else if self_check.on {
        patterns = self_check.patterns;
        let check_cost = check.cost(before, after, cost, patterns, env)?;
        env.job.charge(check_cost)?;
        work = work.saturating_add(check_cost);
        let mut found = check.check(before, after, evidence, env, patterns)?;
        if !found.is_empty() {
            found.truncate(MAX_REPORTED);
            let mut diags = found
                .iter()
                .map(|m| mismatch_diag(&codes.mismatch, name, m, structural));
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
            codes.unchecked.clone(),
            format!("pass {name} was not compared with its input"),
        ));
    }
    record(
        env,
        codes.metric_prefix,
        &pass_key(name, occurrence),
        before,
        after,
        patterns,
        work,
    );
    Ok(PassReport {
        pass: name,
        patterns,
        work,
        touched: touched.map(|u| u.len()),
        skipped: false,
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
fn refuse(env: &mut Env, errs: Vec<Diagnostic>, pass: &str, side: &str, code: &Code) -> Diagnostic {
    let n = errs.len();
    for d in errs {
        env.emit(d);
    }
    Diagnostic::new(
        code.clone(),
        format!("the {side} of pass {pass} fails the verifier with {n} errors"),
    )
    .with_payload(serde_json::json!({ "pass": pass, "errors": n }))
}

/// The diagnostic of one mismatch. A structural check compares no pattern, so its message and
/// payload name none.
fn mismatch_diag(code: &Code, pass: &str, m: &Mismatch, structural: bool) -> Diagnostic {
    if structural {
        return Diagnostic::new(
            code.clone(),
            format!(
                "pass {pass} changed {} of {}: before {}, after {}",
                m.what, m.unit, m.before, m.after
            ),
        )
        .with_payload(serde_json::json!({
            "pass": pass,
            "unit": m.unit,
            "what": m.what,
            "before": m.before,
            "after": m.after,
        }));
    }
    Diagnostic::new(
        code.clone(),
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

/// The name of a pass in the metric keys: the first occurrence keeps the id, the k-th adds `.k`.
fn pass_key(pass: &str, occurrence: u32) -> String {
    match occurrence {
        0 => pass.to_owned(),
        k => format!("{pass}.{k}"),
    }
}

fn record<S: Subject, T: Subject>(
    env: &mut Env,
    prefix: &str,
    pass: &str,
    before: &S,
    after: &T,
    patterns: u32,
    work: u64,
) {
    for (n, v) in before.metrics() {
        env.events
            .metric(None, &format!("{prefix}.{pass}.{n}_before"), v);
    }
    for (n, v) in after.metrics() {
        env.events
            .metric(None, &format!("{prefix}.{pass}.{n}_after"), v);
    }
    env.events.metric(
        None,
        &format!("{prefix}.{pass}.self_check_patterns"),
        f64::from(patterns),
    );
    // Work units are exact in a float up to 2^53, far above any budget.
    #[allow(clippy::cast_precision_loss)]
    env.events
        .metric(None, &format!("{prefix}.{pass}.work"), work as f64);
}
