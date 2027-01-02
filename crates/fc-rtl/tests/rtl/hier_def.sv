// Definedness: a wire read before its assignment, and an input fed from defined signals only
// (IEEE 1800-2023 6.11.2 converts x to 0 for a two-state type).
module hier_def_leaf (input logic [3:0] x, output bit [3:0] y);
  assign y = x;
endmodule

module hier_def (input logic [3:0] a, input logic [3:0] b, output bit [3:0] o, output bit [3:0] o2);
  wire [3:0] w;
  assign o = w;
  assign w = a & b;
  hier_def_leaf u0 (.x(w), .y(o2));
endmodule
