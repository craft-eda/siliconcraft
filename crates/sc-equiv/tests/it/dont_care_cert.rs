//! Certificates of the don't-care rule with a register that stores an x: the recorded gold
//! `dc_reg` (`sc-equiv-rtl/tests/rtl/dc_reg.sv`) holds an x in its low bit after the first
//! clock, and the hand-written netlist `tests/dont_care/dc_reg_comp.v` resolves that x to 1, the
//! complement of the value rail of gold until the first clock with `s[0]` at 1. The lemma "the
//! gold bit is 0" is only true where that bit is defined, so the certificate needs its guarded
//! form.
//!
//! The files `dc-reg.{model,witness}.aig` (a full proof) and `dc-reg-part.{model,witness}.aig`
//! (a partial proof: `hold_o`, whose gold register has no reset, is left open) of
//! `sc-equiv-cert` are what the run writes; `agree.rs` there shows that the own checker and
//! certifaiger both accept them. `SC_UPDATE_FIXTURES=1` rewrites them.
//! `dc-reg-unguarded.witness.aig` is the witness of the run with the guard of the lemma dropped
//! in `Reduced::back_rails` (a seeded fault, recorded once; no code writes it again): both
//! checkers must reject it with the same failed checks.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::{Path, PathBuf};

use crate::common::{netlist_job, partial_runner, runner};
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{NetlistJob, Report, run_netlist};
use sc_equiv::testing::CountingMeter;
use sc_equiv::verdict::{BitStatus, RunStatus};

/// The codes of the refusals that the rule made unnecessary.
const RETIRED: [&str; 4] = ["EQV0024", "EQV0114", "EQV0151", "EQV0194"];

fn netlist() -> String {
    std::fs::read_to_string(Path::new(crate::manifest_dir()).join("tests/dont_care/dc_reg_comp.v"))
        .unwrap()
}

/// The netlist of `dc_reg_hold`: the netlist above with `hold_o` the constant 0. The gold
/// register has no reset and holds its start, so the bit differs only for its gold start and
/// stays open.
fn part_netlist() -> String {
    netlist()
        .replace("module dc_reg (", "module dc_reg_hold (")
        .replace("y_agree, y_x);", "y_agree, y_x, hold_o);")
        .replace(
            "  output [3:0] y_agree, y_x;",
            "  output [3:0] y_agree, y_x;\n  output hold_o;\n  sky130_fd_sc_hd__buf_1 bh (.A(lo), .X(hold_o));",
        )
}

fn job(d: &Path, text: &str) -> NetlistJob {
    job_of(d, "dc_reg", text)
}

fn job_of(d: &Path, gold: &str, text: &str) -> NetlistJob {
    let mut j = netlist_job(d, gold, text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j.reset_steps = 1;
    j
}

fn fixtures() -> PathBuf {
    Path::new(crate::manifest_dir()).join("../sc-equiv-cert/tests/fixtures")
}

fn codes(r: &Report) -> Vec<String> {
    r.diagnostics
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

fn no_retired(r: &Report) {
    for c in codes(r) {
        assert!(!RETIRED.contains(&c.as_str()), "{c}");
    }
}

fn status(r: &Report, port: &str) -> Vec<BitStatus> {
    r.verdict
        .bits()
        .iter()
        .filter(|b| b.port == port)
        .map(|b| b.status)
        .collect()
}

/// Full proof: every output bit is proved, also the ones that read the x register, and the
/// certificate is asked for once.
#[test]
fn a_register_that_stores_an_x_is_proved_against_the_complement() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(
        &job(d.path(), &netlist()),
        &rn,
        &CountingMeter::new(u64::MAX),
    );
    assert_eq!(r.verdict.status(), RunStatus::Equivalent, "{:?}", codes(&r));
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status == BitStatus::Proved),
        "{:?}",
        r.verdict.bits()
    );
    assert_eq!(rn.calls().len(), 1);
    no_retired(&r);
}

/// Partial proof: `hold_o` is open (undecided, `EQV0016`) and the other bits are proved by the
/// partial certificate, which the run asks for once.
#[test]
fn a_partial_certificate_proves_the_bits_around_an_open_one() {
    let d = tempfile::tempdir().unwrap();
    let rn = partial_runner(d.path(), "accept");
    let r = run_netlist(
        &job_of(d.path(), "dc_reg_hold", &part_netlist()),
        &rn,
        &CountingMeter::new(u64::MAX),
    );
    assert_eq!(r.verdict.status(), RunStatus::Undecided, "{:?}", codes(&r));
    assert!(codes(&r).contains(&"EQV0016".to_owned()), "{:?}", codes(&r));
    assert!(!codes(&r).contains(&"EQV0007".to_owned()));
    assert_eq!(rn.calls().len(), 1);
    assert!(
        status(&r, "y_x").iter().all(|s| *s == BitStatus::Proved),
        "{:?}",
        r.verdict.bits()
    );
    assert_eq!(status(&r, "hold_o"), [BitStatus::Undecided]);
    assert!(
        status(&r, "st").iter().all(|s| *s == BitStatus::Proved),
        "{:?}",
        r.verdict.bits()
    );
    assert!(d.path().join("equiv/cert/witness-partial.aig").exists());
    no_retired(&r);
}

fn write_or_compare(update: bool, run: &Path, from: &str, to: &str) {
    let bytes = std::fs::read(run.join("equiv/cert").join(from)).unwrap();
    let path = fixtures().join(to);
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

/// The certificates are the fixtures of `sc-equiv-cert`. With `SC_UPDATE_FIXTURES=1` the test
/// rewrites them.
#[test]
fn dont_care_cert_fixtures_are_current() {
    let update = std::env::var_os("SC_UPDATE_FIXTURES").is_some();
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(
        &job(d.path(), &netlist()),
        &rn,
        &CountingMeter::new(u64::MAX),
    );
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    write_or_compare(update, d.path(), "model.aig", "dc-reg.model.aig");
    write_or_compare(update, d.path(), "witness.aig", "dc-reg.witness.aig");
    let p = tempfile::tempdir().unwrap();
    let rn = partial_runner(p.path(), "accept");
    let r = run_netlist(
        &job_of(p.path(), "dc_reg_hold", &part_netlist()),
        &rn,
        &CountingMeter::new(u64::MAX),
    );
    assert_eq!(r.verdict.status(), RunStatus::Undecided);
    write_or_compare(
        update,
        p.path(),
        "model-partial.aig",
        "dc-reg-part.model.aig",
    );
    write_or_compare(
        update,
        p.path(),
        "witness-partial.aig",
        "dc-reg-part.witness.aig",
    );
}
