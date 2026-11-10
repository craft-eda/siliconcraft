// The implementation of hold_intrst: the output is the constant 0 and the register is gone.
module hold_intrst (clk_i, rst_ni, a_i, b_i, c_i, y_o);
  input clk_i, rst_ni, a_i, b_i, c_i;
  output y_o;
  sky130_fd_sc_hd__conb_1 t0 (.LO(y_o));
endmodule
