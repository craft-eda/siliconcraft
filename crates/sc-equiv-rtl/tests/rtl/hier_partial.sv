// Disjoint parts of a vector driven by separate assignments are legal (IEEE 1800-2023 6.5).
module hier_partial (input logic [1:0] a, input logic [1:0] b, output logic [3:0] y, output logic [3:0] w);
  assign y[1:0] = a;
  assign y[3:2] = b;
  assign {w[0], w[1]} = a;
  assign w[3:2] = ~b;
endmodule
