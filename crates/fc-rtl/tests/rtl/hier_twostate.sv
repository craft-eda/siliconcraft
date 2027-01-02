// An undriven bit of a two-state variable holds 0 (IEEE 1800-2023 6.8, Table 6-7).
module hier_twostate (input logic a, output bit [1:0] o, output bit [1:0] p);
  bit [1:0] y;
  assign y[0] = a;
  assign o = y;
  wire [1:0] w = y;
  assign p = w;
endmodule
