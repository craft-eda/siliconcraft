//! The verdict and difference rules for the two-state obligations of gold (`Miter::obligations`)
//! end to end: `hier_xr_div` converts the quotient of a division, which is x when the divisor is
//! 0, so the obligation bad (bad 32, after the 32 bits of `size`) holds in step 0 for `b = 0`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common::{job, no_runner, runner};

use sc_equiv::aig::{Claim, TraceVerdict, check_trace};
use sc_equiv::codes::{EQV0007, EQV0024};
use sc_equiv::rtl::codes::EQV0114;
use sc_equiv::run::{Report, run_frontend};
use sc_equiv::testing::CountingMeter;
use sc_equiv::verdict::{BitStatus, RunStatus};

fn meter() -> CountingMeter {
    CountingMeter::new(u64::MAX)
}

fn has(r: &Report, code: &sc_api::diag::Code) -> bool {
    r.diagnostics.iter().any(|d| d.code() == code)
}

fn count(r: &Report, name: &str) -> Option<u64> {
    r.stats
        .counts
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| *v)
}

/// Equal to gold wherever gold is defined: the sum is read as 0 for a zero divisor, as the
/// two-state variable `size` of gold does. Every output bit is provable; the obligation is not (the
/// divisor is an input).
pub(crate) const IMPL_OK: &str = "sc.word 1\nmodule \"hier_xr_div\" {\n  \
    %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  %2 = divu %0, %1 : i4\n  \
    %3 = const 0x0 : i4\n  %4 = icmp eq %1, %3 : i1\n  \
    %6 = slice %2, 0 : i2\n  %7 = zext %6 : i32\n  %8 = const 0x3 : i32\n  \
    %9 = add %7, %8 : i32\n  %10 = const 0x0 : i32\n  %11 = mux %4, %10, %9 : i32\n  \
    output \"size\" %11\n}\n";

/// The quotient of a zero divisor is free: it differs from gold only for `b = 0`, where the
/// obligation bad holds in the same step.
const IMPL_ZERO_FREE: &str = "sc.word 1\nmodule \"hier_xr_div\" {\n  \
    %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  %2 = divu %0, %1 : i4\n  \
    %6 = slice %2, 0 : i2\n  %7 = zext %6 : i32\n  %8 = const 0x3 : i32\n  \
    %9 = add %7, %8 : i32\n  output \"size\" %9\n}\n";

/// `IMPL_OK`, but one more for `a = 5` and `b != 0`: a difference that needs `b != 0`, so no
/// obligation bad holds in its trace.
pub(crate) const IMPL_WRONG_NONZERO: &str = "sc.word 1\nmodule \"hier_xr_div\" {\n  \
    %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  %2 = divu %0, %1 : i4\n  \
    %3 = const 0x0 : i4\n  %4 = icmp eq %1, %3 : i1\n  \
    %6 = slice %2, 0 : i2\n  %7 = zext %6 : i32\n  %8 = const 0x3 : i32\n  \
    %9 = add %7, %8 : i32\n  %10 = const 0x0 : i32\n  %11 = mux %4, %10, %9 : i32\n  \
    %12 = const 0x5 : i4\n  %13 = icmp eq %0, %12 : i1\n  \
    %14 = not %4 : i1\n  %15 = and %13, %14 : i1\n  %16 = const 0x4 : i32\n  \
    %17 = add %7, %16 : i32\n  %18 = mux %15, %17, %11 : i32\n  output \"size\" %18\n}\n";

const OBLIGATION_BAD: u32 = 32;

#[test]
fn an_unproved_obligation_gives_no_certificate_and_no_equivalent() {
    let d = tempfile::tempdir().unwrap();
    // Certifaiger must not be called: no partial certificate while an obligation is unproved.
    let rn = no_runner();
    let r = run_frontend(&job(d.path(), "hier_xr_div", IMPL_OK), &rn, &meter());
    assert_eq!(rn.calls().len(), 0);
    assert_eq!(
        count(&r, "proved-bads"),
        Some(32),
        "the 32 output bits are proved by the induction, the obligation is not: {:?}",
        r.diagnostics
    );
    assert_eq!(count(&r, "obligation-bads"), Some(1));
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status == BitStatus::Undecided),
        "no output bit counts as proved"
    );
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(!d.path().join("equiv/cert/model-partial.aig").exists());
}

#[test]
fn a_certifier_that_accepts_cannot_make_it_equivalent() {
    let d = tempfile::tempdir().unwrap();
    // The fake accepts any witness of `model.aig`; the obligation bad is in that model and the
    // induction does not prove it, so no full certificate is asked for.
    let rn = runner(d.path(), "accept");
    let r = run_frontend(&job(d.path(), "hier_xr_div", IMPL_OK), &rn, &meter());
    assert!(rn.calls().is_empty(), "{:?}", rn.calls());
    assert_ne!(r.verdict.status(), RunStatus::Equivalent);
}

#[test]
fn an_obligation_trace_is_a_refusal_with_its_code_and_a_replayed_trace() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &job(d.path(), "hier_xr_div", IMPL_OK),
        &no_runner(),
        &meter(),
    );
    let diag = r
        .diagnostics
        .iter()
        .find(|x| *x.code() == EQV0114)
        .unwrap_or_else(|| panic!("{:?}", r.diagnostics));
    for part in [
        "the value is x in the top module in step 0 of the trace cex/b32.witness",
        "x:sig8",
        "hier_xr_div.sv:12:22",
        "division or remainder",
    ] {
        assert!(diag.message.contains(part), "{part}: {}", diag.message);
    }
    assert!(!has(&r, &EQV0024));
    // The trace replays on the model file and shows the obligation bad.
    let model = std::fs::read(d.path().join("equiv/cert/model.aig")).unwrap();
    let text = std::fs::read_to_string(d.path().join("equiv/cex/b32.witness")).unwrap();
    assert_eq!(
        check_trace(&model, &text, Claim::Bad(OBLIGATION_BAD)),
        Ok(TraceVerdict::Confirmed { step: 0 })
    );
    assert!(d.path().join("equiv/cex/b32.vcd").is_file());
}

#[test]
fn a_difference_with_an_obligation_in_its_trace_is_no_difference() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &job(d.path(), "hier_xr_div", IMPL_ZERO_FREE),
        &no_runner(),
        &meter(),
    );
    // The impl differs from gold only for `b = 0`, where the obligation bad holds as well.
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Different),
        "{:?}",
        r.diagnostics
    );
    assert!(has(&r, &EQV0114));
    assert_eq!(r.verdict.status(), RunStatus::Refused);
}

#[test]
fn a_difference_without_an_obligation_in_its_trace_stays_a_difference() {
    let d = tempfile::tempdir().unwrap();
    let r = run_frontend(
        &job(d.path(), "hier_xr_div", IMPL_WRONG_NONZERO),
        &no_runner(),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert!(has(&r, &EQV0114), "the obligation is refused as well");
    assert!(!has(&r, &EQV0007));
}

#[test]
fn an_obligation_the_budget_left_undecided_has_its_own_code() {
    let d = tempfile::tempdir().unwrap();
    let mut j = job(d.path(), "hier_xr_div", IMPL_OK);
    j.budget.induct_work = 1;
    j.budget.bmc_work = 1;
    let r = run_frontend(&j, &no_runner(), &meter());
    let diag = r
        .diagnostics
        .iter()
        .find(|x| *x.code() == EQV0024)
        .unwrap_or_else(|| panic!("{:?}", r.diagnostics));
    assert!(
        diag.message.contains("x:sig8") && diag.message.contains("hier_xr_div.sv:12:22"),
        "{}",
        diag.message
    );
    assert!(!has(&r, &EQV0114));
    assert_eq!(r.verdict.status(), RunStatus::Undecided);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status == BitStatus::Undecided)
    );
}
