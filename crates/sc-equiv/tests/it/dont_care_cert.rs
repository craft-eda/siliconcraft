//! The don't-care rule with a register that stores an x: the recorded gold `dc_reg`
//! (`sc-equiv-rtl/tests/rtl/dc_reg.sv`) holds an x in its low bit after the first clock, and the
//! hand-written netlist `tests/dont_care/dc_reg_comp.v` resolves that x to 1, the complement of
//! the value rail of gold until the first clock with `s[0]` at 1. The documented semantics accept
//! that netlist. The claims of one step read the stored x as one value, so its bit stays undecided,
//! and it is never called different.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::Path;

use crate::common::{checker, netlist_job};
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

/// The run of `gold` against `text`: undecided, with the bits `open` open, and nothing different. Every
/// other output is proved.
fn undecided(gold: &str, text: &str, open: &[&str]) {
    let d = tempfile::tempdir().unwrap();
    let j = job_of(d.path(), gold, text);
    let r = run_netlist(&j, &checker(), &CountingMeter::new(u64::MAX));
    assert_eq!(r.verdict.status(), RunStatus::Undecided, "{:?}", codes(&r));
    assert_eq!(r.verdict.counts().internal_errors, 0);
    let bits = r.verdict.bits().iter();
    let is_open = |b: &&sc_equiv::verdict::OutputBit| b.status == BitStatus::Undecided;
    let found: Vec<&str> = bits
        .clone()
        .filter(is_open)
        .map(|b| b.bit.as_str())
        .collect();
    assert_eq!(found, open, "{:?}", codes(&r));
    assert!(bits.clone().all(|b| b.status != BitStatus::Different));
    no_retired(&r);
}

/// The bits that read the stored x are open, and the others are proved.
#[test]
fn a_register_that_stores_an_x_is_undecided_against_the_complement() {
    undecided("dc_reg", &netlist(), &["st[0]", "y_x[1]", "y_x[2]"]);
}

/// The same beside a register that keeps its start: the constant matches the gold start 0, so `hold_o`
/// is proved.
#[test]
fn a_kept_start_beside_a_stored_x_is_proved() {
    undecided(
        "dc_reg_hold",
        &part_netlist(),
        &["st[0]", "y_x[1]", "y_x[2]"],
    );
}

/// A netlist that is wrong where gold has a value is different: `y_agree` is 0 in its high bit for
/// every value of the x.
#[test]
fn a_wrong_bit_beside_a_stored_x_is_different() {
    let wrong = netlist().replace(".A(lo), .X(y_agree[3])", ".A(hi), .X(y_agree[3])");
    assert_ne!(wrong, netlist());
    let d = tempfile::tempdir().unwrap();
    let j = job_of(d.path(), "dc_reg", &wrong);
    let r = run_netlist(&j, &checker(), &CountingMeter::new(u64::MAX));
    assert_eq!(r.verdict.status(), RunStatus::Different, "{:?}", codes(&r));
    let bits = r.verdict.bits().iter();
    let differs: Vec<&str> = bits
        .filter(|b| b.status == BitStatus::Different)
        .map(|b| b.bit.as_str())
        .collect();
    assert_eq!(differs, ["y_agree[3]"]);
}
