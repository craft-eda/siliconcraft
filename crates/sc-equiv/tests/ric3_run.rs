//! The engines `ric3` and `both` end to end on recorded ASTs, with a fake rIC3 and a fake
//! certifaiger that answer with recorded outputs. rIC3 is untrusted: only certifaiger makes a
//! proof of its answer, only the trace check a difference.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{MUX, MUX_SWAPPED, certifaiger_result, job};
use sc_equiv::codes::{EQV0006, EQV0007, EQV0009, EQV0010, EQV0014};
use sc_equiv::run::{Engine, FrontendJob, Report, run_frontend};
use sc_equiv::runner::{ProcessResult, StopReason, Tool, ToolIdentity};
use sc_equiv::testing::{CountingMeter, FakeRunner};
use sc_equiv::verdict::{BitStatus, RunStatus};

fn meter() -> CountingMeter {
    CountingMeter::new(u64::MAX)
}

fn has(r: &Report, code: &sc_api::diag::Code) -> bool {
    r.diagnostics.iter().any(|d| d.code() == code)
}

fn abs(p: PathBuf) -> PathBuf {
    std::path::absolute(p).unwrap()
}

fn model(dir: &Path) -> PathBuf {
    abs(dir.join("equiv/cert/model.aig"))
}

fn witness(dir: &Path) -> PathBuf {
    abs(dir.join("equiv/cert/witness.aig"))
}

fn ric3_args(dir: &Path) -> Vec<std::ffi::OsString> {
    sc_equiv::ric3::invocation(&model(dir), &witness(dir))
}

fn out(exit: Option<i32>, stdout: &str) -> ProcessResult {
    ProcessResult {
        exit,
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
        truncated: false,
        wall: Duration::from_millis(42),
        peak_rss_bytes: Some(7 << 20),
        stopped: None,
    }
}

fn identities(r: FakeRunner) -> FakeRunner {
    let id = |name: &str| ToolIdentity {
        path: PathBuf::from(format!("/nix/store/x/bin/{name}")),
        version: "1".to_owned(),
        blake3: "00".repeat(32),
    };
    r.with_identity(Tool::Certifaiger, id("check"))
        .with_identity(Tool::Ric3, id("ric3"))
}

/// A runner whose rIC3 answers `result` and writes `file` to the certificate path, and whose
/// certifaiger answers the recorded output `cert` (none: certifaiger must not be called).
fn runner(dir: &Path, result: ProcessResult, file: Option<&str>, cert: Option<&str>) -> FakeRunner {
    let files = file
        .map(|f| vec![(witness(dir), f.as_bytes().to_vec())])
        .unwrap_or_default();
    let mut r =
        identities(FakeRunner::new()).with_run_writing(Tool::Ric3, ric3_args(dir), result, files);
    if let Some(name) = cert {
        r = r.with_run(
            Tool::Certifaiger,
            [model(dir), witness(dir)],
            certifaiger_result(name),
        );
    }
    r
}

fn engine(mut j: FrontendJob, e: Engine) -> FrontendJob {
    j.engine = e;
    j
}

fn tools(r: &FakeRunner) -> Vec<Tool> {
    r.calls().iter().map(|c| c.tool).collect()
}

fn count(r: &Report, name: &str) -> Option<u64> {
    r.stats
        .counts
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| *v)
}

#[test]
fn ric3_unsat_is_equivalent_only_with_an_accepted_certificate() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(
        d.path(),
        out(Some(0), "UNSAT\n"),
        Some("cert"),
        Some("accept"),
    );
    let r = run_frontend(
        &engine(job(d.path(), "run_mux", MUX), Engine::Ric3),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status == BitStatus::Proved)
    );
    assert_eq!(tools(&rn), [Tool::Ric3, Tool::Certifaiger]);
    assert_eq!(count(&r, "ric3-unsat"), Some(1));
    assert_eq!(count(&r, "ric3-ms"), Some(42));
    assert_eq!(count(&r, "ric3-peak-rss-bytes"), Some(7 << 20));
    // The certificate rIC3 wrote is the one certifaiger checked, and its hash is recorded.
    let hash = blake3::hash(b"cert").to_hex().to_string();
    assert!(
        r.verdict
            .model_hashes()
            .iter()
            .any(|(n, h)| n == "witness.aig:ric3" && *h == hash),
        "{:?}",
        r.verdict.model_hashes()
    );
    // rIC3 runs on the exact model file with every bad: no `--prop`.
    let call = &rn.calls()[0];
    assert!(!call.args.iter().any(|a| a == "--prop"));
    assert_eq!(call.env, [("RUST_LOG".into(), "warn".into())]);
}

#[test]
fn ric3_unsat_with_a_rejected_certificate_is_not_equivalent() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(
        d.path(),
        out(Some(0), "UNSAT\n"),
        Some("cert"),
        Some("reject-safety"),
    );
    let r = run_frontend(
        &engine(job(d.path(), "run_mux", MUX), Engine::Ric3),
        &rn,
        &meter(),
    );
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    assert!(has(&r, &EQV0006), "{:?}", r.diagnostics);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Proved)
    );
}

#[test]
fn ric3_unsat_without_a_certificate_file_proves_nothing() {
    let d = tempfile::tempdir().unwrap();
    // certifaiger is not in the table: a call would panic.
    let rn = runner(d.path(), out(Some(0), "UNSAT\n"), None, None);
    let r = run_frontend(
        &engine(job(d.path(), "run_mux", MUX), Engine::Ric3),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Undecided,
        "{:?}",
        r.diagnostics
    );
    let d14 = r.diagnostics.iter().find(|d| *d.code() == EQV0014).unwrap();
    assert!(
        d14.message.contains("wrote no certificate"),
        "{}",
        d14.message
    );
    assert_eq!(tools(&rn), [Tool::Ric3]);
}

#[test]
fn ric3_sat_is_not_trusted() {
    let d = tempfile::tempdir().unwrap();
    // Equal designs: no trace reaches a bad, so the witness of rIC3 fails the trace check.
    let rn = runner(
        d.path(),
        out(Some(0), "SAT\n"),
        Some("1\nb0\n\n00000\n.\n"),
        None,
    );
    let r = run_frontend(
        &engine(job(d.path(), "run_mux", MUX), Engine::Ric3),
        &rn,
        &meter(),
    );
    assert!(has(&r, &EQV0007), "{:?}", r.diagnostics);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Different),
        "{:?}",
        r.verdict.bits()
    );
    assert_eq!(count(&r, "ric3-sat"), Some(1));
    // The witness never stays at the certificate path.
    assert!(!witness(d.path()).exists());
}

#[test]
fn ric3_sat_on_a_real_difference_leaves_the_verdict_to_our_checks() {
    let d = tempfile::tempdir().unwrap();
    // A witness that does not fit the model is not replayed: the bounded search of our own
    // still finds the difference and the trace check confirms it.
    let rn = runner(
        d.path(),
        out(Some(0), "SAT\n"),
        Some("1\nb0\n\n0\n.\n"),
        None,
    );
    let r = run_frontend(
        &engine(job(d.path(), "run_mux", MUX_SWAPPED), Engine::Ric3),
        &rn,
        &meter(),
    );
    let d14 = r.diagnostics.iter().find(|d| *d.code() == EQV0014).unwrap();
    assert!(
        d14.message.contains("does not fit model.aig"),
        "{}",
        d14.message
    );
    assert!(!has(&r, &EQV0007), "{:?}", r.diagnostics);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status == BitStatus::Different),
        "{:?}",
        r.verdict.bits()
    );
}

#[test]
fn ric3_time_limit_is_undecided() {
    let d = tempfile::tempdir().unwrap();
    let mut res = out(None, "");
    res.stopped = Some(StopReason::Time);
    let rn = runner(d.path(), res, None, None);
    let r = run_frontend(
        &engine(job(d.path(), "run_mux", MUX), Engine::Ric3),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Undecided,
        "{:?}",
        r.diagnostics
    );
    let d10 = r.diagnostics.iter().find(|d| *d.code() == EQV0010).unwrap();
    assert!(
        d10.message
            .starts_with("rIC3 was stopped at the time limit"),
        "{}",
        d10.message
    );
    assert_eq!(r.verdict.counts().internal_errors, 0);
    assert_eq!(count(&r, "ric3-failed"), Some(1));
    // The time and memory of a stopped run are kept.
    assert_eq!(count(&r, "ric3-ms"), Some(42));
    assert_eq!(count(&r, "ric3-peak-rss-bytes"), Some(7 << 20));
    assert_eq!(tools(&rn), [Tool::Ric3]);
}

#[test]
fn ric3_unknown_and_a_crash_are_undecided() {
    for (res, code) in [
        (out(Some(0), "UNKNOWN\n"), None),
        (out(Some(134), "UNSAT\n"), Some(EQV0009)),
        (out(Some(0), "maybe\n"), Some(EQV0014)),
    ] {
        let d = tempfile::tempdir().unwrap();
        let rn = runner(d.path(), res, Some("cert"), None);
        let r = run_frontend(
            &engine(job(d.path(), "run_mux", MUX), Engine::Ric3),
            &rn,
            &meter(),
        );
        assert_eq!(
            r.verdict.status(),
            RunStatus::Undecided,
            "{:?}",
            r.diagnostics
        );
        if let Some(c) = code {
            assert!(has(&r, &c), "{:?}", r.diagnostics);
        }
        assert_eq!(tools(&rn), [Tool::Ric3]);
    }
}

#[test]
fn both_runs_ric3_only_when_the_pairs_do_not_prove_every_bad() {
    let d = tempfile::tempdir().unwrap();
    // rIC3 is not in the table: a call would panic.
    let rn = identities(FakeRunner::new()).with_run(
        Tool::Certifaiger,
        [model(d.path()), witness(d.path())],
        certifaiger_result("accept"),
    );
    let r = run_frontend(
        &engine(job(d.path(), "run_mux", MUX), Engine::Both),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(tools(&rn), [Tool::Certifaiger]);
}

#[test]
fn both_asks_ric3_after_a_rejected_certificate_of_the_pairs() {
    let d = tempfile::tempdir().unwrap();
    // The certificate of our lemmas is rejected (an internal error), then rIC3 answers and its
    // certificate is checked on its own.
    let rn = runner(
        d.path(),
        out(Some(0), "UNSAT\n"),
        Some("cert"),
        Some("reject-safety"),
    );
    let r = run_frontend(
        &engine(job(d.path(), "run_mux", MUX), Engine::Both),
        &rn,
        &meter(),
    );
    assert_eq!(
        tools(&rn),
        [Tool::Certifaiger, Tool::Ric3, Tool::Certifaiger]
    );
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
}

#[test]
fn both_never_checks_the_witness_of_the_pairs_as_the_certificate_of_ric3() {
    let d = tempfile::tempdir().unwrap();
    // The pairs leave `witness.aig`; rIC3 answers UNSAT but writes nothing, so there is no
    // certificate of rIC3 and certifaiger runs once only, for the pairs.
    let rn = runner(
        d.path(),
        out(Some(0), "UNSAT\n"),
        None,
        Some("reject-safety"),
    );
    let r = run_frontend(
        &engine(job(d.path(), "run_mux", MUX), Engine::Both),
        &rn,
        &meter(),
    );
    assert_eq!(tools(&rn), [Tool::Certifaiger, Tool::Ric3]);
    let d14 = r.diagnostics.iter().find(|d| *d.code() == EQV0014).unwrap();
    assert!(
        d14.message.contains("wrote no certificate"),
        "{}",
        d14.message
    );
}
