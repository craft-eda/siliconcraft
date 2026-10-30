//! The certificate check with the real pinned tools (certifaiger, `CaDiCaL`, lrat-trim).
//!
//! These tests need the tool manifest of `nix develop .#synth` (or `.#ref`), so they are
//! `#[ignore]`: they show as skipped everywhere else, never as passed. Run them with
//! `nix develop .#synth -c cargo nextest run -p sc-app equiv::cert_real --run-ignored only`.
//! Each test fails when the manifest is missing.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::runner::{ProcessRunner, TOOLS_VAR};
use sc_equiv::cert::check;
use sc_equiv::runner::{Limits, Runner, Tool};
use sc_kernel::Job;

const LIMITS: Limits = Limits {
    time: Duration::from_secs(120),
    memory_bytes: 4 << 30,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sc-equiv-cert/tests/fixtures")
        .join(name)
}

fn runner() -> ProcessRunner {
    ProcessRunner::from_env(Job::default()).unwrap_or_else(|e| {
        panic!("the pinned tools are missing (run under `nix develop .#synth`): {e:?}")
    })
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn accepts_a_correct_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("checker.log");
    let report = check(
        &runner(),
        &fixture("model.aag"),
        &fixture("witness.aag"),
        &log,
        &LIMITS,
    )
    .unwrap();
    assert_eq!(report.obligations.len(), 9);
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.starts_with("outcome: accepted\n"), "{text}");
    assert!(text.contains("Inductive: result passed, lrat verified\n"));
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn refuses_a_forged_certificate_for_the_right_reason() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("checker.log");
    let e = check(
        &runner(),
        &fixture("model.aag"),
        &fixture("forged.aag"),
        &log,
        &LIMITS,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0006");
    assert!(e.message.contains("Safety failed"), "{}", e.message);
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.starts_with("outcome: rejected, failed: Safety\n"),
        "{text}"
    );
    // A transition that differs from the model fails that check, not Safety.
    let e = check(
        &runner(),
        &fixture("model.aag"),
        &fixture("transition.aag"),
        &log,
        &LIMITS,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0006");
    assert!(e.message.contains("Transition failed"), "{}", e.message);
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn a_certificate_that_is_safe_but_not_inductive_fails_inductive_only() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("checker.log");
    let e = check(
        &runner(),
        &fixture("ind-model.aag"),
        &fixture("ind-witness.aag"),
        &log,
        &LIMITS,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0006");
    assert!(e.message.ends_with("Inductive failed"), "{}", e.message);
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn a_witness_certifaiger_cannot_read_is_rejected_with_its_message() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("checker.log");
    let e = check(
        &runner(),
        &fixture("model.aag"),
        &fixture("cyclic.aag"),
        &log,
        &LIMITS,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0006");
    assert!(
        e.message.contains("cyclic definition for and gate 3"),
        "{}",
        e.message
    );
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn refuses_a_missing_file_with_its_own_message() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("checker.log");
    let e = check(
        &runner(),
        &fixture("model.aag"),
        &dir.path().join("none.aag"),
        &log,
        &LIMITS,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0014");
    assert!(e.message.contains("missing file none.aag"), "{}", e.message);
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn time_limit_stops_the_checker() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("checker.log");
    let limits = Limits {
        time: Duration::from_millis(30),
        memory_bytes: 4 << 30,
    };
    let e = check(
        &runner(),
        &fixture("model.aag"),
        &fixture("witness.aag"),
        &log,
        &limits,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0010");
    assert!(e.message.contains("time limit of 30ms"), "{}", e.message);
    // The killed script cannot clean up after itself: the driver removes the directory.
    assert!(!dir.path().join("checker-tmp").exists());
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "outcome: stopped at the time limit of 30ms\n"
    );
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn pin_check_covers_the_check_script() {
    // The digest in the manifest is the one of `bin/check`. The rest of the closure (the
    // tools the script runs) is fixed by the read-only store path the script lives in.
    let id = runner().identify(Tool::Certifaiger).unwrap();
    assert_eq!(id.version, "10.4.0");
    // The same manifest with another digest for the checker is refused.
    let manifest = std::env::var_os(TOOLS_VAR).expect(TOOLS_VAR);
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(manifest).unwrap()).unwrap();
    json["tools"]["certifaiger"]["blake3"] = "00".repeat(32).into();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("equiv-tools.json");
    std::fs::write(&path, json.to_string()).unwrap();
    let e = ProcessRunner::from_manifest(&path, Job::default()).unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0008");
    assert!(
        e.message
            .contains("tool `certifaiger` (binary check) does not match its pinned blake3 digest"),
        "{}",
        e.message
    );
}
