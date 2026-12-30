// The clock buffer `prim_generic_clock_buf` of OpenTitan.
// Built on sky130 cells instead of the generic model: the same module, parameters and ports,
// with the function of the generic model.
// `bench/corpus/rtl-bench-overlay.toml` (`[[replace]]`) reads this file in place of the upstream
// source for the kit sky130 and checks the hash of the upstream source it stands for.
//
// prim_generic_clock_buf  clkbuf_2  clk_o = clk_i. `NoFpgaBuf` and `RegionSel` have no function
// in the generic model either.
//
// The cell is declared at the end of this file as a module without a body: the flow binds it to
// the library cell of the same name as a black box (`cells` of the `[[replace]]` row), and the
// ports are the pins of the cell (without the supply pins).

module prim_generic_clock_buf #(
  parameter bit NoFpgaBuf = 1'b0, // serves no function in generic
  parameter bit RegionSel = 1'b0  // serves no function in generic
) (
  input clk_i,
  output logic clk_o
);

  sky130_fd_sc_hd__clkbuf_2 i_cell (.A(clk_i), .X(clk_o));

endmodule // prim_generic_clock_buf

// The library cells.

module sky130_fd_sc_hd__clkbuf_2 (A, X);
input A ;
output X ;
endmodule
