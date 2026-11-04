//! The certificate check with a fake runner on outputs of the pinned `check`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_equiv::cert::check;
use sc_equiv::runner::{Capture, Limits, ProcessResult, StopReason, Tool};
use sc_equiv::runner::{Invocation, Runner, ToolIdentity};
use sc_equiv::testing::FakeRunner;

const LIMITS: Limits = Limits {
    time: Duration::from_secs(5),
    memory_bytes: 1 << 30,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(crate::manifest_dir())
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

/// What one run of `check` left behind.
struct Run {
    out: Result<(), Diagnostic>,
    log: String,
    /// The invocations the runner saw.
    calls: Vec<Invocation>,
    /// The cert directory, still alive.
    dir: tempfile::TempDir,
}

impl Run {
    fn tmp_exists(&self) -> bool {
        self.dir.path().join("checker-tmp").exists()
    }

    fn err(self) -> Diagnostic {
        self.out.unwrap_err()
    }
}

/// Runs `check` where the fake runner answers with `res`.
fn run(res: ProcessResult) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("model.aig");
    let witness = dir.path().join("witness.aig");
    let log = dir.path().join("checker.log");
    // A log of an earlier run is replaced, whatever the new outcome.
    std::fs::write(&log, "stale\n").unwrap();
    let runner =
        FakeRunner::new().with_run(Tool::Certifaiger, [model.clone(), witness.clone()], res);
    let out = check(&runner, &model, &witness, &log, &LIMITS).map(|_| ());
    let log = std::fs::read_to_string(&log).unwrap_or_default();
    Run {
        out,
        log,
        calls: runner.calls(),
        dir,
    }
}

#[test]
fn accepted_writes_the_log_and_removes_the_temp_dir() {
    let r = run(result("accept"));
    r.out.as_ref().unwrap();
    assert!(r.log.starts_with("outcome: accepted\n"), "{}", r.log);
    assert!(
        r.log.contains("Safety: result passed, lrat verified\n"),
        "{}",
        r.log
    );
    assert!(!r.tmp_exists());
    // The checker ran with a fresh TMPDIR inside the cert directory, and its stdout went to a
    // file there.
    let call = &r.calls[0];
    let tmp = r.dir.path().join("checker-tmp");
    assert_eq!(
        call.env,
        [(OsString::from("TMPDIR"), tmp.clone().into_os_string())]
    );
    assert_eq!(call.cwd, r.dir.path());
    assert_eq!(call.stdout, Capture::File(tmp.join("stdout")));
}

#[test]
fn rejected_is_eqv0006() {
    let r = run(result("reject-safety"));
    assert!(!r.tmp_exists());
    assert!(
        r.log.starts_with("outcome: rejected, failed: Safety\n"),
        "{}",
        r.log
    );
    let e = r.err();
    assert_eq!(e.code().as_str(), "EQV0006");
    assert!(e.message.contains("Safety failed"), "{}", e.message);
}

#[test]
fn inductive_only_failure_is_named() {
    let e = run(result("reject-inductive")).err();
    assert_eq!(e.code().as_str(), "EQV0006");
    assert!(e.message.ends_with("Inductive failed"), "{}", e.message);
}

#[test]
fn a_witness_the_checker_cannot_read_is_a_rejection() {
    for (name, needle) in [
        ("refuse-cyclic", "cyclic definition for and gate 3"),
        ("refuse-unreadable", "expected 'a' as first character"),
    ] {
        let r = run(result(name));
        assert!(
            r.log.starts_with("outcome: refused by the checker: "),
            "{}",
            r.log
        );
        let e = r.err();
        assert_eq!(e.code().as_str(), "EQV0006", "{name}");
        assert!(e.message.contains("refused the witness"), "{}", e.message);
        assert!(e.message.contains(needle), "{}", e.message);
    }
}

#[test]
fn a_missing_file_is_not_recognised_output() {
    let r = run(result("missing-witness"));
    assert!(r.log.starts_with("outcome: not recognised: "), "{}", r.log);
    let e = r.err();
    assert_eq!(e.code().as_str(), "EQV0014");
    assert!(
        e.message.contains("missing file no-such-witness.aag"),
        "{}",
        e.message
    );
}

#[test]
fn an_exit_the_script_does_not_document_is_eqv0009() {
    for (exit, needle) in [(Some(2), "status 2"), (None, "signal")] {
        let mut res = result("accept");
        res.exit = exit;
        let r = run(res);
        assert!(!r.tmp_exists());
        let e = r.err();
        assert_eq!(e.code().as_str(), "EQV0009");
        assert!(e.message.contains(needle), "{}", e.message);
    }
}

#[test]
fn a_normal_exit_without_the_accept_pattern_is_eqv0014() {
    // The vacuous pass: every line about a check removed, the closing lines kept.
    let mut res = result("accept");
    let text = String::from_utf8(res.stdout).unwrap();
    res.stdout = text
        .lines()
        .filter(|l| {
            !(l.starts_with("Checking ")
                || l.starts_with("t_")
                || l.starts_with("s ")
                || l.contains("size "))
        })
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes();
    res.stdout.push(b'\n');
    let r = run(res);
    assert!(r.log.starts_with("outcome: not recognised: "), "{}", r.log);
    let e = r.err();
    assert_eq!(e.code().as_str(), "EQV0014");
    assert!(e.message.contains("the checks are"), "{}", e.message);
}

#[test]
fn a_large_witness_dump_does_not_hide_the_failure() {
    // 12 MiB of solver witness lines, then the failure line at the end.
    let mut res = result("reject-safety");
    let text = String::from_utf8(res.stdout).unwrap();
    let mut big = String::new();
    while big.len() < 12 << 20 {
        big.push_str("v 1 2 -3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24\n");
    }
    res.stdout = format!("{big}{text}").into_bytes();
    let r = run(res);
    assert!(
        r.log.starts_with("outcome: rejected, failed: Safety\n"),
        "{}",
        r.log
    );
    assert_eq!(r.err().code().as_str(), "EQV0006");
}

#[test]
fn each_stream_has_its_own_cap_and_the_message_names_it() {
    // (a) One line over the line cap in a small output: not the total cap.
    let mut res = result("accept");
    res.stdout.extend(std::iter::repeat_n(b'x', 70 << 10));
    res.stdout.push(b'\n');
    assert!(res.stdout.len() < 4 << 20);
    let r = run(res);
    assert!(r.log.contains("standard output was cut"), "{}", r.log);
    let e = r.err();
    assert_eq!(e.code().as_str(), "EQV0014");
    assert!(e.message.contains("standard output"), "{}", e.message);

    // (b) More than the total cap in short lines: not the line cap.
    let mut res = result("accept");
    let line = format!("{}\n", "x".repeat(99));
    while res.stdout.len() <= 5 << 20 {
        res.stdout.extend_from_slice(line.as_bytes());
    }
    let r = run(res);
    assert!(r.log.contains("standard output was cut"), "{}", r.log);
    let e = r.err();
    assert_eq!(e.code().as_str(), "EQV0014");
    assert!(e.message.contains("standard output"), "{}", e.message);

    // Only standard error is cut: the cap message names standard error.
    let mut res = result("accept");
    res.truncated = true;
    let r = run(res);
    assert!(r.log.contains("standard error was cut"), "{}", r.log);
    let e = r.err();
    assert_eq!(e.code().as_str(), "EQV0014");
    assert!(e.message.contains("standard error"), "{}", e.message);
    assert!(!e.message.contains("standard output"), "{}", e.message);
}

#[test]
fn stopped_tool_leaves_a_log_and_no_temp_dir() {
    for (why, code, needle) in [
        (StopReason::Time, "EQV0010", "time limit of 5s"),
        (
            StopReason::Memory,
            "EQV0010",
            "memory limit of 1073741824 bytes",
        ),
        (StopReason::Cancelled, "EQV0015", "cancellation"),
    ] {
        let mut res = result("accept");
        res.exit = None;
        res.stopped = Some(why);
        let r = run(res);
        assert_eq!(
            r.log,
            format!("outcome: stopped at {}\n", {
                match why {
                    StopReason::Time => {
                        "the time limit of 5s, the hang guard `equiv.time_s` (no budget)".to_owned()
                    }
                    StopReason::Memory => "the memory limit of 1073741824 bytes".to_owned(),
                    StopReason::Cancelled => "a cancellation".to_owned(),
                }
            })
        );
        assert!(!r.tmp_exists(), "{why:?}");
        let e = r.err();
        assert_eq!(e.code().as_str(), code);
        assert!(e.message.contains(needle), "{}", e.message);
    }
}

/// A runner that cannot find the tool.
struct NoTool;

impl Runner for NoTool {
    fn identify(&self, _: Tool) -> Result<ToolIdentity, Diagnostic> {
        unreachable!()
    }

    fn run(&self, inv: &Invocation, _: &Limits) -> Result<ProcessResult, Diagnostic> {
        // The temporary directory exists while the tool would run.
        assert!(inv.cwd.join("checker-tmp").is_dir());
        Err(Diagnostic::new(
            sc_equiv::codes::EQV0008,
            "tool `certifaiger` does not match its pinned blake3 digest".to_owned(),
        ))
    }
}

#[test]
fn a_pin_failure_leaves_a_log_and_no_temp_dir() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("checker.log");
    std::fs::write(&log, "stale\n").unwrap();
    let m = dir.path().join("m.aig");
    let e = check(&NoTool, &m, &m, &log, &LIMITS).unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0008");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "outcome: tool unavailable: tool `certifaiger` does not match its pinned blake3 digest\n"
    );
    assert!(!dir.path().join("checker-tmp").exists());
}

#[test]
fn unwritable_log_is_eqv0013() {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("m.aig");
    let witness = dir.path().join("w.aig");
    // The log path is a directory.
    let log = dir.path().join("checker.log");
    std::fs::create_dir(&log).unwrap();
    let runner = FakeRunner::new().with_run(
        Tool::Certifaiger,
        [model.clone(), witness.clone()],
        result("accept"),
    );
    let e = check(&runner, &model, &witness, &log, &LIMITS).unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0013");
    assert!(e.message.contains("checker.log"), "{}", e.message);
    assert!(!dir.path().join("checker-tmp").exists());
}

/// A runner whose captured standard output cannot be read: a directory sits at its path.
struct Unreadable;

impl Runner for Unreadable {
    fn identify(&self, _: Tool) -> Result<ToolIdentity, Diagnostic> {
        unreachable!()
    }

    fn run(&self, inv: &Invocation, _: &Limits) -> Result<ProcessResult, Diagnostic> {
        if let Capture::File(p) = &inv.stdout {
            std::fs::create_dir(p).unwrap();
        }
        Ok(result("accept"))
    }
}

#[test]
fn unreadable_captured_output_is_not_recognised_output() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("checker.log");
    let m = dir.path().join("m.aig");
    let e = check(&Unreadable, &m, &m, &log, &LIMITS).unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0014");
    assert!(
        e.message
            .contains("cannot read the captured standard output"),
        "{}",
        e.message
    );
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.starts_with("outcome: not recognised: cannot read"),
        "{text}"
    );
}
