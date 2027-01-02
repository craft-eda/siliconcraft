// A four-state variable with an undriven bit is not defined.
module hier_gap (input logic a, output bit [1:0] o);
  logic [1:0] w;
  assign w[0] = a;
  assign o = w;
endmodule
