// The implementation of hold_syncfeed: `p` is the constant 0, so `u` loads 0.
module hold_syncfeed (clk_i, rst_ni, y_o);
  input clk_i, rst_ni;
  output y_o;
  wire z;
  sky130_fd_sc_hd__conb_1 t0 (.LO(z));
  sky130_fd_sc_hd__dfxtp_1 u_reg (.CLK(clk_i), .D(z), .Q(y_o));
endmodule
