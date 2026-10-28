// The clock gate of Ibex for the gate-level reference synthesis (`bench/reference/synth.toml`,
// design `ibex-small`): the sky130 hd integrated clock gate cell. The frontend corpus uses a
// behavioural latch stand-in instead (`bench/frontend/ibex/prim_clock_gating.sv`). The ports and
// parameters are those of `prim_clock_gating` of the lowRISC primitive library; the cell is a
// blackbox that `read_liberty -lib` declares.
module prim_clock_gating #(
  parameter bit NoFpgaGate = 1'b0,
  parameter bit FpgaBufGlobal = 1'b1
) (
  input  clk_i,
  input  en_i,
  input  test_en_i,
  output clk_o
);

  sky130_fd_sc_hd__dlclkp_1 u_clock_gate (
    .CLK  ( clk_i             ),
    .GATE ( en_i | test_en_i  ),
    .GCLK ( clk_o             )
  );

endmodule
