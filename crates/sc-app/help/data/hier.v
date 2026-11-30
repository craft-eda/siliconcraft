// Two instances of one module: `uniquify` stage copies it.
module stage (a, y);
  input a;
  output y;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));
endmodule

module top (a, y);
  input a;
  output y;
  wire n0;
  stage s0 (.a(a), .y(n0));
  stage s1 (.a(n0), .y(y));
endmodule
