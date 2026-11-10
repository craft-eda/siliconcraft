// The implementation of hold_constd: the register is the constant 1, so the output is `a_i`.
module hold_constd (clk_i, rst_ni, a_i, y_o);
  input clk_i, rst_ni, a_i;
  output y_o;
  sky130_fd_sc_hd__buf_1 b0 (.A(a_i), .X(y_o));
endmodule
