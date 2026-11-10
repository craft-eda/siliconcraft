// The implementation of hold_noreset: the output is the constant 0 and the register is gone.
module hold_noreset (clk_i, rst_ni, a_i, y_o);
  input clk_i, rst_ni, a_i;
  output y_o;
  sky130_fd_sc_hd__conb_1 t0 (.LO(y_o));
endmodule
