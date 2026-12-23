//! Sign-off of "a register that only holds its reset value is replaced by its constant": the
//! recorded gold RTL `hold_*` (`sc-equiv-rtl/tests/rtl`) against the hand-written Sky130 netlists
//! `tests/hold/*.v`, where the register and its dead logic are gone. The positives must be
//! proved and their certificates are the fixtures `hold-*.{model,witness}.aig` of
//! `sc-equiv-cert` (compared with certifaiger by its `agree` tests); the negatives must not be
//! accepted: the trace is checked and refutes only its own gold start (`EQV0016`), so the verdict
//! is undecided, not different (see `not_proved`). The proofs with the real tools are `hold_real` of `sc-app`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::{Path, PathBuf};

use crate::common::{cones_agree, netlist_job, no_runner, runner};
use sc_equiv::aig::read_trace;
use sc_equiv::codes::{EQV0004, EQV0007, EQV0016};
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{NetlistJob, Report, run_netlist};
use sc_equiv::testing::CountingMeter;
use sc_equiv::verdict::{BitStatus, CoverStatus, RunStatus};

/// The cases that must be proved.
const POSITIVE: [&str; 6] = [
    "hold_async",
    "hold_sync",
    "hold_and",
    "hold_en0",
    "hold_constd",
    "hold_loop",
];

fn netlist(name: &str) -> String {
    let p = Path::new(crate::manifest_dir())
        .join("tests/hold")
        .join(format!("{name}.v"));
    std::fs::read_to_string(p).unwrap()
}

fn job(d: &Path, gold: &str, steps: u32) -> NetlistJob {
    let mut j = netlist_job(d, gold, &netlist(gold));
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j.reset_steps = steps;
    j
}

fn meter() -> CountingMeter {
    CountingMeter::new(u64::MAX)
}

fn fixtures() -> PathBuf {
    Path::new(crate::manifest_dir()).join("../sc-equiv-cert/tests/fixtures")
}

/// The run of `gold` with a certifaiger that accepts: the search must produce a certificate.
fn proved(gold: &str) -> (tempfile::TempDir, Report) {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(&job(d.path(), gold, 1), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{gold}: {:?}",
        r.diagnostics
    );
    for b in r.verdict.bits() {
        assert_eq!(
            (b.status, b.cover),
            (BitStatus::Proved, CoverStatus::Covered),
            "{gold} {}",
            b.port
        );
    }
    assert_eq!(
        rn.calls().len(),
        1,
        "{gold}: the certificate was asked for once"
    );
    cones_agree(&job(d.path(), gold, 1), RunStatus::Equivalent);
    (d, r)
}

/// The run of `gold` that must not be accepted. By the paired start rule the claim is "for
/// every start of the implementation some gold start matches", and the constant matches the
/// gold start 0 (`hold_noreset`, the first reset step 0, an internal reset never applied), so
/// the bit is not `different` but undecided: the trace refutes its own gold start only
/// (`EQV0016`, confirmed by the gold start check), and no certificate exists. The engine `cones`
/// proves the claim: it chooses the start 0 for the register, which has no initial value.
fn not_proved(gold: &str, steps: u32) {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let r = run_netlist(&job(d.path(), gold, steps), &rn, &meter());
    let codes: Vec<_> = r.diagnostics.iter().map(|x| x.code().as_str()).collect();
    assert_eq!(
        r.verdict.status(),
        RunStatus::Undecided,
        "{gold}: {codes:?}"
    );
    assert!(codes.contains(&EQV0016.as_str()), "{gold}: {codes:?}");
    assert!(codes.contains(&EQV0004.as_str()), "{gold}: {codes:?}");
    assert!(
        !codes.contains(&EQV0007.as_str()),
        "{gold}: trace not confirmed"
    );
    assert_eq!(r.verdict.counts().internal_errors, 0, "{gold}");
    assert_eq!(r.verdict.counts().proved, 0, "{gold}");
    assert!(rn.calls().is_empty(), "{gold}: no certificate");
    let t = std::fs::read_to_string(d.path().join("equiv/cex/b0.witness")).unwrap();
    assert!(read_trace(&t).is_ok(), "{gold}");
    cones_agree(&job(d.path(), gold, steps), RunStatus::Equivalent);
}

#[test]
fn async_hold_only_register_is_proved_constant() {
    proved("hold_async");
}

#[test]
fn sync_hold_only_register_with_reset_cone_is_proved_constant() {
    proved("hold_sync");
}

#[test]
fn and_with_reset_zero_is_proved_constant() {
    proved("hold_and");
}

#[test]
fn constant_zero_enable_is_proved_constant() {
    proved("hold_en0");
}

#[test]
fn constant_d_equal_to_the_reset_value_is_proved_constant() {
    proved("hold_constd");
}

#[test]
fn loop_across_a_module_boundary_is_proved_constant() {
    proved("hold_loop");
}

#[test]
fn hold_only_register_without_reset_made_constant_is_not_proved() {
    not_proved("hold_noreset", 1);
}

#[test]
fn async_case_without_reset_steps_is_not_proved() {
    not_proved("hold_async", 0);
}

#[test]
fn reset_from_internal_logic_is_not_proved() {
    not_proved("hold_intrst", 1);
}

#[test]
fn sync_reset_hold_register_feeding_an_unreset_register_is_not_proved() {
    not_proved("hold_syncfeed", 1);
}

/// The certificates of the positives are the files `hold-*.{model,witness}.aig` of
/// `sc-equiv-cert`. With `SC_UPDATE_FIXTURES=1` the test rewrites them.
#[test]
fn hold_cert_fixtures_are_current() {
    let update = std::env::var_os("SC_UPDATE_FIXTURES").is_some();
    for name in POSITIVE {
        let (d, _) = proved(name);
        for kind in ["model", "witness"] {
            let bytes = std::fs::read(d.path().join(format!("equiv/cert/{kind}.aig"))).unwrap();
            let path = fixtures().join(format!("{}.{kind}.aig", name.replace('_', "-")));
            if update {
                std::fs::write(&path, &bytes).unwrap();
            }
            let held = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(
                held == bytes,
                "{} differs from what the code writes",
                path.display()
            );
        }
    }
}

/// The run of `hold_async` with a record file `body` (after the header), proved with a fake
/// certifaiger that accepts; returns the text of `stats.json` and `verdict.json`.
fn with_record(body: &str) -> (String, String) {
    let d = tempfile::tempdir().unwrap();
    let rec = d.path().join("equiv-record");
    std::fs::write(&rec, format!("equiv-record 1\n{body}")).unwrap();
    let rn = runner(d.path(), "accept");
    let mut j = job(d.path(), "hold_async", 1);
    j.record = Some(rec);
    let r = run_netlist(&j, &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().proved, r.verdict.counts().outputs);
    (
        std::fs::read_to_string(d.path().join("equiv/stats.json")).unwrap(),
        std::fs::read_to_string(d.path().join("equiv/verdict.json")).unwrap(),
    )
}

/// The count `name` of `stats.json` (`None` when the run did not write it).
fn count(stats: &str, name: &str) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_str(stats).unwrap();
    v["counts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .map(|c| c["n"].as_u64().unwrap())
}

#[test]
fn a_record_entry_for_the_removed_register_is_a_candidate_and_its_hash_is_an_input() {
    // The record names the golden register `q` (the netlist has no flop for it).
    let (stats, verdict) = with_record("const q 0\n");
    assert_eq!(count(&stats, "record-entries"), Some(1), "{stats}");
    assert_eq!(count(&stats, "candidates-record-const"), Some(1), "{stats}");
    assert_eq!(count(&stats, "record-unpaired"), Some(0), "{stats}");
    assert_eq!(
        count(&stats, "candidates-holds-in-record"),
        Some(1),
        "{stats}"
    );
    assert_eq!(count(&stats, "lemmas"), Some(1), "{stats}");
    assert!(verdict.contains("\"record\""), "{verdict}");
}

#[test]
fn a_false_record_entry_is_refuted_and_the_verdict_is_unchanged() {
    // The register holds 0, so the constant 1 is false: it is a candidate that the induction
    // drops, and the proof of every output goes through. The kept lemmas are those of the run
    // with the true entry (`q` is 0): a kept false constant would add one. The certificate
    // check of this test is a fake that accepts, so the count of kept lemmas is what tells.
    let (stats, _) = with_record("const q 1\nconst nothere 1\nfrob\n");
    assert_eq!(count(&stats, "candidates-record-const"), Some(1), "{stats}");
    assert_eq!(count(&stats, "record-unpaired"), Some(1), "{stats}");
    assert_eq!(count(&stats, "record-unknown-kind"), Some(1), "{stats}");
    assert_eq!(count(&stats, "lemmas"), Some(1), "{stats}");
    // Against the run with the true entry (a repeat of the hold candidate, so dropped as a
    // repeat): exactly one candidate more, and that one is dropped by the first round.
    let (truth, _) = with_record("const q 0\n");
    let more = |key: &str| {
        let of = |s: &str| count(s, key).unwrap_or_else(|| panic!("{key}: {s}"));
        of(&stats).checked_sub(of(&truth))
    };
    assert_eq!(more("candidates"), Some(1), "{stats} {truth}");
    assert_eq!(more("induct-paired-1-dropped"), Some(1), "{stats} {truth}");
}

/// The codes of the run of `hold_async` with the record file `text`, header included.
fn record_codes(text: &str) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    let rec = d.path().join("equiv-record");
    std::fs::write(&rec, text).unwrap();
    let rn = runner(d.path(), "accept");
    let mut j = job(d.path(), "hold_async", 1);
    j.record = Some(rec);
    let r = run_netlist(&j, &rn, &meter());
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    r.diagnostics
        .iter()
        .map(|x| x.code().as_str().to_owned())
        .collect()
}

#[test]
fn a_record_with_a_bad_header_or_ignored_lines_is_reported() {
    let has = |codes: &[String], c: &str| codes.iter().any(|x| x == c);
    let header = record_codes("const q 0\n");
    assert!(has(&header, "EQV0026"), "{header:?}");
    assert!(!has(&header, "EQV0027"), "{header:?}");
    let lines = record_codes("equiv-record 1\nconst q 0\nfrob\nconst [1] 1\nconst q 2\n");
    assert!(has(&lines, "EQV0027"), "{lines:?}");
    assert!(!has(&lines, "EQV0026"), "{lines:?}");
    let good = record_codes("equiv-record 1\nconst q 0\n");
    assert!(!has(&good, "EQV0026") && !has(&good, "EQV0027"), "{good:?}");
}

/// The x rate samples `SIM_STEPS` steps after the reset phase, however long the phase is.
#[test]
fn x_rate_samples_after_a_long_reset_phase() {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let r = run_netlist(&job(d.path(), "hold_sync", 20), &rn, &meter());
    for b in r.verdict.bits() {
        assert!(b.sim_steps > 0, "{}: no sampled step", b.port);
    }
}
