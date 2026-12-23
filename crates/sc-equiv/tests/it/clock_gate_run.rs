//! Sign-off of registers behind clock gates as a gate insertion makes them: recorded gold
//! `net_cg_*` against hand-written Sky130 netlists (needs `SC_SKY130_HD`, set by `nix develop`)
//! and a fake certifaiger. The gates read as enables of the registers behind them.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::Path;

use crate::common::{cones_agree, netlist_job, no_runner, runner};
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{NetlistJob, Report, run_netlist};
use sc_equiv::testing::CountingMeter;
use sc_equiv::verdict::{BitStatus, CoverStatus, RunStatus};

fn meter() -> CountingMeter {
    CountingMeter::new(u64::MAX)
}

fn clocked(d: &Path, gold: &str, text: &str) -> NetlistJob {
    let mut j = netlist_job(d, gold, text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j
}

/// The run is equivalent with `outputs` compared bits, every bit proved and covered, no warning
/// or error, the certificate asked for once and its files written.
fn assert_equivalent(gold: &str, text: &str, outputs: u64) {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(&clocked(d.path(), gold, text), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().outputs, outputs);
    assert!(
        r.diagnostics
            .iter()
            .all(|d| d.severity() == sc_api::diag::Severity::Note),
        "{:?}",
        r.diagnostics
    );
    for b in r.verdict.bits() {
        assert_eq!(
            (b.status, b.cover),
            (BitStatus::Proved, CoverStatus::Covered),
            "{}",
            b.port
        );
    }
    assert_eq!(rn.calls().len(), 1, "the certificate was asked for once");
    cones_agree(&clocked(d.path(), gold, text), RunStatus::Equivalent);
    let eq = d.path().join("equiv");
    for f in [
        "verdict.json",
        "cert/model.aig",
        "cert/witness.aig",
        "cover/cover.aig",
    ] {
        assert!(eq.join(f).exists(), "{f}");
    }
}

/// The run is different and a bit of a port that starts with `port` is `Different`.
fn assert_different_on(gold: &str, text: &str, port: &str) {
    let r = run_different(gold, text);
    assert!(
        r.verdict
            .bits()
            .iter()
            .any(|b| b.status == BitStatus::Different && b.port.starts_with(port)),
        "{:?}",
        r.verdict
            .bits()
            .iter()
            .map(|b| (&b.port, b.status))
            .collect::<Vec<_>>()
    );
}

fn run_different(gold: &str, text: &str) -> Report {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&clocked(d.path(), gold, text), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().internal_errors, 0);
    cones_agree(&clocked(d.path(), gold, text), RunStatus::Different);
    r
}

const MUX: &str = "module net_cg_mux (clk_i, rst_ni, en_i, d_i, q_o);
  input clk_i, rst_ni, en_i;
  input [1:0] d_i;
  output [1:0] q_o;
  wire gclk;
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk_i), .GATE(en_i), .GCLK(gclk));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg_0 (.CLK(gclk), .D(d_i[0]), .RESET_B(rst_ni), .Q(q_o[0]));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg_1 (.CLK(gclk), .D(d_i[1]), .RESET_B(rst_ni), .Q(q_o[1]));
endmodule
";

/// The gate of a test pin: `sce` is the signal on `SCE`.
fn test_pin_gate(sce: &str) -> String {
    let lo = if sce == "lo" {
        "  wire lo;\n  sky130_fd_sc_hd__conb_1 t0 (.LO(lo));\n"
    } else {
        ""
    };
    MUX.replace(
        "  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk_i), .GATE(en_i), .GCLK(gclk));\n",
        &format!(
            "{lo}  sky130_fd_sc_hd__sdlclkp_1 g0 (.CLK(clk_i), .GATE(en_i), .SCE({sce}), .GCLK(gclk));\n"
        ),
    )
}

#[test]
fn rtl_enable_against_a_netlist_gate_equivalent() {
    assert_equivalent("net_cg_mux", MUX, 2);
}

#[test]
fn rtl_enable_against_a_gate_with_a_test_pin_tied_low_equivalent() {
    assert_equivalent("net_cg_mux", &test_pin_gate("lo"), 2);
}

#[test]
fn a_test_pin_on_a_signal_is_different() {
    assert_different_on("net_cg_mux", &test_pin_gate("d_i[0]"), "q_o");
}

const CHAIN: &str = "module net_cg_chain (clk_i, rst_ni, gate_i, en_i, d_i, q_o);
  input clk_i, rst_ni, gate_i, en_i;
  input [1:0] d_i;
  output [1:0] q_o;
  wire g1clk, g2clk;
  sky130_fd_sc_hd__dlclkp_1 g1 (.CLK(clk_i), .GATE(gate_i), .GCLK(g1clk));
  sky130_fd_sc_hd__dlclkp_1 g2 (.CLK(g1clk), .GATE(en_i), .GCLK(g2clk));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg_0 (.CLK(g2clk), .D(d_i[0]), .RESET_B(rst_ni), .Q(q_o[0]));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg_1 (.CLK(g2clk), .D(d_i[1]), .RESET_B(rst_ni), .Q(q_o[1]));
endmodule
";

#[test]
fn a_chain_under_an_rtl_gate_equivalent() {
    assert_equivalent("net_cg_chain", CHAIN, 2);
}

#[test]
fn a_chain_with_the_inner_gate_on_the_wrong_enable_is_different() {
    let text = CHAIN.replace(".GATE(en_i)", ".GATE(d_i[1])");
    assert_different_on("net_cg_chain", &text, "q_o");
}

#[test]
fn a_chain_with_the_outer_gate_on_the_wrong_enable_is_different() {
    let text = CHAIN.replace(".GATE(gate_i)", ".GATE(d_i[1])");
    assert_different_on("net_cg_chain", &text, "q_o");
}

/// The register `b_o` keeps its whole enable `en_i & sel_i` in its hold mux.
const IMPLY: &str = "module net_cg_imply (clk_i, rst_ni, en_i, sel_i, d_i, e_i, a_o, b_o);
  input clk_i, rst_ni, en_i, sel_i, e_i;
  input [1:0] d_i;
  output [1:0] a_o;
  output b_o;
  wire gclk, s, nb;
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk_i), .GATE(en_i), .GCLK(gclk));
  sky130_fd_sc_hd__and2_1 s0 (.A(en_i), .B(sel_i), .X(s));
  sky130_fd_sc_hd__mux2_1 m0 (.A0(b_o), .A1(e_i), .S(s), .X(nb));
  sky130_fd_sc_hd__dfrtp_1 a_o_reg_0 (.CLK(gclk), .D(d_i[0]), .RESET_B(rst_ni), .Q(a_o[0]));
  sky130_fd_sc_hd__dfrtp_1 a_o_reg_1 (.CLK(gclk), .D(d_i[1]), .RESET_B(rst_ni), .Q(a_o[1]));
  sky130_fd_sc_hd__dfrtp_1 b_o_reg (.CLK(gclk), .D(nb), .RESET_B(rst_ni), .Q(b_o));
endmodule
";

/// `b_o` holds on `sel_i` alone: it is right only because the gate supplies `en_i`.
fn imply_gate_supplies_en() -> String {
    IMPLY
        .replace(
            "  sky130_fd_sc_hd__and2_1 s0 (.A(en_i), .B(sel_i), .X(s));\n",
            "",
        )
        .replace(".S(s)", ".S(sel_i)")
}

#[test]
fn an_implied_register_keeps_its_own_enable_equivalent() {
    assert_equivalent("net_cg_imply", IMPLY, 3);
}

#[test]
fn an_implied_register_that_relies_on_the_gate_equivalent() {
    assert_equivalent("net_cg_imply", &imply_gate_supplies_en(), 3);
}

#[test]
fn an_implied_register_taken_off_the_gate_is_different() {
    let text = imply_gate_supplies_en().replace("b_o_reg (.CLK(gclk)", "b_o_reg (.CLK(clk_i)");
    assert_different_on("net_cg_imply", &text, "b_o");
}

#[test]
fn a_gate_on_the_wrong_enable_is_different() {
    let text = MUX.replace(".GATE(en_i)", ".GATE(d_i[1])");
    assert_different_on("net_cg_mux", &text, "q_o");
}

/// The sync reset wins over the enable: the gate opens on `en_i | srst_i` and the reset is in
/// the data of the flops (Sky130 has no sync reset flop).
const SRST: &str = "module net_cg_srst (clk_i, rst_ni, srst_i, en_i, d_i, q_o);
  input clk_i, rst_ni, srst_i, en_i;
  input [1:0] d_i;
  output [1:0] q_o;
  wire gclk, ge, d0, d1;
  sky130_fd_sc_hd__or2_1 o0 (.A(en_i), .B(srst_i), .X(ge));
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk_i), .GATE(ge), .GCLK(gclk));
  sky130_fd_sc_hd__and2b_1 a0 (.A_N(srst_i), .B(d_i[0]), .X(d0));
  sky130_fd_sc_hd__and2b_1 a1 (.A_N(srst_i), .B(d_i[1]), .X(d1));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg_0 (.CLK(gclk), .D(d0), .RESET_B(rst_ni), .Q(q_o[0]));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg_1 (.CLK(gclk), .D(d1), .RESET_B(rst_ni), .Q(q_o[1]));
endmodule
";

#[test]
fn a_sync_reset_that_wins_over_the_enable_equivalent() {
    assert_equivalent("net_cg_srst", SRST, 2);
}

#[test]
fn a_gate_that_forgets_the_sync_reset_is_different() {
    let text = SRST.replace(".GATE(ge)", ".GATE(en_i)");
    assert_different_on("net_cg_srst", &text, "q_o");
}

/// Two gates on one clock, the second register with the reset value 1.
const TWO: &str = "module net_cg_two (clk_i, rst_ni, en_i, ep_i, d_i, e_i, q_o, p_o);
  input clk_i, rst_ni, en_i, ep_i, d_i, e_i;
  output q_o, p_o;
  wire gq, gp;
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk_i), .GATE(en_i), .GCLK(gq));
  sky130_fd_sc_hd__dlclkp_1 g1 (.CLK(clk_i), .GATE(ep_i), .GCLK(gp));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg (.CLK(gq), .D(d_i), .RESET_B(rst_ni), .Q(q_o));
  sky130_fd_sc_hd__dfstp_1 p_o_reg (.CLK(gp), .D(e_i), .SET_B(rst_ni), .Q(p_o));
endmodule
";

#[test]
fn two_gates_on_one_clock_equivalent() {
    assert_equivalent("net_cg_two", TWO, 2);
}

#[test]
fn two_gates_with_their_clocks_swapped_are_different() {
    let text = TWO
        .replace("q_o_reg (.CLK(gq)", "q_o_reg (.CLK(gp)")
        .replace("p_o_reg (.CLK(gp)", "p_o_reg (.CLK(gq)");
    let r = run_different("net_cg_two", &text);
    for port in ["q_o", "p_o"] {
        assert!(
            r.verdict
                .bits()
                .iter()
                .any(|b| b.status == BitStatus::Different && b.port.starts_with(port)),
            "{port}"
        );
    }
}
