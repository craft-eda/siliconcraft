// The clock cells of PULP's tech_cells_generic (`tc_clk.sv`) on sky130_fd_sc_hd cells: the same
// modules, parameters and ports as the generic models, each built from one library cell.
// `bench/corpus/rtl-bench-overlay.toml` (`[[replace]]`) reads this file in place of the upstream
// source for the kit sky130 and checks the hash of the upstream source it stands for. The
// upstream file defines these seven modules (and `tc_clk_delay` under `ifndef SYNTHESIS`, which
// the flows define), and this file defines the same seven.
//
//   tc_clk_and2      and2_1       clk_o = clk0_i & clk1_i
//   tc_clk_or2       or2_1        clk_o = clk0_i | clk1_i
//   tc_clk_xor2      xor2_1       clk_o = clk0_i ^ clk1_i
//   tc_clk_buffer    clkbuf_2     clk_o = clk_i
//   tc_clk_inverter  clkinv_1     clk_o = ~clk_i
//   tc_clk_mux2      mux2_1       clk_o = clk_sel_i ? clk1_i : clk0_i
//   tc_clk_gating    sdlclkp_1    clk_o = clk_i & latch(en_i | test_en_i), the latch open while
//                                 clk_i is low. The test enable is active high, as upstream.
//                                 `IS_FUNCTIONAL` has no function upstream either.
//
// The cells are declared at the end of this file as modules without a body: the flow binds each
// to the library cell of the same name as a black box (`cells` of the `[[replace]]` row), and
// the ports are the pins of the cell (without the supply pins).

module tc_clk_and2 (
  input  logic clk0_i,
  input  logic clk1_i,
  output logic clk_o
);

  sky130_fd_sc_hd__and2_1 i_cell (.A(clk0_i), .B(clk1_i), .X(clk_o));

endmodule

module tc_clk_buffer (
  input  logic clk_i,
  output logic clk_o
);

  sky130_fd_sc_hd__clkbuf_2 i_cell (.A(clk_i), .X(clk_o));

endmodule

module tc_clk_gating #(
  parameter bit IS_FUNCTIONAL = 1'b1
)(
   input  logic clk_i,
   input  logic en_i,
   input  logic test_en_i,
   output logic clk_o
);

  sky130_fd_sc_hd__sdlclkp_1 i_cell (.CLK(clk_i), .GATE(en_i), .SCE(test_en_i), .GCLK(clk_o));

endmodule

module tc_clk_inverter (
  input  logic clk_i,
  output logic clk_o
);

  sky130_fd_sc_hd__clkinv_1 i_cell (.A(clk_i), .Y(clk_o));

endmodule

module tc_clk_mux2 (
  input  logic clk0_i,
  input  logic clk1_i,
  input  logic clk_sel_i,
  output logic clk_o
);

  sky130_fd_sc_hd__mux2_1 i_cell (.A0(clk0_i), .A1(clk1_i), .S(clk_sel_i), .X(clk_o));

endmodule

module tc_clk_xor2 (
  input  logic clk0_i,
  input  logic clk1_i,
  output logic clk_o
);

  sky130_fd_sc_hd__xor2_1 i_cell (.A(clk0_i), .B(clk1_i), .X(clk_o));

endmodule

module tc_clk_or2 (
  input logic clk0_i,
  input logic clk1_i,
  output logic clk_o
);

  sky130_fd_sc_hd__or2_1 i_cell (.A(clk0_i), .B(clk1_i), .X(clk_o));

endmodule

// The library cells.

module sky130_fd_sc_hd__and2_1 (A, B, X);
input A ;
input B ;
output X ;
endmodule

module sky130_fd_sc_hd__clkbuf_2 (A, X);
input A ;
output X ;
endmodule

module sky130_fd_sc_hd__clkinv_1 (A, Y);
input A ;
output Y ;
endmodule

module sky130_fd_sc_hd__mux2_1 (A0, A1, S, X);
input A0 ;
input A1 ;
input S ;
output X ;
endmodule

module sky130_fd_sc_hd__or2_1 (A, B, X);
input A ;
input B ;
output X ;
endmodule

module sky130_fd_sc_hd__sdlclkp_1 (CLK, GATE, SCE, GCLK);
input CLK ;
input GATE ;
input SCE ;
output GCLK ;
endmodule

module sky130_fd_sc_hd__xor2_1 (A, B, X);
input A ;
input B ;
output X ;
endmodule
