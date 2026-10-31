//! The frontend run end to end on recorded slang ASTs, hand-written Word IR and a fake
//! certifaiger that answers with recorded outputs.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

mod common;

use std::num::NonZeroUsize;
use std::path::Path;

use common::{EMPTY, MUX, MUX_SWAPPED, VAC, job, no_runner, runner};
use sc_equiv::aig::read_trace;
use sc_equiv::codes::{EQV0003, EQV0004, EQV0005, EQV0006, EQV0007, EQV0012};
use sc_equiv::run::{Report, run_frontend, run_frontend_corrupting_traces};
use sc_equiv::testing::CountingMeter;
use sc_equiv::verdict::{BitStatus, CoverStatus, RunStatus};

fn meter() -> CountingMeter {
    CountingMeter::new(u64::MAX)
}

fn codes(r: &Report) -> Vec<String> {
    r.diagnostics
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

fn has(r: &Report, code: &sc_api::diag::Code) -> bool {
    r.diagnostics.iter().any(|d| d.code() == code)
}

#[test]
fn equal_designs_equivalent() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_frontend(&job(d.path(), "run_mux", MUX), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.bits().len(), 2);
    for b in r.verdict.bits() {
        assert_eq!(
            (b.status, b.cover),
            (BitStatus::Proved, CoverStatus::Covered)
        );
    }
    assert_eq!(rn.calls().len(), 1);
    let eq = d.path().join("equiv");
    for f in [
        "verdict.json",
        "stats.json",
        "report.txt",
        "cert/model.aig",
        "cert/witness.aig",
        "cert/checker.log",
        "cover/cover.aig",
    ] {
        assert!(eq.join(f).exists(), "{f}");
    }
    let v = std::fs::read_to_string(eq.join("verdict.json")).unwrap();
    assert!(v.contains("\"equivalent\""), "{v}");
    assert!(v.contains("bundle-hash"), "{v}");
}

#[test]
fn no_equivalent_without_accept() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "reject-safety");
    let r = run_frontend(&job(d.path(), "run_mux", MUX), &rn, &meter());
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    assert!(has(&r, &EQV0006), "{:?}", codes(&r));
    assert_eq!(r.verdict.counts().internal_errors, 1);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Proved)
    );
}

#[test]
fn real_difference_is_different_not_internal_error() {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let r = run_frontend(&job(d.path(), "run_mux", MUX_SWAPPED), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert!(rn.calls().is_empty(), "certifaiger is never called");
    assert_eq!(r.verdict.counts().internal_errors, 0);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status == BitStatus::Different)
    );
}

#[test]
fn different_has_checked_trace() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &job(d.path(), "run_mux", MUX_SWAPPED),
        &no_runner(),
        &meter(),
    );
    assert_eq!(r.verdict.status(), RunStatus::Different);
    let eq = d.path().join("equiv");
    for i in 0..2 {
        let t = std::fs::read_to_string(eq.join(format!("cex/b{i}.witness"))).unwrap();
        assert!(t.lines().next() == Some("1"), "{t}");
        assert!(read_trace(&t).is_ok());
        let vcd = std::fs::read_to_string(eq.join(format!("cex/b{i}.vcd"))).unwrap();
        assert!(vcd.contains("$var"), "{vcd}");
        assert!(vcd.contains("in.") && vcd.contains("bad."), "{vcd}");
    }
}

#[allow(clippy::needless_pass_by_value, reason = "the hook has this type")]
fn cut(t: String) -> String {
    let mut lines: Vec<&str> = t.lines().collect();
    let dot = lines.pop().unwrap();
    lines.pop();
    lines.push(dot);
    lines.join("\n") + "\n"
}

#[test]
fn unconfirmed_trace_is_eqv0007() {
    // A trace with its last step cut off does not reach the bad.
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend_corrupting_traces(
        &job(d.path(), "run_mux", MUX_SWAPPED),
        &no_runner(),
        &meter(),
        &sc_equiv::model::rules::Rules::exact(),
        cut,
    );
    assert!(has(&r, &EQV0007), "{:?}", codes(&r));
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Different)
    );
}

#[test]
fn unreachable_cover_is_vacuous() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &job(d.path(), "run_vac", VAC),
        &runner(d.path(), "accept"),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Vacuous,
        "{:?}",
        r.diagnostics
    );
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.cover == CoverStatus::Unreachable)
    );
    assert!(has(&r, &EQV0003), "{:?}", codes(&r));
}

#[test]
fn open_cover_is_undecided() {
    let d = tempfile::tempdir().unwrap();
    let mut j = job(d.path(), "run_mux", MUX);
    // No time: no search finishes, so no lemma set proves the bads and no cover has a trace or
    // a proof of unreachability.
    j.budget.time = std::time::Duration::ZERO;
    let rn = no_runner();
    let r = run_frontend(&j, &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Undecided,
        "{:?}",
        r.diagnostics
    );
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.cover == CoverStatus::Open)
    );
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status == BitStatus::Undecided)
    );
    assert!(has(&r, &EQV0004), "{:?}", codes(&r));
    assert_eq!(rn.calls().len(), 0);
}

#[test]
fn no_output_bits_is_eqv0012() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(&job(d.path(), "read_empty", EMPTY), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Refused,
        "{:?}",
        r.diagnostics
    );
    assert!(has(&r, &EQV0012), "{:?}", codes(&r));
}

#[test]
fn refusal_stops_before_search() {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let r = run_frontend(&job(d.path(), "comb_two_if", MUX), &rn, &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(has(&r, &EQV0005));
    assert!(codes(&r).iter().any(|c| c == "EQV0151"), "{:?}", codes(&r));
    assert_eq!(rn.calls().len(), 0);
    assert!(!d.path().join("equiv/cert/model.aig").exists());
    assert!(d.path().join("equiv/verdict.json").exists());
}

#[test]
fn verdict_bytes_equal_at_1_and_16_jobs() {
    let bytes = |jobs: usize| {
        let d = tempfile::tempdir().unwrap();
        let mut j = job(d.path(), "run_mux", MUX_SWAPPED);
        j.budget.jobs = NonZeroUsize::new(jobs).unwrap();
        let _ = run_frontend(&j, &no_runner(), &meter());
        let mut j = job(d.path(), "run_mux", MUX);
        j.budget.jobs = NonZeroUsize::new(jobs).unwrap();
        // A second directory for the equal design.
        let e = tempfile::tempdir().unwrap();
        j.run_dir = e.path().to_owned();
        let _ = run_frontend(&j, &runner(e.path(), "accept"), &meter());
        (
            std::fs::read(d.path().join("equiv/verdict.json")).unwrap(),
            std::fs::read(e.path().join("equiv/verdict.json")).unwrap(),
        )
    };
    assert_eq!(bytes(1), bytes(16));
}

#[test]
fn stats_hold_times() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &job(d.path(), "run_mux", MUX),
        &runner(d.path(), "accept"),
        &meter(),
    );
    let names: Vec<&str> = r.stats.times.iter().map(|(n, _)| n.as_str()).collect();
    for n in ["read", "miter", "induct", "cert", "total"] {
        assert!(names.contains(&n), "{names:?}");
    }
    assert!(r.stats.sat_calls > 0);
    let s = std::fs::read_to_string(d.path().join("equiv/stats.json")).unwrap();
    assert!(
        s.contains("\"times\"") && s.contains("\"load_average\""),
        "{s}"
    );
    let v = std::fs::read_to_string(d.path().join("equiv/verdict.json")).unwrap();
    assert!(!v.contains("load_average") && !v.contains("\"ms\""), "{v}");
}

#[test]
fn checker_log_written() {
    let d = tempfile::tempdir().unwrap();
    let _ = run_frontend(
        &job(d.path(), "run_mux", MUX),
        &runner(d.path(), "accept"),
        &meter(),
    );
    let log = std::fs::read_to_string(d.path().join("equiv/cert/checker.log")).unwrap();
    assert!(log.starts_with("outcome: accepted\n"), "{log}");
    assert!(
        log.contains("Safety: result passed, lrat verified"),
        "{log}"
    );
}

/// The real capture of the pinned `check` on the witness this code writes is accepted.
#[test]
fn witness_fixture_is_accepted_by_judge() {
    use sc_equiv::cert::checker::certifaiger::{CertOutcome, EXPECT, judge};
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sc-equiv-search/tests/fixtures/cert");
    for name in ["two_counters", "x_miter"] {
        let text = std::fs::read_to_string(dir.join(format!("{name}.check.txt"))).unwrap();
        let body: String = text
            .lines()
            .filter(|l| !l.starts_with("exit "))
            .flat_map(|l| [l, "\n"])
            .collect();
        let r = judge(&EXPECT, Some(0), body.as_bytes(), b"");
        assert_eq!(r.outcome, CertOutcome::Accepted, "{name}");
        // Without the last line it is not an accept.
        let cut = body.replace("valid witness", "fine");
        assert_ne!(
            judge(&EXPECT, Some(0), cut.as_bytes(), b"").outcome,
            CertOutcome::Accepted
        );
    }
}
