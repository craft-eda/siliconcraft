// A parameter override gives a different body; equal overrides share one (IEEE 1800-2023 23.10, 23.3).
module hier_param_leaf #(parameter int W = 2) (input logic [W-1:0] x, output logic [W-1:0] y);
  assign y = ~x;
endmodule

module hier_param (input logic [3:0] a, output logic [3:0] b, output logic [1:0] c, output logic [3:0] e);
  hier_param_leaf #(.W(4)) u0 (.x(a), .y(b));
  hier_param_leaf u1 (.x(a[1:0]), .y(c));
  hier_param_leaf #(.W(4)) u2 (.x(b), .y(e));
endmodule
