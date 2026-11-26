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
    Path::new(crate::manifest_dir())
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
        "outcome: stopped at the time limit of 30ms, the hang guard `equiv.time_s` (no budget)\n"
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

/// Runs the frontend check of the recorded case `case` against the Word IR `word` with the
/// pinned tools and returns the report and the run directory.
fn run_case(case: &str, word: &str) -> (sc_equiv::run::Report, tempfile::TempDir) {
    run_case_with(case, word, sc_equiv::run::Engine::Induct)
}

/// [`run_case`] with the engine `engine`.
fn run_case_with(
    case: &str,
    word: &str,
    engine: sc_equiv::run::Engine,
) -> (sc_equiv::run::Report, tempfile::TempDir) {
    run_case_checked(case, word, engine, sc_equiv::run::Checker::Certifaiger)
}

/// [`run_case_with`] with the certificate checker `checker`.
fn run_case_checked(
    case: &str,
    word: &str,
    engine: sc_equiv::run::Engine,
    checker: sc_equiv::run::Checker,
) -> (sc_equiv::run::Report, tempfile::TempDir) {
    use sc_equiv::budget::Budget;
    use sc_equiv::model::ir::{Edge, Level};
    use sc_equiv::model::seq::ClockSpec;
    use sc_equiv::run::{FrontendJob, run_frontend};

    let root = Path::new(crate::manifest_dir()).join("..");
    let dir = tempfile::tempdir().unwrap();
    let word_text = dir.path().join("impl.wir");
    std::fs::write(&word_text, word).unwrap();
    let job = FrontendJob {
        ast_json: std::fs::read(root.join(format!("sc-equiv-rtl/tests/ast/{case}.json"))).unwrap(),
        bundle_hash: case.to_owned(),
        word_text,
        top: case.to_owned(),
        clock: ClockSpec::One {
            port: "clk_i".to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![("rst_ni".to_owned(), Level::Low)],
        reset_steps: 1,
        liberty: vec![],
        run_dir: dir.path().to_owned(),
        budget: Budget {
            time: Duration::from_secs(120),
            induct_work: u64::MAX,
            bmc_work: u64::MAX,
            memory_bytes: 4 << 30,
            conflicts: None,
            jobs: std::num::NonZeroUsize::MIN,
        },
        sim_rounds: 4,
        bmc_depth: 4,
        x_rate_limit: (1, 2),
        seed: 7,
        unroll_cap: sc_equiv::rtl::map::MapOptions::default().unroll_cap,
        sim_scope: sc_equiv::search::signature::SimScope::Nodes,
        engine,
        checker,
        gold_mul: sc_equiv::model::blast::mul::MulArch::default(),
        constants: vec![],
        ignored_outputs: vec![],
        sweep_log: None,
    };
    let r = run_frontend(
        &job,
        &runner(),
        &super::meter::JobMeter::new(Job::default()),
    );
    (r, dir)
}

/// The number of uninitialised latches (AIGER 1.9: the reset literal is the latch itself) of
/// the written model of the run in `dir`.
fn free_latches(dir: &Path) -> usize {
    let model = std::fs::read(dir.join("equiv/cert/model.aig")).unwrap();
    let text = String::from_utf8_lossy(&model);
    let mut lines = text.lines();
    let header: Vec<u32> = lines
        .next()
        .unwrap()
        .split(' ')
        .skip(1)
        .map(|n| n.parse().unwrap())
        .collect();
    let (inputs, latches) = (header[1], header[2]);
    lines
        .take(latches as usize)
        .enumerate()
        .filter(|(k, l)| {
            let own = 2 * (inputs + 1 + u32::try_from(*k).unwrap());
            l.split(' ').nth(1) == Some(own.to_string().as_str())
        })
        .count()
}

/// Rule "free start": the run on a design whose data register has no reset writes a model with
/// uninitialised latches on both sides and a witness that keeps them; the pinned certifaiger
/// accepts the certificate.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn accepts_a_certificate_with_free_starts() {
    let (r, dir) = run_case(
        "run_valid_data",
        "sc.word 1\nmodule \"run_valid_data\" {\n  %0 = input \"clk_i\" : i1\n  \
         %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  %3 = input \"d_i\" : i4\n  \
         %4 = not %1 : i1\n  %5 = const 0x0 : i1\n  %6 = const 0x1 : i1\n  \
         %7 = reg \"valid_q\" %0, %6 en %2 rst async %4, %5 : i1\n  \
         %8 = reg \"data_q[3:0]\" %0, %3 en %2 : i4\n  %9 = const 0x0 : i4\n  \
         %10 = mux %7, %8, %9 : i4\n  output \"q_o\" %10\n}\n",
    );
    assert_eq!(
        r.verdict.status(),
        sc_equiv::verdict::RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    let log = std::fs::read_to_string(dir.path().join("equiv/cert/checker.log")).unwrap();
    assert!(log.starts_with("outcome: accepted\n"), "{log}");
    // On each side the four value latches of `data_q` and the one of `valid_q`, whose value
    // before the first reset is free too.
    assert_eq!(free_latches(dir.path()), 10);
}

const VALID_DATA: &str = "sc.word 1\nmodule \"run_valid_data\" {\n  %0 = input \"clk_i\" : i1\n  \
     %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  %3 = input \"d_i\" : i4\n  \
     %4 = not %1 : i1\n  %5 = const 0x0 : i1\n  %6 = const 0x1 : i1\n  \
     %7 = reg \"valid_q\" %0, %6 en %2 rst async %4, %5 : i1\n  \
     %8 = reg \"data_q[3:0]\" %0, %3 en %2 : i4\n  %9 = const 0x0 : i4\n  \
     %10 = mux %7, %8, %9 : i4\n  output \"q_o\" %10\n}\n";

fn count(r: &sc_equiv::run::Report, name: &str) -> Option<u64> {
    r.stats
        .counts
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| *v)
}

/// The own checker (`equiv.checker = own`) decides the certificates of both engines on the
/// same miter as certifaiger does: accepted, with its log.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn own_checker_accepts_the_certificates_of_both_engines() {
    use sc_equiv::run::{Checker, Engine};
    for (engine, log) in [
        (Engine::Induct, "checker.log"),
        (Engine::Ric3, "ric3-checker.log"),
    ] {
        let (r, dir) = run_case_checked("run_valid_data", VALID_DATA, engine, Checker::Own);
        assert_eq!(
            r.verdict.status(),
            sc_equiv::verdict::RunStatus::Equivalent,
            "{engine:?} {:?}",
            r.diagnostics
        );
        let text = std::fs::read_to_string(dir.path().join("equiv/cert").join(log)).unwrap();
        assert!(
            text.starts_with("checker: own\noutcome: accepted\n"),
            "{engine:?} {text}"
        );
    }
}

/// The engine `ric3` on a miter with uninitialised latches: rIC3 proves every bad in one run
/// and the pinned certifaiger accepts its certificate for `model.aig`.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn ric3_certificate_with_free_starts_is_accepted() {
    let (r, dir) = run_case_with("run_valid_data", VALID_DATA, sc_equiv::run::Engine::Ric3);
    assert_eq!(
        r.verdict.status(),
        sc_equiv::verdict::RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(count(&r, "ric3-unsat"), Some(1), "{:?}", r.stats.counts);
    let log = std::fs::read_to_string(dir.path().join("equiv/cert/ric3-checker.log")).unwrap();
    assert!(log.starts_with("outcome: accepted\n"), "{log}");
    assert_eq!(free_latches(dir.path()), 10);
    let id = runner().identify(Tool::Ric3).unwrap();
    assert_eq!(id.version, "1.5.2");
}

/// The engine `ric3` on a real difference: the witness of rIC3 passes our trace check and the
/// gold start check, and the bit is `different`.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn ric3_witness_of_a_difference_is_confirmed() {
    let (r, dir) = run_case_with(
        "run_unreset_read",
        "sc.word 1\nmodule \"run_unreset_read\" {\n  %0 = input \"clk_i\" : i1\n  \
         %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  %3 = input \"d_i\" : i4\n  \
         %4 = not %3 : i4\n  %5 = reg \"q_o[3:0]\" %0, %4 en %2 : i4\n  output \"q_o\" %5\n}\n",
        sc_equiv::run::Engine::Ric3,
    );
    assert_eq!(
        r.verdict.status(),
        sc_equiv::verdict::RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(count(&r, "ric3-sat"), Some(1), "{:?}", r.stats.counts);
    // The witness fits the model and passes the replay: the bit it names is different on the
    // evidence of rIC3, and the bounded search skipped that bit.
    assert_eq!(count(&r, "ric3-confirmed"), Some(1), "{:?}", r.stats.counts);
    for code in ["EQV0007", "EQV0014", "EQV0017"] {
        assert!(
            r.diagnostics.iter().all(|d| d.code().as_str() != code),
            "{:?}",
            r.diagnostics
        );
    }
    let cex = std::fs::read_dir(dir.path().join("equiv/cex"))
        .unwrap()
        .filter(|e| e.as_ref().unwrap().path().extension() == Some("witness".as_ref()))
        .count();
    assert!(cex > 0);
}

/// Rule "paired start": a register read before its first load, paired by name, reads the
/// shared start input in step 0; the pinned certifaiger accepts the certificate.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn accepts_a_certificate_with_paired_starts() {
    let (r, dir) = run_case(
        "run_unreset_read",
        "sc.word 1\nmodule \"run_unreset_read\" {\n  %0 = input \"clk_i\" : i1\n  \
         %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  %3 = input \"d_i\" : i4\n  \
         %4 = reg \"q_o[3:0]\" %0, %3 en %2 : i4\n  output \"q_o\" %4\n}\n",
    );
    assert_eq!(
        r.verdict.status(),
        sc_equiv::verdict::RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    let log = std::fs::read_to_string(dir.path().join("equiv/cert/checker.log")).unwrap();
    assert!(log.starts_with("outcome: accepted\n"), "{log}");
    assert_eq!(free_latches(dir.path()), 8);
}

/// `run_x_load` (a register that a kill input sets to x) against a Word IR text that stores
/// `stored` (4 bits) where gold stores x.
fn x_load_job(dir: &Path, stored: u8) -> sc_equiv::run::FrontendJob {
    use sc_equiv::budget::Budget;
    use sc_equiv::model::ir::{Edge, Level};
    use sc_equiv::model::seq::ClockSpec;

    let root = Path::new(crate::manifest_dir()).join("..");
    let word = dir.join("impl.wir");
    std::fs::write(
        &word,
        format!(
            "sc.word 1\nmodule \"run_x_load\" {{\n  %0 = input \"clk_i\" : i1\n  \
             %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
             %3 = input \"kill_i\" : i1\n  %4 = input \"d_i\" : i4\n  %5 = not %1 : i1\n  \
             %6 = const 0x0 : i4\n  %7 = const 0x{stored:x} : i4\n  %8 = mux %3, %7, %4 : i4\n  \
             %9 = or %3, %2 : i1\n  \
             %10 = reg \"q_o[3:0]\" %0, %8 en %9 rst async %5, %6 : i4\n  output \"q_o\" %10\n}}\n"
        ),
    )
    .unwrap();
    sc_equiv::run::FrontendJob {
        ast_json: std::fs::read(root.join("sc-equiv-rtl/tests/ast/run_x_load.json")).unwrap(),
        bundle_hash: "x-load".to_owned(),
        word_text: word,
        top: "run_x_load".to_owned(),
        clock: ClockSpec::One {
            port: "clk_i".to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![("rst_ni".to_owned(), Level::Low)],
        reset_steps: 1,
        liberty: vec![],
        run_dir: dir.to_owned(),
        budget: Budget {
            time: Duration::from_secs(120),
            induct_work: u64::MAX,
            bmc_work: u64::MAX,
            memory_bytes: 4 << 30,
            conflicts: None,
            jobs: std::num::NonZeroUsize::MIN,
        },
        sim_rounds: 4,
        bmc_depth: 4,
        x_rate_limit: (1, 2),
        seed: 7,
        unroll_cap: sc_equiv::rtl::map::MapOptions::default().unroll_cap,
        sim_scope: sc_equiv::search::signature::SimScope::Nodes,
        engine: sc_equiv::run::Engine::Induct,
        checker: sc_equiv::run::Checker::Certifaiger,
        gold_mul: sc_equiv::model::blast::mul::MulArch::default(),
        constants: vec![],
        ignored_outputs: vec![],
        sweep_log: None,
    }
}

/// The pruned search keeps the x latches an x constant feeds; the witness of the proof (where
/// gold stores x the implementation stores 5) is accepted.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn accepts_a_certificate_with_x_latches_kept() {
    use sc_equiv::run::run_frontend;
    use sc_equiv::verdict::RunStatus;

    let dir = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &x_load_job(dir.path(), 5),
        &runner(),
        &super::meter::JobMeter::new(Job::default()),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    let log = std::fs::read_to_string(dir.path().join("equiv/cert/checker.log")).unwrap();
    assert!(log.starts_with("outcome: accepted\n"), "{log}");
}

/// A wrong prune (the x latches fed by the x constant forced to 0) lets the search prove an
/// implementation that stores 0 where gold stores x with the lemma `x latch == 0`, which is
/// false after a kill: certifaiger rejects the witness.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn rejects_the_witness_of_a_wrong_prune() {
    use sc_equiv::run::run_frontend_forcing_zeros;
    use sc_equiv::verdict::RunStatus;

    let dir = tempfile::tempdir().unwrap();
    let r = run_frontend_forcing_zeros(
        &x_load_job(dir.path(), 0),
        &runner(),
        &super::meter::JobMeter::new(Job::default()),
        &sc_equiv::model::rules::Rules::exact(),
        sc_equiv::testing::gold_x_latches,
    );
    assert_ne!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    let rejected = r
        .diagnostics
        .iter()
        .find(|d| d.code().as_str() == "EQV0006")
        .unwrap_or_else(|| panic!("no rejection: {:?}", r.diagnostics));
    assert!(
        rejected.message.contains("Inductive"),
        "{}",
        rejected.message
    );
    let log = std::fs::read_to_string(dir.path().join("equiv/cert/checker.log")).unwrap();
    assert!(log.starts_with("outcome: rejected"), "{log}");
}
