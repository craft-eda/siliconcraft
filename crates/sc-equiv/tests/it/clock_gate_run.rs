//! Sign-off of registers behind clock gates as a gate insertion makes them: recorded gold
//! `net_cg_*` against hand-written Sky130 netlists (needs `SC_SKY130_HD`, set by `nix develop`)
//! and a fake certifaiger. The gates read as enables of the registers behind them.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::Path;

use crate::common::{netlist_job, no_runner, runner};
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

fn assert_equivalent(gold: &str, text: &str) {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let r = run_netlist(&clocked(d.path(), gold, text), &rn, &meter());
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
    assert_equivalent("net_cg_mux", MUX);
}

#[test]
fn rtl_enable_against_a_gate_with_a_test_pin_tied_low_equivalent() {
    assert_equivalent("net_cg_mux", &test_pin_gate("lo"));
}

#[test]
fn a_test_pin_on_a_signal_is_different() {
    run_different("net_cg_mux", &test_pin_gate("d_i[0]"));
}

#[test]
fn a_chain_under_an_rtl_gate_equivalent() {
    let text = "module net_cg_chain (clk_i, rst_ni, gate_i, en_i, d_i, q_o);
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
    assert_equivalent("net_cg_chain", text);
}

#[test]
fn an_implied_register_keeps_its_own_enable_equivalent() {
    let text = "module net_cg_imply (clk_i, rst_ni, en_i, sel_i, d_i, e_i, a_o, b_o);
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
    assert_equivalent("net_cg_imply", text);
}

#[test]
fn a_gate_on_the_wrong_enable_is_different() {
    let text = MUX.replace(".GATE(en_i)", ".GATE(d_i[1])");
    let r = run_different("net_cg_mux", &text);
    assert!(
        r.verdict
            .bits()
            .iter()
            .any(|b| b.status == BitStatus::Different && b.port.starts_with("q_o")),
        "{:?}",
        r.verdict
            .bits()
            .iter()
            .map(|b| (&b.port, b.status))
            .collect::<Vec<_>>()
    );
}
