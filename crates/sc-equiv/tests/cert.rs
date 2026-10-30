//! The certificate check with a fake runner on outputs of the pinned `check`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::{Path, PathBuf};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_equiv::cert::check;
use sc_equiv::runner::{Limits, ProcessResult, StopReason, Tool};
use sc_equiv::testing::FakeRunner;

const LIMITS: Limits = Limits {
    time: Duration::from_secs(5),
    memory_bytes: 1 << 30,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sc-equiv-cert/tests/fixtures")
        .join(name)
}

fn result(name: &str) -> ProcessResult {
    let read = |ext: &str| std::fs::read(fixture(&format!("{name}.{ext}"))).unwrap();
    ProcessResult {
        exit: Some(
            String::from_utf8(read("exit"))
                .unwrap()
                .trim()
                .parse()
                .unwrap(),
        ),
        stdout: read("stdout"),
        stderr: read("stderr"),
        truncated: false,
        wall: Duration::ZERO,
        peak_rss_bytes: None,
        stopped: None,
    }
}

/// Runs `check` where the fake runner answers with `res`; returns the outcome and the log text.
fn run(res: ProcessResult) -> (Result<(), Diagnostic>, String) {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("model.aig");
    let witness = dir.path().join("witness.aig");
    let log = dir.path().join("checker.log");
    let runner =
        FakeRunner::new().with_run(Tool::Certifaiger, [model.clone(), witness.clone()], res);
    let out = check(&runner, &model, &witness, &log, &LIMITS).map(|_| ());
    (out, std::fs::read_to_string(&log).unwrap_or_default())
}

#[test]
fn accepted_writes_the_log() {
    let (out, log) = run(result("accept"));
    out.unwrap();
    assert!(log.starts_with("outcome: accepted\n"), "{log}");
    assert!(
        log.contains("Safety: result passed, lrat verified\n"),
        "{log}"
    );
}

#[test]
fn rejected_is_eqv0006() {
    let (out, log) = run(result("reject-safety"));
    let e = out.unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0006");
    assert!(e.message.contains("Safety failed"), "{}", e.message);
    assert!(
        log.starts_with("outcome: rejected, failed: Safety\n"),
        "{log}"
    );
}

#[test]
fn unknown_output_is_eqv0009() {
    let (out, log) = run(result("missing-witness"));
    let e = out.unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0009");
    assert!(
        e.message.contains("missing file no-such-witness.aag"),
        "{}",
        e.message
    );
    assert!(log.starts_with("outcome: unknown: "), "{log}");
}

#[test]
fn truncated_output_is_eqv0009() {
    let mut r = result("accept");
    r.truncated = true;
    let e = run(r).0.unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0009");
    assert!(e.message.contains("output was cut"), "{}", e.message);
}

#[test]
fn stopped_tool_is_eqv0010() {
    for (why, needle) in [
        (StopReason::Time, "time limit of 5s"),
        (StopReason::Memory, "memory limit of 1073741824 bytes"),
        (StopReason::Cancelled, "cancellation"),
    ] {
        let mut r = result("accept");
        r.exit = None;
        r.stopped = Some(why);
        let (out, log) = run(r);
        let e = out.unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0010");
        assert!(e.message.contains(needle), "{}", e.message);
        assert_eq!(log, "", "a stopped run writes no log");
    }
}

#[test]
fn unwritable_log_is_eqv0013() {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("m.aig");
    let witness = dir.path().join("w.aig");
    let log = dir.path().join("no-dir/checker.log");
    let runner = FakeRunner::new().with_run(
        Tool::Certifaiger,
        [model.clone(), witness.clone()],
        result("accept"),
    );
    let e = check(&runner, &model, &witness, &log, &LIMITS).unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0013");
    assert!(e.message.contains("checker.log"), "{}", e.message);
}
