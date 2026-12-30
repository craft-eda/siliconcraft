// The clock multiplexer `caliptra_prim_generic_clock_mux2` of Caliptra.
// Built on sky130 cells instead of the generic model: the same module, parameters and ports,
// with the function of the generic model.
// `bench/corpus/rtl-bench-overlay.toml` (`[[replace]]`) reads this file in place of the upstream
// source for the kit sky130 and checks the hash of the upstream source it stands for.
//
// caliptra_prim_generic_clock_mux2  mux2_1  clk_o = sel_i ? clk1_i : clk0_i. `NoFpgaBufG` has no function in
// the generic model either.
//
// The cell is declared at the end of this file as a module without a body: the flow binds it to
// the library cell of the same name as a black box (`cells` of the `[[replace]]` row), and the
// ports are the pins of the cell (without the supply pins).

module caliptra_prim_generic_clock_mux2 #(
  parameter bit NoFpgaBufG = 1'b0 // this parameter serves no function in the generic model
) (
  input        clk0_i,
  input        clk1_i,
  input        sel_i,
  output logic clk_o
);

  sky130_fd_sc_hd__mux2_1 i_cell (.A0(clk0_i), .A1(clk1_i), .S(sel_i), .X(clk_o));

endmodule : caliptra_prim_generic_clock_mux2

// The library cells.

module sky130_fd_sc_hd__mux2_1 (A0, A1, S, X);
input A0 ;
input A1 ;
input S ;
output X ;
endmodule
