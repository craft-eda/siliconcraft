//! The frontend run end to end on recorded slang ASTs, hand-written Word IR and a fake
//! certifaiger that answers with recorded outputs.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common;

use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::path::Path;

use common::{
    EMPTY, FF, FF_FLIPPED, MUX, MUX_SWAPPED, TWO_READS, TWO_READS_HALF, TWO_STATE, UNRESET_READ,
    UNRESET_READ_COMPLEMENT, UNRESET_READ_UNPAIRED, UNRESET_READ_WRONG, VAC, VALID_DATA, X_LOAD_5,
    job, no_runner, partial_runner, runner,
};
use sc_equiv::aig::{Claim, TraceVerdict, check_trace, read_trace};
use sc_equiv::codes::{EQV0003, EQV0004, EQV0005, EQV0006, EQV0007, EQV0008, EQV0012};
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{
    Report, run_frontend, run_frontend_corrupting_traces, run_frontend_forcing_zeros,
};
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
    let cex = d.path().join("equiv/cex");
    assert!(!cex.join("b0.witness").exists());
    assert!(cex.join("b0.unconfirmed").exists());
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
    let r = run_frontend(&job(d.path(), "comb_vinit", MUX), &rn, &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(has(&r, &EQV0005));
    assert!(codes(&r).iter().any(|c| c == "EQV0101"), "{:?}", codes(&r));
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
fn stats_hold_counts_and_no_times() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &job(d.path(), "run_mux", MUX),
        &runner(d.path(), "accept"),
        &meter(),
    );
    assert!(r.stats.sat_calls > 0);
    let s = std::fs::read_to_string(d.path().join("equiv/stats.json")).unwrap();
    assert!(
        !s.contains("\"times\"") && s.contains("\"load_average\"") && s.contains("\"counts\""),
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
    let dir = Path::new(crate::manifest_dir()).join("../sc-equiv-search/tests/fixtures/cert");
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

fn clocked(d: &Path, text: &str) -> sc_equiv::run::FrontendJob {
    let mut j = job(d, "ff_async", text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j
}

#[test]
fn clocked_register_with_async_reset_is_equivalent() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_frontend(&clocked(d.path(), FF), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(rn.calls().len(), 1);
}

#[test]
fn flipped_reset_value_is_different_with_checked_trace() {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let r = run_frontend(&clocked(d.path(), FF_FLIPPED), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(rn.calls().len(), 0);
    assert_eq!(r.verdict.counts().internal_errors, 0);
    let cex = d.path().join("equiv/cex");
    let found = std::fs::read_dir(cex)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "witness")
        })
        .count();
    assert!(found >= 1);
}

#[test]
fn a_reused_run_dir_keeps_no_file_of_the_earlier_run() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &job(d.path(), "run_mux", MUX),
        &runner(d.path(), "accept"),
        &meter(),
    );
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    let eq = d.path().join("equiv");
    assert!(eq.join("cert/witness.aig").exists() && eq.join("cert/checker.log").exists());
    let r = run_frontend(
        &job(d.path(), "run_mux", MUX_SWAPPED),
        &no_runner(),
        &meter(),
    );
    assert_eq!(r.verdict.status(), RunStatus::Different);
    assert!(!eq.join("cert/witness.aig").exists());
    assert!(!eq.join("cert/checker.log").exists());
    assert!(eq.join("cex/b0.witness").exists());
}

#[test]
fn a_dangling_equiv_symlink_is_refused_and_kept() {
    let d = tempfile::tempdir().unwrap();
    let eq = d.path().join("equiv");
    std::os::unix::fs::symlink(d.path().join("nowhere"), &eq).unwrap();
    let r = run_frontend(
        &job(d.path(), "run_mux", MUX),
        &runner(d.path(), "accept"),
        &meter(),
    );
    assert!(has(&r, &sc_equiv::codes::EQV0023), "{:?}", codes(&r));
    assert!(
        std::fs::symlink_metadata(&eq)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_ne!(r.verdict.status(), RunStatus::Equivalent);
}

#[test]
fn a_marker_that_cannot_be_written_is_an_internal_error_not_a_refusal() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let (j, rn) = (job(&out, "run_mux", MUX), runner(&out, "accept"));
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o555)).unwrap();
    let r = run_frontend(&j, &rn, &meter());
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(has(&r, &sc_equiv::codes::EQV0013), "{:?}", codes(&r));
    assert!(!has(&r, &sc_equiv::codes::EQV0005), "{:?}", codes(&r));
    assert!(!has(&r, &sc_equiv::codes::EQV0023), "{:?}", codes(&r));
    assert_eq!(
        r.verdict.status(),
        RunStatus::InternalError,
        "{:?}",
        codes(&r)
    );
}

#[test]
fn a_foreign_equiv_folder_is_refused_and_kept() {
    let d = tempfile::tempdir().unwrap();
    let eq = d.path().join("equiv");
    std::fs::create_dir_all(eq.join("sub")).unwrap();
    std::fs::write(eq.join("keep.txt"), "mine").unwrap();
    std::fs::write(eq.join("sub/deep.txt"), "mine").unwrap();
    let r = run_frontend(
        &job(d.path(), "run_mux", MUX),
        &runner(d.path(), "accept"),
        &meter(),
    );
    assert!(has(&r, &sc_equiv::codes::EQV0023), "{:?}", codes(&r));
    assert!(
        r.diagnostics
            .iter()
            .any(|x| *x.code() == sc_equiv::codes::EQV0023 && x.message.contains("left as it is")),
        "{:?}",
        r.diagnostics
    );
    assert_ne!(r.verdict.status(), RunStatus::Equivalent);
    assert_eq!(
        std::fs::read_to_string(eq.join("keep.txt")).unwrap(),
        "mine"
    );
    assert!(eq.join("sub/deep.txt").exists());
    assert!(!eq.join("verdict.json").exists());
    assert!(!eq.join(".sc-equiv-run").exists());
}

#[test]
fn an_empty_equiv_folder_is_used() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("equiv")).unwrap();
    let r = run_frontend(
        &job(d.path(), "run_mux", MUX),
        &runner(d.path(), "accept"),
        &meter(),
    );
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
}

#[test]
fn unavailable_certifaiger_is_undecided_not_an_internal_error() {
    let d = tempfile::tempdir().unwrap();
    // No identity for the tool: `identify` answers EQV0008.
    let r = run_frontend(&job(d.path(), "run_mux", MUX), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Undecided,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().internal_errors, 0);
    assert!(has(&r, &EQV0008), "{:?}", codes(&r));
}

#[test]
fn a_stopped_checker_is_undecided_not_an_internal_error() {
    let d = tempfile::tempdir().unwrap();
    let mut res = common::certifaiger_result("accept");
    res.stopped = Some(sc_equiv::runner::StopReason::Time);
    let r = run_frontend(
        &job(d.path(), "run_mux", MUX),
        &common::runner_with(d.path(), res),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Undecided,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().internal_errors, 0);
    assert!(codes(&r).iter().any(|c| c == "EQV0010"), "{:?}", codes(&r));
}

#[test]
fn unroll_cap_of_the_job_reaches_the_mapping() {
    let d = tempfile::tempdir().unwrap();
    let mut j = job(d.path(), "loop_cap", MUX);
    j.unroll_cap = 5;
    let r = run_frontend(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(
        r.diagnostics
            .iter()
            .any(|x| x.code().as_str() == "EQV0127" && x.message.contains("cap of 5")),
        "{:?}",
        r.diagnostics
    );
}

#[test]
fn phases_begin_in_order() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let (r, paths) = common::with_phase_log(|live| {
        sc_equiv::run::run_frontend_observed(&job(d.path(), "run_mux", MUX), &rn, &meter(), live)
    });
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    // An equivalent run opens no bmc phase; its steps open inside the phase they belong to.
    assert_eq!(
        paths,
        [
            "read",
            "miter",
            "miter/write",
            "miter/x-rate",
            "miter/x-rate/sim-model",
            "induct",
            "induct/prune",
            "induct/candidates",
            "induct/candidates/sim-model",
            "cert",
            "cover",
            "cover/cover-bmc-search",
        ],
    );
    let top: Vec<String> = paths
        .clone()
        .into_iter()
        .filter(|p| !p.contains('/'))
        .collect();
    for p in &top {
        assert!(sc_equiv::run::PHASES.contains(&p.as_str()), "{p}");
    }
    for p in paths.iter().filter(|p| p.contains('/')) {
        let last = p.rsplit('/').next().unwrap_or_default();
        assert!(sc_equiv::run::SUB_PHASES.contains(&last), "{p}");
    }
}

fn clocked_case(d: &Path, case: &str, text: &str) -> sc_equiv::run::FrontendJob {
    let mut j = job(d, case, text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j
}

/// Rule "free start": a register without a reset that the output reads before the first write
/// starts at its own value on each side. When no impl register pairs with it by name, a trace
/// in the first step after the reset phase differs for its gold start, which it holds and
/// which replays on the written model. Some gold start matches the impl start, so the trace
/// refutes only its gold start and the bits stay undecided (`EQV0016`).
#[test]
fn unpaired_unreset_register_trace_refutes_only_its_gold_start() {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let r = run_frontend(
        &clocked_case(d.path(), "run_unreset_read", UNRESET_READ_UNPAIRED),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Undecided,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().internal_errors, 0);
    assert_eq!(rn.calls().len(), 0);
    assert_eq!(
        r.diagnostics
            .iter()
            .filter(|x| x.code().as_str() == "EQV0016")
            .count(),
        4
    );
    let eq = d.path().join("equiv");
    let model = std::fs::read(eq.join("cert/model.aig")).unwrap();
    for i in 0..4u32 {
        let t = std::fs::read_to_string(eq.join(format!("cex/b{i}.witness"))).unwrap();
        // Two steps: the reset phase, then the free starts that the trace holds.
        let tr = read_trace(&t).unwrap();
        assert_eq!(tr.steps.len(), 2, "{t}");
        assert_eq!(
            check_trace(&model, &t, Claim::Bad(i)).unwrap(),
            TraceVerdict::Confirmed { step: 1 }
        );
        let confirm = std::fs::read_to_string(eq.join(format!("cex/b{i}.confirm"))).unwrap();
        assert!(confirm.contains("refuted, not the claim"), "{confirm}");
    }
}

/// Rule "free start": a data register without a reset that is written before a valid bit with
/// a reset lets the output read it proves `equivalent`.
#[test]
fn unreset_data_under_valid_bit_is_equivalent() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_frontend(
        &clocked_case(d.path(), "run_valid_data", VALID_DATA),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(rn.calls().len(), 1);
    for b in r.verdict.bits() {
        assert_eq!(
            (b.status, b.cover),
            (BitStatus::Proved, CoverStatus::Covered)
        );
    }
}

fn count(r: &Report, name: &str) -> u64 {
    r.stats
        .counts
        .iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("no count {name}: {:?}", r.stats.counts))
        .1
}

/// Pruning: only free-start registers, so every x latch stays 0 and the search drops them all;
/// the run is still proved and the witness carries the zero lemmas.
#[test]
fn free_start_registers_prune_every_x_latch() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_frontend(
        &clocked_case(d.path(), "run_valid_data", VALID_DATA),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    // valid_q and the four bits of data_q.
    assert_eq!(count(&r, "x-latches"), 5);
    assert_eq!(count(&r, "zero-x-latches"), 5);
    assert!(count(&r, "search-ands") < count(&r, "model-ands"));
    assert!(count(&r, "search-latches") + 5 <= count(&r, "model-latches"));
}

/// Pruning: an x constant reaches the register, so its x latches are kept and the run proves
/// the implementation that stores 5 where gold stores x (a don't care only while x is seen).
#[test]
fn an_x_constant_into_a_register_keeps_its_x_latches() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_frontend(
        &clocked_case(d.path(), "run_x_load", X_LOAD_5),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(rn.calls().len(), 1);
    assert_eq!(count(&r, "x-latches"), 4);
    assert_eq!(count(&r, "zero-x-latches"), 0);
}

/// A wrong prune (the x latches fed by the x constant forced to 0) makes the search see a
/// difference that the model does not have: the trace check refuses its trace (`EQV0007`) and
/// nothing is proved.
#[test]
fn a_wrong_prune_is_caught_by_the_trace_check() {
    let d = tempfile::tempdir().unwrap();
    // The wrong zeros let the induction prove some bads; the partial certificate of that proof
    // is the checker's to reject (as the real checker does: the zero facts are in the witness).
    let rn = partial_runner(d.path(), "reject-safety");
    let r = run_frontend_forcing_zeros(
        &clocked_case(d.path(), "run_x_load", X_LOAD_5),
        &rn,
        &meter(),
        &sc_equiv::model::rules::Rules::exact(),
        sc_equiv::testing::gold_x_latches,
    );
    assert_ne!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert!(has(&r, &EQV0007), "{:?}", codes(&r));
    assert_eq!(rn.calls().len(), 1);
    assert!(has(&r, &EQV0006), "{:?}", codes(&r));
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Proved)
    );
}

/// Rule "paired start": the same register pairs with the gold register by name, so the gold
/// start is the impl start and the run proves `equivalent`.
#[test]
fn paired_unreset_register_is_equivalent() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_frontend(
        &clocked_case(d.path(), "run_unreset_read", UNRESET_READ),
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
        r.stats
            .counts
            .iter()
            .any(|(n, v)| n == "start-pairs" && *v == 4),
        "{:?}",
        r.stats.counts
    );
}

/// Rule "paired start", the refutation of the claim: the impl matches gold only when gold
/// starts at the complement of the paired impl start. The trace of the paired miter refutes
/// the pairing, not the claim, so the bits stay undecided with `EQV0016`, and the check is
/// written next to each trace.
#[test]
fn a_trace_that_only_refutes_the_pairing_is_undecided() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &clocked_case(d.path(), "run_unreset_read", UNRESET_READ_COMPLEMENT),
        &no_runner(),
        &meter(),
    );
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
            .all(|b| b.status == BitStatus::Undecided)
    );
    let notes: Vec<_> = r
        .diagnostics
        .iter()
        .filter(|x| x.code().as_str() == "EQV0016")
        .collect();
    assert_eq!(notes.len(), 4, "{:?}", r.diagnostics);
    assert!(
        notes[0]
            .message
            .contains("the trace differs only for its gold start; another gold start matches"),
        "{}",
        notes[0].message
    );
    let confirm = std::fs::read_to_string(d.path().join("equiv/cex/b0.confirm")).unwrap();
    assert!(
        confirm.contains("the gold start of the trace is refuted, not the claim"),
        "{confirm}"
    );
}

/// A difference after a load holds for every gold start: the check confirms it and the bits
/// are `different`.
#[test]
fn a_difference_for_every_gold_start_stays_different() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &clocked_case(d.path(), "run_unreset_read", UNRESET_READ_WRONG),
        &no_runner(),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert!(!r.diagnostics.iter().any(|x| x.code().as_str() == "EQV0016"));
    let confirm = std::fs::read_to_string(d.path().join("equiv/cex/b0.confirm")).unwrap();
    assert!(confirm.contains("the difference is confirmed"), "{confirm}");
}

/// A gold register with an initial value (a two-state register starts at 0) has no free start:
/// the name pair is dropped, not refused. Gold starts at 0, impl at a free value, so the run is
/// `different`.
#[test]
fn a_name_pair_without_a_free_start_is_dropped() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &clocked_case(d.path(), "run_two_state", TWO_STATE),
        &no_runner(),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert!(!r.diagnostics.iter().any(|x| x.code().as_str() == "EQV0340"));
    assert!(
        r.stats
            .counts
            .iter()
            .any(|(n, v)| n == "start-pairs" && *v == 0),
        "{:?}",
        r.stats.counts
    );
}

/// The gold start check asks about the bit of the trace only: `a_o` alone matches gold when
/// gold starts at the complement, `b_o` alone when it starts at the impl start, so no bit is
/// `different`, although no gold start makes both equal at once.
#[test]
fn the_gold_start_check_is_per_bit() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &clocked_case(d.path(), "run_two_reads", TWO_READS),
        &no_runner(),
        &meter(),
    );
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
            .all(|b| b.status != BitStatus::Different),
        "{:?}",
        r.verdict.bits()
    );
    assert!(
        r.diagnostics
            .iter()
            .any(|x| x.code().as_str() == "EQV0016" && x.message.starts_with("`a_o")),
        "{:?}",
        r.diagnostics
    );
}

/// The AIGER header fields `M I L O A B` of a binary model file.
fn header(bytes: &[u8]) -> Vec<u64> {
    let line = bytes.split(|b| *b == b'\n').next().unwrap();
    std::str::from_utf8(line)
        .unwrap()
        .split(' ')
        .skip(1)
        .map(|f| f.parse().unwrap())
        .collect()
}

/// A proof of some bads only: the bads the induction proves (`b_o`, through the pair of `r`)
/// are checked against their cone of influence in `model.aig`, and only an accepted partial
/// certificate makes their bits `proved`.
#[test]
fn accepted_partial_certificate_proves_exactly_its_bits() {
    let d = tempfile::tempdir().unwrap();
    let rn = partial_runner(d.path(), "accept");
    let r = run_frontend(
        &clocked_case(d.path(), "run_two_reads", TWO_READS_HALF),
        &rn,
        &meter(),
    );
    let st: Vec<(String, BitStatus)> = r
        .verdict
        .bits()
        .iter()
        .map(|b| (b.bit.clone(), b.status))
        .collect();
    assert_eq!(
        st,
        // `a_o` differs only for its gold start (`EQV0016`): another start matches.
        vec![
            ("a_o".to_owned(), BitStatus::Undecided),
            ("b_o".to_owned(), BitStatus::Proved),
        ],
        "{:?}",
        r.diagnostics
    );
    assert_eq!(rn.calls().len(), 1);
    assert_eq!(r.verdict.status(), RunStatus::Undecided);
    assert_eq!(r.verdict.counts().proved, 1);
    let eq = d.path().join("equiv/cert");
    let full = header(&std::fs::read(eq.join("model.aig")).unwrap());
    let part = header(&std::fs::read(eq.join("model-partial.aig")).unwrap());
    // The cone of influence of `b_o`: the same inputs and latches, the gates of `a_o` left
    // out; one bad of the two.
    assert_eq!(full.len(), 6, "{full:?}");
    assert_eq!(full[1..4], part[1..4]);
    assert_eq!((full[4], part[4]), (28, 21));
    assert_eq!((full[5], part[5]), (2, 1));
    assert!(eq.join("witness-partial.aig").exists());
    assert!(!eq.join("witness.aig").exists());
}

#[test]
fn rejected_partial_certificate_proves_nothing() {
    let d = tempfile::tempdir().unwrap();
    let rn = partial_runner(d.path(), "reject-safety");
    let r = run_frontend(
        &clocked_case(d.path(), "run_two_reads", TWO_READS_HALF),
        &rn,
        &meter(),
    );
    assert_eq!(rn.calls().len(), 1);
    assert!(has(&r, &EQV0006), "{:?}", codes(&r));
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Proved),
        "{:?}",
        r.verdict.bits()
    );
}

type CoverOutcome = (Vec<String>, Vec<String>, Vec<(String, Vec<u8>)>);

/// Everything a cover phase leaves: the messages of the report, the status of every bit and the
/// bytes of every file below `cover/` except `cover.aig`, in file name order.
fn cover_outcome(dir: &Path, r: &Report) -> CoverOutcome {
    let msgs = r
        .diagnostics
        .iter()
        .map(|d| format!("{} {}", d.code().as_str(), d.message))
        .collect();
    let bits = r
        .verdict
        .bits()
        .iter()
        .map(|b| format!("{} {:?} {:?}", b.bit, b.status, b.cover))
        .collect();
    let mut files: Vec<_> = std::fs::read_dir(dir.join("equiv/cover"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file() && p.file_name().unwrap() != "cover.aig")
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect();
    files.sort();
    (msgs, bits, files)
}

/// The implementation of `run_shift`: a chain of 16 flops, one output per stage.
fn shift_impl() -> String {
    let mut t = "sc.word 1\nmodule \"run_shift\" {\n  %0 = input \"clk_i\" : i1\n  \
                 %1 = input \"rst_ni\" : i1\n  %2 = input \"d_i\" : i1\n  \
                 %3 = not %1 : i1\n  %4 = const 0x0 : i1\n"
        .to_owned();
    for k in 0..16 {
        let prev = if k == 0 { 2 } else { k + 4 };
        writeln!(
            t,
            "  %{} = reg \"s{k}\" %0, %{prev} rst async %3, %4 : i1",
            k + 5
        )
        .unwrap();
    }
    for k in 0..16 {
        writeln!(t, "  output \"o{k}\" %{}", k + 5).unwrap();
    }
    t + "}\n"
}

/// Cuts the last step like [`cut`], after a wait that is longer for a shorter trace, so that the
/// confirmations of the shallow targets finish after those of the deep ones: the completion
/// order of the targets is the reverse of their order.
fn delay_then_cut(t: String) -> String {
    let steps = t.lines().count() as u64;
    std::thread::sleep(std::time::Duration::from_millis(
        10 * 40u64.saturating_sub(steps),
    ));
    cut(t)
}

fn shift_run(threads: usize, corrupt: bool) -> CoverOutcome {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let mut j = job(d.path(), "run_shift", &shift_impl());
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    // The trace of stage k has about k + 1 steps.
    j.bmc_depth = 24;
    let r = sc_kernel::run_at(threads, || {
        if corrupt {
            run_frontend_corrupting_traces(
                &j,
                &rn,
                &meter(),
                &sc_equiv::model::rules::Rules::exact(),
                delay_then_cut,
            )
        } else {
            run_frontend(&j, &rn, &meter())
        }
    })
    .unwrap();
    cover_outcome(d.path(), &r)
}

/// The confirmations of the cover targets run in parallel, deepest trace first. Sixteen targets
/// with traces of 1 to 16 steps leave exactly one witness each (`c<i>.witness`, or
/// `c<i>.unconfirmed` when the check refuses it), and the files, the messages and the status of
/// every bit are the same at 1 and 8 threads. With a hook that makes the shallow targets finish
/// last, the refusals (`EQV0007`) are exactly `c0` to `c15`, in that order, at both.
#[test]
fn the_cover_phase_is_the_same_at_one_and_eight_threads() {
    for corrupt in [false, true] {
        let one = shift_run(1, corrupt);
        let eight = shift_run(8, corrupt);
        assert_eq!(one, eight, "corrupt={corrupt}");
        let ext = if corrupt { "unconfirmed" } else { "witness" };
        let names: Vec<_> = one.2.iter().map(|(n, _)| n.clone()).collect();
        let mut want: Vec<_> = (0..16).map(|i| format!("c{i}.{ext}")).collect();
        want.sort();
        assert_eq!(names, want, "corrupt={corrupt}");
        // The traces have different depths: stage k needs k + 1 steps.
        let lines = |n: &str| {
            let f = one.2.iter().find(|(m, _)| m == n).unwrap();
            String::from_utf8_lossy(&f.1).lines().count()
        };
        let all: Vec<_> = (0..16).map(|i| lines(&format!("c{i}.{ext}"))).collect();
        assert!(all[15] > all[0] + 10, "{all:?}");
        let refused: Vec<_> = one.0.iter().filter(|m| m.starts_with("EQV0007")).collect();
        if corrupt {
            let want: Vec<String> = (0..16)
                .map(|i| {
                    format!(
                        "EQV0007 the trace for c{i}.witness was not confirmed: the property \
                         does not hold in the last step"
                    )
                })
                .collect();
            assert_eq!(refused, want.iter().collect::<Vec<_>>());
        } else {
            assert!(refused.is_empty(), "{refused:?}");
        }
    }
}
