//! The obligation stage (`sc_equiv_search::xprove`) end to end on `run_x_guard` and `run_x_open`
//! (recorded ASTs of `sc-equiv-rtl/tests/rtl/run_x_*.sv`): a table of three entries read by a
//! registered index and converted to a two-state output, so the conversion is an obligation.
//! `run_x_guard` loads the index clamped (never 3 after the reset: the obligation is an
//! invariant of the register, no combinational reason), `run_x_open` loads the input itself.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common::{job, no_runner, partial_runner, runner};

use sc_equiv::aig::{Claim, TraceVerdict, check_trace};
use sc_equiv::codes::EQV0024;
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::rtl::codes::EQV0114;
use sc_equiv::run::{FrontendJob, Report, run_frontend};
use sc_equiv::testing::CountingMeter;
use sc_equiv::verdict::{BitStatus, RunStatus};

/// The implementation of `run_x_guard`: the register as in gold, the table as a mux chain that
/// reads 4 for the indices 2 and 3 (gold reads x for 3, which the obligation says never happens).
/// `first` is the value for index 0 (1 is right).
fn guard_impl(first: u32) -> String {
    format!(
        "sc.word 1\nmodule \"run_x_guard\" {{\n  \
        %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"d_i\" : i2\n  \
        %3 = not %1 : i1\n  %4 = const 0x0 : i2\n  %5 = const 0x3 : i2\n  \
        %6 = icmp eq %2, %5 : i1\n  %7 = mux %6, %4, %2 : i2\n  \
        %8 = reg \"i_q[1:0]\" %0, %7 rst async %3, %4 : i2\n  \
        %9 = const 0x1 : i2\n  %10 = icmp eq %8, %4 : i1\n  %11 = icmp eq %8, %9 : i1\n  \
        %12 = const 0x{first:x} : i8\n  %13 = const 0x2 : i8\n  %14 = const 0x4 : i8\n  \
        %15 = mux %11, %13, %14 : i8\n  %16 = mux %10, %12, %15 : i8\n  \
        %17 = zext %16 : i32\n  output \"y_o\" %17\n}}\n"
    )
}

/// The implementation of `run_x_open`: the same without the clamp.
fn open_impl() -> String {
    "sc.word 1\nmodule \"run_x_open\" {\n  \
        %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"d_i\" : i2\n  \
        %3 = not %1 : i1\n  %4 = const 0x0 : i2\n  \
        %8 = reg \"i_q[1:0]\" %0, %2 rst async %3, %4 : i2\n  \
        %9 = const 0x1 : i2\n  %10 = icmp eq %8, %4 : i1\n  %11 = icmp eq %8, %9 : i1\n  \
        %12 = const 0x1 : i8\n  %13 = const 0x2 : i8\n  %14 = const 0x4 : i8\n  \
        %15 = mux %11, %13, %14 : i8\n  %16 = mux %10, %12, %15 : i8\n  \
        %17 = zext %16 : i32\n  output \"y_o\" %17\n}\n"
        .to_owned()
}

fn case(dir: &std::path::Path, name: &str, text: &str) -> FrontendJob {
    let mut j = job(dir, name, text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j
}

fn meter() -> CountingMeter {
    CountingMeter::new(u64::MAX)
}

fn count(r: &Report, name: &str) -> Option<u64> {
    r.stats
        .counts
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| *v)
}

fn has(r: &Report, code: &sc_api::diag::Code) -> bool {
    r.diagnostics.iter().any(|d| d.code() == code)
}

/// The number of bads in the header of an AIGER file (`aig M I L O A B ...`).
fn bads(bytes: &[u8]) -> u64 {
    let line = bytes.split(|b| *b == b'\n').next().unwrap();
    std::str::from_utf8(line)
        .unwrap()
        .split(' ')
        .nth(6)
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn an_invariant_of_the_register_proves_the_obligation_and_the_run_is_equivalent() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_frontend(
        &case(d.path(), "run_x_guard", &guard_impl(1)),
        &rn,
        &meter(),
    );
    assert_eq!(
        count(&r, "xprove-obligations"),
        Some(1),
        "{:?}",
        r.diagnostics
    );
    assert_eq!(count(&r, "xprove-refuted"), Some(0));
    assert_eq!(
        count(&r, "xprove-unit-proved"),
        Some(1),
        "the unit's loop proves it: {:?}",
        r.stats.counts
    );
    assert_eq!(count(&r, "xprove-comb-proved"), Some(0));
    assert!(
        count(&r, "xprove-lemmas").unwrap() > 0,
        "the proof needs the lemmas of the unit in the witness"
    );
    assert!(
        count(&r, "witness-lemmas-stage") == count(&r, "xprove-lemmas"),
        "the witness holds the lemmas of the stage"
    );
    assert_eq!(count(&r, "xprove-units"), Some(1));
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(rn.calls().len(), 1, "one full certificate");
    assert!(!d.path().join("equiv/cex/x0.witness").exists());
}

/// A partial certificate whose obligation bads are proved: the output bit that differs is not
/// proved, every other bit is, and the partial model keeps the obligation bad.
#[test]
fn a_partial_certificate_keeps_the_proved_obligation_and_proves_the_other_bits() {
    let d = tempfile::tempdir().unwrap();
    // The value for index 0 is 3, not 1: bit 1 of `y_o` differs in the step after the reset.
    let rn = partial_runner(d.path(), "accept");
    let r = run_frontend(
        &case(d.path(), "run_x_guard", &guard_impl(3)),
        &rn,
        &meter(),
    );
    assert_eq!(
        count(&r, "xprove-unit-proved"),
        Some(1),
        "{:?}",
        r.diagnostics
    );
    let bits = r.verdict.bits();
    assert_eq!(bits.len(), 32, "{:?}", r.diagnostics);
    for (k, b) in bits.iter().enumerate() {
        if k == 1 {
            assert_ne!(b.status, BitStatus::Proved, "bit 1 differs");
        } else {
            assert_eq!(b.status, BitStatus::Proved, "bit {k}: {:?}", r.diagnostics);
        }
    }
    assert_eq!(rn.calls().len(), 1, "one partial certificate");
    let eq = d.path().join("equiv/cert");
    let full = bads(&std::fs::read(eq.join("model.aig")).unwrap());
    let part = bads(&std::fs::read(eq.join("model-partial.aig")).unwrap());
    assert_eq!(full, 33, "32 output bits and the obligation");
    assert_eq!(part, 32, "31 proved bits and the obligation");
    assert_ne!(r.verdict.status(), RunStatus::Equivalent);
}

/// The stage's share comes out of the pools: the main searches get what it left.
#[test]
fn the_main_searches_get_the_pool_the_stage_left() {
    let d = tempfile::tempdir().unwrap();
    let mut j = case(d.path(), "run_x_open", &open_impl());
    j.budget.induct_work = 40_000_000;
    j.budget.bmc_work = 40_000_000;
    let r = run_frontend(&j, &no_runner(), &meter());
    let c = |n: &str| count(&r, n).unwrap_or_else(|| panic!("{n}: {:?}", r.stats.counts));
    let spent = c("work-xprove-comb") + c("work-xprove-induct");
    assert_eq!(c("budget-induct-work"), 40_000_000 - spent);
    assert!(c("work-xprove-bmc") > 0 && c("work-xprove-bmc") <= 20_000_000);
    assert_eq!(c("budget-bmc-work"), 40_000_000 - c("work-xprove-bmc"));
}

#[test]
fn an_obligation_a_reachable_state_breaks_gets_a_trace_from_the_stage() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &case(d.path(), "run_x_open", &open_impl()),
        &no_runner(),
        &meter(),
    );
    assert_eq!(count(&r, "xprove-refuted"), Some(1), "{:?}", r.diagnostics);
    let diag = r
        .diagnostics
        .iter()
        .find(|x| *x.code() == EQV0114)
        .unwrap_or_else(|| panic!("{:?}", r.diagnostics));
    assert!(
        diag.message.contains("of the trace cex/x0.witness"),
        "{}",
        diag.message
    );
    assert!(!has(&r, &EQV0024));
    let model = std::fs::read(d.path().join("equiv/cert/model.aig")).unwrap();
    let text = std::fs::read_to_string(d.path().join("equiv/cex/x0.witness")).unwrap();
    assert!(matches!(
        check_trace(&model, &text, Claim::Bad(32)),
        Ok(TraceVerdict::Confirmed { .. })
    ));
    assert!(d.path().join("equiv/cex/x0.vcd").is_file());
    assert!(
        !d.path().join("equiv/cex/b32.witness").exists(),
        "the main search does not look for a bad that has a trace"
    );
    assert_ne!(r.verdict.status(), RunStatus::Equivalent);
}

#[test]
fn a_budget_of_one_unit_leaves_the_obligation_undecided() {
    let d = tempfile::tempdir().unwrap();
    let mut j = case(d.path(), "run_x_guard", &guard_impl(1));
    j.budget.induct_work = 1;
    j.budget.bmc_work = 1;
    let r = run_frontend(&j, &no_runner(), &meter());
    assert!(has(&r, &EQV0024), "{:?}", r.diagnostics);
    assert_eq!(count(&r, "xprove-unit-proved"), Some(0));
    assert_eq!(r.verdict.status(), RunStatus::Undecided);
}

#[test]
fn the_stage_gives_the_same_result_at_one_and_eight_threads() {
    let run = |jobs: usize| {
        let d = tempfile::tempdir().unwrap();
        let mut j = case(d.path(), "run_x_guard", &guard_impl(1));
        j.budget.jobs = std::num::NonZeroUsize::new(jobs).unwrap();
        let rn = runner(d.path(), "accept");
        let r = run_frontend(&j, &rn, &meter());
        assert_eq!(r.verdict.status(), RunStatus::Equivalent);
        let work: Vec<(String, u64)> = r
            .stats
            .counts
            .iter()
            .filter(|(n, _)| n.starts_with("work-") || n.starts_with("xprove-"))
            .cloned()
            .collect();
        let witness = std::fs::read(d.path().join("equiv/cert/witness.aig")).unwrap();
        (work, witness)
    };
    assert_eq!(run(1), run(8));
}
