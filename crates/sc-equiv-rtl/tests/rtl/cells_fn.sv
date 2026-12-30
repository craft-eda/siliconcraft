// Library cells with a function that the RTL instantiates: a multiplexer, a flip-flop, an and gate
// with an open input, and an inverter that a module of another name stands for (`black_boxes`).
// The body of that module is wrong on purpose: the library says what the cell is.
module cells_fn_inv (input logic A, output logic Y);
  assign Y = A;
endmodule

module cells_fn (
  input logic clk_i,
  input logic rst_ni,
  input logic a_i,
  input logic b_i,
  input logic s_i,
  output logic y_o,
  output logic q_o,
  output logic o_o,
  output logic n_o
);
  sky130_fd_sc_hd__mux2_1 u_mux (.A0(a_i), .A1(b_i), .S(s_i), .X(y_o));
  sky130_fd_sc_hd__dfrtp_1 u_ff (.CLK(clk_i), .D(y_o), .RESET_B(rst_ni), .Q(q_o));
  sky130_fd_sc_hd__and2_1 u_open (.A(a_i), .B(), .X(o_o));
  cells_fn_inv u_inv (.A(a_i), .Y(n_o));
endmodule
