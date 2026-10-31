// A four-state variable with an undriven bit between two driven parts is not defined.
module hier_gap_mid (input logic [1:0] a, output bit [3:0] o);
  logic [3:0] w;
  assign w[3:2] = a;
  assign w[0] = a[0];
  assign o = w;
endmodule
