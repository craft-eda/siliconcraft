// The clock gate `prim_generic_clock_gating` of OpenTitan.
// Built on sky130 cells instead of the generic model: the same module, parameters and ports,
// with the function of the generic model.
// `bench/corpus/rtl-bench-overlay.toml` (`[[replace]]`) reads this file in place of the upstream
// source for the kit sky130 and checks the hash of the upstream source it stands for.
//
// prim_generic_clock_gating  sdlclkp_1  clk_o = clk_i & latch(en_i | test_en_i), the latch open while clk_i
// is low. The test enable is active high, as in the generic model. `NoFpgaGate` and
// `FpgaBufGlobal` have no function in the generic model either.
//
// The cell is declared at the end of this file as a module without a body: the flow binds it to
// the library cell of the same name as a black box (`cells` of the `[[replace]]` row), and the
// ports are the pins of the cell (without the supply pins).

module prim_generic_clock_gating #(
  parameter bit NoFpgaGate = 1'b0, // this parameter has no function in generic
  parameter bit FpgaBufGlobal = 1'b1 // this parameter has no function in generic
) (
  input        clk_i,
  input        en_i,
  input        test_en_i,
  output logic clk_o
);

  sky130_fd_sc_hd__sdlclkp_1 i_cell (.CLK(clk_i), .GATE(en_i), .SCE(test_en_i), .GCLK(clk_o));

endmodule

// The library cells.

module sky130_fd_sc_hd__sdlclkp_1 (CLK, GATE, SCE, GCLK);
input CLK ;
input GATE ;
input SCE ;
output GCLK ;
endmodule
