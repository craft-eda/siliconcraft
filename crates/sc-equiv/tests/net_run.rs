//! The netlist run end to end: recorded gold ASTs (`net_*`), hand-written netlists of Sky130
//! cells (needs `SC_SKY130_HD`, set by `nix develop`) and a fake certifaiger. The last test is
//! the smoke run on ibex-small, which needs the files named by `SC_IBEX_AST` and
//! `SC_IBEX_NETLIST` and is skipped without them.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

mod common;

use std::path::Path;

use common::{netlist_job, no_runner, runner};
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

/// The smoke run on ibex-small: reports, proves nothing. Needs `SC_IBEX_AST` (the slang AST
/// JSON of `ibex_top`) and `SC_IBEX_NETLIST`; `SC_IBEX_SECS` is the time budget (default 600).
#[test]
fn ibex_small_smoke() {
    let (Ok(ast), Ok(netlist)) = (
        std::env::var("SC_IBEX_AST"),
        std::env::var("SC_IBEX_NETLIST"),
    ) else {
        eprintln!("ibex_small_smoke: SC_IBEX_AST and SC_IBEX_NETLIST are not set, skipped");
        return;
    };
    let secs: u64 = std::env::var("SC_IBEX_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "net_comb", "");
    j.ast_json = std::fs::read(ast).unwrap();
    j.netlist = netlist.into();
    j.top = "ibex_top".to_owned();
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j.budget.time = std::time::Duration::from_secs(secs);
    j.budget.memory_bytes = 64 << 30;
    j.bmc_depth = 8;
    let r = run_netlist(&j, &no_runner(), &meter());
    let c = r.verdict.counts();
    eprintln!(
        "ibex-small: status {} outputs {} proved {} different {} vacuous {} undecided {} internal {}",
        r.verdict.status().as_str(),
        c.outputs,
        c.proved,
        c.different,
        c.vacuous,
        c.undecided,
        c.internal_errors
    );
    eprintln!(
        "times {:?} rss {:?} sat {}",
        r.stats.times, r.stats.peak_rss_bytes, r.stats.sat_calls
    );
    for dg in r
        .diagnostics
        .iter()
        .filter(|d| !d.code().as_str().starts_with("LIB"))
        .take(20)
    {
        eprintln!("{}: {}", dg.code().as_str(), dg.message);
    }
    eprintln!("counts {:?}", r.stats.counts);
    eprintln!("load {}", r.stats.load_average);
    let _ = EQV0007;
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
