//! The netlist run end to end: recorded gold ASTs (`net_*`), hand-written netlists of Sky130
//! cells (needs `SC_SKY130_HD`, set by `nix develop`) and a fake certifaiger.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common;

use std::path::Path;

use common::{netlist_job, no_runner, partial_runner, runner};
use sc_equiv::aig::read_trace;
use sc_equiv::codes::{EQV0005, EQV0007, EQV0008};
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{NetlistJob, Report, run_netlist, run_netlist_corrupting_traces};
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
    let r = run_netlist(&clocked(d.path(), "net_ff", FF), &rn, &meter());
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
    assert!(count("ands") > 0 && count("inputs") >= 2);
    assert!(
        count("candidates")
            <= count("candidates-names") + count("candidates-registers") + count("candidates-sim")
    );
    let phases: Vec<&str> = r.stats.times.iter().map(|(n, _)| n.as_str()).collect();
    for p in [
        "gold",
        "impl",
        "read",
        "miter",
        "candidates",
        "induct",
        "total",
    ] {
        assert!(phases.contains(&p), "{p}: {phases:?}");
    }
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
    let r = run_netlist(&j, &no_runner(), &meter());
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
    for t in ["bmc-search", "bmc-claims", "bmc", "cover-bmc-search"] {
        assert!(
            r.stats.times.iter().any(|(n, _)| n == t),
            "{t}: {:?}",
            r.stats.times
        );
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
    assert!(r.stats.times.iter().any(|(n, _)| n == "induct-paired"));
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
        "kind\tsource\tinstances\tproposed\tlemmas\n\
         enum\tenum `st_e` of `s_q` bits 0..2 in `net_facts` at net_facts.sv:6:9\t1\t1\t1\n"
    );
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
    assert!(t.ends_with("\t1\t1\t0\n"), "{t}");
    // `drops.tsv` holds the dropped clause with a round and a cause, and one `kept` row per
    // lemma of the paired loop, in literals of `model.aig`.
    let table = std::fs::read_to_string(d.path().join("equiv/drops.tsv")).unwrap();
    let mut rows = table.lines();
    assert_eq!(
        rows.next(),
        Some("loop\tround\tcause\titem\texcuse\trelation")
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
            && row[5].starts_with("holds ")
            && is_latch(&row[5][6..])
            && row[4].split(',').count() >= 2
    });
    assert!(dropped_clause, "{table}");
    let kept = rows.iter().filter(|row| row[2] == "kept").count() as u64;
    assert_eq!(kept, count_of(&r, "lemmas-paired"), "{table}");
}
