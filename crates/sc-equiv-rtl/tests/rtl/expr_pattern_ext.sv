// A constant default narrower than the member it covers is extended (IEEE 1800-2023 10.9.1, 5.7.1,
// 11.8.2).
module expr_pattern_ext (
  input  logic [3:0] a,
  input  logic [3:0] b,
  input  logic [3:0] c,
  input  logic [3:0] d,
  output logic [71:0] o_zero [2],
  output logic [15:0] o_neg [2],
  output logic [47:0] o_x [2],
  output logic [15:0] o_ones [2],
  output logic [15:0] o_unsigned [2],
  output logic [15:0] o_nonconst [2],
  output logic [15:0] o_not [2],
  output logic [15:0] o_negu [2],
  output logic [15:0] o_sum [2],
  output logic [15:0] o_ssum [2]
);
  assign o_zero = '{default: 'b0};
  assign o_neg = '{default: 4'sb1110};
  assign o_x = '{default: 'bx};
  assign o_ones = '{default: '1};
  assign o_unsigned = '{default: 4'hA};
  assign o_nonconst = '{default: a};
  assign o_not = '{default: ~4'd0};
  assign o_negu = '{default: -4'd2};
  assign o_sum = '{default: 4'd15 + 4'd1};
  assign o_ssum = '{default: 4'sd7 + 4'sd1};
endmodule
