// A net bit nobody drives floats (IEEE 1800-2023 6.5, 6.6.1).
module hier_undriven (input logic a, output wire [1:0] y);
  assign y[0] = a;
endmodule
