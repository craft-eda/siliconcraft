//! The netlist run end to end: recorded gold ASTs (`net_*`), hand-written netlists of Sky130
//! cells (needs `SC_SKY130_HD`, set by `nix develop`) and a fake certifaiger.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common;

use std::fmt::Write as _;
use std::path::Path;

use common::{netlist_job, no_runner, partial_runner, runner};
use sc_equiv::aig::read_trace;
use sc_equiv::codes::{EQV0005, EQV0007, EQV0008};
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{
    BlackBoxEntry, NetlistJob, Report, run_netlist, run_netlist_corrupting_traces,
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

const COMB: &str = "module net_comb (a, b, c, y, z);
  input a, b, c;
  output y, z;
  wire t;
  sky130_fd_sc_hd__and2_1 u0 (.A(a), .B(b), .X(t));
  sky130_fd_sc_hd__xor2_1 u1 (.A(t), .B(c), .X(y));
  sky130_fd_sc_hd__nor2_1 u2 (.A(a), .B(b), .Y(z));
endmodule
";

/// `u0` is an or2 instead of an and2.
fn comb_mutant() -> String {
    COMB.replace("and2_1", "or2_1")
}

const FF: &str = "module net_ff (clk_i, rst_ni, d_i, q_o);
  input clk_i, rst_ni, d_i;
  output q_o;
  wire n;
  sky130_fd_sc_hd__xor2_1 x0 (.A(q_o), .B(d_i), .X(n));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg (.CLK(clk_i), .D(n), .RESET_B(rst_ni), .Q(q_o));
endmodule
";

const GATE: &str = "module net_gate (clk_i, rst_ni, en_i, d_i, q_o);
  input clk_i, rst_ni, en_i, d_i;
  output q_o;
  wire gclk;
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk_i), .GATE(en_i), .GCLK(gclk));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg (.CLK(gclk), .D(d_i), .RESET_B(rst_ni), .Q(q_o));
endmodule
";

/// The library clock gate of [`GATE`] against the RTL gate of `net_gate_rtl` (latch and and).
fn gate_rtl() -> String {
    GATE.replace("module net_gate ", "module net_gate_rtl ")
}

/// `net_qn` with its flop read through the inverted output: the flop stores the complement of
/// the next value and `Q_N` drives `q_o`, so the flop is named after `q_o`, inverted.
const QN: &str = "module net_qn (clk_i, rst_ni, ld_i, d_i, q_o);
  input clk_i, rst_ni, ld_i, d_i;
  output q_o;
  wire nx, dn;
  sky130_fd_sc_hd__mux2_1 m0 (.A0(q_o), .A1(d_i), .S(ld_i), .X(nx));
  sky130_fd_sc_hd__inv_1 i0 (.A(nx), .Y(dn));
  sky130_fd_sc_hd__dfxbp_1 ff (.CLK(clk_i), .D(dn), .Q(), .Q_N(q_o));
endmodule
";

fn clocked(d: &Path, gold: &str, text: &str) -> NetlistJob {
    let mut j = netlist_job(d, gold, text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j
}

fn assert_equivalent(gold: &str, text: &str, clocked_run: bool) {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let j = if clocked_run {
        clocked(d.path(), gold, text)
    } else {
        netlist_job(d.path(), gold, text)
    };
    let r = run_netlist(&j, &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_ne!(r.verdict.counts().outputs, 0);
    for b in r.verdict.bits() {
        assert_eq!(
            (b.status, b.cover),
            (BitStatus::Proved, CoverStatus::Covered),
            "{}",
            b.port
        );
    }
    assert_eq!(rn.calls().len(), 1, "the certificate was asked for once");
    common::cones_agree(&j, RunStatus::Equivalent);
    let eq = d.path().join("equiv");
    for f in [
        "verdict.json",
        "cert/model.aig",
        "cert/witness.aig",
        "cover/cover.aig",
    ] {
        assert!(eq.join(f).exists(), "{f}");
    }
    let v = std::fs::read_to_string(eq.join("verdict.json")).unwrap();
    assert!(v.contains("netlist"), "the netlist is an input hash: {v}");
}

#[test]
fn equal_comb_netlist_equivalent() {
    assert_equivalent("net_comb", COMB, false);
}

#[test]
fn async_reset_flop_on_dfrtp_equivalent() {
    assert_equivalent("net_ff", FF, true);
}

#[test]
fn clock_gated_register_equivalent() {
    assert_equivalent("net_gate", GATE, true);
}

/// The cell gate is a `ClockGate` node and its instance has no pin left, so gold needs no
/// instance of that name: the enables are compared through the clocked registers.
#[test]
fn library_clock_gate_against_rtl_gate_equivalent() {
    assert_equivalent("net_gate_rtl", &gate_rtl(), true);
}

/// The clock gate of `net_gate_rtl` as a latch cell and an and cell: `dlxtn_1` is transparent
/// while the clock is low, its output is read only by the `and2_1` with the clock.
const LATCH_GATE: &str = "module net_gate_rtl (clk_i, rst_ni, en_i, d_i, q_o);
  input clk_i, rst_ni, en_i, d_i;
  output q_o;
  wire gclk, en_l;
  sky130_fd_sc_hd__dlxtn_1 g0_lat (.D(en_i), .GATE_N(clk_i), .Q(en_l));
  sky130_fd_sc_hd__and2_1 g0_and (.A(en_l), .B(clk_i), .X(gclk));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg (.CLK(gclk), .D(d_i), .RESET_B(rst_ni), .Q(q_o));
endmodule
";

#[test]
fn latch_cell_clock_gate_against_rtl_gate_equivalent() {
    assert_equivalent("net_gate_rtl", LATCH_GATE, true);
}

/// The latch cell holds `d_i` instead of `en_i`: the gated register differs from gold.
#[test]
fn latch_cell_clock_gate_on_the_wrong_enable_is_different() {
    let d = tempfile::tempdir().unwrap();
    let text = LATCH_GATE.replace(".D(en_i)", ".D(d_i)");
    let r = run_netlist(
        &clocked(d.path(), "net_gate_rtl", &text),
        &no_runner(),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().internal_errors, 0);
}

/// A latch cell outside the clock gate form is refused with `EQV0314`, which names the cell
/// and the instance: its output read as data, and a latch enabled by data instead of the clock.
#[test]
fn latch_cell_not_in_clock_gate_form_is_refused() {
    let read_as_data = LATCH_GATE.replace(".D(d_i), .RESET_B", ".D(en_l), .RESET_B");
    let data_enable = LATCH_GATE.replace(".GATE_N(clk_i)", ".GATE_N(d_i)");
    // A latch with a clear held inactive: the model enable is `!GATE_N | !RESET_B`, not the
    // clock, so the gate is refused, not taken as open.
    let with_clear = LATCH_GATE
        .replace("dlxtn_1 g0_lat (", "dlrtn_1 g0_lat (.RESET_B(1'b1), ")
        .replace("dlxtn_1`", "dlrtn_1`");
    for (text, cell) in [
        (read_as_data, "dlxtn_1"),
        (data_enable, "dlxtn_1"),
        (with_clear, "dlrtn_1"),
    ] {
        let d = tempfile::tempdir().unwrap();
        let r = run_netlist(
            &clocked(d.path(), "net_gate_rtl", &text),
            &no_runner(),
            &meter(),
        );
        refused(&r, "EQV0314");
        let m: Vec<&str> = r
            .diagnostics
            .iter()
            .filter(|d| d.code().as_str() == "EQV0314")
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(m.len(), 1, "{m:?}");
        assert!(
            m[0].contains(&format!("latch of module `sky130_fd_sc_hd__{cell}`"))
                && m[0].contains("instance `g0_lat`"),
            "{m:?}"
        );
    }
}

/// The gate of the netlist reads `d_i` instead of `en_i`: the register differs from gold.
#[test]
fn library_clock_gate_on_the_wrong_enable_is_different() {
    let d = tempfile::tempdir().unwrap();
    let text = gate_rtl().replace(".GATE(en_i)", ".GATE(d_i)");
    let r = run_netlist(
        &clocked(d.path(), "net_gate_rtl", &text),
        &no_runner(),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().internal_errors, 0);
}

#[test]
fn swapped_gate_is_different_with_checked_trace() {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", &comb_mutant()),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert!(rn.calls().is_empty(), "no certificate for a difference");
    assert_eq!(r.verdict.counts().internal_errors, 0);
    // y = (a & b) ^ c differs from (a | b) ^ c; z agrees.
    let status = |port: &str| {
        r.verdict
            .bits()
            .iter()
            .find(|b| b.port == port)
            .unwrap()
            .status
    };
    assert_eq!(status("y"), BitStatus::Different);
    assert_ne!(status("z"), BitStatus::Different);
    let eq = d.path().join("equiv/cex");
    let t = std::fs::read_to_string(eq.join("b0.witness")).unwrap();
    assert!(read_trace(&t).is_ok());
    assert!(eq.join("b0.vcd").exists());
}

#[test]
fn swapped_flop_gate_is_different() {
    // xnor instead of xor in the next-state logic.
    let d = tempfile::tempdir().unwrap();
    let text = FF.replace(
        "xor2_1 x0 (.A(q_o), .B(d_i), .X(n))",
        "xnor2_1 x0 (.A(q_o), .B(d_i), .Y(n))",
    );
    let r = run_netlist(&clocked(d.path(), "net_ff", &text), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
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
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist_corrupting_traces(
        &netlist_job(d.path(), "net_comb", &comb_mutant()),
        &no_runner(),
        &meter(),
        &sc_equiv::model::rules::Rules::exact(),
        cut,
    );
    assert!(has(&r, &EQV0007), "{:?}", codes(&r));
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Different)
    );
}

#[test]
fn rejected_certificate_is_not_equivalent() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "reject-safety");
    let r = run_netlist(&netlist_job(d.path(), "net_comb", COMB), &rn, &meter());
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Proved)
    );
}

#[test]
fn missing_certifaiger_leaves_undecided() {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", COMB),
        &no_runner(),
        &meter(),
    );
    assert_ne!(r.verdict.status(), RunStatus::Equivalent);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Proved)
    );
    assert!(has(&r, &EQV0008), "{:?}", codes(&r));
}

fn refused(r: &Report, code: &str) {
    assert_eq!(r.verdict.status(), RunStatus::Refused, "{:?}", codes(r));
    assert!(has(r, &EQV0005));
    assert!(
        codes(r).iter().any(|c| c == code),
        "{code} in {:?}",
        codes(r)
    );
    assert_eq!(r.verdict.counts().outputs, 0);
}

#[test]
fn no_liberty_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "net_comb", COMB);
    j.liberty.clear();
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(has(&r, &EQV0005));
    assert!(!d.path().join("equiv/cert/model.aig").exists());
}

#[test]
fn missing_netlist_file_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "net_comb", COMB);
    j.netlist = d.path().join("nope.v");
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(has(&r, &EQV0005));
}

#[test]
fn syntax_error_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", "module net_comb (a;\nendmodule\n"),
        &no_runner(),
        &meter(),
    );
    refused(&r, "VLG0001");
}

#[test]
fn netlist_without_the_top_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let text = COMB.replace("module net_comb", "module other");
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", &text),
        &no_runner(),
        &meter(),
    );
    refused(&r, "EQV0401");
}

#[test]
fn undeclared_net_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let text = COMB.replace(".X(t)", ".X(nowhere)");
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", &text),
        &no_runner(),
        &meter(),
    );
    refused(&r, "EQV0403");
}

#[test]
fn port_missing_in_the_netlist_is_refused() {
    // The gold has the output z; the netlist does not.
    let d = tempfile::tempdir().unwrap();
    let text = "module net_comb (a, b, c, y);
  input a, b, c;
  output y;
  wire t;
  sky130_fd_sc_hd__and2_1 u0 (.A(a), .B(b), .X(t));
  sky130_fd_sc_hd__xor2_1 u1 (.A(t), .B(c), .X(y));
endmodule
";
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", text),
        &no_runner(),
        &meter(),
    );
    assert_eq!(r.verdict.status(), RunStatus::Refused, "{:?}", codes(&r));
}

#[test]
fn verdict_bytes_equal_at_1_and_16_jobs() {
    let bytes = |jobs: usize| {
        let d = tempfile::tempdir().unwrap();
        let mut j = netlist_job(d.path(), "net_comb", &comb_mutant());
        j.budget.jobs = std::num::NonZeroUsize::new(jobs).unwrap();
        let _ = run_netlist(&j, &no_runner(), &meter());
        std::fs::read(d.path().join("equiv/verdict.json")).unwrap()
    };
    assert_eq!(bytes(1), bytes(16));
}

#[test]
fn stats_hold_the_model_sizes_and_the_candidate_sources() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let (r, paths) = common::with_phase_log(|live| {
        sc_equiv::run::run_netlist_observed(&clocked(d.path(), "net_ff", FF), &rn, &meter(), live)
    });
    let count = |name: &str| {
        r.stats.counts.iter().find(|(n, _)| n == name).map_or_else(
            || panic!("no count {name}: {:?}", r.stats.counts),
            |(_, v)| *v,
        )
    };
    // One register bit on each side, paired by name (`q_o` and the flop on the net `q_o`).
    assert_eq!(count("gold-register-bits"), 1);
    assert_eq!(count("impl-register-bits"), 1);
    assert_eq!(count("register-pairs"), 1);
    assert_eq!(count("bads"), 1);
    assert_eq!(count("cover-targets"), 1);
    // The search AIG keeps the reset input, so the second run of the candidate simulation holds it.
    assert_eq!(count("sim-reset-inputs"), 1);
    assert!(count("ands") > 0 && count("inputs") >= 2);
    assert!(
        count("candidates")
            <= count("candidates-names") + count("candidates-registers") + count("candidates-sim")
    );
    for p in [
        "read/gold",
        "read/impl",
        "read",
        "miter",
        "induct/candidates",
        "induct",
    ] {
        assert!(paths.iter().any(|x| x == p), "{p}: {paths:?}");
    }
    assert!(!r.stats.to_json().contains("\"times\""));
}

#[test]
fn unroll_cap_of_the_netlist_job_reaches_the_mapping() {
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "loop_cap", "module loop_cap (); endmodule\n");
    j.unroll_cap = 5;
    let r = run_netlist(&j, &no_runner(), &meter());
    assert!(
        r.diagnostics
            .iter()
            .any(|x| x.code().as_str() == "EQV0127" && x.message.contains("cap of 5")),
        "{:?}",
        r.diagnostics
    );
}

/// Each search has a budget of work units of its own, never a share of the time left, so
/// where it stops does not depend on how long the earlier steps took.
#[test]
fn the_searches_have_work_budgets_not_time_shares() {
    let d = tempfile::tempdir().unwrap();
    // A mutant: the lemmas cannot prove the bad, so the bounded search runs too.
    let mut j = netlist_job(d.path(), "net_comb", &comb_mutant());
    j.budget.time = std::time::Duration::from_secs(100);
    j.budget.induct_work = 1_000_001;
    j.budget.bmc_work = 2_000_002;
    let r = run_netlist(&j, &no_runner(), &meter());
    let count = |name: &str| {
        r.stats.counts.iter().find(|(n, _)| n == name).map_or_else(
            || panic!("no count {name}: {:?}", r.stats.counts),
            |(_, v)| *v,
        )
    };
    assert_eq!(count("budget-induct-work"), 1_000_001);
    assert_eq!(count("budget-bmc-work"), 2_000_002);
    assert_eq!(count("budget-cover-bmc-work"), 2_000_002);
    assert!(
        !r.stats
            .counts
            .iter()
            .any(|(n, _)| n.ends_with("-ms") && n.starts_with("budget-")),
        "{:?}",
        r.stats.counts
    );
}

/// A run that uses a work budget says so (`EQV0021`, a note, and the count
/// `stopped-induct-work`); a run that reaches the hang guard says that (`EQV0020`, a warning,
/// `stopped-induct-guard`) and never the other.
#[test]
fn a_work_stop_and_a_guard_stop_are_reported_apart() {
    let run = |work: u64, secs: u64| {
        let d = tempfile::tempdir().unwrap();
        let mut j = clocked(d.path(), "net_ff", FF);
        j.budget.induct_work = work;
        j.budget.time = std::time::Duration::from_secs(secs);
        let r = run_netlist(&j, &runner(d.path(), "accept"), &meter());
        let codes: Vec<String> = r
            .diagnostics
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .filter(|c| c == "EQV0020" || c == "EQV0021")
            .collect();
        let counts: Vec<String> = r
            .stats
            .counts
            .iter()
            .filter(|(n, _)| n.starts_with("stopped-induct"))
            .map(|(n, _)| n.clone())
            .collect();
        let msg = r
            .diagnostics
            .iter()
            .find(|d| d.code().as_str().starts_with("EQV002"))
            .map(|d| d.message.clone());
        (codes, counts, msg)
    };
    let (codes, counts, msg) = run(1, 100);
    assert_eq!(codes, ["EQV0021"]);
    assert_eq!(counts, ["stopped-induct-work"]);
    let msg = msg.unwrap();
    assert!(
        msg.contains("work budget") && msg.contains("equiv.induct_work"),
        "{msg}"
    );
    let (codes, counts, msg) = run(u64::MAX, 0);
    // Every search that starts after the guard has passed is stopped by it.
    assert!(
        codes.len() >= 2 && codes.iter().all(|c| c == "EQV0020"),
        "{codes:?}"
    );
    assert_eq!(counts, ["stopped-induct-guard"]);
    let msg = msg.unwrap();
    assert!(
        msg.contains("hang guard") && msg.contains("no budget"),
        "{msg}"
    );
    // Within both limits nothing is reported.
    let (codes, counts, _) = run(u64::MAX, 100);
    assert!(codes.is_empty() && counts.is_empty());
}

/// The bounded search reports its parts, and the statistics are on disk after the run with
/// the same counts (they are written at the end of each phase, so a killed run leaves them).
#[test]
fn the_bounded_search_reports_its_parts() {
    let d = tempfile::tempdir().unwrap();
    let j = netlist_job(d.path(), "net_comb", &comb_mutant());
    let (r, paths) = common::with_phase_log(|live| {
        sc_equiv::run::run_netlist_observed(&j, &no_runner(), &meter(), live)
    });
    let count = |name: &str| {
        r.stats
            .counts
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    };
    assert!(
        count("bmc-unproved").is_some_and(|n| n > 0),
        "{:?}",
        r.stats.counts
    );
    assert!(
        count("bmc-traces").is_some_and(|n| n > 0),
        "{:?}",
        r.stats.counts
    );
    assert!(count("work-bmc").is_some_and(|n| n > 0));
    assert_eq!(count("claims-checked"), Some(0));
    for t in [
        "bmc",
        "bmc/bmc-search",
        "bmc/bmc-claims",
        "cover/cover-bmc-search",
    ] {
        assert!(paths.iter().any(|x| x == t), "{t}: {paths:?}");
    }
    let on_disk = std::fs::read_to_string(d.path().join("equiv/stats.json")).unwrap();
    assert!(on_disk.contains("\"bmc-traces\""), "{on_disk}");
}

/// A call of a bounded search has a conflict limit of its own (`BMC_CONFLICTS`, or the budget's
/// conflicts when set). A call that uses it stops the search, and the stop is reported
/// as a conflict stop (`EQV0022`, `stopped-bmc-conflicts`), never as a work or guard stop.
#[test]
fn a_call_that_uses_its_conflict_limit_is_reported_as_such() {
    let run = |conflicts: Option<u64>| {
        let d = tempfile::tempdir().unwrap();
        let mut j = netlist_job(d.path(), "net_comb", &comb_mutant());
        j.budget.conflicts = conflicts;
        let r = run_netlist(&j, &no_runner(), &meter());
        let count = |n: &str| r.stats.counts.iter().find(|(m, _)| m == n).map(|(_, v)| *v);
        let codes: Vec<String> = r
            .diagnostics
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .filter(|c| c.starts_with("EQV002"))
            .collect();
        (
            count("budget-bmc-conflicts"),
            count("stopped-bmc-conflicts"),
            codes,
            r.verdict.status(),
        )
    };
    let (limit, stopped, codes, status) = run(None);
    assert_eq!(status, RunStatus::Different);
    assert_eq!(limit, Some(100_000));
    assert_eq!(stopped, None);
    assert!(!codes.iter().any(|c| c == "EQV0022"), "{codes:?}");
    let (limit, stopped, codes, status) = run(Some(0));
    // A stopped search finds nothing: the bit is neither refuted nor proved.
    assert_eq!(status, RunStatus::Undecided);
    assert_eq!(limit, Some(0));
    assert_eq!(stopped, Some(1));
    assert_eq!(
        codes.iter().filter(|c| *c == "EQV0022").count(),
        2,
        "{codes:?}"
    );
    assert!(
        !codes.iter().any(|c| c == "EQV0020" || c == "EQV0021"),
        "{codes:?}"
    );
}

/// The work a search uses and the bits it proves do not depend on the job count or on the
/// wall time of the run.
#[test]
fn the_work_counts_do_not_depend_on_jobs_or_wall_time() {
    let run = |jobs: usize, secs: u64| {
        let d = tempfile::tempdir().unwrap();
        let mut j = netlist_job(d.path(), "net_comb", &comb_mutant());
        j.budget.jobs = std::num::NonZeroUsize::new(jobs).unwrap();
        j.budget.time = std::time::Duration::from_secs(secs);
        let r = run_netlist(&j, &no_runner(), &meter());
        let work: Vec<(String, u64)> = r
            .stats
            .counts
            .iter()
            .filter(|(n, _)| n.starts_with("work-") || n.starts_with("budget-"))
            .cloned()
            .collect();
        (work, r.verdict.to_canonical_json())
    };
    let (a, verdict_a) = run(1, 100);
    let (b, verdict_b) = run(4, 500);
    assert!(a.iter().any(|(n, v)| n == "work-all" && *v > 0), "{a:?}");
    assert_eq!(a, b);
    assert_eq!(verdict_a, verdict_b);
}

/// The register pairs reach a fixed point on their own before the simulation candidates join
/// them; here they prove every bad, so the simulation candidates never join.
#[test]
fn the_register_pairs_go_first() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(&clocked(d.path(), "net_ff", FF), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    let count = |name: &str| {
        r.stats
            .counts
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    };
    assert!(count("candidates-sim").unwrap() > 0, "{:?}", r.stats.counts);
    assert_eq!(count("lemmas-paired"), Some(1), "{:?}", r.stats.counts);
    assert!(count("rounds-paired").is_some());
    assert_eq!(count("induct-all-1-calls"), None, "{:?}", r.stats.counts);
    // The step case checks every live item, with a call of its own or settled by the reduced
    // model: the last round of the loop drops nothing and checks each live item once (twice
    // in the first round, which also checks the step from reset).
    let stage = "paired";
    let last = (1..=10_000)
        .take_while(|k| count(&format!("induct-{stage}-{k}-calls")).is_some())
        .last()
        .unwrap_or_else(|| panic!("{stage}: {:?}", r.stats.counts));
    let at = |f: &str| count(&format!("induct-{stage}-{last}-{f}")).unwrap();
    assert_eq!(at("dropped"), 0, "{stage}");
    assert!(at("live") > 1, "{stage}");
    let checks = if last == 1 { 2 } else { 1 } * at("live");
    assert_eq!(at("calls") + at("settled"), checks, "{stage}");
}

/// Rule "paired start" with an inverted pair: the netlist flop of `q_o` is read through `Q_N`,
/// so the gold register starts at the complement of the flop start and the run proves.
#[test]
fn inverted_flop_pair_proves() {
    assert_equivalent("net_qn", QN, true);
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &clocked(d.path(), "net_qn", QN),
        &runner(d.path(), "accept"),
        &meter(),
    );
    assert!(
        r.stats
            .counts
            .iter()
            .any(|(n, v)| n == "start-pairs" && *v == 1),
        "{:?}",
        r.stats.counts
    );
}

/// `net_struct` as synthesis writes it: the flops of the packed struct register `s_q` are named
/// by vector bit, `s_q_reg[2]` to `s_q_reg[0]`.
const STRUCT: &str = "module net_struct (clk_i, rst_ni, ld_i, d_i, q_o);
  input clk_i, rst_ni, ld_i;
  input [2:0] d_i;
  output [2:0] q_o;
  wire [2:0] n;
  sky130_fd_sc_hd__mux2_1 m0 (.A0(q_o[0]), .A1(d_i[0]), .S(ld_i), .X(n[0]));
  sky130_fd_sc_hd__mux2_1 m1 (.A0(q_o[1]), .A1(d_i[1]), .S(ld_i), .X(n[1]));
  sky130_fd_sc_hd__mux2_1 m2 (.A0(q_o[2]), .A1(d_i[2]), .S(ld_i), .X(n[2]));
  sky130_fd_sc_hd__dfxtp_1 \\s_q_reg[0]  (.CLK(clk_i), .D(n[0]), .Q(q_o[0]));
  sky130_fd_sc_hd__dfxtp_1 \\s_q_reg[1]  (.CLK(clk_i), .D(n[1]), .Q(q_o[1]));
  sky130_fd_sc_hd__dfxtp_1 \\s_q_reg[2]  (.CLK(clk_i), .D(n[2]), .Q(q_o[2]));
endmodule
";

/// Rule "paired start" for a register of a packed struct type (reduced from `dcsr_q` of
/// cv32e40p): gold names its bits by member, the netlist its flops by vector bit, and the pair
/// by vector bit gives each gold bit the start of its flop. Without the pairs the gold register
/// starts apart from the flops and the outputs before the first load are not proved.
#[test]
fn struct_register_pairs_by_vector_bit_and_proves() {
    assert_equivalent("net_struct", STRUCT, true);
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &clocked(d.path(), "net_struct", STRUCT),
        &runner(d.path(), "accept"),
        &meter(),
    );
    let count = |name: &str| {
        r.stats
            .counts
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    };
    assert_eq!(count("start-pairs"), Some(3), "{:?}", r.stats.counts);
    assert_eq!(count("register-pairs"), Some(3), "{:?}", r.stats.counts);
    assert_eq!(count("register-unmatched-gold"), Some(0));
}

/// `net_pipe` as synthesis writes it: the registers are element 1 of two packed arrays `[0:1]`
/// (element 0 is combinational), so the flops are named by vector bit, `res_q_reg[1:0]` and
/// `op_q_reg[1:0]`; gold names the bits `res_q[1][1]` and `op_q[1][1]`.
const PIPE: &str = "module net_pipe (clk_i, rst_ni, ld_i, d_i, e_i, q_o, r_o);
  input clk_i, rst_ni, ld_i;
  input [1:0] d_i, e_i;
  output [1:0] q_o, r_o;
  wire [1:0] n, m;
  sky130_fd_sc_hd__mux2_1 m0 (.A0(q_o[0]), .A1(d_i[0]), .S(ld_i), .X(n[0]));
  sky130_fd_sc_hd__mux2_1 m1 (.A0(q_o[1]), .A1(d_i[1]), .S(ld_i), .X(n[1]));
  sky130_fd_sc_hd__mux2_1 m2 (.A0(r_o[0]), .A1(e_i[0]), .S(ld_i), .X(m[0]));
  sky130_fd_sc_hd__mux2_1 m3 (.A0(r_o[1]), .A1(e_i[1]), .S(ld_i), .X(m[1]));
  sky130_fd_sc_hd__dfxtp_1 \\res_q_reg[0]  (.CLK(clk_i), .D(n[0]), .Q(q_o[0]));
  sky130_fd_sc_hd__dfxtp_1 \\res_q_reg[1]  (.CLK(clk_i), .D(n[1]), .Q(q_o[1]));
  sky130_fd_sc_hd__dfxtp_1 \\op_q_reg[0]  (.CLK(clk_i), .D(m[0]), .Q(r_o[0]));
  sky130_fd_sc_hd__dfxtp_1 \\op_q_reg[1]  (.CLK(clk_i), .D(m[1]), .Q(r_o[1]));
endmodule
";

/// A register that is one element of a packed array with an ascending outer range (the pipeline
/// registers of `FPnew`, a logic vector and an enum) pairs with its flops by vector bit: no
/// register is left unmatched on either side.
#[test]
fn an_element_of_a_packed_array_register_pairs_with_its_flops() {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &clocked(d.path(), "net_pipe", PIPE),
        &runner(d.path(), "accept"),
        &meter(),
    );
    let count = |name: &str| {
        r.stats
            .counts
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    };
    assert_eq!(count("register-pairs"), Some(4), "{:?}", r.stats.counts);
    assert_eq!(count("register-unmatched-gold"), Some(0));
    assert_eq!(count("register-unmatched-impl"), Some(0));
    let t = std::fs::read_to_string(d.path().join("equiv/register-unmatched.txt")).unwrap();
    assert!(t.contains("impl-total\t0\t0\n"), "{t}");
    assert!(t.contains("gold-total\t0\t0\n"), "{t}");
}

/// `net_pipe_hi` as synthesis writes it: the flops are named by vector bit, `q_reg[11]` to
/// `q_reg[0]`. The reset writes element 2 (`q[2][3:0]`, vector bits 11 to 8); elements 1 and 0
/// hold while it is active.
const PIPE_HI: &str = "module net_pipe_hi (clk_i, rst_ni, d_i, q_o);
  input clk_i, rst_ni;
  input [11:0] d_i;
  output [11:0] q_o;
  wire [7:0] n;
  sky130_fd_sc_hd__mux2_1 m0 (.A0(q_o[0]), .A1(d_i[0]), .S(rst_ni), .X(n[0]));
  sky130_fd_sc_hd__mux2_1 m1 (.A0(q_o[1]), .A1(d_i[1]), .S(rst_ni), .X(n[1]));
  sky130_fd_sc_hd__mux2_1 m2 (.A0(q_o[2]), .A1(d_i[2]), .S(rst_ni), .X(n[2]));
  sky130_fd_sc_hd__mux2_1 m3 (.A0(q_o[3]), .A1(d_i[3]), .S(rst_ni), .X(n[3]));
  sky130_fd_sc_hd__mux2_1 m4 (.A0(q_o[4]), .A1(d_i[4]), .S(rst_ni), .X(n[4]));
  sky130_fd_sc_hd__mux2_1 m5 (.A0(q_o[5]), .A1(d_i[5]), .S(rst_ni), .X(n[5]));
  sky130_fd_sc_hd__mux2_1 m6 (.A0(q_o[6]), .A1(d_i[6]), .S(rst_ni), .X(n[6]));
  sky130_fd_sc_hd__mux2_1 m7 (.A0(q_o[7]), .A1(d_i[7]), .S(rst_ni), .X(n[7]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[0]  (.CLK(clk_i), .D(n[0]), .Q(q_o[0]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[1]  (.CLK(clk_i), .D(n[1]), .Q(q_o[1]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[2]  (.CLK(clk_i), .D(n[2]), .Q(q_o[2]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[3]  (.CLK(clk_i), .D(n[3]), .Q(q_o[3]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[4]  (.CLK(clk_i), .D(n[4]), .Q(q_o[4]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[5]  (.CLK(clk_i), .D(n[5]), .Q(q_o[5]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[6]  (.CLK(clk_i), .D(n[6]), .Q(q_o[6]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[7]  (.CLK(clk_i), .D(n[7]), .Q(q_o[7]));
  sky130_fd_sc_hd__dfrtp_1 \\q_reg[8]  (.CLK(clk_i), .D(d_i[8]), .RESET_B(rst_ni), .Q(q_o[8]));
  sky130_fd_sc_hd__dfrtp_1 \\q_reg[9]  (.CLK(clk_i), .D(d_i[9]), .RESET_B(rst_ni), .Q(q_o[9]));
  sky130_fd_sc_hd__dfrtp_1 \\q_reg[10]  (.CLK(clk_i), .D(d_i[10]), .RESET_B(rst_ni), .Q(q_o[10]));
  sky130_fd_sc_hd__dfrtp_1 \\q_reg[11]  (.CLK(clk_i), .D(d_i[11]), .RESET_B(rst_ni), .Q(q_o[11]));
endmodule
";

/// A register that is a higher element of a packed array pairs with the flop of each bit by its
/// vector bit, not by the index inside its element: `q[2][3]` is `q_reg[11]`, never `q_reg[3]`,
/// and the registers of elements 1 and 0 pair by their own vector bits. Every bit pairs and the
/// run is proved.
#[test]
fn a_higher_element_register_pairs_with_the_flops_of_its_own_vector_bits() {
    assert_equivalent("net_pipe_hi", PIPE_HI, true);
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &clocked(d.path(), "net_pipe_hi", PIPE_HI),
        &runner(d.path(), "accept"),
        &meter(),
    );
    let count = |name: &str| {
        r.stats
            .counts
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    };
    assert_eq!(count("register-pairs"), Some(12), "{:?}", r.stats.counts);
    assert_eq!(count("register-unmatched-gold"), Some(0));
    assert_eq!(count("register-unmatched-impl"), Some(0));
    // The start pairs follow the register pairs: a wrong pair (bits 3 to 0 of element 2 with
    // the flops of element 0) would also pair them, with the flops of the wrong elements.
    assert_eq!(count("start-pairs"), Some(12), "{:?}", r.stats.counts);
}

/// The run writes the names of the unmatched registers next to `stats.json`: none when every
/// register pairs, and the stems of both sides when the flops are named after another register.
#[test]
fn unmatched_registers_are_written_by_name() {
    let d = tempfile::tempdir().unwrap();
    let _ = run_netlist(
        &clocked(d.path(), "net_struct", STRUCT),
        &runner(d.path(), "accept"),
        &meter(),
    );
    let t = std::fs::read_to_string(d.path().join("equiv/register-unmatched.txt")).unwrap();
    assert!(t.contains("impl-total\t0\t0\n"), "{t}");
    assert!(t.contains("gold-total\t0\t0\n"), "{t}");
    let d = tempfile::tempdir().unwrap();
    let renamed = STRUCT.replace("s_q_reg", "zz_reg");
    let _ = run_netlist(
        &clocked(d.path(), "net_struct", &renamed),
        &runner(d.path(), "accept"),
        &meter(),
    );
    let t = std::fs::read_to_string(d.path().join("equiv/register-unmatched.txt")).unwrap();
    assert!(
        t.contains("impl-total\t3\t1\nimpl\tzz_reg\t3\tzz_reg[0]\tzz_reg[1]\tzz_reg[2]\n"),
        "{t}"
    );
    assert!(t.contains("gold-total\t3\t"), "{t}");
}

/// A library of one cell without a function: a black box whose output both sides share.
const BBOX_LIB: &str = "library (bbox) {
  cell (BBOX) {
    pin (A) { direction : input; }
    pin (Y) { direction : output; }
  }
}
";

/// The impl of `net_bbox` that feeds the black box with `!a`: its output bit `y` still agrees
/// (both sides read the shared cell output), but the cell input bad does not hold.
const BBOX_WRONG_INPUT: &str = "module net_bbox (a, b, y, z);
  input a, b;
  output y, z;
  wire na;
  sky130_fd_sc_hd__inv_1 i0 (.A(a), .Y(na));
  BBOX u (.A(na), .Y(y));
  sky130_fd_sc_hd__inv_1 i1 (.A(b), .Y(z));
endmodule
";

/// A partial proof that leaves a cell input bad open certifies nothing: the shared output of
/// the cell is sound only while the cell reads the same values on both sides.
#[test]
fn a_partial_proof_without_the_cell_inputs_proves_no_bit() {
    let d = tempfile::tempdir().unwrap();
    let lib = d.path().join("bbox.lib");
    std::fs::write(&lib, BBOX_LIB).unwrap();
    let mut j = netlist_job(d.path(), "net_bbox", BBOX_WRONG_INPUT);
    j.liberty.push(lib);
    let rn = partial_runner(d.path(), "accept");
    let r = run_netlist(&j, &rn, &meter());
    let bits: Vec<(String, BitStatus)> = r
        .verdict
        .bits()
        .iter()
        .map(|b| (b.bit.clone(), b.status))
        .collect();
    assert!(
        bits.iter().any(|(b, _)| b.starts_with("inst:u.A")),
        "{bits:?} {:?}",
        r.diagnostics
    );
    assert!(
        bits.iter().all(|(_, s)| *s != BitStatus::Proved),
        "{bits:?}"
    );
    assert_eq!(rn.calls().len(), 0, "no partial certificate is asked for");
}

/// Memory views: cells without a function, with buses as the generated views have them.
const MEM_LIB: &str = "library (mem) {
  type (byte) { base_type : array; data_type : bit; bit_width : 8; bit_from : 7; bit_to : 0; }
  type (nibble) { base_type : array; data_type : bit; bit_width : 4; bit_from : 3; bit_to : 0; }
  cell (MEM8) {
    pin (clk) { direction : input; clock : true; }
    pin (en) { direction : input; }
    bus (d) { bus_type : byte; direction : input; }
    bus (q) { bus_type : byte; direction : output;
      pin (q[7:0]) { timing () { related_pin : \"clk\"; timing_type : rising_edge; } } }
  }
  cell (MEM4) {
    pin (clk) { direction : input; clock : true; }
    pin (en) { direction : input; }
    bus (d) { bus_type : nibble; direction : input; }
    bus (q) { bus_type : nibble; direction : output;
      pin (q[3:0]) { timing () { related_pin : \"clk\"; timing_type : rising_edge; } } }
  }
}
";

/// The netlist of `net_bbmem`, the memories as `elaborate` writes them.
const BBMEM: &str = "module net_bbmem (clk_i, en_i, d_i, q_o, w_o);
  input clk_i, en_i;
  input [7:0] d_i;
  output [7:0] q_o;
  output [3:0] w_o;
  MEM8 wide (.clk(clk_i), .en(en_i), .d(d_i), .q(q_o));
  MEM4 narrow (.clk(clk_i), .en(en_i), .d(d_i[3:0]), .q(w_o));
endmodule
";

/// The job of `net_bbmem` with the entries of the memories.
fn bbmem_job(d: &Path, text: &str) -> NetlistJob {
    let lib = d.join("mem.lib");
    std::fs::write(&lib, MEM_LIB).unwrap();
    let mut j = netlist_job(d, "net_bbmem", text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.liberty.push(lib);
    let entry = |n: &str, cell: &str| BlackBoxEntry {
        module: "net_bbmem_ram".to_owned(),
        parameters: vec![("N".to_owned(), n.to_owned())],
        ignore: vec!["Sim".to_owned()],
        cell: cell.to_owned(),
    };
    j.black_boxes = vec![entry("32'd8", "MEM8"), entry("32'd4", "MEM4")];
    j
}

#[test]
fn a_black_box_is_proved_cell_by_cell() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(&bbmem_job(d.path(), BBMEM), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    // The bits of the outputs and every input bit of each cell are properties; the clock pins
    // are not.
    let bits: Vec<&str> = r.verdict.bits().iter().map(|b| b.bit.as_str()).collect();
    for want in [
        "q_o[7]",
        "w_o[0]",
        "inst:wide.d[7]",
        "inst:wide.en",
        "inst:narrow.d[0]",
    ] {
        assert!(bits.contains(&want), "{want} in {bits:?}");
    }
    assert!(!bits.iter().any(|b| b.contains(".clk")), "{bits:?}");
}

/// A netlist of the memories with every bit of a bus pin bound on its own, under its escaped
/// name (a form the loader accepts; `io.write_verilog` writes a bus pin as one connection).
fn bbmem_by_bits(swap: bool) -> String {
    let mut text = String::from(
        "module net_bbmem (clk_i, en_i, d_i, q_o, w_o);
  input clk_i, en_i;
  input [7:0] d_i;
  output [7:0] q_o;
  output [3:0] w_o;
  MEM8 wide (.clk(clk_i), .en(en_i),",
    );
    for k in 0..8 {
        let src = if swap && k < 2 { 1 - k } else { k };
        let _ = write!(text, " .\\d[{k}] (d_i[{src}]), .\\q[{k}] (q_o[{k}]),");
    }
    text.pop();
    text += ");\n  MEM4 narrow (.clk(clk_i), .en(en_i), .d(d_i[3:0]), .q(w_o));\nendmodule\n";
    text
}

#[test]
fn bits_of_a_bus_pin_bound_one_by_one_are_the_bus() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(&bbmem_job(d.path(), &bbmem_by_bits(false)), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    // Bit 1 of the pin is bit 1 of the bus: two bits swapped are a difference.
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &bbmem_job(d.path(), &bbmem_by_bits(true)),
        &no_runner(),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    let diff: Vec<&str> = r
        .verdict
        .bits()
        .iter()
        .filter(|b| b.status == BitStatus::Different)
        .map(|b| b.bit.as_str())
        .collect();
    assert_eq!(diff, ["inst:wide.d[0]", "inst:wide.d[1]"]);
}

/// The first diagnostic of `code` of a refused run of the memories, for the netlist `text`.
fn bbmem_refusal(text: &str, code: &str) -> String {
    bbmem_refusal_job(&|d: &Path| bbmem_job(d, text), code)
}

/// [`bbmem_refusal`] for the job that `job` builds in a fresh directory.
fn bbmem_refusal_job(job: &dyn Fn(&Path) -> NetlistJob, code: &str) -> String {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&job(d.path()), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Refused,
        "{:?}",
        r.diagnostics
    );
    r.diagnostics
        .iter()
        .find(|d| d.code().as_str() == code)
        .unwrap_or_else(|| panic!("{code} in {:?}", r.diagnostics))
        .message
        .clone()
}

/// The bits that the run of the memories on `text` finds different.
fn bbmem_differences(text: &str) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&bbmem_job(d.path(), text), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    r.verdict
        .bits()
        .iter()
        .filter(|b| b.status == BitStatus::Different)
        .map(|b| b.bit.clone())
        .collect()
}

#[test]
fn an_input_bit_left_out_of_a_bus_pin_is_undriven() {
    // A netlist may leave an unconnected bit out; the bus keeps its width.
    let text = bbmem_by_bits(false).replace(" .\\d[3] (d_i[3]),", "");
    assert_eq!(bbmem_differences(&text), ["inst:wide.d[3]"]);
}

#[test]
fn an_output_bit_left_out_of_a_bus_pin_drives_nothing() {
    let text = bbmem_by_bits(false).replace(" .\\q[5] (q_o[5]),", "");
    // The bit and its known-value companion.
    assert_eq!(bbmem_differences(&text), ["q_o[5].en", "q_o[5]"]);
}

/// `BBMEM` with the bit 5 of the output bus `q` of `wide` open the way `io.write_verilog`
/// writes it: a wire of its own in the concatenation of the bus pin.
fn bbmem_open_output(bit: &str, decl: &str) -> String {
    BBMEM
        .replace("  MEM8 wide", &format!("{decl}  MEM8 wide"))
        .replace(".q(q_o)", &format!(".q({{q_o[7:6], {bit}, q_o[4:0]}})"))
}

#[test]
fn an_open_output_bit_written_as_its_own_wire_drives_nothing() {
    let text = bbmem_open_output("sc_open_0", "  wire sc_open_0;\n");
    // The bit and its known-value companion, as for a bit left out of the pins.
    assert_eq!(bbmem_differences(&text), ["q_o[5].en", "q_o[5]"]);
}

#[test]
fn an_open_output_bit_written_as_z_is_eqv0411() {
    let text = bbmem_open_output("1'bz", "");
    let msg = bbmem_refusal(&text, "EQV0411");
    assert!(
        msg.contains("an output pin is connected to a constant"),
        "{msg}"
    );
}

#[test]
fn an_open_input_bit_written_as_z_is_eqv0311() {
    // The writer never writes it: an open input bit is a wire of its own as well.
    let text = BBMEM.replace(".d(d_i)", ".d({d_i[7:4], 1'bz, d_i[2:0]})");
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&bbmem_job(d.path(), &text), &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(
        r.diagnostics
            .iter()
            .any(|d| d.code().as_str() == "EQV0311" && d.message.contains("may be z")),
        "{:?}",
        r.diagnostics
    );
}

#[test]
fn an_open_input_bit_written_as_its_own_wire_is_undriven() {
    let text = BBMEM
        .replace("  MEM8 wide", "  wire sc_open_0;\n  MEM8 wide")
        .replace(".d(d_i)", ".d({d_i[7:4], sc_open_0, d_i[2:0]})");
    assert_eq!(bbmem_differences(&text), ["inst:wide.d[3]"]);
}

#[test]
fn a_bus_bit_past_the_bus_is_eqv0414() {
    let text =
        bbmem_by_bits(false).replace(" .\\d[3] (d_i[3]),", " .\\d[3] (d_i[3]), .\\d[8] (en_i),");
    let msg = bbmem_refusal(&text, "EQV0414");
    assert!(
        msg.contains(
            "instance `wide` of `MEM8`, pin `d`: the bit 8 is bound, but the bus has 8 bits"
        ),
        "{msg}"
    );
}

#[test]
fn a_bus_bit_bound_twice_is_eqv0409() {
    let text =
        bbmem_by_bits(false).replace(" .\\d[3] (d_i[3]),", " .\\d[3] (d_i[3]), .\\d[3] (d_i[2]),");
    let msg = bbmem_refusal(&text, "EQV0409");
    assert!(msg.contains("pin `d`: the bit 3 is bound twice"), "{msg}");
}

#[test]
fn a_bus_pin_bound_whole_and_by_bits_is_eqv0409() {
    let text = BBMEM.replace(".d(d_i), .q(q_o)", ".d(d_i), .\\d[0] (en_i), .q(q_o)");
    let msg = bbmem_refusal(&text, "EQV0409");
    assert!(
        msg.contains("pin `d`: the pin is bound whole and by bits"),
        "{msg}"
    );
}

#[test]
fn a_bus_pin_of_another_width_is_eqv0413() {
    let msg = bbmem_refusal(
        &BBMEM.replace(".d(d_i), .q(q_o)", ".d(d_i[6:0]), .q(q_o)"),
        "EQV0413",
    );
    assert!(
        msg.contains("instance `wide` of `MEM8`, pin `d`: the pin has 8 bits and the connection 7"),
        "{msg}"
    );
    let msg = bbmem_refusal(
        &BBMEM.replace(".d(d_i), .q(q_o)", ".d(d_i), .q(q_o[6:0])"),
        "EQV0413",
    );
    assert!(
        msg.contains("pin `q`: the pin has 8 bits and the connection 7"),
        "{msg}"
    );
    // A scalar pin has one bit.
    let msg = bbmem_refusal(
        &BBMEM.replace(
            "wide (.clk(clk_i), .en(en_i)",
            "wide (.clk(clk_i), .en(d_i[1:0])",
        ),
        "EQV0413",
    );
    assert!(
        msg.contains("pin `en`: the pin has 1 bits and the connection 2"),
        "{msg}"
    );
}

#[test]
fn a_bus_that_runs_up_is_eqv0347() {
    let job = |d: &Path| {
        let j = bbmem_job(d, BBMEM);
        let up = MEM_LIB.replace("bit_from : 7; bit_to : 0;", "bit_from : 0; bit_to : 7;");
        std::fs::write(&j.liberty[j.liberty.len() - 1], up).unwrap();
        j
    };
    let msg = bbmem_refusal_job(&job, "EQV0347");
    assert!(
        msg.contains("the bus of the cell does not run down to bit 0"),
        "{msg}"
    );
}

#[test]
fn an_open_clock_pin_is_eqv0345() {
    let text = BBMEM.replace("wide (.clk(clk_i), .en(en_i)", "wide (.en(en_i)");
    let msg = bbmem_refusal(&text, "EQV0345");
    assert!(
        msg.contains("the clock pin `clk` of library cell instance `wide` is not bound"),
        "{msg}"
    );
}

#[test]
fn a_clock_pin_without_a_clock_is_eqv0346() {
    let job = |d: &Path| {
        let mut j = bbmem_job(d, BBMEM);
        j.clock = ClockSpec::None;
        j
    };
    let msg = bbmem_refusal_job(&job, "EQV0346");
    assert!(msg.contains("`clk`"), "{msg}");
}

#[test]
fn the_gold_connection_of_another_width_is_eqv0196() {
    // The memory of 4 bits made the cell of 8 bits.
    let job = |d: &Path| {
        let mut j = bbmem_job(d, BBMEM);
        j.black_boxes[1].cell = "MEM8".to_owned();
        j
    };
    let msg = bbmem_refusal_job(&job, "EQV0196");
    assert!(
        msg.contains(
            "instance `narrow` of `MEM8`, pin `d`: the pin has 8 bits and the connection 4"
        ),
        "{msg}"
    );
}

#[test]
fn a_black_box_with_another_input_is_a_difference() {
    let d = tempfile::tempdir().unwrap();
    let text = BBMEM.replace(".d(d_i[3:0]), .q(w_o)", ".d(d_i[7:4]), .q(w_o)");
    let r = run_netlist(&bbmem_job(d.path(), &text), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    let status = |bit: &str| {
        r.verdict
            .bits()
            .iter()
            .find(|b| b.bit == bit)
            .unwrap_or_else(|| panic!("{bit}"))
            .status
    };
    assert_eq!(status("inst:narrow.d[0]"), BitStatus::Different);
    assert_ne!(status("inst:wide.d[0]"), BitStatus::Different);
}

/// The error of a netlist whose first memory cell has its clock pin on another net.
fn clock_pin_refusal(wide_clock: &str, extra: &str) -> (String, String) {
    let d = tempfile::tempdir().unwrap();
    let text = BBMEM
        .replace("wide (.clk(clk_i)", &format!("wide (.clk({wide_clock})"))
        .replace("  MEM8 wide", &format!("{extra}  MEM8 wide"));
    let r = run_netlist(&bbmem_job(d.path(), &text), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Refused,
        "{:?}",
        r.diagnostics
    );
    let d = r
        .diagnostics
        .iter()
        .find(|d| {
            matches!(
                d.code().as_str(),
                "EQV0316" | "EQV0317" | "EQV0344" | "EQV0348"
            )
        })
        .unwrap_or_else(|| panic!("{:?}", r.diagnostics));
    (d.code().as_str().to_owned(), d.message.clone())
}

#[test]
fn a_clock_pin_on_a_gated_clock_is_eqv0348() {
    let (code, msg) = clock_pin_refusal(
        "gclk",
        "  wire gclk;\n  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk_i), .GATE(en_i), .GCLK(gclk));\n",
    );
    assert_eq!(code, "EQV0348");
    assert!(
        msg.contains("the clock pin `clk` of library cell instance `wide` is on a gated clock"),
        "{msg}"
    );
}

#[test]
fn a_clock_pin_off_the_clock_is_eqv0344() {
    let (code, msg) = clock_pin_refusal("en_i", "");
    assert_eq!(code, "EQV0344");
    assert!(
        msg.contains(
            "clock pin `clk` of library cell instance `wide` is not on the clock of the run"
        ),
        "{msg}"
    );
}

#[test]
fn a_black_box_without_its_entries_has_no_partner_in_gold() {
    let d = tempfile::tempdir().unwrap();
    let mut j = bbmem_job(d.path(), BBMEM);
    j.black_boxes.clear();
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Refused,
        "{:?}",
        r.diagnostics
    );
    let d = r
        .diagnostics
        .iter()
        .find(|d| d.code().as_str() == "EQV0325")
        .unwrap_or_else(|| panic!("{:?}", r.diagnostics));
    assert!(
        d.message
            .contains("impl, gold has no instance of that name"),
        "{}",
        d.message
    );
}

fn count_of(r: &Report, name: &str) -> u64 {
    r.stats
        .counts
        .iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("no count {name}: {:?}", r.stats.counts))
        .1
}

/// The enum fact of `net_facts` reaches the search as one clause, the induction keeps it and
/// the run proves the output that needs it; `facts.tsv` names its source.
#[test]
fn an_enum_fact_is_a_lemma_of_the_proof() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(
        &clocked(d.path(), "net_facts", common::NET_FACTS),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(count_of(&r, "rtl-facts-enum"), 1);
    assert_eq!(count_of(&r, "candidates-rtl-enum"), 1);
    assert_eq!(count_of(&r, "candidates-rtl"), 1);
    assert_eq!(count_of(&r, "lemmas-rtl-enum"), 1);
    let t = std::fs::read_to_string(d.path().join("equiv/facts.tsv")).unwrap();
    assert_eq!(
        t,
        "kind\tsource\tinstances\tproposed\tlemmas\tfate\n\
         enum\tenum `st_e` of `s_q` bits 0..2 in `net_facts` at net_facts.sv:6:9\t1\t1\t1\tkept=1 alive=0\n"
    );
}

/// The phase rows of `rounds.jsonl`: the base case first, then the model, sweep and
/// components of a round, and a group row.
fn check_phase_rows(all: &[serde_json::Value], text: &str) {
    let phases: Vec<&serde_json::Value> = all.iter().filter(|r| r["row"] == "phase").collect();
    assert_eq!(phases[0]["kind"], "base", "{text}");
    assert_eq!(phases[0]["round"], 0);
    let kinds: Vec<&str> = phases[1..]
        .iter()
        .take(3)
        .map(|r| r["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["model", "sweep", "hyps"], "{text}");
    for p in &phases {
        for key in [
            "group",
            "groups",
            "group_vars",
            "hyps",
            "calls",
            "sat",
            "exhausted",
            "unsat",
            "solver_vars_max",
            "conflicts_unsat",
            "conflicts_sat",
            "conflicts_exhausted",
            "kept_unsat",
            "kept_sat",
            "drops",
            "retries",
            "refines",
            "merges",
            "ands",
            "swept",
            "ms",
            "slowest_call_us",
            "reset",
        ] {
            assert!(p.get(key).is_some(), "{key} missing in {p}");
        }
    }
    for p in phases.iter().filter(|p| p["kind"] == "sweep") {
        let n = |k: &str| p[k].as_u64().unwrap();
        assert_eq!(n("calls"), n("unsat") + n("sat") + n("exhausted"), "{p}");
    }
    assert!(phases.iter().any(|p| p["kind"] == "groups"), "{text}");
}

/// The induction loops append a line per round to `rounds.jsonl` as they go: the counters of
/// the round (checked against the counts of the run) and the two times, in the order of the
/// rounds, one loop after the other.
#[test]
fn the_rounds_of_the_loops_are_written_one_line_each() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(
        &clocked(d.path(), "net_facts_cast", common::NET_FACTS_CAST),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    let text = std::fs::read_to_string(d.path().join("equiv/rounds.jsonl")).unwrap();
    let all: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    check_phase_rows(&all, &text);
    let rows: Vec<serde_json::Value> = all
        .iter()
        .filter(|r| r["row"] == "round")
        .cloned()
        .collect();
    assert!(!rows.is_empty(), "no round written");
    let keys: Vec<&str> = rows[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut want = vec![
        "row",
        "candidates",
        "cut",
        "drops",
        "kept",
        "kept_sat",
        "kept_unsat",
        "loop",
        "ms",
        "replay_work",
        "replayed",
        "round",
        "sat",
        "sat_calls",
        "slowest_call_us",
        "sweep_calls",
        "sweep_conflicts",
        "sweep_exhausted",
        "sweep_sat",
        "sweep_unsat",
    ];
    want.sort_unstable();
    let mut got = keys.clone();
    got.sort_unstable();
    assert_eq!(got, want);
    // The first line is round 1 of loop 1 and the rounds count up within a loop.
    assert_eq!(
        (rows[0]["loop"].as_u64(), rows[0]["round"].as_u64()),
        (Some(1), Some(1))
    );
    let mut prev = (0, 0);
    for row in &rows {
        let (l, n) = (
            row["loop"].as_u64().unwrap(),
            row["round"].as_u64().unwrap(),
        );
        assert!(
            (l == prev.0 && n == prev.1 + 1) || (l > prev.0 && n == 1),
            "{prev:?} then {l} {n}"
        );
        prev = (l, n);
        assert_eq!(row["cut"], false);
        assert_eq!(
            row["kept"].as_u64().unwrap(),
            row["candidates"].as_u64().unwrap() - row["drops"].as_u64().unwrap()
        );
    }
    // The run drops the false enum clause: some round dropped something, and the first loop's
    // rounds are those of `rounds-paired` (or of the single loop).
    assert!(
        rows.iter().any(|r| r["drops"].as_u64().unwrap() > 0),
        "{text}"
    );
    let total = rows.iter().filter(|r| r["loop"] == 1).count() as u64;
    let counted = r
        .stats
        .counts
        .iter()
        .find(|(n, _)| n == "rounds-paired")
        .map_or_else(|| count_of(&r, "rounds"), |c| c.1);
    assert_eq!(total, counted, "{text}");
}

/// The rows of `rounds.jsonl` without the two times, which are measurements.
fn counters(text: &str) -> Vec<serde_json::Value> {
    text.lines()
        .map(|l| {
            let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
            let o = v.as_object_mut().unwrap();
            o.remove("ms");
            o.remove("slowest_call_us");
            v
        })
        .collect()
}

/// `equiv.sweep_log`: the run writes one row per sweep call and a dump per sweep, the rows
/// sum to the counts of the sweep rows of `rounds.jsonl`, the dumps parse, and the run without
/// the log has the same rows of `rounds.jsonl` and the same verdict.
#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "two runs and their row texts"
)]
fn the_sweep_log_is_written_and_changes_no_result() {
    use sc_equiv::search::induct::{parse_dump, probe};
    let plain = tempfile::tempdir().unwrap();
    let rn = runner(plain.path(), "accept");
    let base = run_netlist(
        &netlist_job(plain.path(), "net_adders", ADDERS),
        &rn,
        &meter(),
    );
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let mut job = netlist_job(d.path(), "net_adders", ADDERS);
    let log = d.path().join("log");
    job.sweep_log = Some(log.clone());
    let r = run_netlist(&job, &rn, &meter());
    assert_eq!(r.verdict.status(), base.verdict.status());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert!(r.diagnostics.iter().all(|x| x.code().as_str() != "EQV0013"));
    let a = std::fs::read_to_string(plain.path().join("equiv/rounds.jsonl")).unwrap();
    let b = std::fs::read_to_string(d.path().join("equiv/rounds.jsonl")).unwrap();
    assert_eq!(counters(&a), counters(&b));
    assert!(!plain.path().join("log").exists());
    // The rows: the header, then one row per sweep call, as many as the sweep rows count.
    let calls = std::fs::read_to_string(log.join("sweep-calls.tsv")).unwrap();
    let mut lines = calls.lines();
    let header = lines.next().unwrap();
    assert!(
        header.starts_with("loop\tround\treset\tnode\thead\tkind\toutcome"),
        "{header}"
    );
    assert!(header.ends_with("\tsince_recycle\tregion"), "{header}");
    let rows: Vec<Vec<&str>> = lines.map(|l| l.split('\t').collect()).collect();
    // Every row has the columns of the header, and a region (`-` when no latch is read).
    assert!(
        rows.iter()
            .all(|r| r.len() == header.split('\t').count() && !r[14].is_empty()),
        "{rows:?}"
    );
    let phases: Vec<serde_json::Value> = b
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .filter(|r: &serde_json::Value| r["row"] == "phase" && r["kind"] == "sweep")
        .collect();
    let sum = |k: &str| phases.iter().map(|p| p[k].as_u64().unwrap()).sum::<u64>();
    assert!(sum("calls") > 0, "{b}");
    assert_eq!(rows.len() as u64, sum("calls"));
    for (outcome, key) in [
        ("unsat", "unsat"),
        ("sat", "sat"),
        ("exhausted", "exhausted"),
    ] {
        let n = rows.iter().filter(|r| r[6] == outcome).count() as u64;
        assert_eq!(n, sum(key), "{outcome}");
        let c: u64 = rows
            .iter()
            .filter(|r| r[6] == outcome)
            .map(|r| r[7].parse::<u64>().unwrap())
            .sum();
        assert_eq!(c, sum(&format!("conflicts_{outcome}")), "{outcome}");
    }
    // One dump per sweep, each readable and probed at two limits.
    let mut dumps = 0;
    for e in std::fs::read_dir(&log).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "bin") {
            let dump = parse_dump(&std::fs::read(&p).unwrap()).unwrap();
            assert_eq!(probe(&dump, &[1, 1000]).len(), dump.pairs.len() * 2);
            dumps += 1;
        }
    }
    assert_eq!(dumps, phases.len());
}

/// `latches.tsv` of the sweep log names each latch of the search AIG: a gold and an impl row per
/// register bit of the pipeline, with the register name and its bit.
#[test]
fn the_sweep_log_names_the_latches() {
    let d = tempfile::tempdir().unwrap();
    let mut job = clocked(d.path(), "net_pipe", PIPE);
    let log = d.path().join("log");
    job.sweep_log = Some(log.clone());
    let r = run_netlist(&job, &runner(d.path(), "accept"), &meter());
    assert!(r.diagnostics.iter().all(|x| x.code().as_str() != "EQV0031"));
    let t = std::fs::read_to_string(log.join("latches.tsv")).unwrap();
    let mut lines = t.lines();
    assert_eq!(lines.next(), Some("latch\tside\tname"));
    let rows: Vec<Vec<&str>> = lines.map(|l| l.split('\t').collect()).collect();
    assert!(rows.iter().all(|r| r.len() == 3), "{t}");
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r[0], i.to_string(), "{t}");
    }
    // The impl side has the flops `res_q_reg[0]` and `op_q_reg[1]` of the netlist.
    for want in ["res_q_reg[0]", "op_q_reg[1]"] {
        assert!(
            rows.iter().any(|r| r[1] == "impl" && r[2].ends_with(want)),
            "{want}: {t}"
        );
    }
    assert!(rows.iter().filter(|r| r[1] == "gold").count() >= 4, "{t}");
}

/// A sweep log that cannot be written is the warning `EQV0031`, not the error `EQV0013` of a
/// file of the run directory, and the run has the same verdict and the same rows.
#[test]
fn a_sweep_log_that_cannot_be_written_is_a_warning_and_changes_no_result() {
    let plain = tempfile::tempdir().unwrap();
    let rn = runner(plain.path(), "accept");
    let base = run_netlist(
        &netlist_job(plain.path(), "net_adders", ADDERS),
        &rn,
        &meter(),
    );
    let codes = |r: &sc_equiv::run::Report| -> Vec<String> {
        r.diagnostics
            .iter()
            .map(|x| x.code().as_str().to_owned())
            .collect()
    };
    // The folder cannot be made: it would lie below a file.
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("file"), b"x").unwrap();
    let rn = runner(d.path(), "accept");
    let mut job = netlist_job(d.path(), "net_adders", ADDERS);
    job.sweep_log = Some(d.path().join("file/log"));
    let r = run_netlist(&job, &rn, &meter());
    assert_eq!(r.verdict.status(), base.verdict.status());
    assert!(
        codes(&r).contains(&"EQV0031".to_owned()),
        "{:?}",
        r.diagnostics
    );
    assert!(!codes(&r).contains(&"EQV0013".to_owned()));
    let w = r
        .diagnostics
        .iter()
        .find(|x| x.code().as_str() == "EQV0031")
        .unwrap();
    assert!(w.message.contains("sweep-calls.tsv"), "{}", w.message);
    // A dump that cannot be written (a folder has its name) is the same warning at the end.
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let mut job = netlist_job(d.path(), "net_adders", ADDERS);
    let log = d.path().join("log");
    for round in 1..=3 {
        for suffix in ["", "-reset"] {
            std::fs::create_dir_all(log.join(format!("sweep-1-{round}{suffix}.bin"))).unwrap();
        }
    }
    job.sweep_log = Some(log);
    let r = run_netlist(&job, &rn, &meter());
    assert_eq!(r.verdict.status(), base.verdict.status());
    let w = r
        .diagnostics
        .iter()
        .find(|x| x.code().as_str() == "EQV0031")
        .unwrap();
    assert!(w.message.contains(".bin"), "{}", w.message);
    assert!(!codes(&r).contains(&"EQV0013".to_owned()));
}

/// The lines of `drops.tsv` that drop a "never x" claim (a candidate of an x rail).
fn x_claim_drops(table: &str) -> usize {
    table
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|c| {
            c.len() == 13
                && c[2] != "kept"
                && c[3] == "cand"
                && c[12].rsplit_once('.').is_some_and(|(_, e)| e == "x")
        })
        .count()
}

/// A packed array of enum registers: the table select by the second element is x on the values
/// that the type does not have. Each element gets an enum fact, the induction keeps both and no
/// "never x" claim is dropped.
#[test]
fn enum_facts_of_a_packed_array_keep_the_x_claims() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(
        &clocked(d.path(), "net_facts_arr", common::NET_FACTS_ARR),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    let table = std::fs::read_to_string(d.path().join("equiv/drops.tsv")).unwrap();
    assert_eq!(x_claim_drops(&table), 0, "{table}");
    assert_eq!(count_of(&r, "rtl-facts-enum"), 2);
    assert_eq!(
        count_of(&r, "lemmas-rtl-enum"),
        count_of(&r, "candidates-rtl-enum")
    );
}

/// A plain vector register that feeds an enum port through a hold selection: the port gives the
/// register a range fact (kind `enum-port`), the induction keeps it and no "never x" claim is
/// dropped.
#[test]
fn an_enum_port_gives_its_feeding_register_a_range_fact() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(
        &clocked(d.path(), "net_facts_port", common::NET_FACTS_PORT),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    let table = std::fs::read_to_string(d.path().join("equiv/drops.tsv")).unwrap();
    assert_eq!(x_claim_drops(&table), 0, "{table}");
    assert_eq!(count_of(&r, "rtl-facts-enum-port"), 1);
    assert!(count_of(&r, "candidates-rtl-enum-port") >= 1);
    assert_eq!(
        count_of(&r, "lemmas-rtl-enum-port"),
        count_of(&r, "candidates-rtl-enum-port")
    );
    let t = std::fs::read_to_string(d.path().join("equiv/facts.tsv")).unwrap();
    assert!(t.contains("enum-port\tenum `fmt_e` of port `f_i`"), "{t}");
}

/// The state of `net_facts_cast` is loaded through a cast and can be 3: the enum clause is
/// false, the induction drops it and the run still proves the output (it does not need it).
#[test]
fn a_false_enum_fact_is_dropped() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(
        &clocked(d.path(), "net_facts_cast", common::NET_FACTS_CAST),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(count_of(&r, "candidates-rtl-enum"), 1);
    assert_eq!(count_of(&r, "lemmas-rtl-enum"), 0);
    let t = std::fs::read_to_string(d.path().join("equiv/facts.tsv")).unwrap();
    assert!(t.contains("\t1\t1\t0\tkept=0 alive=0 dropped=loop"), "{t}");
    // `drops.tsv` holds the dropped clause with a round and a cause, and one `kept` row per
    // lemma of the paired loop, in literals of `model.aig`.
    let table = std::fs::read_to_string(d.path().join("equiv/drops.tsv")).unwrap();
    let mut rows = table.lines();
    assert_eq!(
        rows.next(),
        Some(
            "loop\tround\tcause\titem\tid\twitness\tparent\tparents\troot\troots\texcuse\trelation\tnames"
        )
    );
    let rows: Vec<Vec<&str>> = rows.map(|l| l.split('\t').collect()).collect();
    let model = std::fs::read(d.path().join("equiv/cert/model.aig")).unwrap();
    let head = String::from_utf8_lossy(&model[..model.iter().position(|&b| b == b'\n').unwrap()])
        .into_owned();
    let nums: Vec<u64> = head
        .split(' ')
        .skip(1)
        .map(|x| x.parse().unwrap())
        .collect();
    let (inputs, latches) = (nums[1], nums[2]);
    let is_latch = |lit: &str| {
        let v = lit.parse::<u64>().unwrap() >> 1;
        v > inputs && v <= inputs + latches
    };
    let dropped_clause = rows.iter().any(|row| {
        ["base", "reset", "cti", "exhausted"].contains(&row[2])
            && row[3] == "cand"
            && row[11].starts_with("holds ")
            && is_latch(&row[11][6..])
            && row[10].split(',').count() >= 2
            // The names column gives the register bit of the literal, negated as the literal.
            && row[12].starts_with("!gold:")
    });
    assert!(dropped_clause, "{table}");
    // A name is a register bit of a side, never the anonymous `and<var>` of a gate; a pair
    // names both its bits.
    for row in &rows {
        if row[11] == "-" {
            continue;
        }
        let names: Vec<&str> = row[12].split(' ').collect();
        let want = if row[11].starts_with("eq ") || row[11].starts_with("inv ") {
            2
        } else {
            1
        };
        assert_eq!(names.len(), want, "{table}");
        for name in names {
            let bare = name.trim_start_matches('!');
            assert!(
                bare.starts_with("gold:") || bare.starts_with("impl:"),
                "{name} in {table}"
            );
        }
    }
    let pair = rows
        .iter()
        .find(|row| row[11].starts_with("eq ") && row[2] == "kept")
        .unwrap_or_else(|| panic!("a kept pair: {table}"));
    assert!(
        pair[12].starts_with("gold:") && pair[12].contains(" impl:"),
        "{table}"
    );
    let kept = rows.iter().filter(|row| row[2] == "kept").count() as u64;
    assert_eq!(kept, count_of(&r, "lemmas-paired"), "{table}");
}

/// The run of `net_facts_cast` (the enum clause is false and dropped) names the drop with its
/// provenance and lists it in `roots.tsv`; both tables are the same at one and four threads.
#[test]
fn the_drops_and_roots_of_a_run_are_the_same_at_any_thread_count() {
    let go = || {
        let d = tempfile::tempdir().unwrap();
        let rn = runner(d.path(), "accept");
        let r = run_netlist(
            &clocked(d.path(), "net_facts_cast", common::NET_FACTS_CAST),
            &rn,
            &meter(),
        );
        assert_eq!(r.verdict.status(), RunStatus::Equivalent);
        let read = |f: &str| std::fs::read_to_string(d.path().join(f)).unwrap();
        (
            read("equiv/drops.tsv"),
            read("equiv/roots.tsv"),
            count_of(&r, "roots"),
            count_of(&r, "roots-model-invalid"),
        )
    };
    let one = sc_kernel::run_at(1, go).unwrap_or_else(|e| panic!("{}", e.message));
    let four = sc_kernel::run_at(4, go).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(one, four);
    let (drops, roots, n_roots, invalid) = one;
    assert_eq!(invalid, 0, "{drops}");
    let mut lines = roots.lines();
    assert_eq!(
        lines.next(),
        Some("loop\tid\tcause\twitness\tclaim\tdescendants\tnames\tx1\tmade")
    );
    let rows: Vec<Vec<&str>> = lines.map(|l| l.split('\t').collect()).collect();
    assert_eq!(rows.len() as u64, n_roots, "{roots}");
    assert!(!rows.is_empty(), "{drops}");
    for r in &rows {
        assert_eq!(r.len(), 9, "{roots}");
        // Every root is a dropped item of `drops.tsv` with no parents.
        let hit = drops.lines().any(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            c.len() == 13 && c[0] == r[0] && c[4] == r[1] && c[5] == r[3] && c[7] == "0"
        });
        assert!(hit, "{roots}\n{drops}");
    }
}

/// The netlist of `net_bbloop`: `mem` reads its own output, `arr` is the instance array.
const BBLOOP: &str = "module net_bbloop (clk_i, d_i, q_o, r_o);
  input clk_i;
  input [7:0] d_i;
  output [3:0] q_o;
  output [7:0] r_o;
  MEM4 mem (.clk(clk_i), .d(q_o), .q(q_o));
  MEM4 \\arr[1]  (.clk(clk_i), .d(d_i[7:4]), .q(r_o[7:4]));
  MEM4 \\arr[0]  (.clk(clk_i), .d(d_i[3:0]), .q(r_o[3:0]));
endmodule
";

/// The run of `net_bbloop` with `lib` as the Liberty file of the memories.
fn bbloop_run(lib: &str) -> Report {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("mem.lib");
    std::fs::write(&path, lib).unwrap();
    let mut j = netlist_job(d.path(), "net_bbloop", BBLOOP);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.liberty.push(path);
    j.black_boxes = vec![BlackBoxEntry {
        module: "net_bbloop_ram".to_owned(),
        parameters: vec![("N".to_owned(), "32'd4".to_owned())],
        ignore: Vec::new(),
        cell: "MEM4".to_owned(),
    }];
    let rn = runner(d.path(), "accept");
    run_netlist(&j, &rn, &meter())
}

#[test]
fn a_loop_through_a_registered_memory_output_is_no_loop() {
    let r = bbloop_run(MEM_LIB);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    // The elements of the instance array are cells of their own on both sides.
    let bits: Vec<&str> = r.verdict.bits().iter().map(|b| b.bit.as_str()).collect();
    assert!(
        bits.iter().any(|b| b.starts_with("inst:arr[1].d")),
        "{bits:?}"
    );
}

#[test]
fn a_loop_through_a_memory_bit_without_an_edge_is_eqv0303() {
    // `q[0]` has no timing group: it may follow `d` in the same step.
    let lib = MEM_LIB.replace(
        "pin (q[3:0]) { timing () { related_pin : \"clk\"; timing_type : rising_edge; } } }",
        "pin (q[3:1]) { timing () { related_pin : \"clk\"; timing_type : rising_edge; } }\n      pin (q[0]) { } }",
    );
    assert_ne!(lib, MEM_LIB);
    let r = bbloop_run(&lib);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Refused,
        "{:?}",
        r.diagnostics
    );
    assert!(
        r.diagnostics.iter().any(|d| d.code().as_str() == "EQV0303"),
        "{:?}",
        r.diagnostics
    );
}

#[test]
fn one_type_name_in_two_files_keeps_the_width_of_each_file() {
    // Each memory in its own file, both buses of a type named `w`: 8 bits in one, 4 in the other.
    let one = |cell: &str, n: u32| {
        format!(
            "library ({cell}) {{
  type (w) {{ base_type : array; data_type : bit; bit_width : {n}; bit_from : {}; bit_to : 0; }}
  cell ({cell}) {{
    pin (clk) {{ direction : input; clock : true; }}
    pin (en) {{ direction : input; }}
    bus (d) {{ bus_type : w; direction : input; }}
    bus (q) {{ bus_type : w; direction : output;
      pin (q[{}:0]) {{ timing () {{ related_pin : \"clk\"; timing_type : rising_edge; }} }} }}
  }}
}}
",
            n - 1,
            n - 1
        )
    };
    let d = tempfile::tempdir().unwrap();
    let mut j = bbmem_job(d.path(), BBMEM);
    j.liberty.pop();
    for (cell, n) in [("MEM8", 8), ("MEM4", 4)] {
        let path = d.path().join(format!("{cell}.lib"));
        std::fs::write(&path, one(cell, n)).unwrap();
        j.liberty.push(path);
    }
    let rn = runner(d.path(), "accept");
    let r = run_netlist(&j, &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
}

/// Cells with two outputs as the mapper writes them: a full adder, a half adder whose carry is
/// open and a full adder whose sum is open.
const ADDERS: &str = "module net_adders (a, b, c, d, s, co, hs, co2);
  input a, b, c, d;
  output s, co, hs, co2;
  sky130_fd_sc_hd__fa_1 g0 (.A(a), .B(b), .CIN(c), .COUT(co), .SUM(s));
  sky130_fd_sc_hd__ha_1 g1 (.A(c), .B(d), .COUT(), .SUM(hs));
  sky130_fd_sc_hd__fa_1 g2 (.A(a), .B(b), .CIN(d), .COUT(co2), .SUM());
endmodule
";

#[test]
fn cells_with_two_outputs_and_an_open_output_are_equivalent() {
    assert_equivalent("net_adders", ADDERS, false);
}

#[test]
fn a_full_adder_with_its_outputs_exchanged_is_different() {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let text = ADDERS.replace(".COUT(co), .SUM(s)", ".COUT(s), .SUM(co)");
    let r = run_netlist(&netlist_job(d.path(), "net_adders", &text), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    let status = |port: &str| {
        r.verdict
            .bits()
            .iter()
            .find(|b| b.port == port)
            .unwrap()
            .status
    };
    assert_eq!(status("s"), BitStatus::Different);
    assert_eq!(status("co"), BitStatus::Different);
    assert_ne!(status("hs"), BitStatus::Different);
    assert_ne!(status("co2"), BitStatus::Different);
}
