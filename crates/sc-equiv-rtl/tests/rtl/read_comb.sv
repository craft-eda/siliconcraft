// Ports, a continuous assignment, constants with unknown bits and a concatenation
// (IEEE 1800-2023 6.5, 10.3, 11.4, 5.7).
module read_comb (
  input  logic [3:0] a,
  input  logic [3:0] b,
  output logic [4:0] s,
  output logic [3:0] k
);
  assign s = {1'b0, a} + {1'b0, b};
  assign k = 4'b10x1;
endmodule
