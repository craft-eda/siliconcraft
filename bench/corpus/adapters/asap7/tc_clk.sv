// The clock cells of PULP's tech_cells_generic (`tc_clk.sv`) on ASAP7 (7.5 track, RVT) cells: the
// same modules, parameters and ports as the generic models, each built from library cells.
// `bench/corpus/rtl-bench-overlay.toml` (`[[replace]]`) reads this file in place of the upstream
// source for the kit asap7 and checks the hash of the upstream source it stands for. The
// upstream file defines these seven modules (and `tc_clk_delay` under `ifndef SYNTHESIS`, which
// the flows define), and this file defines the same seven.
//
//   tc_clk_and2      AND2x2        clk_o = clk0_i & clk1_i
//   tc_clk_or2       OR2x2         clk_o = clk0_i | clk1_i
//   tc_clk_xor2      XOR2x1        clk_o = clk0_i ^ clk1_i
//   tc_clk_buffer    BUFx2         clk_o = clk_i
//   tc_clk_inverter  INVx2         clk_o = ~clk_i
//   tc_clk_mux2      AO22x1, INVx1 clk_o = clk_sel_i ? clk1_i : clk0_i. The kit has no
//                                  multiplexer cell: the AND-OR cell takes both clocks, each
//                                  with its select, and an inverter makes the select of clk0_i.
//   tc_clk_gating    ICGx1         clk_o = clk_i & latch(en_i | test_en_i), the latch open while
//                                  clk_i is low. The test enable is active high, as upstream.
//                                  `IS_FUNCTIONAL` has no function upstream either.
//
// The cells are declared at the end of this file as modules without a body: the flow binds each
// to the library cell of the same name as a black box (`cells` of the `[[replace]]` row), and
// the ports are the pins of the cell (without the supply pins).

module tc_clk_and2 (
  input  logic clk0_i,
  input  logic clk1_i,
  output logic clk_o
);

  AND2x2_ASAP7_75t_R i_cell (.A(clk0_i), .B(clk1_i), .Y(clk_o));

endmodule

module tc_clk_buffer (
  input  logic clk_i,
  output logic clk_o
);

  BUFx2_ASAP7_75t_R i_cell (.A(clk_i), .Y(clk_o));

endmodule

module tc_clk_gating #(
  parameter bit IS_FUNCTIONAL = 1'b1
)(
   input  logic clk_i,
   input  logic en_i,
   input  logic test_en_i,
   output logic clk_o
);

  ICGx1_ASAP7_75t_R i_cell (.CLK(clk_i), .ENA(en_i), .SE(test_en_i), .GCLK(clk_o));

endmodule

module tc_clk_inverter (
  input  logic clk_i,
  output logic clk_o
);

  INVx2_ASAP7_75t_R i_cell (.A(clk_i), .Y(clk_o));

endmodule

module tc_clk_mux2 (
  input  logic clk0_i,
  input  logic clk1_i,
  input  logic clk_sel_i,
  output logic clk_o
);

  logic clk_sel_n;

  INVx1_ASAP7_75t_R i_sel_inv (.A(clk_sel_i), .Y(clk_sel_n));
  AO22x1_ASAP7_75t_R i_cell (.A1(clk1_i), .A2(clk_sel_i), .B1(clk0_i), .B2(clk_sel_n), .Y(clk_o));

endmodule

module tc_clk_xor2 (
  input  logic clk0_i,
  input  logic clk1_i,
  output logic clk_o
);

  XOR2x1_ASAP7_75t_R i_cell (.A(clk0_i), .B(clk1_i), .Y(clk_o));

endmodule

module tc_clk_or2 (
  input logic clk0_i,
  input logic clk1_i,
  output logic clk_o
);

  OR2x2_ASAP7_75t_R i_cell (.A(clk0_i), .B(clk1_i), .Y(clk_o));

endmodule

// The library cells.

module AND2x2_ASAP7_75t_R (A, B, Y);
input A ;
input B ;
output Y ;
endmodule

module AO22x1_ASAP7_75t_R (A1, A2, B1, B2, Y);
input A1 ;
input A2 ;
input B1 ;
input B2 ;
output Y ;
endmodule

module BUFx2_ASAP7_75t_R (A, Y);
input A ;
output Y ;
endmodule

module ICGx1_ASAP7_75t_R (CLK, ENA, SE, GCLK);
input CLK ;
input ENA ;
input SE ;
output GCLK ;
endmodule

module INVx1_ASAP7_75t_R (A, Y);
input A ;
output Y ;
endmodule

module INVx2_ASAP7_75t_R (A, Y);
input A ;
output Y ;
endmodule

module OR2x2_ASAP7_75t_R (A, B, Y);
input A ;
input B ;
output Y ;
endmodule

module XOR2x1_ASAP7_75t_R (A, B, Y);
input A ;
input B ;
output Y ;
endmodule
