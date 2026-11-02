// Model of the sky130_fd_sc_hd__dlclkp_1 clock gate for the sign-off equivalence check
// (`cargo xtask bench sec`). Written by hand from the Liberty description of the cell; it is not
// derived from a `.sclib` file or from the PDK Verilog.
//
// The cell in sky130_fd_sc_hd__tt_025C_1v80.lib (pins CLK, GATE, GCLK; no test pin):
//
//   clock_gating_integrated_cell : "latch_posedge";
//   pin GCLK: state_function : "(CLK*M0)";
//   statetable ("CLK GATE","M0") { table : "L L : - : L,L H : - : H,H - : - : N"; }
//   pin CLK: clock_gate_clock_pin : "true";   pin GATE: clock_gate_enable_pin : "true";
//
// Read as in the Liberty Reference Manual [@liberty-rm, p. 103 to 105] (integrated clock gate,
// `latch_posedge`: the enable is latched while the clock is low, the setup and hold arcs refer
// to the rising clock edge) and [@liberty-rm, p. 217] (`statetable`: with CLK low the internal
// node M0 takes the value of GATE, `L L : - : L` and `L H : - : H`; with CLK high M0 does not
// change, `H - : - : N`). The output is GCLK = CLK * M0.
//
// So the cell is a latch that is transparent while CLK is low and holds GATE, and an AND gate.
// The PDK functional model has the same structure (not, latch primitive, and). It uses a
// user-defined primitive that the Yosys Verilog reader rejects, which is why this model exists.
//
// Notes on the form:
//  - The latch is written with CLK itself, active low, as its enable, so that Yosys sees a latch
//    whose output feeds an AND with CLK. That is the clock gate pattern that `clk2fflogic`
//    rewrites through `peepopt -formalclk` [@yosys-docs]. The check of that rewrite is part of
//    `cargo xtask bench sec --model-check`.
//  - A CLK or GATE of x is outside the model. The simulation check against the PDK model
//    (`--model-check`) drives 0 and 1 only, and the latch starts at x.
module sky130_fd_sc_hd__dlclkp_1 (
    input  CLK,
    input  GATE,
    output GCLK
);
  reg m0;
  always @* if (!CLK) m0 = GATE;
  assign GCLK = CLK & m0;
endmodule
