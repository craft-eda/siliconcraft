// The implementation of hold_and: the register is the constant 0, so the output is `a_i`.
module hold_and (clk_i, rst_ni, a_i, b_i, y_o);
  input clk_i, rst_ni, a_i, b_i;
  output y_o;
  sky130_fd_sc_hd__buf_1 b0 (.A(a_i), .X(y_o));
endmodule
