// A net nothing drives reads x.
module init_net (input logic a, output wire [1:0] y, output wire z);
  wire w;
  assign y[0] = a;
  assign z = w;
endmodule
