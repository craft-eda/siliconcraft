//! The frontend run end to end on recorded slang ASTs and hand-written Word IR.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common;

use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::path::Path;

use common::{
    EMPTY, FF, FF_FLIPPED, MUX, MUX_SWAPPED, TWO_READS_HALF, TWO_STATE, UNRESET_READ,
    UNRESET_READ_COMPLEMENT, UNRESET_READ_UNPAIRED, UNRESET_READ_WRONG, VAC, VALID_DATA, X_LOAD_5,
    accepted, checker, job, no_runner,
};
use fc_equiv::aig::{Claim, TraceVerdict, check_trace, read_trace};
use fc_equiv::codes::{EQV0003, EQV0004, EQV0005, EQV0007, EQV0008, EQV0012, EQV0020};
use fc_equiv::model::ir::{Edge, Level};
use fc_equiv::model::seq::ClockSpec;
use fc_equiv::run::{Report, run_frontend, run_frontend_corrupting_traces};
use fc_equiv::testing::{FakeMeter, FakeRunner};
use fc_equiv::verdict::{BitStatus, CoverStatus, RunStatus};

fn meter() -> FakeMeter {
    FakeMeter::open()
}

fn codes(r: &Report) -> Vec<String> {
    r.diagnostics
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

fn has(r: &Report, code: &craft_api::diag::Code) -> bool {
    r.diagnostics.iter().any(|d| d.code() == code)
}

#[test]
fn equal_designs_equivalent() {
    let d = tempfile::tempdir().unwrap();
    let rn = checker();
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
    assert!(accepted(d.path()));
    let eq = d.path().join("equiv");
    for f in [
        "verdict.json",
        "stats.json",
        "report.txt",
        "points.tsv",
        "cert/step.aig",
        "cert/step.claims",
        "cert/cones.cert",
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
    assert!(!d.path().join("equiv/cert/checker.log").exists());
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

#[test]
fn unconfirmed_trace_is_eqv0007() {
    // Both sides agree while every input is 0, so the trace does not reach the bad.
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend_corrupting_traces(
        &job(d.path(), "run_mux", MUX_SWAPPED),
        &no_runner(),
        &meter(),
        &fc_equiv::model::rules::Rules::exact(),
        common::zero_inputs,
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
    let r = run_frontend(&job(d.path(), "run_vac", VAC), &checker(), &meter());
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
    // No time: the guard stops the run before the first claim.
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
    assert!(has(&r, &EQV0020), "{:?}", codes(&r));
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
    assert!(!d.path().join("equiv/cert/checker.log").exists());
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
        let _ = run_frontend(&j, &checker(), &meter());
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
    let r = run_frontend(&job(d.path(), "run_mux", MUX), &checker(), &meter());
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
    let _ = run_frontend(&job(d.path(), "run_mux", MUX), &checker(), &meter());
    let log = std::fs::read_to_string(d.path().join("equiv/cert/checker.log")).unwrap();
    assert!(
        log.starts_with("checker: cones\noutcome: accepted\n"),
        "{log}"
    );
}

fn clocked(d: &Path, text: &str) -> fc_equiv::run::FrontendJob {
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
    let rn = checker();
    let r = run_frontend(&clocked(d.path(), FF), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert!(accepted(d.path()));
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
    assert!(!d.path().join("equiv/cert/checker.log").exists());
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
    let r = run_frontend(&job(d.path(), "run_mux", MUX), &checker(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    let eq = d.path().join("equiv");
    assert!(eq.join("cert/cones.cert").exists() && eq.join("cert/checker.log").exists());
    let r = run_frontend(
        &job(d.path(), "run_mux", MUX_SWAPPED),
        &no_runner(),
        &meter(),
    );
    assert_eq!(r.verdict.status(), RunStatus::Different);
    assert!(!eq.join("cert/cones.cert").exists());
    assert!(!eq.join("cert/checker.log").exists());
    assert!(eq.join("cex/b0.witness").exists());
}

#[test]
fn a_dangling_equiv_symlink_is_refused_and_kept() {
    let d = tempfile::tempdir().unwrap();
    let eq = d.path().join("equiv");
    std::os::unix::fs::symlink(d.path().join("nowhere"), &eq).unwrap();
    let r = run_frontend(&job(d.path(), "run_mux", MUX), &checker(), &meter());
    assert!(has(&r, &fc_equiv::codes::EQV0023), "{:?}", codes(&r));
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
    let (j, rn) = (job(&out, "run_mux", MUX), checker());
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o555)).unwrap();
    let r = run_frontend(&j, &rn, &meter());
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(has(&r, &fc_equiv::codes::EQV0013), "{:?}", codes(&r));
    assert!(!has(&r, &fc_equiv::codes::EQV0005), "{:?}", codes(&r));
    assert!(!has(&r, &fc_equiv::codes::EQV0023), "{:?}", codes(&r));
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
    let r = run_frontend(&job(d.path(), "run_mux", MUX), &checker(), &meter());
    assert!(has(&r, &fc_equiv::codes::EQV0023), "{:?}", codes(&r));
    assert!(
        r.diagnostics
            .iter()
            .any(|x| *x.code() == fc_equiv::codes::EQV0023 && x.message.contains("left as it is")),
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
    let r = run_frontend(&job(d.path(), "run_mux", MUX), &checker(), &meter());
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
    let rn = checker();
    let (r, paths) = common::with_phase_log(|live| {
        fc_equiv::run::run_frontend_observed(&job(d.path(), "run_mux", MUX), &rn, &meter(), live)
    });
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    // Every claim is proved, so nothing looks for a difference.
    assert_eq!(
        paths,
        [
            "read",
            "cones",
            "cones/step",
            "cones/cover-model",
            "cones/map",
            "cones/points",
            "cones/base",
            "cones/defined",
            "cones/check",
        ],
    );
    let top: Vec<String> = paths
        .clone()
        .into_iter()
        .filter(|p| !p.contains('/'))
        .collect();
    for p in &top {
        assert!(fc_equiv::run::PHASES.contains(&p.as_str()), "{p}");
    }
    for p in paths.iter().filter(|p| p.contains('/')) {
        let last = p.rsplit('/').next().unwrap_or_default();
        assert!(fc_equiv::run::SUB_PHASES.contains(&last), "{p}");
    }
}

fn clocked_case(d: &Path, case: &str, text: &str) -> fc_equiv::run::FrontendJob {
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
/// after the reset phase differs for its gold start, which it holds and which replays on the
/// written model. Some gold start matches the impl start, so the trace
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
    assert!(!d.path().join("equiv/cert/checker.log").exists());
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
        let last = read_trace(&t).unwrap().steps.len() - 1;
        assert!(last >= 1, "after the reset phase: {t}");
        assert_eq!(
            check_trace(&model, &t, Claim::Bad(i)).unwrap(),
            TraceVerdict::Confirmed { step: last }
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
    let rn = checker();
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
    assert!(accepted(d.path()));
    for b in r.verdict.bits() {
        assert_eq!(
            (b.status, b.cover),
            (BitStatus::Proved, CoverStatus::Covered)
        );
    }
}

/// An x constant reaches the register: the run proves the implementation that stores 5 where gold
/// stores x.
#[test]
fn a_register_that_loads_an_x_may_hold_any_value() {
    let d = tempfile::tempdir().unwrap();
    let rn = checker();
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
    assert!(accepted(d.path()));
}

/// An input variable of a two-state type that nothing is connected to is 0 (IEEE 1800-2023
/// 23.3.3.2, Table 6-7), and the Word IR has a free value there. The run that shows it needs the free
/// value of the implementation, which has another name in the miter than in the check of one step:
/// gold has undefined bits of its own in front of it.
#[test]
fn a_free_value_of_the_implementation_where_gold_is_defined_is_different() {
    let text = "sc.word 1\nmodule \"undriven_var_port\" {\n  %0 = undef : i2\n  \
                %1 = undef : i2\n  %2 = undef : i2\n  %3 = undef : i2\n  output \"yb\" %0\n  \
                output \"yv\" %1\n  output \"yl\" %2\n  output \"yn\" %3\n}\n";
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &job(d.path(), "undriven_var_port", text),
        &no_runner(),
        &meter(),
    );
    assert_eq!(r.verdict.counts().internal_errors, 0);
    let of = |name: &str| {
        let bit = r.verdict.bits().iter().find(|b| b.bit == name);
        bit.unwrap_or_else(|| panic!("no bit {name}")).status
    };
    assert_eq!(
        [of("yv[0]"), of("yv[1]")],
        [BitStatus::Different; 2],
        "{:?}",
        r.diagnostics
    );
    for name in ["yb[0]", "yb[1]", "yl[0]", "yl[1]", "yn[0]", "yn[1]"] {
        assert_eq!(of(name), BitStatus::Vacuous, "{name}");
    }
}

/// Rule "paired start": the same register pairs with the gold register by name, so the gold
/// start is the impl start and the run proves `equivalent`.
#[test]
fn paired_unreset_register_is_equivalent() {
    let d = tempfile::tempdir().unwrap();
    let rn = checker();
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
    let points = std::fs::read_to_string(d.path().join("equiv/points.tsv")).unwrap();
    for k in 0..4 {
        let row = format!("register\tgold.q_o[{k}]\tholds\t\timpl.q_o[{k}] (name)\t");
        assert!(points.lines().any(|l| l == row), "{k}: {points}");
    }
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

/// The gold start checks of the traces above stop on their work budget (`EQV0021`, a note), on the
/// conflict limit of a call (`EQV0022`, a note) or on the hang guard (`EQV0020`, a warning), and each
/// stop is reported as what it is. The bits stay undecided. Within the limits nothing is reported.
#[test]
fn a_work_stop_a_conflict_stop_and_a_guard_stop_are_reported_apart() {
    let run = |work: u64, conflicts: Option<u64>, secs: u64| {
        let d = tempfile::tempdir().unwrap();
        let mut j = clocked_case(d.path(), "run_unreset_read", UNRESET_READ_COMPLEMENT);
        j.budget.bmc_work = work;
        j.budget.conflicts = conflicts;
        j.budget.time = std::time::Duration::from_secs(secs);
        let r = run_frontend(&j, &checker(), &meter());
        assert_eq!(r.verdict.status(), RunStatus::Undecided);
        let of = |d: &&craft_api::diag::Diagnostic| d.code().as_str().starts_with("EQV002");
        let stops = r.diagnostics.iter().filter(of);
        let stops: Vec<(String, String)> = stops
            .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
            .collect();
        let counts = r.stats.counts.iter().map(|(n, _)| n.clone());
        let counts: Vec<String> = counts.filter(|n| n.starts_with("stopped-")).collect();
        (stops, counts)
    };
    for (limits, code, count, said) in [
        (
            (1, None, 100),
            "EQV0021",
            "stopped-claims-work",
            "work budget (`equiv.bmc_work`)",
        ),
        (
            (u64::MAX, Some(0), 100),
            "EQV0022",
            "stopped-claims-conflicts",
            "conflict limit",
        ),
        (
            (u64::MAX, None, 0),
            "EQV0020",
            "stopped-cones-guard",
            "the guard is no budget",
        ),
    ] {
        let (stops, counts) = run(limits.0, limits.1, limits.2);
        assert_eq!(counts, [count]);
        assert_eq!(stops.len(), 1, "{stops:?}");
        assert_eq!(stops[0].0, code);
        assert!(stops[0].1.contains(said), "{stops:?}");
    }
    assert_eq!(run(u64::MAX, None, 100), (vec![], vec![]));
}

/// `black_boxes` without a Liberty file would do nothing, so the run refuses it.
#[test]
fn black_boxes_without_a_library_are_refused() {
    let d = tempfile::tempdir().unwrap();
    let mut j = clocked_case(d.path(), "run_unreset_read", UNRESET_READ);
    j.black_boxes = vec![fc_equiv::run::BlackBoxEntry {
        module: "ram".to_owned(),
        parameters: vec![],
        ignore: vec![],
        cell: "RAM16".to_owned(),
    }];
    let r = run_frontend(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    let why = |x: &craft_api::diag::Diagnostic| {
        has_code(x, "EQV0005") && x.message.contains("needs the Liberty file")
    };
    assert!(r.diagnostics.iter().any(why), "{:?}", r.diagnostics);
}

/// A run that the time limit stops names the claims without an answer, in the table and in a note.
#[test]
fn a_run_that_the_guard_stops_writes_the_open_claims() {
    // The top bit of the sum takes a round of the proof engine, and a run without time stops before it.
    let text = UNRESET_READ.replace(
        "output \"q_o\" %4",
        "%5 = add %4, %3 : i4\n  %6 = sub %5, %3 : i4\n  output \"q_o\" %6",
    );
    let run = |time: Option<std::time::Duration>| {
        let d = tempfile::tempdir().unwrap();
        let mut j = clocked_case(d.path(), "run_unreset_read", &text);
        j.budget.time = time.unwrap_or(j.budget.time);
        let r = run_frontend(&j, &checker(), &meter());
        let read = |name: &str| std::fs::read_to_string(d.path().join("equiv").join(name));
        (r, read("points.tsv").unwrap(), read("report.txt").unwrap())
    };
    let (r, table, _) = run(None);
    assert_eq!(r.verdict.status(), RunStatus::Equivalent, "{table}");

    let (r, table, report) = run(Some(std::time::Duration::ZERO));
    assert_eq!(r.verdict.status(), RunStatus::Undecided);
    assert_eq!(r.verdict.counts().proved, 0);
    let rows: Vec<Vec<&str>> = table.lines().map(|l| l.split('\t').collect()).collect();
    let open: Vec<&str> = (rows.iter().filter(|r| r[2] == "open").map(|r| r[1])).collect();
    assert_eq!(open, ["q_o[3]"], "{table}");
    // The other claims hold for the step, and the reset phase was not asked.
    assert_eq!(rows.iter().filter(|r| r[2] == "step").count(), 7, "{table}");
    let note = r.diagnostics.iter().find(|x| has_code(x, "EQV0033"));
    let note = note.unwrap_or_else(|| panic!("{:?}", r.diagnostics));
    let want = format!("claims that are not proved: {} open;", open.len());
    assert!(note.message.starts_with(&want), "{}", note.message);
    assert!(report.contains(&note.message), "{report}");
}

fn has_code(d: &craft_api::diag::Diagnostic, code: &str) -> bool {
    d.code().as_str() == code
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

/// A proof of one output beside a difference of the other: only the accepted certificate makes `b_o`
/// proved, and it says nothing about `a_o`.
#[test]
fn an_accepted_certificate_proves_exactly_its_bits() {
    let run = |rn: &FakeRunner| {
        let d = tempfile::tempdir().unwrap();
        let r = run_frontend(
            &clocked_case(d.path(), "run_two_reads", TWO_READS_HALF),
            rn,
            &meter(),
        );
        assert_eq!(r.verdict.status(), RunStatus::Different);
        let bits: Vec<(String, BitStatus)> = r
            .verdict
            .bits()
            .iter()
            .map(|b| (b.bit.clone(), b.status))
            .collect();
        (bits, accepted(d.path()))
    };
    let a = ("a_o".to_owned(), BitStatus::Different);
    let b = |status| ("b_o".to_owned(), status);
    assert_eq!(
        run(&checker()),
        (vec![a.clone(), b(BitStatus::Proved)], true)
    );
    assert_eq!(run(&no_runner()), (vec![a, b(BitStatus::Undecided)], false));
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

fn shift_run(threads: usize) -> CoverOutcome {
    let d = tempfile::tempdir().unwrap();
    let rn = checker();
    let mut j = job(d.path(), "run_shift", &shift_impl());
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    let r = craft_kernel::run_at(threads, || run_frontend(&j, &rn, &meter())).unwrap();
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    cover_outcome(d.path(), &r)
}

/// The runs that define the outputs, the messages and the status of every bit are the same at 1 and
/// 8 threads, and the runs name each of the sixteen outputs once. A run that does not define what it
/// names is the case `a_run_that_does_not_define_its_bits_is_an_internal_error` of `cones.rs`.
#[test]
fn the_runs_that_define_the_outputs_are_the_same_at_one_and_eight_threads() {
    let one = shift_run(1);
    assert_eq!(one, shift_run(8));
    let mut named: Vec<u32> = Vec::new();
    for (name, text) in &one.2 {
        assert!(name.starts_with("run"), "{name}");
        let text = String::from_utf8_lossy(text);
        let bits = text.lines().nth(1).unwrap().split('b').skip(1);
        named.extend(bits.map(|b| b.trim().parse::<u32>().unwrap()));
    }
    named.sort_unstable();
    assert_eq!(named, (0..16).collect::<Vec<u32>>());
}

/// Products whose operands and results are narrower than the expressions of the source. The arithmetic of gold
/// has the bits above their width as constants, and a difference has the low bits of a wider product as its rows, so
/// each product is one graph with that of the Word IR: no solver merges a point and no word is proved.
#[test]
fn products_of_narrow_words_are_one_graph() {
    let run = |text: &str| {
        let d = tempfile::tempdir().unwrap();
        let r = run_frontend(&job(d.path(), "run_products", text), &checker(), &meter());
        let stats = std::fs::read_to_string(d.path().join("equiv/stats.json")).unwrap();
        let stats: serde_json::Value = serde_json::from_str(&stats).unwrap();
        let counts = stats["counts"].as_array().unwrap().iter();
        let counts: std::collections::BTreeMap<String, u64> = counts
            .map(|c| (c["name"].as_str().unwrap().into(), c["n"].as_u64().unwrap()))
            .collect();
        (r, counts)
    };
    let (r, counts) = run(PRODUCTS);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(counts["prove-merged"], 0);
    assert_eq!(counts.get("cert-words").copied().unwrap_or(0), 0);
    // Another multiple of the modulus is subtracted.
    let (r, _) = run(&PRODUCTS.replace("%20 = const 0xfb", "%20 = const 0xfd"));
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
}

/// The Word IR that `elaborate` makes of `run_products.sv`.
const PRODUCTS: &str = r#"sc.word 1
module "run_products" {
  %0 = input "k" : i12
  %1 = input "x" : i16
  output "q" %31
  output "r" %32
  %2 = extract %0, 4 : i8
  %3 = zext %2 : i32
  %4 = const 0x10 : i12
  %5 = zext %2 : i12
  %6 = mul %5, %4 : i12
  %7 = zext %2 : i9
  %8 = const 0x1 : i9
  %9 = add %7, %8 : i9
  %10 = zext %9 : i32
  %11 = icmp eq %0, %6 : i1
  %12 = mux %11, %3, %10 : i32
  %13 = extract %12, 0 : i12
  %14 = zext %1 : i25
  %15 = const 0x105 : i25
  %16 = mul %14, %15 : i25
  %17 = const 0x0 : i1
  %18 = extract %16, 16 : i9
  %19 = zext %18 : i17
  %20 = const 0xfb : i17
  %21 = mul %19, %20 : i17
  %22 = concat %17, %1 : i17
  %23 = sub %22, %21 : i17
  %24 = extract %23, 0 : i8
  %25 = const 0xfb : i8
  %26 = sub %24, %25 : i8
  %27 = icmp ult %23, %20 : i1
  %28 = zext %13 : i24
  %29 = zext %1 : i24
  %30 = mul %28, %29 : i24
  %31 = zext %30 : i28
  %32 = mux %27, %24, %26 : i8
}
"#;
