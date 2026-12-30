// The clock multiplexer `caliptra_prim_generic_clock_mux2` of Caliptra.
// Built on asap7 cells instead of the generic model: the same module, parameters and ports,
// with the function of the generic model.
// `bench/corpus/rtl-bench-overlay.toml` (`[[replace]]`) reads this file in place of the upstream
// source for the kit asap7 and checks the hash of the upstream source it stands for.
//
// caliptra_prim_generic_clock_mux2  AO22x1 and INVx1 (the kit has no multiplexer cell: the AND-OR cell takes both clocks, each with its select, and an inverter makes the select of clk0_i)  clk_o = sel_i ? clk1_i : clk0_i. `NoFpgaBufG` has no function in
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

  logic sel_n;

  INVx1_ASAP7_75t_R i_sel_inv (.A(sel_i), .Y(sel_n));
  AO22x1_ASAP7_75t_R i_cell (.A1(clk1_i), .A2(sel_i), .B1(clk0_i), .B2(sel_n), .Y(clk_o));

endmodule : caliptra_prim_generic_clock_mux2

// The library cells.

module AO22x1_ASAP7_75t_R (A1, A2, B1, B2, Y);
input A1 ;
input A2 ;
input B1 ;
input B2 ;
output Y ;
endmodule

module INVx1_ASAP7_75t_R (A, Y);
input A ;
output Y ;
endmodule
