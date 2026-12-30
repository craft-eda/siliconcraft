// The clock gate `prim_generic_clock_gating` of OpenTitan.
// Built on asap7 cells instead of the generic model: the same module, parameters and ports,
// with the function of the generic model.
// `bench/corpus/rtl-bench-overlay.toml` (`[[replace]]`) reads this file in place of the upstream
// source for the kit asap7 and checks the hash of the upstream source it stands for.
//
// prim_generic_clock_gating  ICGx1  clk_o = clk_i & latch(en_i | test_en_i), the latch open while clk_i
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

  ICGx1_ASAP7_75t_R i_cell (.CLK(clk_i), .ENA(en_i), .SE(test_en_i), .GCLK(clk_o));

endmodule

// The library cells.

module ICGx1_ASAP7_75t_R (CLK, ENA, SE, GCLK);
input CLK ;
input ENA ;
input SE ;
output GCLK ;
endmodule
