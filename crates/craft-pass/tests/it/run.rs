//! The pass runner on a toy subject: its order of steps, its codes, its metrics and the
//! restore of the subject on every failure.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::cell::Cell;

use craft_api::diag::{API0003, Code, Diagnostic, Severity};
use craft_api::knob::{KnobValue, KnobValues};
use craft_kernel::{Env, Job};
use craft_pass::{
    Check, CheckKind, IrKind, Mismatch, OutputBy, Pass, PassMeta, SelfCheck, Subject, SubjectCodes,
    Transition, run_pass, run_pass_at, run_transition,
};

const TST0001: Code = Code::error("TST0001");
const TST0002: Code = Code::error("TST0002");
const TST0003: Code = Code::error("TST0003");
const TST0004: Code = Code::note("TST0004");
const TST0100: Code = Code::error("TST0100");

#[derive(Clone, Debug, PartialEq)]
struct Toy {
    value: i32,
    valid: bool,
}

impl Subject for Toy {
    fn verify(&self) -> Vec<Diagnostic> {
        if self.valid {
            vec![]
        } else {
            vec![Diagnostic::new(TST0100, "toy is invalid")]
        }
    }

    fn metrics(&self) -> Vec<(&'static str, f64)> {
        vec![("value", f64::from(self.value))]
    }

    fn work(&self) -> u64 {
        10
    }

    fn touched(&self, since: &Self) -> Option<Vec<u32>> {
        Some(if self == since { vec![] } else { vec![0] })
    }

    /// The toy holds the kind `pos` when its value is above 0 and `neg` when it is below.
    fn holds_kinds(&self, kinds: &[&str]) -> bool {
        kinds.iter().any(|k| match *k {
            "pos" => self.value > 0,
            "neg" => self.value < 0,
            _ => false,
        })
    }

    fn codes() -> SubjectCodes {
        SubjectCodes {
            metric_prefix: "toy",
            bad_input: TST0001,
            bad_result: TST0002,
            mismatch: TST0003,
            unchecked: TST0004,
        }
    }

    fn self_check(knobs: &KnobValues) -> Result<SelfCheck, Diagnostic> {
        let on = match knobs.get("toy.self_check") {
            Some(KnobValue::Bool(b)) => *b,
            _ => return Err(Diagnostic::new(API0003, "toy.self_check is missing")),
        };
        let patterns = match knobs.get("toy.patterns") {
            Some(KnobValue::Int(n)) => u32::try_from(*n).unwrap(),
            _ => return Err(Diagnostic::new(API0003, "toy.patterns is missing")),
        };
        Ok(SelfCheck { on, patterns })
    }
}

struct SetTo {
    value: i32,
    valid: bool,
    ran: Cell<bool>,
    fail: Option<Diagnostic>,
}

impl SetTo {
    fn new(value: i32) -> SetTo {
        SetTo {
            value,
            valid: true,
            ran: Cell::new(false),
            fail: None,
        }
    }
}

impl Pass<Toy> for SetTo {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("toy", "a toy pass", IrKind::Bit).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "toy.patterns",
            },
        })
    }

    fn run(&mut self, subject: &mut Toy, _: &mut Env) -> Result<(), Diagnostic> {
        self.ran.set(true);
        subject.value = self.value;
        subject.valid = self.valid;
        match self.fail.take() {
            Some(d) => Err(d),
            None => Ok(()),
        }
    }
}

/// A pass that needs a positive value in its subject.
struct NeedsPositive(SetTo);

impl Pass<Toy> for NeedsPositive {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        self.0.meta().with_input_kinds(&["pos"])
    }

    fn run(&mut self, subject: &mut Toy, env: &mut Env) -> Result<(), Diagnostic> {
        self.0.run(subject, env)
    }
}

/// Reports `n` mismatches when the value changed.
struct SameValue {
    n: usize,
    seen_patterns: Cell<Option<u32>>,
}

impl SameValue {
    fn new(n: usize) -> SameValue {
        SameValue {
            n,
            seen_patterns: Cell::new(None),
        }
    }
}

impl Check<Toy> for SameValue {
    type Evidence = ();

    fn check(
        &self,
        before: &Toy,
        after: &Toy,
        (): &(),
        _: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        self.seen_patterns.set(Some(patterns));
        if before.value == after.value {
            return Ok(vec![]);
        }
        Ok((0..self.n)
            .map(|i| Mismatch {
                unit: "toy".into(),
                what: format!("value {i}"),
                pattern: 3,
                before: before.value.to_string(),
                after: after.value.to_string(),
            })
            .collect())
    }
}

fn env() -> Env {
    let mut env = Env::default();
    env.knobs
        .insert("toy.self_check".into(), KnobValue::Bool(true));
    env.knobs.insert("toy.patterns".into(), KnobValue::Int(64));
    env.step = "t".into();
    env.seed = 7;
    env
}

fn good() -> Toy {
    Toy {
        value: 4,
        valid: true,
    }
}

fn codes(env: &mut Env) -> Vec<String> {
    env.events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect()
}

#[test]
fn a_pass_that_keeps_the_value_runs_checks_and_charges() {
    let mut env = env();
    let mut toy = good();
    let check = SameValue::new(1);
    let mut pass = SetTo::new(4);
    let r = run_pass(&mut env, &mut pass, &mut toy, &check).unwrap();
    assert_eq!(r.pass, "toy");
    assert_eq!(r.patterns, 64);
    // Before and after cost 10 each, once for the pass and 64 times for the self-check.
    assert_eq!(r.work, 20 * 65);
    assert_eq!(env.job.progress().done, 20 * 65);
    assert_eq!(check.seen_patterns.get(), Some(64));
    assert_eq!(codes(&mut env), Vec::<String>::new());
}

#[test]
fn metrics_are_recorded_before_and_after_in_a_fixed_order() {
    let mut env = env();
    let mut toy = good();
    let mut pass = SetTo::new(4);
    run_pass(&mut env, &mut pass, &mut toy, &SameValue::new(1)).unwrap();
    let (_, metrics) = env.events.take_sorted();
    let got: Vec<(&str, f64)> = metrics.iter().map(|m| (m.name.as_str(), m.value)).collect();
    assert_eq!(
        got,
        vec![
            ("toy.toy.value_before", 4.0),
            ("toy.toy.value_after", 4.0),
            ("toy.toy.self_check_patterns", 64.0),
            ("toy.toy.work", 1300.0),
        ]
    );
}

#[test]
fn the_pattern_count_knob_reaches_the_check_and_the_work() {
    let mut env = env();
    env.knobs.insert("toy.patterns".into(), KnobValue::Int(5));
    let check = SameValue::new(1);
    let r = run_pass(&mut env, &mut SetTo::new(4), &mut good(), &check).unwrap();
    assert_eq!(check.seen_patterns.get(), Some(5));
    assert_eq!(r.patterns, 5);
    assert_eq!(r.work, 20 * 6);
}

#[test]
fn with_the_self_check_off_the_check_is_skipped_and_a_note_says_so() {
    let mut env = env();
    env.knobs
        .insert("toy.self_check".into(), KnobValue::Bool(false));
    let check = SameValue::new(1);
    let mut toy = good();
    // A pass that changes the value passes, because nothing compares it.
    let r = run_pass(&mut env, &mut SetTo::new(9), &mut toy, &check).unwrap();
    assert_eq!(check.seen_patterns.get(), None);
    assert_eq!(r.patterns, 0);
    assert_eq!(r.work, 20);
    assert_eq!(toy.value, 9);
    let (diags, _) = env.events.take_sorted();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].2.code().as_str(), TST0004.as_str());
    assert_eq!(diags[0].2.severity(), Severity::Note);
    assert!(diags[0].2.message.contains("toy"));
}

#[test]
fn a_result_that_does_not_refine_fails_and_restores_the_subject() {
    let mut env = env();
    let mut toy = good();
    let err = run_pass(&mut env, &mut SetTo::new(5), &mut toy, &SameValue::new(3)).unwrap_err();
    assert_eq!(err.code().as_str(), TST0003.as_str());
    assert!(err.message.contains("value 0 of toy"), "{}", err.message);
    assert!(err.message.contains("pattern 3"));
    assert_eq!(err.payload["before"], "4");
    assert_eq!(err.payload["after"], "5");
    assert_eq!(err.payload["pass"], "toy");
    assert_eq!(toy, good());
    // The first mismatch is the error; the other two are emitted.
    assert_eq!(codes(&mut env), vec!["TST0003", "TST0003"]);
}

#[test]
fn a_failed_self_check_records_no_metrics() {
    let mut env = env();
    run_pass(
        &mut env,
        &mut SetTo::new(5),
        &mut good(),
        &SameValue::new(1),
    )
    .unwrap_err();
    assert_eq!(env.events.take_sorted().1.len(), 0);
}

#[test]
fn an_invalid_input_is_refused_before_the_pass_runs() {
    let mut env = env();
    let mut toy = Toy {
        value: 4,
        valid: false,
    };
    let mut pass = SetTo::new(4);
    let err = run_pass(&mut env, &mut pass, &mut toy, &SameValue::new(1)).unwrap_err();
    assert_eq!(err.code().as_str(), TST0001.as_str());
    assert!(!pass.ran.get());
    assert_eq!(err.payload["errors"], 1);
    assert_eq!(codes(&mut env), vec!["TST0100"]);
}

#[test]
fn an_invalid_result_is_refused_and_the_subject_restored() {
    let mut env = env();
    let mut toy = good();
    let mut pass = SetTo::new(4);
    pass.valid = false;
    let check = SameValue::new(1);
    let err = run_pass(&mut env, &mut pass, &mut toy, &check).unwrap_err();
    assert_eq!(err.code().as_str(), TST0002.as_str());
    assert!(err.message.contains("result of pass toy"));
    assert_eq!(toy, good());
    // The self-check never ran on an invalid result.
    assert_eq!(check.seen_patterns.get(), None);
    assert_eq!(codes(&mut env), vec!["TST0100"]);
}

#[test]
fn an_error_of_the_pass_is_returned_and_the_subject_restored() {
    let mut env = env();
    let mut toy = good();
    let mut pass = SetTo::new(8);
    pass.fail = Some(Diagnostic::new(TST0100, "pass failed"));
    let err = run_pass(&mut env, &mut pass, &mut toy, &SameValue::new(1)).unwrap_err();
    assert_eq!(err.message, "pass failed");
    assert_eq!(toy, good());
}

#[test]
fn a_job_budget_stops_the_run_and_restores_the_subject() {
    let mut env = env();
    // The pass costs 20; the self-check of 64 patterns would cost 1280 more.
    env.job = Job::new(Some(100));
    let mut toy = good();
    let err = run_pass(&mut env, &mut SetTo::new(4), &mut toy, &SameValue::new(1)).unwrap_err();
    assert_eq!(err.code().as_str(), "KRN0002");
    assert_eq!(toy, good());
}

#[test]
fn a_cancelled_job_does_not_start_the_pass() {
    let mut env = env();
    env.job.cancel();
    let mut pass = SetTo::new(4);
    let err = run_pass(&mut env, &mut pass, &mut good(), &SameValue::new(1)).unwrap_err();
    assert_eq!(err.code().as_str(), "KRN0003");
    assert!(!pass.ran.get());
}

#[test]
fn a_missing_knob_value_is_a_knob_error() {
    let mut env = Env::default();
    let err = run_pass(
        &mut env,
        &mut SetTo::new(4),
        &mut good(),
        &SameValue::new(1),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "API0003");
}

#[test]
fn two_runs_give_the_same_events() {
    let run = || {
        let mut env = env();
        let _ = run_pass(
            &mut env,
            &mut SetTo::new(5),
            &mut good(),
            &SameValue::new(3),
        );
        let _ = run_pass(
            &mut env,
            &mut SetTo::new(4),
            &mut good(),
            &SameValue::new(1),
        );
        format!("{:?}", env.events.take_sorted())
    };
    let a = run();
    assert_ne!(a.len(), 0);
    assert_eq!(a, run());
}

/// A pass with no check: nothing is compared and no note is raised, whatever the knobs say.
struct Unchecked(SetTo);

impl Pass<Toy> for Unchecked {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("toy", "a toy pass", IrKind::Bit).with_check(CheckKind::Exempt {
            reason: "the pass only renames",
        })
    }

    fn run(&mut self, subject: &mut Toy, env: &mut Env) -> Result<(), Diagnostic> {
        self.0.run(subject, env)
    }
}

#[test]
fn an_exempt_pass_is_not_compared_and_raises_no_note() {
    for on in [true, false] {
        let mut env = env();
        env.knobs
            .insert("toy.self_check".into(), KnobValue::Bool(on));
        let check = SameValue::new(1);
        let mut toy = good();
        let r = run_pass(&mut env, &mut Unchecked(SetTo::new(9)), &mut toy, &check).unwrap();
        assert_eq!(check.seen_patterns.get(), None);
        assert_eq!(r.patterns, 0);
        assert_eq!(r.work, 20);
        assert_eq!(toy.value, 9);
        assert_eq!(codes(&mut env), Vec::<String>::new());
    }
}

#[test]
fn the_metric_prefix_and_the_codes_come_from_the_subject() {
    let mut bad_env = env();
    let mut toy = Toy {
        value: 4,
        valid: false,
    };
    let err = run_pass(
        &mut bad_env,
        &mut SetTo::new(4),
        &mut toy,
        &SameValue::new(1),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "TST0001");
    let mut ok_env = env();
    run_pass(
        &mut ok_env,
        &mut SetTo::new(4),
        &mut good(),
        &SameValue::new(1),
    )
    .unwrap();
    let (_, metrics) = ok_env.events.take_sorted();
    assert!(metrics.iter().all(|m| m.name.starts_with("toy.toy.")));
}

#[test]
fn the_report_counts_the_units_the_pass_changed() {
    let mut env = env();
    let mut toy = good();
    let r = run_pass(&mut env, &mut SetTo::new(4), &mut toy, &SameValue::new(1)).unwrap();
    assert_eq!(r.touched, Some(0));
    // A pass that changes nothing is not verified again: the result is the verified input.
    let r = run_pass(&mut env, &mut SetTo::new(4), &mut toy, &SameValue::new(1)).unwrap();
    assert_eq!(r.touched, Some(0));
    let mut env = self::env();
    let mut toy = good();
    let r = run_pass(&mut env, &mut SetTo::new(5), &mut toy, &SameValue::new(0)).unwrap();
    assert_eq!(r.touched, Some(1));
}

#[test]
fn a_changed_result_is_verified_whole() {
    let mut env = env();
    let mut toy = good();
    let mut pass = SetTo::new(4);
    pass.valid = false;
    let err = run_pass(&mut env, &mut pass, &mut toy, &SameValue::new(1)).unwrap_err();
    assert_eq!(err.code().as_str(), "TST0002");
    assert_eq!(toy, good());
}

/// A pass whose evidence is the number of its run, and a check that records what it was given.
struct Counting {
    runs: u32,
    fail_on: Option<u32>,
}

impl Pass<Toy> for Counting {
    type Evidence = u32;

    fn meta(&self) -> PassMeta {
        PassMeta::new("toy", "a toy pass", IrKind::Bit).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "toy.patterns",
            },
        })
    }

    fn run(&mut self, subject: &mut Toy, _: &mut Env) -> Result<u32, Diagnostic> {
        self.runs += 1;
        subject.value += 1;
        if self.fail_on == Some(self.runs) {
            return Err(Diagnostic::new(API0003, "the run fails"));
        }
        Ok(self.runs)
    }
}

struct Sees(Cell<Vec<u32>>);

impl Check<Toy> for Sees {
    type Evidence = u32;

    fn check(
        &self,
        _: &Toy,
        _: &Toy,
        evidence: &u32,
        _: &Env,
        _: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let mut seen = self.0.take();
        seen.push(*evidence);
        self.0.set(seen);
        Ok(vec![])
    }
}

#[test]
fn the_check_reads_the_evidence_of_its_own_run_and_a_failed_run_leaves_none() {
    let mut env = env();
    let mut pass = Counting {
        runs: 0,
        fail_on: Some(2),
    };
    let check = Sees(Cell::new(Vec::new()));
    let mut s = good();
    run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
    // The second run fails: the check is not called, and no evidence of run 1 is kept for it.
    run_pass(&mut env, &mut pass, &mut s, &check).unwrap_err();
    run_pass(&mut env, &mut pass, &mut s, &check).unwrap();
    assert_eq!(check.0.take(), [1, 3]);
}

// ---- a subject with a journal: save, keep and restore --------------------------------------------

/// A toy that logs the calls of the three hooks of the runner.
#[derive(Clone, Debug)]
struct Journaled {
    toy: Toy,
    log: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
    fail_restore: bool,
}

impl Subject for Journaled {
    fn verify(&self) -> Vec<Diagnostic> {
        self.toy.verify()
    }
    fn metrics(&self) -> Vec<(&'static str, f64)> {
        self.toy.metrics()
    }
    fn work(&self) -> u64 {
        self.toy.work()
    }
    fn touched(&self, since: &Self) -> Option<Vec<u32>> {
        self.toy.touched(&since.toy)
    }
    fn codes() -> SubjectCodes {
        Toy::codes()
    }
    fn self_check(knobs: &KnobValues) -> Result<SelfCheck, Diagnostic> {
        Toy::self_check(knobs)
    }
    fn save(&mut self) -> Self {
        self.log.borrow_mut().push("save");
        self.clone()
    }
    fn restore(&mut self, saved: Self) -> Result<(), Diagnostic> {
        self.log.borrow_mut().push("restore");
        self.toy = saved.toy;
        if self.fail_restore {
            return Err(Diagnostic::new(TST0003, "the mark is gone"));
        }
        Ok(())
    }
    fn keep(&mut self, _: Self) -> Result<(), Diagnostic> {
        self.log.borrow_mut().push("keep");
        Ok(())
    }
}

struct SetJournaled(i32);

impl Pass<Journaled> for SetJournaled {
    type Evidence = ();
    fn meta(&self) -> PassMeta {
        PassMeta::new("toy", "a toy pass", IrKind::Bit)
            .with_check(CheckKind::Exempt { reason: "the test" })
    }
    fn run(&mut self, s: &mut Journaled, _: &mut Env) -> Result<(), Diagnostic> {
        s.toy.value = self.0;
        if self.0 < 0 {
            return Err(Diagnostic::new(TST0100, "negative"));
        }
        Ok(())
    }
}

struct Never;

impl Check<Journaled> for Never {
    type Evidence = ();
    fn check(
        &self,
        _: &Journaled,
        _: &Journaled,
        (): &(),
        _: &Env,
        _: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        Ok(vec![])
    }
}

#[test]
fn a_kept_pass_calls_save_then_keep_and_a_failed_one_save_then_restore() {
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut s = Journaled {
        toy: good(),
        log: log.clone(),
        fail_restore: false,
    };
    run_pass(&mut env(), &mut SetJournaled(9), &mut s, &Never).unwrap();
    assert_eq!(*log.borrow(), ["save", "keep"]);
    assert_eq!(s.toy.value, 9);
    log.borrow_mut().clear();
    run_pass(&mut env(), &mut SetJournaled(-1), &mut s, &Never).unwrap_err();
    assert_eq!(*log.borrow(), ["save", "restore"]);
    assert_eq!(s.toy.value, 9);
}

#[test]
fn a_restore_that_fails_is_added_to_the_error_of_the_pass() {
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut s = Journaled {
        toy: good(),
        log,
        fail_restore: true,
    };
    let e = run_pass(&mut env(), &mut SetJournaled(-1), &mut s, &Never).unwrap_err();
    assert_eq!(e.code().as_str(), "TST0100");
    assert!(
        e.message
            .contains("could not be put back: the mark is gone"),
        "{}",
        e.message
    );
}

/// The result of the toy transition: a subject of another IR, of work 3.
#[derive(Clone, Debug, PartialEq)]
struct Wide(i32);

impl Subject for Wide {
    fn verify(&self) -> Vec<Diagnostic> {
        vec![]
    }

    fn metrics(&self) -> Vec<(&'static str, f64)> {
        vec![("value", f64::from(self.0))]
    }

    fn work(&self) -> u64 {
        3
    }

    fn touched(&self, _: &Self) -> Option<Vec<u32>> {
        None
    }

    fn codes() -> SubjectCodes {
        Toy::codes()
    }

    fn self_check(knobs: &KnobValues) -> Result<SelfCheck, Diagnostic> {
        Toy::self_check(knobs)
    }
}

struct Widen;

impl Transition<Toy, Wide> for Widen {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("widen", "a toy transition", IrKind::Bit).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "toy.patterns",
            },
        })
    }

    fn codes(&self) -> SubjectCodes {
        Toy::codes()
    }

    fn run(&mut self, from: &Toy, _: &mut Env) -> Result<(Wide, ()), Diagnostic> {
        Ok((Wide(from.value), ()))
    }
}

/// A check of a transition that says what it costs: `cost` units for each of 7 words.
struct Costed;

impl Check<Toy, Wide> for Costed {
    type Evidence = ();

    fn check(
        &self,
        _: &Toy,
        _: &Wide,
        (): &(),
        _: &Env,
        _: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        Ok(vec![])
    }

    fn cost(
        &self,
        before: &Toy,
        _: &Wide,
        charged: u64,
        _: u32,
        _: &Env,
    ) -> Result<u64, Diagnostic> {
        Ok(Subject::work(before).saturating_mul(7) + charged)
    }
}

/// A check of a transition with the default cost.
struct Plain;

impl Check<Toy, Wide> for Plain {
    type Evidence = ();

    fn check(
        &self,
        _: &Toy,
        _: &Wide,
        (): &(),
        _: &Env,
        _: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        Ok(vec![])
    }
}

#[test]
fn a_transition_charges_the_work_of_its_input_and_the_cost_of_its_check_once() {
    let mut env = env();
    let (_, report) = run_transition(&mut env, &mut Widen, &good(), &Costed).unwrap();
    // The input costs 10 and the result 3 and is not charged. The check says 10 * 7 + 10.
    assert_eq!(report.work, 10 + 80);
    assert_eq!(env.job.progress().done, 10 + 80);
}

#[test]
fn the_default_cost_of_a_check_is_the_charge_times_the_patterns() {
    let mut env = env();
    let (_, report) = run_transition(&mut env, &mut Widen, &good(), &Plain).unwrap();
    assert_eq!(report.work, 10 * 65);
    assert_eq!(env.job.progress().done, 10 * 65);
}

#[test]
fn a_pass_whose_subject_holds_none_of_its_kinds_is_skipped_without_trace() {
    let mut env = env();
    let mut toy = Toy {
        value: -3,
        valid: true,
    };
    let mut pass = NeedsPositive(SetTo::new(9));
    let check = SameValue::new(1);
    let r = run_pass(&mut env, &mut pass, &mut toy, &check).unwrap();
    assert!(r.skipped);
    assert_eq!((r.pass, r.work, r.patterns), ("toy", 0, 0));
    // No run, no check, no charge, no metric and no event; the subject is untouched.
    assert!(!pass.0.ran.get());
    assert_eq!(check.seen_patterns.get(), None);
    assert_eq!(env.job.progress().done, 0);
    assert_eq!(toy.value, -3);
    let (diags, metrics) = env.events.take_sorted();
    assert_eq!(diags.len(), 0);
    assert_eq!(metrics.len(), 0);
}

#[test]
fn a_pass_whose_subject_holds_one_of_its_kinds_runs_as_any_pass() {
    let mut env = env();
    let mut toy = good();
    let mut pass = NeedsPositive(SetTo::new(4));
    let r = run_pass(&mut env, &mut pass, &mut toy, &SameValue::new(1)).unwrap();
    assert!(!r.skipped);
    assert!(pass.0.ran.get());
    assert_eq!(r.work, 20 * 65);
    assert_eq!(env.events.take_sorted().1.len(), 4);
}

#[test]
fn a_pass_with_no_input_kinds_always_runs() {
    let mut env = env();
    let mut toy = Toy {
        value: -3,
        valid: true,
    };
    let mut pass = SetTo::new(-3);
    let r = run_pass(&mut env, &mut pass, &mut toy, &SameValue::new(1)).unwrap();
    assert!(!r.skipped);
    assert!(pass.ran.get());
}

fn entry(options: &[(&str, KnobValue)]) -> craft_api::pipeline::PassPlan {
    craft_api::pipeline::PassPlan {
        name: "toy".into(),
        options: options
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
        defaults: Vec::new(),
    }
}

#[test]
fn options_bind_to_the_occurrence_they_are_written_on() {
    let mut env = env();
    env.knobs.insert("a.b".into(), KnobValue::Int(1));
    let plan = craft_api::pipeline::PipelinePlan {
        passes: vec![entry(&[]), entry(&[("a.b", KnobValue::Int(2))])],
    };
    let (first, k0) = env.pass_knobs_at(&plan, 0);
    assert_eq!(first.get("a.b"), Some(&KnobValue::Int(1)));
    assert!(!first.is_given("a.b"));
    let (second, k1) = env.pass_knobs_at(&plan, 1);
    assert_eq!((k0, k1), (0, 1));
    // Only the second entry has an option, so only it can leave one unread.
    assert_eq!(
        env.unread_option(),
        Some(("toy".to_owned(), "a.b".to_owned()))
    );
    assert_eq!(second.get("a.b"), Some(&KnobValue::Int(2)));
    assert!(second.is_given("a.b"));
    assert_eq!(env.unread_option(), None);
}

/// The metric names the events of `env` hold.
fn metric_names(env: &mut Env) -> Vec<String> {
    env.events
        .take_sorted()
        .1
        .into_iter()
        .map(|m| m.name)
        .collect()
}

#[test]
fn two_occurrences_write_two_sets_of_metric_keys_and_the_first_keeps_its_own() {
    let mut env = env();
    let plan = craft_api::pipeline::PipelinePlan {
        passes: vec![entry(&[]), entry(&[])],
    };
    let mut toy = good();
    for i in 0..2 {
        let (_, k) = env.pass_knobs_at(&plan, i);
        run_pass_at(
            &mut env,
            k,
            &mut SetTo::new(4),
            &mut toy,
            &SameValue::new(1),
        )
        .unwrap();
    }
    let names = metric_names(&mut env);
    assert!(
        names.contains(&"toy.toy.work".to_owned()) && names.contains(&"toy.toy.1.work".to_owned()),
        "{names:?}"
    );
    assert_eq!(names.len(), 8, "{names:?}");
    let mut sorted = names.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), 8, "a key is written twice: {names:?}");
}

#[test]
fn an_entry_that_does_not_run_leaves_nothing_for_the_next_pass() {
    let mut env = env();
    let plan = craft_api::pipeline::PipelinePlan {
        passes: vec![entry(&[]), entry(&[]), entry(&[])],
    };
    let mut toy = Toy {
        value: -3,
        valid: true,
    };
    // Entry 1 is a second occurrence whose pass the runner skips (no `pos` kind in the subject).
    let (_, k) = env.pass_knobs_at(&plan, 1);
    assert_eq!(k, 1);
    let r = run_pass_at(
        &mut env,
        k,
        &mut NeedsPositive(SetTo::new(4)),
        &mut toy,
        &SameValue::new(1),
    )
    .unwrap();
    assert!(r.skipped);
    // Entry 2 is not read at all (a stage that is off), and the next pass of another command part
    // runs as the first occurrence: its keys carry no number.
    run_pass(&mut env, &mut SetTo::new(-3), &mut toy, &SameValue::new(1)).unwrap();
    let names = metric_names(&mut env);
    assert!(
        names
            .iter()
            .all(|n| n.starts_with("toy.toy.") && !n.starts_with("toy.toy.1.")),
        "{names:?}"
    );
    assert!(names.contains(&"toy.toy.work".to_owned()), "{names:?}");
}

const REPEATED: PassMeta = PassMeta::new("toy", "a toy pass", IrKind::Bit)
    .with_options(&[("zeros", "a.b")])
    .with_repeatable();

static DEFAULTS: craft_pass::HostedPipeline = craft_pass::HostedPipeline {
    command: "t",
    stage: "",
    meta: None,
    passes: &[REPEATED, REPEATED],
    subject: Toy::codes,
    defaults: &[craft_pass::PassDefault {
        at: 1,
        options: &[("zeros", craft_pass::DefaultValue::Bool(true))],
    }],
};

#[test]
fn an_entry_of_a_default_pipeline_carries_its_options_as_the_lowest_layer() {
    assert!(REPEATED.repeatable && !SetTo::new(1).meta().repeatable);
    let plan = DEFAULTS.default_plan();
    assert_eq!(plan.passes[0].defaults, vec![]);
    assert_eq!(
        plan.passes[1].defaults,
        vec![("a.b".to_owned(), KnobValue::Bool(true))]
    );
    assert_eq!(plan.passes[1].options, vec![]);
    // A step without a pipeline runs the default plan; a value of no table gives way to it.
    let mut env = env();
    env.knobs.insert("a.b".into(), KnobValue::Bool(false));
    let plan = env.pipeline_plan_or(plan);
    let (first, _) = env.pass_knobs_at(&plan, 0);
    assert_eq!(first.get("a.b"), Some(&KnobValue::Bool(false)));
    let (second, _) = env.pass_knobs_at(&plan, 1);
    assert_eq!(second.get("a.b"), Some(&KnobValue::Bool(true)));
    // It is not given, so the pass that does not read it raises nothing.
    assert!(!second.is_given("a.b"));
    assert_eq!(env.unread_option(), None);
}

#[test]
fn a_value_of_the_flow_the_step_or_set_wins_over_a_default_option() {
    let mut env = env();
    env.knobs.insert("a.b".into(), KnobValue::Bool(false));
    env.knobs.mark_given("a.b");
    let plan = DEFAULTS.default_plan();
    let (second, _) = env.pass_knobs_at(&plan, 1);
    assert_eq!(second.get("a.b"), Some(&KnobValue::Bool(false)));
    assert!(second.is_given("a.b"));
}

#[test]
fn a_skipped_entry_with_a_default_option_raises_nothing() {
    let mut env = env();
    let plan = DEFAULTS.default_plan();
    let mut toy = Toy {
        value: -3,
        valid: true,
    };
    // The default option is on entry 1; the runner skips the pass and nothing reads it.
    let (_, k) = env.pass_knobs_at(&plan, 1);
    let r = run_pass_at(
        &mut env,
        k,
        &mut NeedsPositive(SetTo::new(4)),
        &mut toy,
        &SameValue::new(1),
    )
    .unwrap();
    assert!(r.skipped);
    assert_eq!(env.unread_option(), None);
    assert_eq!(metric_names(&mut env), Vec::<String>::new());
}
