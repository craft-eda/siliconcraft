//! Library cells that the RTL instantiates, end to end: the cell is the function of the Liberty
//! library in gold, in the Word IR and in a netlist, and a cell without a model stays a black box
//! that is paired by name (`craft_model::cells::CellLib::model`). The Liberty files are those of
//! sky130 (`SC_SKY130_HD`, `SC_SKY130_IO`, which `nix develop` sets).
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::{Path, PathBuf};

use crate::common::{checker, job as word_job, netlist_job, sky130_lib};
use fc_equiv::model::ir::{Edge, Level};
use fc_equiv::model::seq::ClockSpec;
use fc_equiv::run::{BlackBoxEntry, FrontendJob, NetlistJob, Report, run_frontend, run_netlist};
use fc_equiv::testing::FakeMeter;
use fc_equiv::verdict::{BitStatus, RunStatus};

fn entry(module: &str, cell: &str) -> BlackBoxEntry {
    BlackBoxEntry {
        module: module.to_owned(),
        parameters: vec![],
        ignore: vec![],
        cell: cell.to_owned(),
    }
}

fn entries() -> Vec<BlackBoxEntry> {
    vec![
        entry("sky130_fd_sc_hd__sdlclkp_1", "sky130_fd_sc_hd__sdlclkp_1"),
        entry("cells_fn_inv", "sky130_fd_sc_hd__inv_1"),
    ]
}

fn clock() -> ClockSpec {
    ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    }
}

fn net_job(d: &Path, gold: &str, text: &str) -> NetlistJob {
    let mut j = netlist_job(d, gold, text);
    j.black_boxes = entries();
    if text.contains("rst_ni") {
        j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    }
    if text.contains("clk_i") {
        j.clock = clock();
    }
    j
}

fn net(gold: &str, text: &str) -> Report {
    let d = tempfile::tempdir().unwrap();
    run_netlist(
        &net_job(d.path(), gold, text),
        &checker(),
        &FakeMeter::open(),
    )
}

/// The errors of a run, for the message of a failed assertion.
fn errors(r: &Report) -> Vec<String> {
    { r.diagnostics.iter() }
        .filter(|d| d.severity() == craft_api::diag::Severity::Error)
        .map(|d| format!("{}: {}", d.code().as_str(), d.message))
        .collect()
}

fn different(r: &Report) -> Vec<&str> {
    assert_eq!(r.verdict.status(), RunStatus::Different, "{:?}", errors(r));
    { r.verdict.bits().iter() }
        .filter(|b| b.status == BitStatus::Different)
        .map(|b| b.bit.as_str())
        .collect()
}

fn assert_equivalent(r: &Report) {
    assert_eq!(r.verdict.status(), RunStatus::Equivalent, "{:?}", errors(r));
}

/// The messages of `code` in a refused run.
fn refused(r: &Report, code: &str) -> Vec<String> {
    assert_eq!(r.verdict.status(), RunStatus::Refused, "{:?}", errors(r));
    let found: Vec<String> = { r.diagnostics.iter() }
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.clone())
        .collect();
    assert!(!found.is_empty(), "{code} in {:?}", errors(r));
    found
}

// ---- clock cells ----

/// The netlist of `cells_clock` with the cells `more` in front of the flip-flop on the net `ck`.
fn clock_netlist(more: &str) -> String {
    format!(
        "module cells_clock (clk_i, rst_ni, en_i, test_i, d_i, q_o);
  input clk_i, rst_ni, en_i, test_i, d_i;
  output q_o;
  wire ck, g, gn, gb;
{more}
  sky130_fd_sc_hd__dfrtp_1 q_o_reg (.CLK(ck), .D(d_i), .RESET_B(rst_ni), .Q(q_o));
endmodule
"
    )
}

const ICG: &str =
    "  sky130_fd_sc_hd__sdlclkp_1 u_icg (.CLK(clk_i), .GATE(en_i), .SCE(test_i), .GCLK(ck));";

fn clock_run(more: &str, test: u8) -> Report {
    let d = tempfile::tempdir().unwrap();
    let mut j = net_job(d.path(), "cells_clock", &clock_netlist(more));
    j.constants = vec![("test_i".to_owned(), test == 1)];
    run_netlist(&j, &checker(), &FakeMeter::open())
}

#[test]
fn clock_cells_of_the_rtl_are_followed_to_the_register() {
    // The cells as they are, and a netlist that lost the inverters and the multiplexer and has another
    // gate cell: the function of the cells is known, so both are proved.
    let same = ICG.replace("GCLK(ck)", "GCLK(g)")
        + "
  sky130_fd_sc_hd__clkinv_1 u_inv0 (.A(g), .Y(gn));
  sky130_fd_sc_hd__clkinv_1 u_inv1 (.A(gn), .Y(gb));
  sky130_fd_sc_hd__mux2_1 u_mux (.A0(gb), .A1(clk_i), .S(test_i), .X(ck));";
    assert_equivalent(&clock_run(&same, 0));
    assert_equivalent(&clock_run(ICG, 0));
    assert_equivalent(&clock_run(
        "  sky130_fd_sc_hd__dlclkp_2 other (.CLK(clk_i), .GATE(en_i), .GCLK(ck));",
        0,
    ));
    // With the test clock selected the register has the clock itself.
    let direct = "  assign ck = clk_i;";
    assert_equivalent(&clock_run(direct, 1));
    assert_eq!(different(&clock_run(direct, 0)), ["q_o"]);
}

#[test]
fn a_buffer_cell_carries_a_clock_an_enable_and_a_constant() {
    // On the clock, between the latch of a gate and its `and`, and in front of a known select.
    let buffer =
        ICG.replace("GCLK(ck)", "GCLK(g)") + "\n  sky130_fd_sc_hd__clkbuf_1 b (.A(g), .X(ck));";
    assert_equivalent(&clock_run(&buffer, 0));
    let latch = "  sky130_fd_sc_hd__dlxtn_1 l (.GATE_N(clk_i), .D(en_i), .Q(g));
  sky130_fd_sc_hd__buf_1 b (.A(g), .X(gb));
  sky130_fd_sc_hd__and2_1 a (.A(clk_i), .B(gb), .X(ck));";
    assert_equivalent(&clock_run(latch, 0));
    let select = ICG.replace("GCLK(ck)", "GCLK(g)")
        + "
  sky130_fd_sc_hd__conb_1 t (.LO(gn), .HI());
  sky130_fd_sc_hd__buf_1 b (.A(gn), .X(gb));
  sky130_fd_sc_hd__mux2_1 m (.A0(g), .A1(clk_i), .S(gb), .X(ck));";
    assert_equivalent(&clock_run(&select, 0));
}

#[test]
fn a_wrong_enable_of_a_clock_gate_of_the_rtl_is_found() {
    for (from, to) in [("GATE(en_i)", "GATE(1'b1)"), ("GATE(en_i)", "GATE(d_i)")] {
        let r = clock_run(&ICG.replace(from, to), 0);
        assert_eq!(different(&r), ["q_o"], "{to}");
    }
    // The gate is one: a gate on the inverted clock is another clock.
    let r = clock_run(
        &ICG.replace("CLK(clk_i)", "CLK(gn)").replace(
            "  sky",
            "  sky130_fd_sc_hd__inv_1 i (.A(clk_i), .Y(gn));\n  sky",
        ),
        0,
    );
    assert_ne!(r.verdict.status(), RunStatus::Equivalent);
}

#[test]
fn an_open_test_pin_of_a_clock_gate_is_not_0() {
    // The pin floats, so the gate can open without its enable: no value is assumed for it.
    for open in ["", ", .SCE()"] {
        let r = clock_run(&ICG.replace(", .SCE(test_i)", open), 0);
        let why = refused(&r, "EQV0311");
        assert!(
            why[0].contains("the test enable may be z"),
            "{open:?}: {why:?}"
        );
    }
}

// ---- cells with a function ----

/// The netlist of `cells_fn` with the cells that synthesis can choose for it.
const FN: &str = "module cells_fn (clk_i, rst_ni, a_i, b_i, s_i, y_o, q_o, o_o, n_o);
  input clk_i, rst_ni, a_i, b_i, s_i;
  output y_o, q_o, o_o, n_o;
  sky130_fd_sc_hd__mux2_4 m (.A0(a_i), .A1(b_i), .S(s_i), .X(y_o));
  sky130_fd_sc_hd__dfrtp_2 u_ff (.CLK(clk_i), .D(y_o), .RESET_B(rst_ni), .Q(q_o));
  sky130_fd_sc_hd__and2_1 o (.A(a_i), .B(b_i), .X(o_o));
  sky130_fd_sc_hd__clkinv_1 n (.A(a_i), .Y(n_o));
endmodule
";

#[test]
fn a_resized_or_renamed_cell_of_the_rtl_is_proved_by_its_function() {
    // The open input of the and gate reads x: gold defines `o_o` only where `a_i` is 0, so
    // the netlist may have any value where it is 1, and a 1 where it is 0 is found.
    assert_equivalent(&net("cells_fn", FN));
    let or = FN.replace("and2_1 o", "or2_1 o");
    assert_eq!(different(&net("cells_fn", &or)), ["o_o"]);
}

#[test]
fn a_swapped_pin_of_a_cell_of_the_rtl_is_found() {
    let swapped = FN.replace(".A0(a_i), .A1(b_i)", ".A0(b_i), .A1(a_i)");
    assert_eq!(different(&net("cells_fn", &swapped)), ["y_o", "q_o"]);
    let reset = FN.replace("dfrtp_2", "dfstp_2").replace("RESET_B", "SET_B");
    assert_eq!(different(&net("cells_fn", &reset)), ["q_o"]);
}

#[test]
fn the_library_and_not_the_body_says_what_a_named_module_is() {
    // `cells_fn_inv` has the body of a buffer and is bound to an inverter.
    let body = FN.replace(
        "clkinv_1 n (.A(a_i), .Y(n_o))",
        "buf_1 n (.A(a_i), .X(n_o))",
    );
    assert_eq!(different(&net("cells_fn", &body)), ["n_o"]);
    let run = |text: &str| {
        let d = tempfile::tempdir().unwrap();
        let mut j = net_job(d.path(), "cells_fn", text);
        j.black_boxes.clear();
        run_netlist(&j, &checker(), &FakeMeter::open())
    };
    assert_equivalent(&run(&body));
    assert_eq!(different(&run(FN)), ["n_o"]);
}

/// The Word IR of `cells_fn`: the instances of the RTL.
const FN_WORD: &str = r#"sc.word 1
library "sky130_fd_sc_hd__mux2_1" {
  %0 = input "A0" : i1
  %1 = input "A1" : i1
  %2 = input "S" : i1
  %3 = output "X" %0, %1, %2 : i1
}
library "sky130_fd_sc_hd__dfrtp_1" {
  %0 = input "CLK" : i1
  %1 = input "D" : i1
  %2 = input "RESET_B" : i1
  %3 = output "Q" : i1
}
library "sky130_fd_sc_hd__inv_1" {
  %0 = input "A" : i1
  %1 = output "Y" %0 : i1
}
module "cells_fn" {
  %0 = input "clk_i" : i1
  %1 = input "rst_ni" : i1
  %2 = input "a_i" : i1
  %3 = input "b_i" : i1
  %4 = input "s_i" : i1
  %5 = inst "sky130_fd_sc_hd__mux2_1" "u_mux" (%2, %3, %4) : i1
  %6 = inst "sky130_fd_sc_hd__dfrtp_1" "u_ff" (%0, %5, %1) : i1
  %7 = inst "sky130_fd_sc_hd__inv_1" "u_inv" (%2) : i1
  output "y_o" %5
  output "q_o" %6
  output "o_o" %2
  output "n_o" %7
}
"#;

fn word(text: &str) -> Report {
    let d = tempfile::tempdir().unwrap();
    let mut j: FrontendJob = word_job(d.path(), "cells_fn", text);
    j.liberty = vec![sky130_lib()];
    j.black_boxes = entries();
    j.clock = clock();
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    run_frontend(&j, &checker(), &FakeMeter::open())
}

#[test]
fn the_word_ir_reads_the_cells_as_gold_does() {
    assert_equivalent(&word(FN_WORD));
    // Logic in place of the multiplexer is the same function.
    let mux = FN_WORD.replace(
        "inst \"sky130_fd_sc_hd__mux2_1\" \"u_mux\" (%2, %3, %4)",
        "mux %4, %3, %2",
    );
    assert_equivalent(&word(&mux));
    let swapped = FN_WORD.replace("(%2, %3, %4)", "(%3, %2, %4)");
    assert_eq!(different(&word(&swapped)), ["y_o", "q_o"]);
}

// ---- black boxes ----

fn io_lib() -> PathBuf {
    let dir = std::env::var("SC_SKY130_IO").expect("SC_SKY130_IO (run inside nix develop)");
    Path::new(&dir).join("sky130_ef_io__gpiov2_pad_wrapped_tt_tt_025C_1v80_3v30.lib")
}

const PAD: &str = "module cells_pad (out_i, oe_ni, dm_i, in_o, pad_io);
  input out_i, oe_ni;
  input [2:0] dm_i;
  output in_o;
  inout pad_io;
  sky130_ef_io__gpiov2_pad_wrapped u_pad (.PAD(pad_io), .IN(in_o), .OUT(out_i), .OE_N(oe_ni), .DM(dm_i));
endmodule
";

fn pad(text: &str) -> Report {
    let d = tempfile::tempdir().unwrap();
    let mut j = net_job(d.path(), "cells_pad", text);
    j.liberty.push(io_lib());
    run_netlist(&j, &checker(), &FakeMeter::open())
}

#[test]
fn a_pad_with_a_function_on_an_inout_pin_stays_a_black_box() {
    let r = pad(PAD);
    assert_equivalent(&r);
    let bits: Vec<&str> = r.verdict.bits().iter().map(|b| b.bit.as_str()).collect();
    for want in [
        "in_o",
        "inst:u_pad.OUT",
        "inst:u_pad.OE_N",
        "inst:u_pad.DM[2]",
    ] {
        assert!(bits.contains(&want), "{want} in {bits:?}");
    }
    let swapped = PAD.replace(".OUT(out_i), .OE_N(oe_ni)", ".OUT(oe_ni), .OE_N(out_i)");
    assert_eq!(
        different(&pad(&swapped)),
        ["inst:u_pad.OUT", "inst:u_pad.OE_N"]
    );
    // Without its partner the pad is an error, with the reason why it has no function here.
    let r = pad(&PAD.replace("u_pad", "other"));
    assert_ne!(r.verdict.status(), RunStatus::Equivalent);
    let found = errors(&r);
    let of = |code: &str| found.iter().filter(|e| e.starts_with(code)).count();
    assert_eq!((of("EQV0325"), of("EQV0336")), (2, 1), "{found:?}");
    let why = found.iter().find(|e| e.starts_with("EQV0336")).unwrap();
    assert!(why.contains("`sky130_ef_io__gpiov2_pad_wrapped`"), "{why}");
}

const ODD_LIB: &str = r#"library (odd) {
  cell (FFN) {
    pin (CLK) { direction : input; clock : true; }
    pin (D) { direction : input; }
    pin (RB) { direction : input; }
    pin (SB) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; clear : "!RB"; preset : "!SB";
                   clear_preset_var1 : N; clear_preset_var2 : N; }
  }
}
"#;

const ODD: &str = "module cells_odd (clk_i, d_i, r_i, s_i, q_o);
  input clk_i, d_i, r_i, s_i;
  output q_o;
  wire n;
  FFN u_ff (.CLK(clk_i), .D(d_i), .RB(r_i), .SB(s_i), .Q(q_o));
endmodule
";

fn odd(text: &str) -> Report {
    let d = tempfile::tempdir().unwrap();
    let lib = d.path().join("odd.lib");
    std::fs::write(&lib, ODD_LIB).unwrap();
    let mut j = net_job(d.path(), "cells_odd", text);
    j.liberty.push(lib);
    run_netlist(&j, &checker(), &FakeMeter::open())
}

#[test]
fn a_flip_flop_that_the_model_cannot_hold_is_paired_with_its_clock() {
    assert_equivalent(&odd(ODD));
    let swapped = ODD.replace(".RB(r_i), .SB(s_i)", ".RB(s_i), .SB(r_i)");
    assert_eq!(different(&odd(&swapped)), ["inst:u_ff.RB", "inst:u_ff.SB"]);
    // The clock pin has to have the edges of gold.
    let inverted = ODD.replace(".CLK(clk_i)", ".CLK(n)").replace(
        "  FFN",
        "  sky130_fd_sc_hd__inv_1 i (.A(clk_i), .Y(n));\n  FFN",
    );
    refused(&odd(&inverted), "EQV0366");
    // Another flip-flop in its place has no partner, and the reason names the cell.
    let other = ODD.replace(
        "FFN u_ff (.CLK(clk_i), .D(d_i), .RB(r_i), .SB(s_i), .Q(q_o))",
        "sky130_fd_sc_hd__dfrtp_1 u_ff (.CLK(clk_i), .D(d_i), .RESET_B(r_i), .Q(q_o))",
    );
    let r = odd(&other);
    assert!(refused(&r, "EQV0325")[0].contains("`u_ff` is in gold"));
    assert!(refused(&r, "EQV0338")[0].contains("`FFN`"));
}

#[test]
fn a_cell_with_a_function_on_a_pad_wire_is_refused() {
    let text = "module cells_wire (y_o, pad_io); output y_o; inout pad_io;
  sky130_fd_sc_hd__buf_1 u_buf (.A(pad_io), .X(y_o)); endmodule";
    let r = net("cells_wire", text);
    let why = refused(&r, "EQV0372");
    assert!(
        why[0].contains("`u_buf` of the library cell `sky130_fd_sc_hd__buf_1`"),
        "{why:?}"
    );
}

#[test]
fn a_library_module_of_the_word_ir_with_other_pins_than_the_cell_is_refused() {
    // A pin that the cell does not have, and an output pin that the cell has as an input.
    let text = FN_WORD.replace("output \"Y\" %0", "output \"Z\" %0");
    let why = refused(&word(&text), "EQV0371");
    assert!(why[0].contains("no output pin `Z`"), "{why:?}");
    let text = FN_WORD.replace(
        "%0 = input \"A\" : i1\n  %1 = output \"Y\"",
        "%0 = input \"Y\" : i1\n  %1 = output \"A\"",
    );
    let why = refused(&word(&text), "EQV0371");
    assert!(why[0].contains("no input pin `Y`"), "{why:?}");
}
