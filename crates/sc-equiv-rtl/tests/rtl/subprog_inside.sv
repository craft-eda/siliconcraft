// `inside` (IEEE 1800-2023 11.4.13): set membership with values, ranges and wildcards.
module subprog_inside (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic       v,
    output logic       r,
    output logic       w,
    output logic       n,
    output logic       s
);
  logic [3:0] lo;
  assign lo = 4'd5;
  // values and a range
  assign v = a inside {4'd1, 4'd3, [4'd8:4'd10]};
  // a signal as set member (plain equality) and a range with signal bounds
  assign r = a inside {b, [lo:4'd7]};
  // wildcard bits of a constant member
  assign w = a inside {4'b1x0z};
  // a negated membership
  assign n = !(a inside {4'd2, 4'd4});
  // signed range over a signed operand
  logic signed [3:0] sa;
  assign sa = a;
  assign s = sa inside {[-4'sd2:4'sd2]};
endmodule
